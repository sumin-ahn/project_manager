//! 파이썬 대조: `tools/twoway/gen_dexec_cases.py` 가 Python 판 위임 시도 바탕(R4-06)을 입력마다 돌린 결과와 Rust 판 결과가 바이트까지
//! 같은가. raw 머리의 명령 이름은 지금 표기(`pm delegate`)로 맞췄다.
//!
//! 자료 한 줄은 `묶음<TAB>Rust 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 이 파일은 공개 함수로 닿는 묶음(render·env·classify·config·
//! meta·budget·argv)을 대조한다. crate 안 함수로만 닿는 result·note 묶음은 `harness::delegate_run::tests::result_rows_match_python` 과
//! `harness::delegate_transport::tests::note_rows_match_python` 이 같은 자료를 읽는다. `every_bundle_has_rows` 가 묶음 목록의
//! 묶음마다 줄이 있는지와 목록 밖 묶음이 없는지 본다. 모르는 이름 줄은 실패다.

use pm_core::platform::Os;
use pm_infra::clock::{Clock, UtcInstant};
use pm_infra::ctx::Ctx;
use pm_infra::delegate_config::{self, format_meta, RawMeta};
use pm_infra::env::Env;
use pm_infra::git::{GitError, GitOutput, GitRunner};
use pm_infra::harness::delegate_env;
use pm_infra::harness::delegate_run::{self, RunResult};
use pm_infra::harness::delegate_transport;
use pm_infra::out::{Encoding, Out, Sink};
use pm_core::exit::EngineError;
use pm_pycompat::pyjson::{dumps_str, loads, JValue};
use std::path::{Path, PathBuf};
use std::time::Duration;

const FIXTURE: &str = include_str!("fixtures/dexec_cases.hex");
const BUNDLES: [&str; 9] = ["render", "env", "classify", "result", "config", "meta", "budget", "argv", "note"];

struct Row {
    bundle: &'static str,
    name: &'static str,
    args: Vec<JValue>,
    expected: String,
    line: usize,
}

