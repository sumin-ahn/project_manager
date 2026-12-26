//! 파이썬 대조: `tools/twoway/gen_hrun_cases.py` 가 Python 판 하네스 실행 바탕(R4-05)을 입력마다 돌린 결과와 Rust 판 결과가
//! 바이트까지 같은가.
//!
//! 자료 한 줄은 `묶음<TAB>Rust 공개 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 입력은 인자 목록이고 결과는
//! `json.dumps(ensure_ascii=False, separators=(",", ":"))` 꼴이다(실수는 `{"float": repr}`, 바이트는 `{"bytes": hex}`). 묶음마다
//! 시험 하나가 그 묶음 줄을 모두 대조하고, `every_bundle_has_rows` 가 묶음 목록의 묶음마다 줄이 있는지와 목록 밖 묶음이 없는지
//! 본다. 모르는 이름 줄은 실패다.

use pm_core::shell_policy;
use pm_infra::harness::contract::{self, HarnessContractError, Usage};
use pm_infra::process::ChildEnv;
use pm_pycompat::pyjson::{dumps_str, loads, JValue};
use pm_pycompat::pyyaml::py_float_repr;
use std::ffi::OsString;

const FIXTURE: &str = include_str!("fixtures/hrun_cases.hex");
const BUNDLES: [&str; 14] = [
    "split", "argv", "role", "resume", "wire", "codex", "opencode", "claude", "listing", "timeout", "profile", "budget", "partial", "scenario",
];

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
        JValue::Float(number) => py_float_repr(*number),
        other => panic!("자료에 없는 값 꼴: {other:?}"),
    }
}

/// 묶음 줄을 모두 돌려 다른 줄을 모아 한 번에 실패한다.
fn check_bundle(bundle: &str, run: fn(&Row) -> JValue) {
    let mut count = 0;
    let mut failures = Vec::new();
    for row in rows().iter().filter(|row| row.bundle == bundle) {
        count += 1;
        // 시간이 다 된 끝의 글에 늘리는 변수가 더해졌다.
        let actual = compact(&run(row)).replace(" 더 기다리려면 환경 변수 PM_OC_FIRST_EVENT_TIMEOUT 에 초를 적고 다시 실행한다", "");
        if actual != row.expected {
            failures.push(format!("{}번째 줄 {} {:?}\n  Python {}\n  Rust   {}", row.line, row.name, row.args, row.expected, actual));
        }
    }
    assert!(count > 0, "{bundle} 묶음에 줄이 없다");
    assert!(failures.is_empty(), "{bundle} 묶음 {}/{count} 줄이 다르다:\n{}", failures.len(), failures.join("\n"));
}

// ── 값 꼴 ──

fn s(text: impl Into<String>) -> JValue {
    JValue::Str(text.into())
}

fn opt_s<T: AsRef<str>>(text: Option<T>) -> JValue {
    text.map_or(JValue::Null, |text| s(text.as_ref()))
}

fn strings<S: AsRef<str>>(items: &[S]) -> JValue {
    JValue::Arr(items.iter().map(|item| s(item.as_ref())).collect())
}

fn float(number: f64) -> JValue {
    JValue::Obj(vec![("float".into(), s(py_float_repr(number)))])
}

fn int(number: impl Into<i128>) -> JValue {
    JValue::Int(number.into())
}

fn raised(name: &str, text: impl std::fmt::Display) -> JValue {
    JValue::Obj(vec![("raise".into(), s(name)), ("text".into(), s(text.to_string()))])
}

fn contract_result<T>(result: Result<T, HarnessContractError>, ok: impl FnOnce(T) -> JValue) -> JValue {
    match result {
        Ok(value) => ok(value),
        Err(error) => raised(HarnessContractError::TYPE_NAME, error),
    }
}

fn text(row: &Row, index: usize) -> &str {
    row.args[index].as_str().unwrap_or_else(|| panic!("{}번째 줄 인자 {index} 가 글이 아님", row.line))
}

fn opt_text(row: &Row, index: usize) -> Option<&str> {
    match &row.args[index] {
        JValue::Null => None,
        other => Some(other.as_str().expect("글 또는 null")),
    }
}

