//! 홈의 pm 부르기와 그 출력 읽기 (Python `runner.status`, `bridge_settings._run`·`_completed`·`conf_keys`·`conf_values`,
//! `bridge_run.run`). 엔진은 그 홈의 pm 하나만, `--home <홈>` 을 붙여, 작업 폴더를 그 홈으로, 셸 없이 띄운다.

use crate::calls::Backend;
use crate::failure::{engine_exit, Failure};
use crate::home::{checked_home_pm, launch_failure, resolve_home, PM_HOME_MARKER};
use crate::run_rules::checked_argv;
use pm_infra::conf_store;
use pm_infra::paths::display;
use pm_infra::process::{child_env_of, child_path, run_captured, CaptureError, ExecSearch, LaunchError, SpawnSpec, SystemClock,
                        KILL_GRACE};
use pm_manager_model::{ErrorKind, CONF_KEYS_SCHEMA, STATUS_SCHEMA};
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// 뿌리 인자 — 그 홈을 가리킨다(값은 다음 토큰).
const HOME_FLAG: &str = "--home";
const LOCAL_CONF_NAME: &str = "local.conf";
/// 실행 권한이 없거나 실행 파일이 아니어서 찾기에서 빠진 홈의 pm.
const NOT_EXECUTABLE: &str = "실행 파일이 아니거나 실행 권한이 없다";
/// 띄우기에 넘기는 Windows 확장자 목록 변수(Unix 는 보지 않는다).
const PATHEXT_VARIABLE: &str = "PATHEXT";
/// 엔진 문서의 판 칸과, 칸이 없을 때의 글.
const SCHEMA_KEY: &str = "schema";
const NO_SCHEMA: &str = "없음";

/// 끝난 홈의 pm 하나의 종료 코드와 두 흐름 글(UTF-8 손실 풀기, 줄 끝은 `\n`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Completed {
    pub rc: i32,
    pub stdout: String,
    pub stderr: String,
}

/// 받은 바이트를 글로 — 못 읽는 바이트는 U+FFFD, `\r\n`·`\r` 은 `\n`(Python `text=True, errors="replace"`).
fn decoded(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    if text.contains('\r') { text.replace("\r\n", "\n").replace('\r', "\n") } else { text.into_owned() }
}

/// 그 홈의 pm 을 한 번 부른다 — 종료 코드는 판정하지 않고 돌려준다. 홈의 pm 이 없으면 띄우기 전에 F22, 띄우기 실패는 F29,
/// 시간 상한을 넘기면 프로세스 묶음째 끊고 F28.
pub(crate) fn run_pm(backend: &Backend, home: &Path, args: &[&str], timeout: Duration) -> Result<Completed, Failure> {
    let pm = checked_home_pm(home)?;
    let home_text = display(home);
    let mut argv = vec![display(&pm), HOME_FLAG.to_string(), home_text];
    argv.extend(args.iter().map(|arg| arg.to_string()));
    let pathext = backend.env.get(PATHEXT_VARIABLE).map_err(|error| launch_failure(&pm, error.detail))?;
    let env = child_env_of(&backend.env);
    let spec = SpawnSpec { argv, cwd: Some(home.to_path_buf()), env, stdin: None, grace: KILL_GRACE };
    let search = ExecSearch { path: child_path(&spec.env), pathext, base: home };
    match run_captured(&spec, &search, timeout, Arc::new(SystemClock), None) {
        Ok(captured) => Ok(Completed {
            rc: captured.returncode,
            stdout: decoded(&captured.stdout),
            stderr: decoded(&captured.stderr),
        }),
        Err(CaptureError::TimedOut) => Err(Failure::new(
            ErrorKind::Timeout,
            format!("{}초 안에 응답이 없다: {}", timeout.as_secs_f64(), spec.argv.join(" ")),
        )),
        Err(CaptureError::Launch(LaunchError::NotFound { .. })) => Err(launch_failure(&pm, NOT_EXECUTABLE)),
        Err(CaptureError::Launch(error)) => Err(launch_failure(&pm, error)),
        Err(CaptureError::Io(reason) | CaptureError::Cleanup(reason)) => Err(launch_failure(&pm, reason)),
        Err(CaptureError::Interrupted) => Err(launch_failure(&pm, pm_infra::process::INTERRUPTED_TYPE_NAME)),
    }
}

