//! pm 부르기와 그 출력 읽기 (Python `runner.status`, `bridge_settings._run`·`_completed`·`conf_keys`·`conf_values`,
//! `bridge_run.run`, 새 판 확인 `update --check --json` T-1167). 엔진은 관리자 옆 pm 하나만(모든 홈), `--home <홈>` 을 붙여, 작업 폴더를 그
//! 홈으로, 셸 없이 띄운다(T-1182 D7).

use crate::calls::Backend;
use crate::failure::{engine_exit, Failure};
use crate::home::{checked_pm, launch_failure, resolve_home, PM_HOME_MARKER};
use crate::run_rules::{checked_argv, preview_args};
use pm_core::shell_policy::shlex_split;
use pm_infra::conf_store;
use pm_infra::paths::display;
use pm_infra::process::{child_path, DrainError, ExecSearch, LaunchError, ProcessTree, SpawnSpec, SystemClock, WatchedProcess,
                        KILL_GRACE};
use pm_infra::session_harness::watch_env;
use pm_manager_model::{ErrorKind, CONF_KEYS_SCHEMA, SESSION_LIST_SCHEMA, STATUS_SCHEMA, TICKET_LIST_SCHEMA, TICKET_SCHEMA, UPDATE_CHECK_SCHEMA};
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 뿌리 인자 — 그 홈을 가리킨다(값은 다음 토큰).
const HOME_FLAG: &str = "--home";
const LOCAL_CONF_NAME: &str = "local.conf";
/// 실행 권한이 없거나 실행 파일이 아니어서 찾기에서 빠진 pm.
const NOT_EXECUTABLE: &str = "실행 파일이 아니거나 실행 권한이 없다";
/// 띄우기에 넘기는 Windows 확장자 목록 변수(Unix 는 보지 않는다).
const PATHEXT_VARIABLE: &str = "PATHEXT";
/// 엔진 문서의 판 칸과, 칸이 없을 때의 글.
const SCHEMA_KEY: &str = "schema";
const NO_SCHEMA: &str = "없음";
/// 끝났는지 다시 보는 간격.
const FINISH_POLL: Duration = Duration::from_millis(10);

/// 끝난 pm 하나의 종료 코드와 두 흐름 글(UTF-8 손실 풀기, 줄 끝은 `\n`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Completed {
    pub rc: i32,
    pub stdout: String,
    pub stderr: String,
}

/// 받은 글의 줄 끝을 `\n` 으로 — `\r\n`·`\r` 은 `\n`(Python `text=True`). 못 읽는 바이트는 받을 때 U+FFFD 가 됐다.
fn unix_lines(text: String) -> String {
    if text.contains('\r') { text.replace("\r\n", "\n").replace('\r', "\n") } else { text }
}

/// 관리자 옆 pm 으로 그 홈을 한 번 부른다 — 종료 코드는 판정하지 않고 돌려준다. 관리자 옆 pm 이 없으면 띄우기 전에 F29.
pub(crate) fn run_pm(backend: &Backend, home: &Path, args: &[&str], timeout: Duration) -> Result<Completed, Failure> {
    checked_pm(&backend.pm)?;
    run_engine(backend, &backend.pm, home, home, args, timeout)
}

/// 실행 파일 `pm` 을 `--home <home> <args…>` 로, 작업 폴더 `cwd` 에서 셸 없이 한 번 부른다. 앱을 하네스 세션 안에서 띄웠어도 그 세션의
/// 번호는 넘기지 않는다(넘기면 그 세션의 task 만 보인다). 띄우기 실패는 F29, 시간 상한을 넘기면
/// 프로세스 묶음째 끊고 F28 이며 그때까지 받은 표준 출력과 표준 오류를 그 차례로 이어 오류의 `stderr` 칸에 싣는다.
pub(crate) fn run_engine(backend: &Backend, pm: &Path, home: &Path, cwd: &Path, args: &[&str], timeout: Duration)
    -> Result<Completed, Failure> {
    let mut argv = vec![display(pm), HOME_FLAG.to_string(), display(home)];
    argv.extend(args.iter().map(|arg| arg.to_string()));
    let pathext = backend.env.get(PATHEXT_VARIABLE).map_err(|error| launch_failure(pm, error.detail))?;
    let env = watch_env(&backend.env);
    let spec = SpawnSpec { argv, cwd: Some(cwd.to_path_buf()), env, stdin: None, grace: KILL_GRACE };
    let search = ExecSearch { path: child_path(&spec.env), pathext, base: cwd };
    let mut tree = ProcessTree::spawn(&spec, &search, Arc::new(SystemClock)).map_err(|error| match error {
        LaunchError::NotFound { .. } => launch_failure(pm, NOT_EXECUTABLE),
        error => launch_failure(pm, error),
    })?;
    let started = Instant::now();
    loop {
        match tree.finished() {
            Ok(true) => break,
            Ok(false) => {}
            Err(reason) => return Err(stopped(&mut tree, pm, launch_failure(pm, reason))),
        }
        if started.elapsed() >= timeout {
            let timed_out = Failure::new(
                ErrorKind::Timeout,
                format!("{}초 안에 응답이 없다: {}", timeout.as_secs_f64(), spec.argv.join(" ")),
            );
            return Err(stopped(&mut tree, pm, timed_out));
        }
        std::thread::sleep(FINISH_POLL);
    }
    let (stdout, stderr) = tree.drain(KILL_GRACE.as_secs_f64()).map_err(|error| match error {
        DrainError::TimedOut => launch_failure(pm, "끝난 자식의 파이프를 거두지 못했다"),
        DrainError::Status(reason) => launch_failure(pm, reason),
    })?;
    let rc = tree.returncode().ok_or_else(|| launch_failure(pm, "끝난 자식의 종료 코드를 읽지 못했다"))?;
    Ok(Completed { rc, stdout: unix_lines(stdout), stderr: unix_lines(stderr) })
}