fn texts(value: &JValue) -> Vec<String> {
    match value {
        JValue::Arr(items) => items.iter().map(|item| item.as_str().expect("글 원소").to_string()).collect(),
        other => panic!("목록이 아님: {other:?}"),
    }
}

fn pairs_of(value: &JValue) -> Vec<(String, String)> {
    match value {
        JValue::Arr(items) => items
            .iter()
            .map(|item| match item {
                JValue::Arr(pair) if pair.len() == 2 => (pair[0].as_str().expect("키").to_string(), pair[1].as_str().expect("값").to_string()),
                other => panic!("쌍이 아님: {other:?}"),
            })
            .collect(),
        other => panic!("목록이 아님: {other:?}"),
    }
}

fn child_env(value: &JValue) -> ChildEnv {
    pairs_of(value).into_iter().map(|(name, value)| (OsString::from(name), OsString::from(value))).collect()
}

fn env_pairs(env: &ChildEnv) -> JValue {
    JValue::Arr(
        env.iter()
            .map(|(name, value)| JValue::Arr(vec![s(name.to_str().expect("UTF-8 이름")), s(value.to_str().expect("UTF-8 값"))]))
            .collect(),
    )
}

fn usage_pairs(fields: &[(&str, u64)]) -> JValue {
    JValue::Arr(fields.iter().map(|(name, value)| JValue::Arr(vec![s(*name), int(*value)])).collect())
}

// ── 묶음별 ──

fn split_row(row: &Row) -> JValue {
    let input = text(row, 0);
    match row.name {
        "shell_policy::split_command_argv" => match shell_policy::split_command_argv(input) {
            Ok(tokens) => strings(&tokens),
            Err(error) => raised(shell_policy::SplitError::TYPE_NAME, error),
        },
        "shell_policy::protect_windows_path_separators" => s(shell_policy::protect_windows_path_separators(input)),
        "shell_policy::restore_windows_path_separators" => s(shell_policy::restore_windows_path_separators(input)),
        other => panic!("모르는 이름: {other}"),
    }
}

fn argv_row(row: &Row) -> JValue {
    match row.name {
        "contract::build_codex_argv" => contract_result(
            contract::build_codex_argv(text(row, 0), opt_text(row, 1), text(row, 2), opt_text(row, 3), opt_text(row, 4)),
            |argv| strings(&argv),
        ),
        "contract::build_claude_argv" => {
            contract_result(contract::build_claude_argv(text(row, 0), opt_text(row, 1), text(row, 2), opt_text(row, 3)), |argv| strings(&argv))
        }
        "contract::build_opencode_argv" => {
            contract_result(contract::build_opencode_argv(text(row, 0), opt_text(row, 1), text(row, 2), text(row, 3)), |argv| strings(&argv))
        }
        "contract::perm_kind" => s(contract::perm_kind(text(row, 0))),
        "contract::claude_tools" => s(contract::claude_tools(text(row, 0))),
        "contract::read_codex_global_section" => contract_result(contract::read_codex_global_section(&texts(&row.args[0])), |(index, pairs)| {
            JValue::Arr(vec![
                int(index as i128),
                JValue::Arr(pairs.iter().map(|(option, value)| strings(&[option, value])).collect()),
            ])
        }),
        "contract::with_codex_workspace_dirs" => {
            contract_result(contract::with_codex_workspace_dirs(&texts(&row.args[0]), &texts(&row.args[1])), |argv| strings(&argv))
        }
        other => panic!("모르는 이름: {other}"),
    }
}

fn role_row(row: &Row) -> JValue {
    match row.name {
        "contract::opencode_runtime_role_config" => contract_result(contract::opencode_runtime_role_config(text(row, 0)), s),
        "contract::with_harness_runtime_role" => {
            contract_result(contract::with_harness_runtime_role(&child_env(&row.args[0]), text(row, 1), text(row, 2)), |env| env_pairs(&env))
        }
        "contract::validate_harness" => contract_result(contract::validate_harness(text(row, 0)), s),
        "contract::normalize_reasoning" => opt_s(contract::normalize_reasoning(opt_text(row, 0))),
        other => panic!("모르는 이름: {other}"),
    }
}