fn unhex(text: &str) -> String {
    String::from_utf8((0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex")).collect()).expect("UTF-8 자료")
}

fn rows() -> Vec<Row> {
    FIXTURE
        .lines()
        .enumerate()
        .map(|(index, line)| {
            let cells: Vec<&'static str> = line.split('\t').collect();
            assert_eq!(cells.len(), 4, "자료 {}번째 줄 칸 수", index + 1);
            let args = match loads(&unhex(cells[2])).expect("입력 JSON") {
                JValue::Arr(items) => items,
                other => panic!("입력이 목록이 아님: {other:?}"),
            };
            Row { bundle: cells[0], name: cells[1], args, expected: unhex(cells[3]), line: index + 1 }
        })
        .collect()
}

/// `json.dumps(value, ensure_ascii=False, separators=(",", ":"))`(자료에 나오는 꼴만).
fn compact(value: &JValue) -> String {
    match value {
        JValue::Null => "null".into(),
        JValue::Bool(flag) => flag.to_string(),
        JValue::Int(number) => number.to_string(),
        JValue::Str(text) => dumps_str(text),
        JValue::Arr(items) => format!("[{}]", items.iter().map(compact).collect::<Vec<_>>().join(",")),
        JValue::Obj(pairs) => format!("{{{}}}", pairs.iter().map(|(k, v)| format!("{}:{}", dumps_str(k), compact(v))).collect::<Vec<_>>().join(",")),
        other => panic!("자료에 없는 값 꼴: {other:?}"),
    }
}

fn check_bundle(bundle: &str, run: &dyn Fn(&Row) -> JValue) {
    let mut count = 0;
    let mut failures = Vec::new();
    for row in rows().iter().filter(|row| row.bundle == bundle) {
        count += 1;
        let actual = compact(&run(row));
        // 설정이 읽는 하네스의 목록에는 1.x 에 없던 agy 가 있다.
        let expected = row.expected.replace("지원: claude, codex, opencode.", "지원: claude, codex, opencode, agy.");
        // 모델을 정하지 않았을 때의 글은 넣는 명령을 말하게 바뀌었다. 같은 입력에서 나는지만 본다.
        let unset = ["역할 매핑 미설정(", "hard 프로필 미설정("].iter().any(|old| expected.contains(old));
        let same = if unset { actual.contains(" 정하지 않았다: pm config apply --set delegate.") } else { actual == expected };
        if !same {
            failures.push(format!("{}번째 줄 {} {:?}\n  Python {}\n  Rust   {}", row.line, row.name, row.args, expected, actual));
        }
    }
    assert!(count > 0, "{bundle} 묶음에 줄이 없다");
    assert!(failures.is_empty(), "{bundle} 묶음 {}/{count} 줄이 다르다:\n{}", failures.len(), failures.iter().take(20).cloned().collect::<Vec<_>>().join("\n"));
}

// ── 값 꼴 ──

fn s(text: impl Into<String>) -> JValue {
    JValue::Str(text.into())
}

fn opt_s<T: AsRef<str>>(text: Option<T>) -> JValue {
    text.map_or(JValue::Null, |text| s(text.as_ref()))
}

fn raised(name: &str, text: impl std::fmt::Display) -> JValue {
    JValue::Obj(vec![("raise".into(), s(name)), ("text".into(), s(text.to_string()))])
}

fn text(value: &JValue) -> &str {
    value.as_str().unwrap_or_else(|| panic!("글이 아님: {value:?}"))
}

fn opt_text(value: &JValue) -> Option<&str> {
    match value {
        JValue::Null => None,
        other => Some(text(other)),
    }
}

fn texts(value: &JValue) -> Vec<String> {
    match value {
        JValue::Arr(items) => items.iter().map(|item| text(item).to_string()).collect(),
        other => panic!("목록이 아님: {other:?}"),
    }
}

fn pairs_of(value: &JValue) -> Vec<(String, String)> {
    match value {
        JValue::Arr(items) => items
            .iter()
            .map(|item| match item {
                JValue::Arr(pair) if pair.len() == 2 => (text(&pair[0]).to_string(), text(&pair[1]).to_string()),
                other => panic!("쌍이 아님: {other:?}"),
            })
            .collect(),
        other => panic!("목록이 아님: {other:?}"),
    }
}

fn float_arg(value: &JValue) -> f64 {
    text(value.get("float").expect("실수 인자")).parse().expect("실수")
}

fn os(value: &JValue) -> Os {
    if matches!(value, JValue::Bool(true)) { Os::Windows } else { Os::Other }
}

fn delegate<T>(result: Result<T, pm_core::delegate_errors::DelegateError>, ok: impl FnOnce(T) -> JValue) -> JValue {
    match result {
        Ok(value) => ok(value),
        Err(error) => raised("DelegateError", error.message()),
    }
}

/// 자료의 결과 사전 → `RunResult`.
fn run_result(value: &JValue) -> RunResult {
    let flag = |key: &str| matches!(value.get(key), Some(JValue::Bool(true)));
    RunResult {
        returncode: value.get("returncode").and_then(JValue::as_int).expect("returncode") as i32,
        stdout: value.get("stdout").and_then(JValue::as_str).unwrap_or("").to_string(),
        stderr: value.get("stderr").and_then(JValue::as_str).unwrap_or("").to_string(),
        timed_out: flag("timed_out"),
        launch_failed: flag("launch_failed"),
        stalled: flag("stalled"),
        cleanup_failed: flag("cleanup_failed"),
        idle_killed: flag("idle_killed"),
        ..RunResult::default()
    }
}

// ── 묶음 ──

#[test]
fn render_rows_match_python() {
    check_bundle("render", &|row| match row.name {
        "shell_render::render_shell_command" => {
            let argv = texts(&row.args[1]);
            let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
            s(pm_core::shell_render::render_shell_command(os(&row.args[0]), &refs))
        }
        "shell_render::render_shell_token" => s(pm_core::shell_render::render_shell_token(os(&row.args[0]), text(&row.args[1]))),
        other => panic!("모르는 이름 {other}"),
    });
}

/// 1.x 의 허용 목록에 더한 이름.
const ADDED_ENV: [&str; 4] = ["XDG_STATE_HOME", "CODEX_SQLITE_HOME", "CODEX_API_KEY", "CODEX_ACCESS_TOKEN"];

#[test]
fn env_rows_match_python() {
    let dir = scratch("env");
    check_bundle("env", &|row| {
        assert_eq!(row.name, "delegate_env::child_env");
        let source = Env::from_pairs(pairs_of(&row.args[2]));
        match delegate_env::child_env(os(&row.args[0]), text(&row.args[1]), &source, &dir).expect("엔진 오류 없음") {
            // 1.x 가 넘기지 않던 이름은 빼고 견준다. 넘기는지는 `delegate_env` 의 시험이 본다.
            Ok(env) => JValue::Arr(env.iter().map(|(name, _)| name.to_string_lossy()).filter(|name| !ADDED_ENV.contains(&name.as_ref())).map(s).collect()),
            Err(error) => raised("DelegateError", error.message()),
        }
    });
    remove(&dir);
}

#[test]
fn classify_rows_match_python() {
    check_bundle("classify", &|row| {
        let result = run_result(&row.args[0]);
        match row.name {
            "delegate_run::classify_infrastructure_failure" => opt_s(delegate_run::classify_infrastructure_failure(&result).map(|class| class.text())),
            "delegate_run::is_resume_session_missing" => JValue::Bool(delegate_run::is_resume_session_missing(&result)),
            "delegate_run::resume_rerun_reason" => {
                opt_s(delegate_run::resume_rerun_reason(&result, opt_text(&row.args[1]), text(&row.args[2])).map(|reason| reason.text()))
            }
            other => panic!("모르는 이름 {other}"),
        }
    });
}

fn conf(value: &JValue) -> Vec<(String, String)> {
    pairs_of(value)
}

fn resolved(value: delegate_config::Resolved) -> JValue {
    JValue::Arr(vec![s(value.harness), s(value.model), opt_s(value.reasoning)])
}

#[test]
fn config_rows_match_python() {
    check_bundle("config", &|row| match row.name {
        "delegate_config::delegate_enabled" => delegate(delegate_config::delegate_enabled(&conf(&row.args[0])), JValue::Bool),
        "delegate_config::resolve_delegate" => delegate(
            delegate_config::resolve_delegate(
                &conf(&row.args[0]),
                text(&row.args[1]),
                text(&row.args[2]),
                opt_text(&row.args[3]),
                opt_text(&row.args[4]),
                opt_text(&row.args[5]),
            ),
            resolved,
        ),
        "delegate_config::resolve_fallback" => {
            delegate(delegate_config::resolve_fallback(&conf(&row.args[0]), text(&row.args[1]), text(&row.args[2])), |found| {
                found.map_or(JValue::Null, resolved)
            })
        }
        "delegate_config::resolved_delegate_profile" => {
            s(delegate_config::resolved_delegate_profile(text(&row.args[0]), text(&row.args[1]), opt_text(&row.args[2])))
        }
        other => panic!("모르는 이름 {other}"),
    });
}

/// 정해 둔 순간의 시계(`# at:` 줄은 대조에서 뺀다).
struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> UtcInstant {
        UtcInstant { secs: 1_796_860_800, micros: 0 }
    }
    fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
        Ok(0)
    }
}

