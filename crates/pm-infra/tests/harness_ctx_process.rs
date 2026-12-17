//! 하네스 모델 한도 조회의 프로세스 길 — 가짜 하네스 실행 파일(Unix sh, Windows cmd)로 Claude 두 조회, Codex 앱 서버·캐시·기본 모델,
//! PATH 부재, 응답 전 종료, 시간 초과, UTF-8 아닌 줄(D3)을 본다 (Python `test_harness_ctx_limits.py` 의 `t0943_*`·`t1082_*`,
//! `test_pm_relay_opencode.py::ctx_native_protocol_resolves_through_the_relay`, R7-05 설계 9.2·9.4절).
//!
//! 가짜는 정한 응답 줄을 먼저 모두 내고 표준 입력을 끝까지 읽어 기록 파일에 적는다(받은 요청 줄의 차례와 꼴을 본다). 자식 환경의 PATH 는
//! 가짜 폴더와 실제 하네스가 없는 폴더들뿐이고, HOME·CODEX_HOME 등은 시험 폴더 안이다 — 실제 하네스와 사용자 설정을 쓰지 않는다. 응답
//! 없음(시간 초과)을 보는 사례만 빠른 시계(실제 1초 = 100 시계 초)로 30초 한도를 짧게 본다.

use crate::fake_exec;

use pm_infra::env::Env;
use pm_infra::harness_ctx_query::{claude_rows, claude_threshold, codex_rows, ProcessCtxQueries, ReadError};
#[cfg(unix)]
use pm_infra::harness_ctx_query::{CtxQueries, CtxRequest, QueryError};
use pm_infra::process::MonotonicClock;
#[cfg(unix)]
use pm_pycompat::pyjson::loads;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const HARNESSES: [&str; 3] = ["claude", "codex", "opencode"];
const CACHE: &str = r#"{"models": [{"slug": "gpt-fixture", "context_window": 272000, "max_context_window": 872000, "effective_context_window_percent": 95}]}"#;
const CLAUDE_INIT: &str = r#"{"type":"control_response","response":{"subtype":"success","request_id":"ctx-init","response":{"account":{"apiProvider":"firstParty"}}}}"#;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// 빠른 시계 — 실제 1초가 `factor` 시계 초.
struct ScaledClock {
    origin: Instant,
    factor: f64,
}

impl MonotonicClock for ScaledClock {
    fn now(&self) -> f64 {
        self.origin.elapsed().as_secs_f64() * self.factor
    }
    fn sleep(&self, seconds: f64) {
        std::thread::sleep(Duration::from_secs_f64((seconds / self.factor).max(0.0)));
    }
}

/// 시험 폴더(끝날 때 지운다).
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let started = Instant::now();
        while std::fs::remove_dir_all(&self.0).is_err() && cfg!(windows) && started.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn work(tag: &str) -> Scratch {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("harness-ctx-{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(dir.join("codex-home")).unwrap();
    Scratch(if cfg!(windows) { dir } else { dir.canonicalize().unwrap() })
}

/// 이 프로세스 PATH 에서 실제 하네스가 든 폴더를 뺀 목록.
fn harness_free_path() -> Vec<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .filter(|dir| !HARNESSES.iter().any(|name| ["", ".exe", ".cmd", ".bat", ".ps1"].iter().any(|ext| dir.join(format!("{name}{ext}")).exists())))
        .collect()
}

/// 조회 환경 — PATH 는 가짜 폴더와 하네스 없는 폴더, 사용자 홈·설정 폴더 변수는 시험 폴더 안. Windows 는 cmd 가 요구하는 키를 위해 이
/// 프로세스 환경에서 시작해 그 변수들을 덮는다.
fn env_for(dir: &Path) -> Env {
    let path = std::env::join_paths(std::iter::once(dir.join("bin")).chain(harness_free_path())).unwrap();
    let overrides: Vec<(&str, OsString)> = vec![
        ("PATH", path),
        ("HOME", dir.join("user").into_os_string()),
        ("USERPROFILE", dir.join("user").into_os_string()),
        ("CODEX_HOME", dir.join("codex-home").into_os_string()),
        ("XDG_CONFIG_HOME", dir.join("xdg").into_os_string()),
        ("CLAUDE_CONFIG_DIR", dir.join("claude-config").into_os_string()),
        ("OPENCODE_CONFIG_DIR", dir.join("opencode-config").into_os_string()),
    ];
    let mut pairs: Vec<(OsString, OsString)> = if cfg!(windows) {
        Env::capture().iter().map(|(name, value)| (name.to_os_string(), value.to_os_string())).collect()
    } else {
        Vec::new()
    };
    for (name, value) in overrides {
        pairs.retain(|(existing, _)| !existing.eq_ignore_ascii_case(name));
        pairs.push((OsString::from(name), value));
    }
    Env::from_pairs(pairs)
}