fn resume_row(row: &Row) -> JValue {
    match row.name {
        "contract::harness_supports_resume" => JValue::Bool(contract::harness_supports_resume(text(row, 0))),
        "contract::is_resumable_session_id" => JValue::Bool(contract::is_resumable_session_id(text(row, 0))),
        other => panic!("모르는 이름: {other}"),
    }
}

fn usage_value(usage: &Option<Usage>) -> JValue {
    match usage {
        None => JValue::Null,
        Some(Usage::Claude(fields)) => usage_pairs(&fields.fields()),
        Some(Usage::Codex(fields)) => usage_pairs(&fields.fields()),
    }
}

fn wire_row(row: &Row) -> JValue {
    match row.name {
        "contract::extract_harness_result" => contract_result(contract::extract_harness_result(text(row, 0), text(row, 1)), |observed| {
            JValue::Arr(vec![opt_s(observed.reply), opt_s(observed.session_id), usage_value(&observed.usage)])
        }),
        "contract::extract_harness_reply" => contract_result(contract::extract_harness_reply(text(row, 0), text(row, 1)), opt_s),
        "contract::parse_codex_json" => {
            let (thread_id, reply, usage) = contract::parse_codex_json(text(row, 0));
            JValue::Arr(vec![opt_s(thread_id), opt_s(reply), usage.map_or(JValue::Null, |usage| usage_pairs(&usage.fields()))])
        }
        "contract::parse_opencode_json" => {
            let (session_id, reply) = contract::parse_opencode_json(text(row, 0));
            JValue::Arr(vec![opt_s(session_id), opt_s(reply)])
        }
        "contract::parse_stream_json_events" => {
            let (session_id, result, total, usage) = contract::parse_stream_json_events(text(row, 0));
            JValue::Arr(vec![
                opt_s(session_id),
                opt_s(result),
                total.map_or(JValue::Null, |total| int(i128::try_from(total).expect("자료의 합은 i128 안"))),
                usage.map_or(JValue::Null, |usage| usage_pairs(&usage.fields())),
            ])
        }
        other => panic!("모르는 이름: {other}"),
    }
}

#[test]
fn every_bundle_has_rows() {
    let all = rows();
    for row in &all {
        assert!(BUNDLES.contains(&row.bundle), "목록 밖 묶음: {}", row.bundle);
    }
    for bundle in BUNDLES {
        assert!(all.iter().any(|row| row.bundle == bundle), "줄이 없는 묶음: {bundle}");
    }
}

#[test]
fn split() {
    check_bundle("split", split_row);
}

#[test]
fn argv() {
    check_bundle("argv", argv_row);
}

#[test]
fn role() {
    check_bundle("role", role_row);
}

#[test]
fn resume() {
    check_bundle("resume", resume_row);
}

#[test]
fn wire() {
    check_bundle("wire", wire_row);
}

#[test]
fn codex() {
    check_bundle("codex", wire_row);
}

#[test]
fn opencode() {
    check_bundle("opencode", wire_row);
}

#[test]
fn claude() {
    check_bundle("claude", wire_row);
}

// ── 시간 값·프로필·예산·부분 출력 ──

use pm_infra::env::Env;
use pm_infra::harness::watchdog::{self, CapAdvisoryText, HarnessProfile};

fn float_arg(value: &JValue) -> f64 {
    let repr = value.get("float").and_then(JValue::as_str).expect("{\"float\": repr} 인자");
    repr.parse().expect("실수 repr")
}

fn opt_float_arg(value: &JValue) -> Option<f64> {
    match value {
        JValue::Null => None,
        other => Some(float_arg(other)),
    }
}

fn opt_u64(value: Option<u64>) -> JValue {
    value.map_or(JValue::Null, int)
}

fn env_of(value: &JValue) -> Env {
    Env::from_pairs(pairs_of(value))
}

fn one_env(name: &str, raw: Option<&str>) -> Env {
    Env::from_pairs(raw.map(|raw| (name.to_string(), raw.to_string())))
}