/// 종료 코드와 두 흐름 그대로(`{"rc","stdout","stderr"}`) — 0 이 아닌 종료 코드도 오류가 아니다.
pub(crate) fn completed_json(completed: &Completed) -> Value {
    json!({"rc": completed.rc, "stdout": completed.stdout, "stderr": completed.stderr})
}

/// 엔진 JSON 문서 하나의 이름과 기준 판.
struct DocumentKind {
    /// 읽기 실패 글의 머리(`현황 출력`, `키 목록 출력`).
    output: &'static str,
    schema: i64,
    old_generation: fn(&str) -> String,
}

const STATUS_DOCUMENT: DocumentKind = DocumentKind {
    output: "현황 출력",
    schema: STATUS_SCHEMA,
    old_generation: |found| {
        format!("이 사본의 현황 JSON 은 schema {found} 이다. 화면이 읽는 것은 schema {STATUS_SCHEMA} 이니 먼저 갱신하라.")
    },
};

const CONF_KEYS_DOCUMENT: DocumentKind = DocumentKind {
    output: "키 목록 출력",
    schema: CONF_KEYS_SCHEMA,
    old_generation: |found| {
        format!(
            "이 사본의 키 레지스트리는 schema {found} 다 — 화면이 읽는 것은 schema {CONF_KEYS_SCHEMA}(선택지·권장값·안 채웠을 때 \
             일어나는 일·한 세트 묶음·절 스위치)이니 먼저 갱신하라."
        )
    },
};

/// 종료 코드 0 의 표준 출력을 JSON 객체로 읽고 `schema` 만 본다. 칸은 고치지 않고 받은 차례 그대로 넘긴다.
fn engine_document(completed: Completed, kind: &DocumentKind) -> Result<Value, Failure> {
    if completed.rc != 0 {
        return Err(engine_exit(completed.rc, &completed.stderr));
    }
    let shown_output = if completed.stderr.is_empty() { &completed.stdout } else { &completed.stderr };
    let rc = i64::from(completed.rc);
    let document: Map<String, Value> = match serde_json::from_str::<Value>(&completed.stdout) {
        Err(error) => {
            return Err(Failure::new(ErrorKind::NotJson, format!("{}이 JSON 이 아니다 ({error})", kind.output))
                .with_output(shown_output.as_str(), rc))
        }
        Ok(Value::Object(document)) => document,
        Ok(_) => {
            return Err(Failure::new(ErrorKind::NotJson, format!("{}이 JSON 객체가 아니다", kind.output))
                .with_output(shown_output.as_str(), rc))
        }
    };
    let schema = document.get(SCHEMA_KEY);
    if !schema.and_then(Value::as_i64).is_some_and(|found| found >= kind.schema) {
        let found = schema.map_or_else(|| NO_SCHEMA.to_string(), Value::to_string);
        return Err(Failure::new(ErrorKind::OldGeneration, (kind.old_generation)(&found)).with_output(completed.stderr, rc));
    }
    Ok(Value::Object(document))
}

/// 그 홈의 `config status --json` 문서. 깃발은 참인 것만 `--with-board`, `--with-adapters`, `--with-remote` 차례로.
pub(crate) fn status(backend: &Backend, path: &str, with_board: bool, with_adapters: bool, with_remote: bool)
    -> Result<Value, Failure> {
    let home = resolve_home(path, &backend.cwd(path)?)?;
    let mut args = vec!["config", "status", "--json"];
    for (on, flag) in [(with_board, "--with-board"), (with_adapters, "--with-adapters"), (with_remote, "--with-remote")] {
        if on {
            args.push(flag);
        }
    }
    engine_document(run_pm(backend, &home, &args, backend.limits.read)?, &STATUS_DOCUMENT)
}