/// 끝나지 않은 자식을 묶음째 끊고 그때까지 받은 출력을 실패에 싣는다. 끊기가 실패하거나 끊은 뒤 파이프가 닫히지 않으면(묶음을
/// 벗어난 자손이 쥠) 정리 실패(F29)이고, 그때까지 받은 출력은 그 실패의 `stderr` 칸에 싣는다.
fn stopped(tree: &mut ProcessTree, pm: &Path, failure: Failure) -> Failure {
    if let Err(reason) = tree.kill_tree() {
        return launch_failure(pm, reason);
    }
    match tree.drain(KILL_GRACE.as_secs_f64()) {
        Ok((stdout, stderr)) => Failure { stderr: unix_lines(stdout + &stderr), ..failure },
        Err(error) => {
            let reason = match error {
                DrainError::TimedOut => format!("끊은 뒤 파이프가 {}초 안에 닫히지 않았다", KILL_GRACE.as_secs()),
                DrainError::Status(reason) => reason,
            };
            let (stdout, stderr) = tree.partial_output();
            Failure { stderr: unix_lines(stdout + &stderr), ..launch_failure(pm, reason) }
        }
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
             일어나는 일·한 세트 묶음)이니 먼저 갱신하라."
        )
    },
};

const UPDATE_CHECK_DOCUMENT: DocumentKind = DocumentKind {
    output: "새 판 확인 출력",
    schema: UPDATE_CHECK_SCHEMA,
    old_generation: |found| {
        format!("이 사본의 새 판 확인 JSON 은 schema {found} 이다. 화면이 읽는 것은 schema {UPDATE_CHECK_SCHEMA} 이니 먼저 갱신하라.")
    },
};

const SESSION_LIST_DOCUMENT: DocumentKind = DocumentKind {
    output: "세션 목록 출력",
    schema: SESSION_LIST_SCHEMA,
    old_generation: |found| {
        format!("이 사본의 세션 목록 JSON 은 schema {found} 이다. 화면이 읽는 것은 schema {SESSION_LIST_SCHEMA} 이니 먼저 갱신하라.")
    },
};

const TICKET_LIST_DOCUMENT: DocumentKind = DocumentKind {
    output: "티켓 목록 출력",
    schema: TICKET_LIST_SCHEMA,
    old_generation: |found| {
        format!("이 사본의 티켓 목록 JSON 은 schema {found} 이다. 화면이 읽는 것은 schema {TICKET_LIST_SCHEMA} 이니 먼저 갱신하라.")
    },
};

const TICKET_DOCUMENT: DocumentKind = DocumentKind {
    output: "티켓 출력",
    schema: TICKET_SCHEMA,
    old_generation: |found| {
        format!("이 사본의 티켓 JSON 은 schema {found} 이다. 화면이 읽는 것은 schema {TICKET_SCHEMA} 이니 먼저 갱신하라.")
    },
};

/// 엔진이 0 으로 끝낸 표준 출력의 JSON 객체 하나(`what` 은 실패 글의 머리).
pub(crate) fn json_object(completed: &Completed, what: &str) -> Result<Map<String, Value>, Failure> {
    let shown = if completed.stderr.is_empty() { &completed.stdout } else { &completed.stderr };
    let rc = i64::from(completed.rc);
    match serde_json::from_str::<Value>(&completed.stdout) {
        Ok(Value::Object(document)) => Ok(document),
        Ok(_) => Err(Failure::new(ErrorKind::NotJson, format!("{what}이 JSON 객체가 아니다")).with_output(shown.as_str(), rc)),
        Err(error) => Err(Failure::new(ErrorKind::NotJson, format!("{what}이 JSON 이 아니다 ({error})")).with_output(shown.as_str(), rc)),
    }
}