fn timeout_row(row: &Row) -> JValue {
    match row.name {
        "watchdog::normalize_timeout_text" => opt_u64(watchdog::normalize_timeout_text(text(row, 0))),
        "watchdog::normalize_timeout_number" => opt_u64(watchdog::normalize_timeout_number(float_arg(&row.args[0]))),
        "contract::models_timeout" => {
            contract_result(contract::models_timeout(&one_env("PM_OPENCODE_MODELS_TIMEOUT", opt_text(row, 0))), int)
        }
        "watchdog::first_event_timeout_default" => contract_result(
            watchdog::first_event_timeout_default(&one_env(watchdog::FIRST_EVENT_TIMEOUT_ENV, opt_text(row, 0))),
            float,
        ),
        "watchdog::stall_retries_default" => {
            contract_result(watchdog::stall_retries_default(&one_env(watchdog::STALL_RETRIES_ENV, opt_text(row, 0))), int)
        }
        other => panic!("모르는 이름: {other}"),
    }
}

fn profile_value(profile: HarnessProfile) -> JValue {
    JValue::Arr(vec![s(profile.progress_signal), JValue::Bool(profile.startup_watchdog), float(profile.idle_timeout), float(profile.wall_timeout)])
}

fn profile_row(row: &Row) -> JValue {
    match row.name {
        "watchdog::resolve_harness_profile" => {
            let fallback = opt_text(row, 2).map(|name| match name {
                "reviewer" => watchdog::REVIEWER_FALLBACK_PROFILE,
                "unknown" => watchdog::UNKNOWN_HARNESS_PROFILE,
                other => panic!("모르는 대체 프로필: {other}"),
            });
            contract_result(
                watchdog::resolve_harness_profile(text(row, 0), &pairs_of(&row.args[1]), fallback, opt_text(row, 3), opt_text(row, 4)),
                profile_value,
            )
        }
        "watchdog::idle_timeout_for_signal" => match watchdog::idle_timeout_for_signal(text(row, 0), opt_float_arg(&row.args[1])) {
            Ok(value) => value.map_or(JValue::Null, float),
            Err(error) => raised(watchdog::TimeoutValueError::TYPE_NAME, error),
        },
        other => panic!("모르는 이름: {other}"),
    }
}

fn float_repr(value: f64) -> String {
    if value.is_nan() {
        "nan".into()
    } else if value.is_infinite() {
        (if value > 0.0 { "inf" } else { "-inf" }).into()
    } else {
        py_float_repr(value)
    }
}

fn budget_row(row: &Row) -> JValue {
    match row.name {
        "watchdog::process_cleanup_budget_per_attempt" => float(watchdog::process_cleanup_budget_per_attempt()),
        "watchdog::watchdog_execution_budget" => {
            let retries = u32::try_from(row.args[2].as_int().expect("재시도 수")).expect("u32 재시도");
            float(watchdog::watchdog_execution_budget(float_arg(&row.args[0]), opt_float_arg(&row.args[1]), retries))
        }
        "watchdog::harness_cap_required_budget" => float(watchdog::harness_cap_required_budget(float_arg(&row.args[0]))),
        "watchdog::harness_cap_advisory" => {
            let missing = |harness: &str, key: &str, required: i64| format!("M|{harness}|{key}|{required}");
            let invalid = |harness: &str, key: &str, raw: Option<&str>, required: i64| {
                format!("I|{harness}|{key}|{}|{required}", raw.map_or("None".to_string(), pm_pycompat::pyfmt::py_repr_str))
            };
            let low = |harness: &str, key: &str, cap: f64, required: i64| format!("L|{harness}|{key}|{}|{required}", float_repr(cap));
            let with_missing = matches!(row.args[2], JValue::Bool(true));
            let text = CapAdvisoryText { missing: if with_missing { Some(&missing) } else { None }, invalid: &invalid, low: &low };
            opt_s(watchdog::harness_cap_advisory(&env_of(&row.args[0]), float_arg(&row.args[1]), &text))
        }
        other => panic!("모르는 이름: {other}"),
    }
}

fn partial_row(row: &Row) -> JValue {
    match row.name {
        "watchdog::format_partial_output" => s(watchdog::format_partial_output(text(row, 0), text(row, 1), text(row, 2))),
        other => panic!("모르는 이름: {other}"),
    }
}