/// 가짜 하네스 하나(`bin/<name>`, Windows 는 `.cmd`).
fn fake(dir: &Path, name: &str, unix: &str, windows: &str) {
    let bin = dir.join("bin");
    if cfg!(windows) {
        std::fs::write(bin.join(format!("{name}.cmd")), format!("@echo off\r\n{}\r\n", windows.replace('\n', "\r\n"))).unwrap();
    } else {
        fake_exec::write_executable(&bin.join(name), &format!("#!/bin/sh\n{unix}\n"));
    }
}

/// 가짜 claude — 인자를 `claude.args` 에 적고 `--autocompact` 값으로 창·기준을 만든다(auto 면 1,000,000/967,000, 아니면 창/창 − 33,000).
/// `mode` 파일로 갈래를 고른다(없으면 정상).
fn fake_claude(dir: &Path, mode: &str) {
    let unix = format!(
        "d=$(dirname \"$0\")\nprintf '%s\\n' \"$@\" > \"$d/claude.args\"\nauto=\"\"; prev=\"\"\nfor a in \"$@\"; do [ \"$prev\" = \"--autocompact\" ] && auto=\"$a\"; prev=\"$a\"; done\n\
         if [ \"$auto\" = auto ]; then raw=1000000; thr=967000; else raw=$auto; thr=$((auto - 33000)); fi\nmode='{mode}'\n\
         case \"$mode\" in\n  exit) exit 3 ;;\n  hang) exec sleep 60 ;;\n  answer) printf '%s\\n' '{{\"type\":\"assistant\",\"message\":{{}}}}' ;;\n  nonutf8) printf '\\377\\n' ;;\n\
         esac\nprintf '%s\\n' '{CLAUDE_INIT}'\nprintf '{{\"type\":\"control_response\",\"response\":{{\"subtype\":\"success\",\"request_id\":\"ctx-context\",\"response\":{{\"model\":\"claude-fixture\",\"rawMaxTokens\":%s,\"autoCompactThreshold\":%s}}}}}}\\n' \"$raw\" \"$thr\"\n\
         cat > \"$d/claude.stdin\""
    );
    let windows = format!(
        "set \"auto=\"\n:args\nif \"%~1%~2\"==\"\" goto done\nif \"%~1\"==\"--autocompact\" set \"auto=%~2\"\nshift\ngoto args\n:done\n\
         if \"%auto%\"==\"auto\" (set raw=1000000& set thr=967000) else (set /a raw=%auto% >nul & set /a thr=%auto%-33000 >nul)\n\
         if \"{mode}\"==\"exit\" exit /b 3\n\
         echo {CLAUDE_INIT}\n\
         echo {{\"type\":\"control_response\",\"response\":{{\"subtype\":\"success\",\"request_id\":\"ctx-context\",\"response\":{{\"model\":\"claude-fixture\",\"rawMaxTokens\":%raw%,\"autoCompactThreshold\":%thr%}}}}}}\n\
         findstr \"^\" > \"%~dp0claude.stdin\""
    );
    fake(dir, "claude", &unix, &windows);
}

/// 가짜 codex — 세 응답을 먼저 내고 표준 입력을 `codex.stdin` 에 적는다. `config` 는 config/read 응답 본문, `models` 는 model/list 의 `data`.
fn fake_codex(dir: &Path, config: &str, models: &str) {
    let lines = [
        r#"{"id":1,"result":{"userAgent":"fake"}}"#.to_string(),
        format!(r#"{{"id":2,"result":{{"config":{config}}}}}"#),
        format!(r#"{{"id":3,"result":{{"data":{models}}}}}"#),
    ];
    let unix = format!(
        "d=$(dirname \"$0\")\nprintf '%s\\n' \"$@\" > \"$d/codex.args\"\n{}\ncat > \"$d/codex.stdin\"",
        lines.iter().map(|line| format!("printf '%s\\n' '{line}'")).collect::<Vec<_>>().join("\n")
    );
    let windows = format!("{}\nfindstr \"^\" > \"%~dp0codex.stdin\"", lines.iter().map(|line| format!("echo {line}")).collect::<Vec<_>>().join("\n"));
    fake(dir, "codex", &unix, &windows);
}

/// 실제 시각으로 재는 조회(30초 한도 그대로). 응답을 기다리는 시험은 이것을 쓴다: 빠른 시계로 한도를 0.3초로 줄이면 시험 수백 개가 한
/// 프로세스에서 함께 돌 때 가짜 하네스(Windows 는 cmd)가 뜨기도 전에 시간 초과가 된다(VM 실측).
fn queries<'a>(env: &'a Env, base: &'a Path) -> ProcessCtxQueries<'a> {
    queries_at(env, base, 1.0)
}

/// 실제 1초를 `factor` 시계 초로 재는 조회.
fn queries_at<'a>(env: &'a Env, base: &'a Path, factor: f64) -> ProcessCtxQueries<'a> {
    ProcessCtxQueries::new(env, base, Arc::new(ScaledClock { origin: Instant::now(), factor }), None)
}

fn read_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path).unwrap().lines().map(|line| line.trim_end_matches('\r').to_string()).collect()
}