/// 그 홈의 키 표(`local-conf --keys --json`).
pub(crate) fn conf_keys(backend: &Backend, path: &str) -> Result<Value, Failure> {
    let home = resolve_home(path, &backend.cwd(path)?)?;
    engine_document(run_pm(backend, &home, &["local-conf", "--keys", "--json"], backend.limits.read)?, &CONF_KEYS_DOCUMENT)
}

/// 그 홈의 local.conf 값(`{"values":{키: 값}}`, 파일 차례). 하위 프로세스가 없다. 파일이 없으면 빈 값, 그 밖의 읽기 실패는 F20.
pub(crate) fn conf_values(backend: &Backend, path: &str) -> Result<Value, Failure> {
    let home = resolve_home(path, &backend.cwd(path)?)?;
    let conf = home.join(PM_HOME_MARKER).join(LOCAL_CONF_NAME);
    let loaded = conf_store::load(&conf).map_err(|error| {
        Failure::new(ErrorKind::InvalidPath, format!("local.conf 를 읽지 못했다: {} ({error})", display(&conf)))
    })?;
    let values: Map<String, Value> = loaded.values.into_iter().map(|(key, value)| (key, Value::String(value))).collect();
    Ok(json!({ "values": values }))
}

/// 그 홈의 `config <argv…>` 한 번 — 허용 확인은 경로를 풀기 전이다.
pub(crate) fn run(backend: &Backend, path: &str, argv: &[String]) -> Result<Value, Failure> {
    checked_argv(argv)?;
    let home = resolve_home(path, &backend.cwd(path)?)?;
    let mut args = vec!["config"];
    args.extend(argv.iter().map(String::as_str));
    Ok(completed_json(&run_pm(backend, &home, &args, backend.limits.run)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn completed(rc: i32, stdout: &str, stderr: &str) -> Completed {
        Completed { rc, stdout: stdout.into(), stderr: stderr.into() }
    }

    #[test]
    fn output_is_lossy_utf8_with_unix_line_ends() {
        assert_eq!(decoded(b"a\r\nb\rc\xffd"), "a\nb\nc\u{fffd}d");
    }

    #[test]
    fn the_document_check_looks_at_the_schema_only() {
        let passed = engine_document(completed(0, r#"{"z":1,"schema":2,"a":[]}"#, ""), &STATUS_DOCUMENT).expect("문서");
        assert_eq!(passed.to_string(), r#"{"z":1,"schema":2,"a":[]}"#);
        for (stdout, found) in [(r#"{"schema":1}"#, "1"), ("{}", "없음"), (r#"{"schema":"2"}"#, r#""2""#), (r#"{"schema":2.0}"#, "2.0")] {
            let failure = engine_document(completed(0, stdout, "warn\n"), &STATUS_DOCUMENT).unwrap_err();
            assert_eq!(failure.message, format!("이 사본의 현황 JSON 은 schema {found} 이다. 화면이 읽는 것은 schema 2 이니 먼저 갱신하라."));
            assert_eq!((failure.kind, failure.stderr.as_str(), failure.rc), (ErrorKind::OldGeneration, "warn\n", Some(0)));
        }
    }

    #[test]
    fn output_that_is_not_a_json_object_is_not_json() {
        let array = engine_document(completed(0, "[1]", ""), &CONF_KEYS_DOCUMENT).unwrap_err();
        assert_eq!((array.kind, array.message.as_str(), array.stderr.as_str()), (ErrorKind::NotJson, "키 목록 출력이 JSON 객체가 아니다", "[1]"));
        let text = engine_document(completed(0, "not json\n", ""), &STATUS_DOCUMENT).unwrap_err();
        assert_eq!(text.message, "현황 출력이 JSON 이 아니다 (expected ident at line 1 column 2)");
        assert_eq!((text.stderr.as_str(), text.rc), ("not json\n", Some(0)));
    }
}