#[test]
fn timeout() {
    check_bundle("timeout", timeout_row);
}

#[test]
fn profile() {
    check_bundle("profile", profile_row);
}

#[test]
fn budget() {
    check_bundle("budget", budget_row);
}

#[test]
fn partial() {
    check_bundle("partial", partial_row);
}

// ── scenario: 대본 가짜 프로세스(생성기 `ScriptProc` 과 같은 규칙)와 가짜 시계 ──

use pm_infra::harness::watchdog::{run_with_first_event_watchdog, WatchdogFailure, WatchdogRun};
use pm_infra::process::{DrainError, LaunchError, Launcher, MonotonicClock, WatchedProcess};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct FakeClock(Mutex<f64>);

impl MonotonicClock for FakeClock {
    fn now(&self) -> f64 {
        *self.0.lock().unwrap()
    }
    fn sleep(&self, seconds: f64) {
        *self.0.lock().unwrap() += seconds;
    }
}

/// 도착 하나. `kind` 는 `out`(stdout 줄, 첫 이벤트), `part`(stdout 조각, 첫 이벤트 아님), `err`(stderr).
#[derive(Clone)]
struct Arrival {
    at: f64,
    kind: String,
    text: String,
}

struct ScriptProc {
    clock: Arc<FakeClock>,
    base: f64,
    arrivals: Vec<Arrival>,
    exit_at: Option<f64>,
    rc: i32,
    kill_error: Option<String>,
    state_error_at: Option<f64>,
    killed: bool,
    kills: Arc<Mutex<Vec<usize>>>,
    index: usize,
}

impl ScriptProc {
    fn elapsed(&self) -> f64 {
        self.clock.now() - self.base
    }
    fn delivered(&self) -> impl Iterator<Item = &Arrival> {
        let elapsed = self.elapsed();
        self.arrivals.iter().filter(move |arrival| arrival.at <= elapsed)
    }
    fn poll(&self) -> Result<Option<i32>, String> {
        if self.killed {
            return Ok(Some(-9));
        }
        if self.state_error_at.is_some_and(|at| self.elapsed() >= at) {
            return Err("상태 읽기 실패".into());
        }
        Ok(self.exit_at.filter(|at| self.elapsed() >= *at).map(|_| self.rc))
    }
}

impl WatchedProcess for ScriptProc {
    fn first_event_ready(&self) -> bool {
        self.delivered().any(|arrival| arrival.kind == "out")
    }
    fn last_event_at(&self) -> Option<f64> {
        self.delivered().map(|arrival| arrival.at).reduce(f64::max).map(|at| self.base + at)
    }
    fn exited(&mut self) -> Result<bool, String> {
        Ok(self.poll()?.is_some())
    }
    fn finished(&mut self) -> Result<bool, String> {
        self.exited()
    }
    fn kill_tree(&mut self) -> Result<(), String> {
        self.kills.lock().unwrap()[self.index] += 1;
        if let Some(error) = &self.kill_error {
            return Err(error.clone());
        }
        self.killed = true;
        self.state_error_at = None;
        Ok(())
    }
    fn drain(&mut self, _timeout: f64) -> Result<(String, String), DrainError> {
        Ok(self.partial_output())
    }
    fn partial_output(&self) -> (String, String) {
        let pick = |stdout: bool| self.delivered().filter(|arrival| (arrival.kind != "err") == stdout).map(|arrival| arrival.text.as_str()).collect();
        (pick(true), pick(false))
    }
    fn returncode(&self) -> Option<i32> {
        self.poll().ok().flatten()
    }
}

struct ScriptLauncher {
    clock: Arc<FakeClock>,
    attempts: Vec<JValue>,
    launches: usize,
    kills: Arc<Mutex<Vec<usize>>>,
}