fn failed(result: Result<Vec<pm_core::harness_ctx_rules::ModelRow>, ReadError>) -> String {
    match result {
        Err(ReadError::Failed(text)) => text,
        other => panic!("{other:?}"),
    }
}

/// `test_t0943_claude_default_window_and_confirm_query`(옮김) — 기본 창 조회(`--autocompact auto`)와 확인 조회(`--autocompact <창>`)의 인자,
/// 두 요청 줄(Python `json.dumps` 꼴), C·창 값.
#[test]
fn t0943_claude_default_window_and_confirm_query() {
    let dir = work("claude");
    fake_claude(&dir.0, "ok");
    let env = env_for(&dir.0);
    let q = queries(&env, &dir.0);
    let rows = claude_rows(&q, &dir.0).unwrap();
    assert_eq!((rows[0].id.as_str(), rows[0].provider.as_str(), rows[0].c), ("claude-fixture", "firstParty", 967_000));
    // 인자 파일은 Unix 가짜만 적는다.
    if cfg!(unix) {
        let args = read_lines(&dir.0.join("bin/claude.args"));
        assert_eq!(args[..3], ["-p", "--verbose", "--input-format"]);
        assert!(args.windows(2).any(|pair| pair == ["--mcp-config", "{\"mcpServers\":{}}"]) && args.windows(2).any(|pair| pair == ["--tools", ""]), "{args:?}");
        assert_eq!(args[args.len() - 2..], ["--autocompact", "auto"]);
    }
    // 요청 줄은 Unix 가짜가 적은 것으로 본다 — Windows 가짜는 응답을 낸 뒤 표준 입력을 적기 전에 조회가 끝나 프로세스가 끊기면 파일을
    // 남기지 못한다(VM 실측). 요청 줄을 만드는 코드는 OS 를 가르지 않는다.
    if cfg!(unix) {
        assert_eq!(
            read_lines(&dir.0.join("bin/claude.stdin")),
            [
                r#"{"type": "control_request", "request_id": "ctx-init", "request": {"subtype": "initialize", "hooks": {}, "skills": []}}"#,
                r#"{"type": "control_request", "request_id": "ctx-context", "request": {"subtype": "get_context_usage", "detail": "summary"}}"#,
            ]
        );
    }
    assert_eq!(claude_threshold(&q, &dir.0, 213_000).unwrap(), 180_000);
    if cfg!(unix) {
        assert_eq!(read_lines(&dir.0.join("bin/claude.args")).last().unwrap(), "213000");
    }
}