/// 종료 코드 0 의 표준 출력을 JSON 객체로 읽고 `schema` 만 본다. 칸은 고치지 않고 받은 차례 그대로 넘긴다.
fn engine_document(completed: Completed, kind: &DocumentKind) -> Result<Value, Failure> {
    if completed.rc != 0 {
        return Err(engine_exit(completed.rc, &completed.stderr));
    }
    let document = json_object(&completed, kind.output)?;
    let schema = document.get(SCHEMA_KEY);
    if !schema.and_then(Value::as_i64).is_some_and(|found| found >= kind.schema) {
        let found = schema.map_or_else(|| NO_SCHEMA.to_string(), Value::to_string);
        return Err(Failure::new(ErrorKind::OldGeneration, (kind.old_generation)(&found)).with_output(completed.stderr, i64::from(completed.rc)));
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

/// 그 홈의 새 판 확인(`update --check --json`) — 받는 곳의 최신 판과 견준 엔진 문서 그대로. 확인 못 함(종료 1)과 옛 판 엔진(인자
/// 해석 오류 2)은 `engine` 오류다.
pub(crate) fn update_check(backend: &Backend, path: &str) -> Result<Value, Failure> {
    let home = resolve_home(path, &backend.cwd(path)?)?;
    engine_document(run_pm(backend, &home, &["update", "--check", "--json"], backend.limits.read)?, &UPDATE_CHECK_DOCUMENT)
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

/// 그 홈의 세션 목록(`session list --json`).
pub(crate) fn session_list(backend: &Backend, path: &str) -> Result<Value, Failure> {
    let home = resolve_home(path, &backend.cwd(path)?)?;
    engine_document(run_pm(backend, &home, &["session", "list", "--json"], backend.limits.read)?, &SESSION_LIST_DOCUMENT)
}

/// 그 홈의 티켓 목록(`board list --all --json`). `ended` 면 끝나고 버린 것까지다.
pub(crate) fn ticket_list(backend: &Backend, path: &str, ended: bool) -> Result<Value, Failure> {
    let home = resolve_home(path, &backend.cwd(path)?)?;
    let mut args = vec!["board", "list", "--all", "--json"];
    if ended {
        args.extend(["--status", "all"]);
    }
    engine_document(run_pm(backend, &home, &args, backend.limits.read)?, &TICKET_LIST_DOCUMENT)
}

/// 그 홈의 티켓 하나(`board show --json`). `links` 면 적은 곳도 읽는다. 번호는 `--` 뒤라 옵션으로 읽히지 않는다.
pub(crate) fn ticket_show(backend: &Backend, path: &str, id: &str, links: bool) -> Result<Value, Failure> {
    let home = resolve_home(path, &backend.cwd(path)?)?;
    let mut args = vec!["board", "show", "--json"];
    if links {
        args.push("--links");
    }
    args.extend(["--", id]);
    engine_document(run_pm(backend, &home, &args, backend.limits.read)?, &TICKET_DOCUMENT)
}

/// 고치는 명령과 이름 바꾸기의 미리보기: 엔진 문서에 실행할 낱말(`argv`, 엔진의 `command` 에서 `pm` 을 뗀 것)을 더한다. 할 수 있는
/// 것이 없으면 `command` 가 빈 글이고 `argv` 도 빈다.
pub(crate) fn preview(backend: &Backend, path: &str, argv: &[String]) -> Result<Value, Failure> {
    const OUTPUT: &str = "미리보기 출력";
    let args = preview_args(argv)?;
    let home = resolve_home(path, &backend.cwd(path)?)?;
    let completed = run_pm(backend, &home, &args, backend.limits.read)?;
    if completed.rc != 0 {
        return Err(engine_exit(completed.rc, &completed.stderr));
    }
    let mut document = json_object(&completed, OUTPUT)?;
    let command = document.get("command").and_then(Value::as_str);
    let words = command.and_then(|command| shlex_split(command).ok()).unwrap_or_default();
    let rest = match words.split_first() {
        None if command == Some("") => Some(&[][..]),
        Some((program, rest)) if program == "pm" => Some(rest),
        _ => None,
    };
    let Some(rest) = rest else {
        return Err(Failure::new(ErrorKind::NotJson, format!("{OUTPUT}의 command 가 pm 명령이 아니다"))
            .with_output(completed.stdout.as_str(), i64::from(completed.rc)));
    };
    document.insert("argv".to_string(), json!(rest));
    Ok(Value::Object(document))
}

/// 그 홈의 `<argv…>` 한 번: 허용 확인은 경로를 풀기 전이다.
pub(crate) fn run(backend: &Backend, path: &str, argv: &[String]) -> Result<Value, Failure> {
    checked_argv(argv)?;
    let home = resolve_home(path, &backend.cwd(path)?)?;
    let args: Vec<&str> = argv.iter().map(String::as_str).collect();
    Ok(completed_json(&run_pm(backend, &home, &args, backend.limits.run)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn completed(rc: i32, stdout: &str, stderr: &str) -> Completed {
        Completed { rc, stdout: stdout.into(), stderr: stderr.into() }
    }

    #[test]
    fn output_line_ends_become_unix_line_ends() {
        assert_eq!(unix_lines("a\r\nb\rc\u{fffd}d".to_string()), "a\nb\nc\u{fffd}d");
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