impl Launcher for ScriptLauncher {
    fn launch(&mut self, argv: &[String]) -> Result<Box<dyn WatchedProcess>, LaunchError> {
        let spec = self.attempts.remove(0);
        self.launches += 1;
        if spec.get("launch_error").is_some() {
            return Err(LaunchError::NotFound { name: argv[0].clone() });
        }
        let arrivals = match spec.get("arrivals") {
            Some(JValue::Arr(items)) => items
                .iter()
                .map(|item| match item {
                    JValue::Arr(cells) => Arrival {
                        at: match &cells[0] {
                            JValue::Float(value) => *value,
                            JValue::Int(value) => *value as f64,
                            other => panic!("시각: {other:?}"),
                        },
                        kind: cells[1].as_str().expect("도착 종류").to_string(),
                        text: cells[2].as_str().expect("조각").to_string(),
                    },
                    other => panic!("도착: {other:?}"),
                })
                .collect(),
            _ => Vec::new(),
        };
        let number = |key: &str| match spec.get(key) {
            None | Some(JValue::Null) => None,
            Some(JValue::Float(value)) => Some(*value),
            Some(JValue::Int(value)) => Some(*value as f64),
            Some(other) => panic!("{key}: {other:?}"),
        };
        let index = {
            let mut kills = self.kills.lock().unwrap();
            kills.push(0);
            kills.len() - 1
        };
        Ok(Box::new(ScriptProc {
            clock: Arc::clone(&self.clock),
            base: self.clock.now(),
            arrivals,
            exit_at: number("exit_at"),
            rc: spec.get("rc").and_then(JValue::as_int).map_or(0, |rc| i32::try_from(rc).expect("rc")),
            kill_error: spec.get("kill_error").and_then(JValue::as_str).map(str::to_string),
            state_error_at: number("state_error_at"),
            killed: false,
            kills: Arc::clone(&self.kills),
            index,
        }))
    }
}

fn script_number(script: &JValue, key: &str) -> Option<f64> {
    match script.get(key) {
        None | Some(JValue::Null) => None,
        Some(JValue::Float(value)) => Some(*value),
        Some(JValue::Int(value)) => Some(*value as f64),
        Some(other) => panic!("{key}: {other:?}"),
    }
}

fn scenario_row(row: &Row) -> JValue {
    let script = &row.args[0];
    let argv = texts(script.get("argv").expect("argv"));
    let attempts = match script.get("attempts") {
        Some(JValue::Arr(items)) => items.clone(),
        other => panic!("attempts: {other:?}"),
    };
    let total = attempts.len();
    let clock = Arc::new(FakeClock::default());
    let kills = Arc::new(Mutex::new(Vec::new()));
    let mut launcher = ScriptLauncher { clock: Arc::clone(&clock), attempts, launches: 0, kills: Arc::clone(&kills) };
    let run = WatchdogRun {
        argv: &argv,
        first_event_timeout: script_number(script, "first"),
        overall_timeout: script_number(script, "overall").expect("overall"),
        retries: u32::try_from(script.get("retries").and_then(JValue::as_int).expect("retries")).expect("u32"),
        idle_timeout: script_number(script, "idle"),
        poll_interval: script_number(script, "poll").expect("poll"),
    };
    let mut logs = Vec::new();
    let mut handoffs = 0;
    let result = run_with_first_event_watchdog(&run, &mut launcher, clock.as_ref(), &mut |line| logs.push(line.to_string()), &mut || handoffs += 1, None);
    let pair = |key: &str, value: JValue| JValue::Arr(vec![s(key), value]);
    let head = match result {
        Ok(done) => pair(
            "completed",
            JValue::Arr(vec![int(done.returncode), s(done.stdout), s(done.stderr), done.silence.map_or(JValue::Null, float)]),
        ),
        Err(error) => {
            let (axis, threshold, silence) = match &error.failure {
                WatchdogFailure::Timeout { axis, threshold, silence } => (s(axis.as_str()), float(*threshold), silence.map_or(JValue::Null, float)),
                WatchdogFailure::Stall { threshold, silence, .. } => (s("first-event"), float(*threshold), silence.map_or(JValue::Null, float)),
                _ => (JValue::Null, JValue::Null, JValue::Null),
            };
            pair(
                "failed",
                JValue::Arr(vec![
                    pair("type", s(error.type_name())),
                    pair("text", s(error.to_string())),
                    pair("kind", axis),
                    pair("threshold", threshold),
                    pair("silence", silence),
                    pair("stdout", s(error.stdout.clone())),
                    pair("stderr", s(error.stderr.clone())),
                    pair("child_existed", JValue::Bool(error.child_existed)),
                    pair("cleanup", opt_s(error.cleanup.clone())),
                ]),
            )
        }
    };
    let kills = kills.lock().unwrap().iter().map(|count| int(*count as i128)).collect();
    assert!(launcher.launches <= total);
    JValue::Arr(vec![
        head,
        pair("logs", strings(&logs)),
        pair("kills", JValue::Arr(kills)),
        pair("launches", int(launcher.launches as i128)),
        pair("handoffs", int(handoffs)),
        pair("clock", float(clock.now())),
    ])
}