/// `test_t0943_codex_app_server_and_cache_row`(옮김) — `codex app-server --stdio`, 요청 넷의 차례(initialize → initialized 알림 →
/// config/read(cwd = 대상 폴더) → model/list), 캐시 행의 C.
#[test]
fn t0943_codex_app_server_and_cache_row() {
    let dir = work("codex");
    fake_codex(&dir.0, r#"{"model":"gpt-fixture","model_context_window":600000}"#, "[]");
    std::fs::write(dir.0.join("codex-home/models_cache.json"), CACHE).unwrap();
    let env = env_for(&dir.0);
    let rows = codex_rows(&queries(&env, &dir.0), &dir.0, &env).unwrap();
    assert_eq!((rows[0].c, rows[0].provider.as_str()), (570_000, "openai"));
    if cfg!(unix) {
        assert_eq!(read_lines(&dir.0.join("bin/codex.args")), ["app-server", "--stdio"]);
    }
    let cwd = pm_pycompat::pyjson::dumps_str_ascii(&pm_infra::paths::display(&dir.0));
    assert_eq!(
        read_lines(&dir.0.join("bin/codex.stdin")),
        [
            r#"{"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "pm-ctx", "version": "1"}, "capabilities": {"experimentalApi": true}}}"#.to_string(),
            r#"{"method": "initialized"}"#.to_string(),
            format!(r#"{{"id": 2, "method": "config/read", "params": {{"includeLayers": true, "cwd": {cwd}}}}}"#),
            r#"{"id": 3, "method": "model/list", "params": {"includeHidden": true, "limit": 100}}"#.to_string(),
        ]
    );
}

/// `test_t1082_codex_without_model_uses_the_default_model_row`(옮김).
#[test]
fn t1082_codex_without_model_uses_the_default_model_row() {
    let dir = work("codex-default");
    fake_codex(&dir.0, r#"{"model":null}"#, r#"[{"model":"other"},{"model":"gpt-fixture","isDefault":true}]"#);
    std::fs::write(dir.0.join("codex-home/models_cache.json"), CACHE).unwrap();
    let env = env_for(&dir.0);
    assert_eq!(codex_rows(&queries(&env, &dir.0), &dir.0, &env).unwrap()[0].id, "gpt-fixture");
}

/// `test_t1082_codex_default_model_must_be_unique`(옮김, 둘) — 기본 행이 없거나 둘이면 고르지 않는다.
#[test]
fn t1082_codex_default_model_must_be_unique() {
    for (models, shown) in [("[]", "[]"), (r#"[{"model":"a","isDefault":true},{"model":"b","isDefault":true}]"#, "['a', 'b']")] {
        let dir = work("codex-unique");
        fake_codex(&dir.0, "{}", models);
        let env = env_for(&dir.0);
        assert_eq!(failed(codex_rows(&queries(&env, &dir.0), &dir.0, &env)), format!("Codex 모델 목록의 기본 모델이 정확히 하나가 아닙니다 ({shown})"));
    }
}

/// `test_t1082_codex_without_model_cache_names_codex_login`(옮김) — 모델 캐시가 없으면 로그인 안내(그 경로).
#[test]
fn t1082_codex_without_model_cache_names_codex_login() {
    let dir = work("codex-login");
    fake_codex(&dir.0, r#"{"model":"gpt-fixture"}"#, "[]");
    let env = env_for(&dir.0);
    let text = failed(codex_rows(&queries(&env, &dir.0), &dir.0, &env));
    let cache = pm_infra::paths::display(&dir.0.join("codex-home").join("models_cache.json"));
    assert!(text.starts_with(&format!("Codex 가 모델 목록을 받지 못했습니다({cache} 없음). 로그인하지 않았으면 `codex login`")), "{text}");
}

/// `test_pm_relay_opencode.py::ctx_native_protocol_resolves_through_the_relay`(바꿔 옮김: PATH 부재 글) — 실행 파일이 없으면 R4-05 글.
#[test]
fn ctx_native_protocol_resolves_through_the_relay() {
    let dir = work("absent");
    let env = env_for(&dir.0);
    let text = failed(claude_rows(&queries(&env, &dir.0), &dir.0));
    assert_eq!(text, "[Errno 2] claude 실행 파일 PATH 부재 — 이 프로세스의 PATH 에서 찾지 못했다. claude 를 설치하거나 PATH 에 넣은 뒤 다시 실행한다: 'claude'");
}

/// 응답 전 종료, 답변 시작 줄, (Unix) 응답 없음의 시간 초과와 UTF-8 아닌 줄(D3, 기다리지 않는다).
#[test]
fn early_exit_answer_timeout_and_broken_lines() {
    let mut cases = vec![("exit", "claude 가 응답 전에 종료됨")];
    if cfg!(unix) {
        cases.extend([("answer", "claude 조회에서 모델 답변이 시작됨"), ("hang", "claude 응답 시간 초과"), ("nonutf8", "claude 응답 형식 손상")]);
    }
    for (mode, want) in cases {
        let dir = work(mode);
        fake_claude(&dir.0, mode);
        let env = env_for(&dir.0);
        let started = Instant::now();
        // 응답 없음만 빠른 시계로 본다(30초 한도를 0.3초로).
        let q = if mode == "hang" { queries_at(&env, &dir.0, 100.0) } else { queries(&env, &dir.0) };
        assert_eq!(failed(claude_rows(&q, &dir.0)), want, "{mode}");
        assert!(started.elapsed() < Duration::from_secs(10), "{mode}: {:?}", started.elapsed());
    }
}

/// 요청 한 묶음을 직접 — 다른 id 줄은 건너뛰고 기다리는 응답만 받는다.
#[cfg(unix)]
#[test]
fn exchange_skips_other_ids() {
    let dir = work("skip");
    fake(&dir.0, "x", "printf '%s\\n' '{\"id\":9,\"result\":{}}' '{\"id\":1.0,\"result\":{\"ok\":true}}'\ncat >/dev/null", "");
    let env = env_for(&dir.0);
    let request = CtxRequest { name: "one", message: loads(r#"{"id": 1}"#).unwrap(), notification: None };
    let got = queries(&env, &dir.0).exchange(&["x".to_string()], &dir.0, &[request]).unwrap();
    assert_eq!(got[0].1, loads(r#"{"ok": true}"#).unwrap());
    assert!(matches!(queries(&env, &dir.0).exchange(&["absent".to_string()], &dir.0, &[]), Err(QueryError::Failed(_))));
}