#[test]
fn meta_rows_match_python() {
    check_bundle("meta", &|row| {
        assert_eq!(row.name, "delegate_config::format_meta");
        let a = &row.args;
        let argv = texts(&a[0]);
        let local_conf = opt_text(&a[10]).map(PathBuf::from);
        let meta = RawMeta {
            argv: &argv,
            rc: a[1].as_int().unwrap() as i32,
            harness: text(&a[2]),
            model: text(&a[3]),
            elapsed: float_arg(&a[4]),
            stdout: text(&a[5]),
            stderr: text(&a[6]),
            attempt: text(&a[7]),
            primary_raw: opt_text(&a[8]),
            reasoning: opt_text(&a[9]),
            local_conf_path: local_conf.as_deref(),
            profile_source: text(&a[11]),
            silence_sec: match &a[12] {
                JValue::Null => None,
                value => Some(float_arg(value)),
            },
            idle_killed: matches!(a[13], JValue::Bool(true)),
            transport_sandbox_path: opt_text(&a[14]),
            transport_prompt_path: opt_text(&a[15]),
            transport_binding_mode: opt_text(&a[16]),
        };
        let full = format_meta(&meta, &FixedClock).unwrap();
        s(full.split('\n').filter(|line| !line.starts_with("# at: ")).collect::<Vec<_>>().join("\n"))
    });
}