#[test]
fn scenario() {
    check_bundle("scenario", scenario_row);
}

// ── listing ──

use pm_infra::harness::contract::{ListingParse, ModelListing};
use pm_infra::process::Captured;

/// 생성기 `plain` 꼴 — 객체는 `[키, 값]` 쌍 목록, 실수는 `{"float": repr}`.
fn plain_json(value: &JValue) -> JValue {
    match value {
        JValue::Obj(pairs) => JValue::Arr(pairs.iter().map(|(key, item)| JValue::Arr(vec![s(key.clone()), plain_json(item)])).collect()),
        JValue::Arr(items) => JValue::Arr(items.iter().map(plain_json).collect()),
        JValue::Float(number) => float(*number),
        other => other.clone(),
    }
}

fn listing_value(listing: ModelListing) -> JValue {
    JValue::Arr(vec![
        strings(&listing.models),
        listing.variants.map_or(JValue::Null, |variants| {
            JValue::Arr(variants.into_iter().map(|(name, values)| JValue::Arr(vec![s(name), strings(&values)])).collect())
        }),
        listing.limits.map_or(JValue::Null, |limits| {
            JValue::Arr(limits.into_iter().map(|(name, limit)| JValue::Arr(vec![s(name), plain_json(&limit)])).collect())
        }),
    ])
}

fn bytes_arg(value: &JValue) -> Vec<u8> {
    let hex = value.get("bytes").and_then(JValue::as_str).expect("{\"bytes\": hex} 인자");
    (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex")).collect()
}

fn listing_row(row: &Row) -> JValue {
    match row.name {
        "contract::ListingParse::parse" => {
            let parse = match text(row, 0) {
                "json-slug" => ListingParse::JsonSlug,
                "opencode-api-model" => ListingParse::OpencodeApiModel,
                other => panic!("모르는 판독: {other}"),
            };
            assert_eq!(parse.name(), text(row, 0));
            contract_result(parse.parse(text(row, 1)), listing_value)
        }
        "contract::read_listing" => {
            let source = contract::model_source(text(row, 0)).expect("원천");
            let returncode = i32::try_from(row.args[1].as_int().expect("rc")).expect("i32");
            let captured = Captured { returncode, stdout: bytes_arg(&row.args[2]), stderr: bytes_arg(&row.args[3]) };
            contract_result(contract::read_listing(source, &captured), listing_value)
        }
        "contract::validate_reasoning" | "contract::reasoning_allowed" => {
            let mut listings = contract::ModelListings::new();
            let env = Env::from_pairs(Vec::<(String, String)>::new());
            let base = std::env::temp_dir();
            let ctx = contract::ListingCtx {
                listings: std::cell::RefCell::new(&mut listings),
                env: &env,
                base: &base,
                clock: Arc::new(pm_infra::process::SystemClock),
                interrupt: None,
            };
            let result = if row.name == "contract::validate_reasoning" {
                contract::validate_reasoning(text(row, 0), opt_text(row, 1), opt_text(row, 2), &base, &Vec::new(), &ctx).map(opt_s)
            } else {
                contract::reasoning_allowed(text(row, 0), opt_text(row, 1), &base, &Vec::new(), &ctx).map(|values| strings(&values))
            };
            match result {
                Ok(value) => value,
                Err(contract::ListingError::Contract(error)) => raised(HarnessContractError::TYPE_NAME, error),
                Err(other) => panic!("조회 없는 판정에서 엔진 오류: {other}"),
            }
        }
        other => panic!("모르는 이름: {other}"),
    }
}

#[test]
fn listing() {
    check_bundle("listing", listing_row);
}