#[test]
fn budget_rows_match_python() {
    let dir = scratch("budget");
    std::fs::create_dir_all(dir.join(".project_manager")).unwrap();
    let home = pm_infra::paths::home_at(&dir, None, None).unwrap();
    check_bundle("budget", &|row| {
        let knobs = |retries: &JValue, first: &JValue| {
            let mut pairs = Vec::new();
            if let Some(value) = opt_text(retries) {
                pairs.push(("PM_OC_STALL_RETRIES".to_string(), value.to_string()));
            }
            if let Some(value) = opt_text(first) {
                pairs.push(("PM_OC_FIRST_EVENT_TIMEOUT".to_string(), value.to_string()));
            }
            Env::from_pairs(pairs)
        };
        match row.name {
            "delegate_env::harness_timeout_budget" => {
                let env = knobs(&row.args[2], &row.args[3]);
                let timeout = row.args[1].as_int().unwrap() as u64;
                JValue::Int(i128::from(delegate_env::harness_timeout_budget(&home, &env, text(&row.args[0]), timeout).unwrap()))
            }
            "delegate_env::max_declared_execution_path_budget" => {
                let env = knobs(&row.args[0], &row.args[1]);
                JValue::Int(i128::from(delegate_env::max_declared_execution_path_budget(&home, &env).unwrap()))
            }
            other => panic!("모르는 이름 {other}"),
        }
    });
    remove(&dir);
}

/// git 을 부르면 실패하는 실행기(argv 묶음은 git 을 부르지 않는 갈래만 싣는다).
struct NoGit;

impl GitRunner for NoGit {
    fn run(&self, _cwd: &Path, args: &[&str], _env_add: &[(&str, &str)], _timeout: Option<Duration>) -> Result<GitOutput, GitError> {
        panic!("argv 묶음이 git 을 불렀다: {args:?}")
    }
}

#[test]
fn argv_rows_match_python() {
    let dir = scratch("argv");
    std::fs::create_dir_all(dir.join(".project_manager")).unwrap();
    let home = pm_infra::paths::home_at(&dir, None, None).unwrap();
    let env = Env::from_pairs::<&str, &str>([]);
    let sink = || Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: Encoding::Utf8 };
    let out = Out::new(sink(), sink());
    let ctx = Ctx { home, cwd: &dir, env: &env, git: &NoGit, out: &out, clock: &FixedClock };
    check_bundle("argv", &|row| match row.name {
        "delegate_transport::build_target_argv" => {
            let a = &row.args;
            let prompt = opt_text(&a[5]).map(PathBuf::from);
            delegate(
                delegate_transport::build_target_argv(text(&a[0]), text(&a[1]), opt_text(&a[2]), text(&a[3]), Path::new(text(&a[4])), prompt.as_deref(), opt_text(&a[6])),
                |argv| JValue::Arr(argv.into_iter().map(s).collect()),
            )
        }
        "delegate_transport::apply_workspace_git_dirs" => delegate(
            delegate_transport::apply_workspace_git_dirs(&ctx, texts(&row.args[0]), text(&row.args[1]), Path::new(text(&row.args[2]))).unwrap(),
            |argv| JValue::Arr(argv.into_iter().map(s).collect()),
        ),
        other => panic!("모르는 이름 {other}"),
    });
    remove(&dir);
}

#[test]
fn every_bundle_has_rows() {
    let all = rows();
    for bundle in BUNDLES {
        assert!(all.iter().any(|row| row.bundle == bundle), "{bundle} 묶음에 줄이 없다");
    }
    for row in &all {
        assert!(BUNDLES.contains(&row.bundle), "{}번째 줄 모르는 묶음 {}", row.line, row.bundle);
    }
}

// ── 시험 폴더 ──

fn scratch(tag: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("dexec-parity-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn remove(dir: &Path) {
    std::fs::remove_dir_all(dir).unwrap();
}
