//! 하네스 자식 프로세스 감시와 시간 예산 (Python `infra/harness/watchdog.py` 대응).
//!
//! 첫 이벤트 stall 재시도, 무진행(idle)·벽시계(wall) 판정, 프로세스 트리 정리, 하네스별 시간 예산을 소유한다. 판정 순서·임계·
//! 기록 줄·오류 글은 Python 과 바이트까지 같다(대조 자료 `scenario` 묶음). 다른 곳은 설계 표 8-1 의 D 행뿐이다. 감시 함수는
//! 현재 폴더와 이 프로세스 환경을 읽지 않는다(실행기·시계·기록 함수는 인자로 받는다).

use crate::env::Env;
use crate::harness::contract::HarnessContractError;
use crate::process::{DrainError, InterruptGuard, INTERRUPTED_TYPE_NAME, LaunchError, Launcher, MonotonicClock, WatchedProcess, KILL_GRACE};
use pm_core::conf_schema::{PROGRESS_SIGNAL_EVENT_STREAM, PROGRESS_SIGNAL_KINDS, PROGRESS_SIGNAL_NONE};
use pm_pycompat::pyfmt::{py_float, py_int, py_repr_str, py_repr_str_list, py_rstrip, py_strip};
use pm_pycompat::pyyaml::py_float_repr;
use std::fmt;

// ── 값 ───────────────────────────────────────────────────────────────────

pub const FIRST_EVENT_TIMEOUT_ENV: &str = "PM_OC_FIRST_EVENT_TIMEOUT";
pub const STALL_RETRIES_ENV: &str = "PM_OC_STALL_RETRIES";
pub const DEFAULT_FIRST_EVENT_TIMEOUT_SEC: f64 = 90.0;
pub const DEFAULT_STALL_RETRIES: u32 = 2;
/// 감시 고리 잠자기(초).
pub const POLL_INTERVAL_SEC: f64 = 0.1;
/// 정리 한 번의 대기 단계 수(부모 대기 + 파이프 대기).
const PROCESS_CLEANUP_GRACE_PHASES: f64 = 2.0;
pub const HARNESS_CAP_MEASURED_AUX_BUDGET_SEC: u64 = 7;
/// 실측 보조 단계 합을 다음 10초 경계로 올린 값.
pub const HARNESS_CAP_MARGIN_SEC: u64 = HARNESS_CAP_MEASURED_AUX_BUDGET_SEC.div_ceil(10) * 10;
pub const CLOUD_IDLE_TIMEOUT_SEC: f64 = 900.0;
pub const CLOUD_WALL_TIMEOUT_SEC: f64 = 3600.0;
pub const LOCAL_GPU_IDLE_TIMEOUT_SEC: f64 = 5400.0;
pub const LOCAL_GPU_WALL_TIMEOUT_SEC: f64 = 14400.0;
/// 프로필 표 값 가운데 가장 관대한 쪽(시험 `defaults_are_the_most_permissive_profile` 이 표와 맞댄다).
pub const DEFAULT_IDLE_TIMEOUT_SEC: f64 = LOCAL_GPU_IDLE_TIMEOUT_SEC;
pub const DEFAULT_WALL_TIMEOUT_SEC: f64 = LOCAL_GPU_WALL_TIMEOUT_SEC;
/// 하네스 세션 표 — 세션 감지 변수(비지 않은 값이 하나라도 있으면 그 하네스 안)와 호출층 상한 변수(없으면 안내 대상이 아니다).
/// Python 은 `HARNESS_SESSION_MARKERS`·`HARNESS_CAP_ENV` 두 표라 어긋나면 상한 안내를 조용히 건너뛰었다. 한 표라 어긋날 수 없다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HarnessSession {
    pub markers: &'static [&'static str],
    pub cap_env: Option<&'static str>,
}

pub const HARNESS_SESSIONS: [(&str, HarnessSession); 4] = [
    ("codex", HarnessSession { markers: &["CODEX_THREAD_ID", "CODEX_CI"], cap_env: None }),
    ("claude", HarnessSession { markers: &["CLAUDECODE"], cap_env: Some("BASH_MAX_TIMEOUT_MS") }),
    ("opencode", HarnessSession { markers: &["OPENCODE", "OPENCODE_PID"], cap_env: None }),
    ("agy", HarnessSession { markers: &["ANTIGRAVITY_CONVERSATION_ID"], cap_env: None }),
];
/// 감시 기록 줄 머리.
const LOG_PREFIX: &str = "[pm-orch]";

/// 하네스 프로필 — 진행 신호·첫 이벤트 창·무진행 상한·벽시계(초).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HarnessProfile {
    pub progress_signal: &'static str,
    pub startup_watchdog: bool,
    pub idle_timeout: f64,
    pub wall_timeout: f64,
}

pub const HARNESS_PROFILES: [(&str, HarnessProfile); 4] = [
    ("codex", HarnessProfile { progress_signal: PROGRESS_SIGNAL_EVENT_STREAM, startup_watchdog: false, idle_timeout: CLOUD_IDLE_TIMEOUT_SEC, wall_timeout: CLOUD_WALL_TIMEOUT_SEC }),
    ("claude", HarnessProfile { progress_signal: PROGRESS_SIGNAL_EVENT_STREAM, startup_watchdog: false, idle_timeout: CLOUD_IDLE_TIMEOUT_SEC, wall_timeout: CLOUD_WALL_TIMEOUT_SEC }),
    ("opencode", HarnessProfile { progress_signal: PROGRESS_SIGNAL_EVENT_STREAM, startup_watchdog: true, idle_timeout: LOCAL_GPU_IDLE_TIMEOUT_SEC, wall_timeout: LOCAL_GPU_WALL_TIMEOUT_SEC }),
    ("agy", HarnessProfile { progress_signal: PROGRESS_SIGNAL_EVENT_STREAM, startup_watchdog: false, idle_timeout: CLOUD_IDLE_TIMEOUT_SEC, wall_timeout: CLOUD_WALL_TIMEOUT_SEC }),
];
/// 모르는 하네스 — 진행 신호를 모르므로 무진행 판정을 하지 않고 벽시계는 가장 관대한 값.
pub const UNKNOWN_HARNESS_PROFILE: HarnessProfile =
    HarnessProfile { progress_signal: PROGRESS_SIGNAL_NONE, startup_watchdog: false, idle_timeout: DEFAULT_IDLE_TIMEOUT_SEC, wall_timeout: DEFAULT_WALL_TIMEOUT_SEC };
/// 모르는 리뷰어 명령.
pub const REVIEWER_FALLBACK_PROFILE: HarnessProfile = UNKNOWN_HARNESS_PROFILE;

/// local.conf 하네스별 무진행 상한 키.
pub fn harness_idle_timeout_key(harness: &str) -> String {
    format!("harness.{harness}.idle_timeout")
}

/// local.conf 하네스별 벽시계 키.
pub fn harness_wall_timeout_key(harness: &str) -> String {
    format!("harness.{harness}.wall_timeout")
}

/// Python `repr(float)` — NaN·무한도.
fn float_repr(value: f64) -> String {
    if value.is_nan() {
        "nan".into()
    } else if value.is_infinite() {
        (if value > 0.0 { "inf" } else { "-inf" }).into()
    } else {
        py_float_repr(value)
    }
}

/// u64 로 정확히 담기는 실수의 위쪽 끝(2^64, 담기지 않음).
const U64_LIMIT: f64 = 18_446_744_073_709_551_616.0;

/// Python `normalize_timeout_seconds(수)` — 유한한 정수 초(최소 1)만. u64 를 넘으면 읽지 못한 값(D18).
pub fn normalize_timeout_number(raw: f64) -> Option<u64> {
    if !raw.is_finite() || raw.fract() != 0.0 || !(1.0..U64_LIMIT).contains(&raw) {
        return None;
    }
    Some(raw as u64)
}

/// Python `normalize_timeout_seconds(글)` — `float(글)` 뒤 같은 규칙. 수가 아니면 None(표 7-1 F5).
pub fn normalize_timeout_text(raw: &str) -> Option<u64> {
    py_float(raw).and_then(normalize_timeout_number)
}

/// 시간 값 확인 실패(Python `ValueError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeoutValueError {
    message: String,
}

impl TimeoutValueError {
    pub const TYPE_NAME: &'static str = "값 오류";

    fn idle(value: f64) -> TimeoutValueError {
        TimeoutValueError { message: format!("idle_timeout={}: 유한한 정수 초(최소 1) 필요", float_repr(value)) }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for TimeoutValueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TimeoutValueError {}

/// 환경 변수 값(앞뒤 공백 뗌). 없거나 공백만이면 None. UTF-8 이 아니면 깨진 값 글(손실 허용)로 돌려준다.
fn env_text(env: &Env, name: &str) -> Option<Result<String, String>> {
    let raw = env.get_os(name)?;
    match raw.to_str() {
        Some(text) if py_strip(text).is_empty() => None,
        Some(text) => Some(Ok(text.to_string())),
        None => Some(Err(raw.to_string_lossy().into_owned())),
    }
}

fn broken_env(name: &str, raw: &str, wanted: &str) -> HarnessContractError {
    HarnessContractError::new(format!("{name} 값 {} 이 {wanted}가 아니다 — 고치거나 지운 뒤 다시 실행한다", py_repr_str(raw)))
}

/// `PM_OC_FIRST_EVENT_TIMEOUT`(초) 또는 기본 90. 양의 유한한 수가 아니면 오류(D11, E8).
pub fn first_event_timeout_default(env: &Env) -> Result<f64, HarnessContractError> {
    let wanted = "양의 유한한 초";
    match env_text(env, FIRST_EVENT_TIMEOUT_ENV) {
        None => Ok(DEFAULT_FIRST_EVENT_TIMEOUT_SEC),
        Some(Err(raw)) => Err(broken_env(FIRST_EVENT_TIMEOUT_ENV, &raw, wanted)),
        Some(Ok(raw)) => match py_float(py_strip(&raw)) {
            Some(value) if value.is_finite() && value > 0.0 => Ok(value),
            _ => Err(broken_env(FIRST_EVENT_TIMEOUT_ENV, &raw, wanted)),
        },
    }
}

/// `PM_OC_STALL_RETRIES` 또는 기본 2. 음이 아닌 정수가 아니면 오류(D11, E8).
pub fn stall_retries_default(env: &Env) -> Result<u32, HarnessContractError> {
    let wanted = "음이 아닌 정수";
    match env_text(env, STALL_RETRIES_ENV) {
        None => Ok(DEFAULT_STALL_RETRIES),
        Some(Err(raw)) => Err(broken_env(STALL_RETRIES_ENV, &raw, wanted)),
        Some(Ok(raw)) => py_int(py_strip(&raw)).and_then(|value| u32::try_from(value).ok()).ok_or_else(|| broken_env(STALL_RETRIES_ENV, &raw, wanted)),
    }
}

/// local.conf 시간 키 하나 — 없거나 빈 값은 None, 깨진 값은 오류(D12, E9).
fn conf_seconds(conf: &[(String, String)], key: Option<&str>) -> Result<Option<f64>, HarnessContractError> {
    let Some(key) = key.filter(|key| !key.is_empty()) else { return Ok(None) };
    let Some((_, raw)) = conf.iter().rev().find(|(name, _)| name == key) else { return Ok(None) };
    let raw = py_strip(raw);
    if raw.is_empty() {
        return Ok(None);
    }
    match normalize_timeout_text(raw) {
        Some(value) => Ok(Some(value as f64)),
        None => Err(HarnessContractError::new(format!(
            "local.conf {key}={} 은 유한한 정수 초(최소 1)가 아니다 — 고치거나 지운 뒤 다시 실행한다",
            py_repr_str(raw)
        ))),
    }
}

/// 하네스 → 시간 예산을 푼 프로필. 뒤가 이긴다: 선언 → 공통 legacy 키 → 하네스별 키. 모르는 하네스는 `fallback`(없으면
/// `UNKNOWN_HARNESS_PROFILE`).
pub fn resolve_harness_profile(
    harness: &str,
    conf: &[(String, String)],
    fallback: Option<HarnessProfile>,
    legacy_idle_key: Option<&str>,
    legacy_wall_key: Option<&str>,
) -> Result<HarnessProfile, HarnessContractError> {
    let declared = HARNESS_PROFILES.iter().find(|(name, _)| *name == harness).map(|(_, profile)| *profile);
    let mut profile = declared.or(fallback).unwrap_or(UNKNOWN_HARNESS_PROFILE);
    for key in [legacy_idle_key.map(str::to_string), Some(harness_idle_timeout_key(harness))] {
        if let Some(value) = conf_seconds(conf, key.as_deref())? {
            profile.idle_timeout = value;
        }
    }
    for key in [legacy_wall_key.map(str::to_string), Some(harness_wall_timeout_key(harness))] {
        if let Some(value) = conf_seconds(conf, key.as_deref())? {
            profile.wall_timeout = value;
        }
    }
    Ok(profile)
}

/// 진행 신호 선언 → 무진행 상한. 신호 없음·모르는 선언은 None(벽시계만). `configured` 가 없으면 표 최댓값.
pub fn idle_timeout_for_signal(progress_signal: &str, configured: Option<f64>) -> Result<Option<f64>, TimeoutValueError> {
    if !PROGRESS_SIGNAL_KINDS.contains(&progress_signal) || progress_signal == PROGRESS_SIGNAL_NONE {
        return Ok(None);
    }
    let value = configured.unwrap_or(DEFAULT_IDLE_TIMEOUT_SEC);
    normalize_timeout_number(value).map(|value| Some(value as f64)).ok_or_else(|| TimeoutValueError::idle(value))
}

/// 시도 한 번의 최악 정리 예산(부모 대기 + 파이프 대기).
pub fn process_cleanup_budget_per_attempt() -> f64 {
    PROCESS_CLEANUP_GRACE_PHASES * KILL_GRACE.as_secs_f64()
}

/// 감시 한 번의 최악 실행+정리 예산. 첫 이벤트 창이 벽시계보다 먼저일 때만 재시도 예산을 더한다.
pub fn watchdog_execution_budget(overall_timeout: f64, first_event_timeout: Option<f64>, retries: u32) -> f64 {
    let retry_count = match first_event_timeout {
        Some(first) if first < overall_timeout => f64::from(retries),
        _ => 0.0,
    };
    let retry_runtime = first_event_timeout.map_or(0.0, |first| retry_count * first.min(overall_timeout));
    let cleanup = (retry_count + 1.0) * process_cleanup_budget_per_attempt();
    overall_timeout + retry_runtime + cleanup
}

/// 엔진 실행+정리 뒤 진단·기록까지 마치는 호출층 최소 상한.
pub fn harness_cap_required_budget(execution_budget: f64) -> f64 {
    execution_budget + HARNESS_CAP_MARGIN_SEC as f64
}

/// 실패 진단 뒤에 중단 시점 stdout·stderr 를 붙인다(글자 수는 코드 포인트).
pub fn format_partial_output(head: &str, stdout: &str, stderr: &str) -> String {
    let mut out = head.to_string();
    if !stdout.is_empty() {
        out.push_str(&format!("\n[중단 시점까지의 stdout — {}자 보존]\n{stdout}", stdout.chars().count()));
    }
    if !stderr.is_empty() {
        out.push_str(&format!("\n[중단 시점까지의 stderr — {}자 보존]\n{stderr}", stderr.chars().count()));
    }
    out
}

/// 호출층 상한 안내 문구(호출부가 소유한다). `invalid` 의 원래 글은 상한 변수가 없고 `missing` 이 없을 때 None 이다.
pub struct CapAdvisoryText<'a> {
    pub missing: Option<&'a dyn Fn(&str, &str, i64) -> String>,
    pub invalid: &'a dyn Fn(&str, &str, Option<&str>, i64) -> String,
    pub low: &'a dyn Fn(&str, &str, f64, i64) -> String,
}

/// 세션 표시 변수가 있는 하네스마다 호출층 상한을 보고 안내 줄을 모은다. 정수가 아닌 상한은 그 사실이 안내다(표 7-1 F4).
pub fn harness_cap_advisory(env: &Env, execution_budget: f64, text: &CapAdvisoryText) -> Option<String> {
    let required = harness_cap_required_budget(execution_budget) as i64;
    let mut warnings = Vec::new();
    for (harness, session) in HARNESS_SESSIONS {
        if !session.markers.iter().any(|marker| env.get_os(marker).is_some_and(|value| !value.is_empty())) {
            continue;
        }
        let Some(cap_key) = session.cap_env else { continue };
        let raw = env.get_os(cap_key).map(|value| value.to_string_lossy().into_owned());
        if let (None, Some(missing)) = (&raw, text.missing) {
            warnings.push(missing(harness, cap_key, required));
            continue;
        }
        let Some(milliseconds) = raw.as_deref().and_then(py_int) else {
            warnings.push((text.invalid)(harness, cap_key, raw.as_deref(), required));
            continue;
        };
        let cap_seconds = milliseconds as f64 / 1000.0;
        if !cap_seconds.is_finite() || cap_seconds < required as f64 {
            warnings.push((text.low)(harness, cap_key, cap_seconds, required));
        }
    }
    (!warnings.is_empty()).then(|| warnings.join("\n"))
}

// ── 감시 고리 ─────────────────────────────────────────────────────────────

/// 감시 실행 한 번의 값.
pub struct WatchdogRun<'a> {
    pub argv: &'a [String],
    /// 첫 이벤트 창(초). None 이면 창 없이 바로 거둔다.
    pub first_event_timeout: Option<f64>,
    /// 벽시계 백스톱(초).
    pub overall_timeout: f64,
    /// stall 재시도 횟수(시도 수 = 재시도 + 1).
    pub retries: u32,
    /// 무진행 상한(초). None 이면 무진행 판정을 하지 않는다.
    pub idle_timeout: Option<f64>,
    /// 감시 고리 잠자기(실행은 `POLL_INTERVAL_SEC`).
    pub poll_interval: f64,
}

/// 정상 끝(Python `CompletedProcess` + `silence_sec`).
#[derive(Debug, Clone, PartialEq)]
pub struct Completed {
    pub argv: Vec<String>,
    pub returncode: i32,
    pub stdout: String,
    pub stderr: String,
    /// 끝 시점의 침묵(초).
    pub silence: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeoutAxis {
    Idle,
    Wall,
    FirstEvent,
}

impl TimeoutAxis {
    pub fn as_str(self) -> &'static str {
        match self {
            TimeoutAxis::Idle => "idle",
            TimeoutAxis::Wall => "wall",
            TimeoutAxis::FirstEvent => "first-event",
        }
    }
}

#[derive(Debug)]
pub enum WatchdogFailure {
    /// 띄우기 전 시간 값 확인 실패.
    InvalidTimeout(TimeoutValueError),
    Launch(LaunchError),
    /// 무진행 또는 벽시계(Python `IdleTimeoutExpired`·`WallTimeoutExpired`).
    Timeout { axis: TimeoutAxis, threshold: f64, silence: Option<f64> },
    /// 모든 시도가 첫 이벤트 stall(Python `StallWatchdogError`).
    Stall { attempts: u64, threshold: f64, silence: Option<f64>, message: String },
    /// 프로세스 트리 정리 실패(Python `ProcessCleanupError`).
    Cleanup(String),
    /// 자식이 뜬 뒤 상태 읽기·파이프 읽기·쓰기 실패(D13).
    Io(String),
    /// Ctrl+C(PM 확인 3). 종료 코드 130 은 호출부 몫이다.
    Interrupted,
}

/// 감시 실패. 부분 출력은 중단 시점까지의 것이다.
#[derive(Debug)]
pub struct WatchdogError {
    pub failure: WatchdogFailure,
    /// 이 실행에서 자식이 한 번이라도 떴는가(Python `spawn_failed` 의 반대).
    pub child_existed: bool,
    pub stdout: String,
    pub stderr: String,
    /// 앞 실패 뒤 정리까지 실패했으면 그 글(Python `raise primary from cleanup_error`).
    pub cleanup: Option<String>,
    /// 시간 초과 표시 글의 argv.
    argv: Vec<String>,
}

impl WatchdogError {
    /// 감시 밖에서 끝을 지어낼 때(채우기 끝 가르기의 시험·비교 자료, R6-04). 자식은 한 번 떴던 것으로 본다.
    pub fn new(failure: WatchdogFailure, stdout: String, stderr: String, cleanup: Option<String>, argv: Vec<String>) -> WatchdogError {
        WatchdogError { failure, child_existed: true, stdout, stderr, cleanup, argv }
    }

    /// Python 예외 이름.
    pub fn type_name(&self) -> &'static str {
        match &self.failure {
            WatchdogFailure::InvalidTimeout(_) => TimeoutValueError::TYPE_NAME,
            WatchdogFailure::Launch(error) => error.type_name(),
            WatchdogFailure::Timeout { axis: TimeoutAxis::Idle, .. } => "IdleTimeoutExpired",
            WatchdogFailure::Timeout { .. } => "WallTimeoutExpired",
            WatchdogFailure::Stall { .. } => "StallWatchdogError",
            WatchdogFailure::Cleanup(_) => "ProcessCleanupError",
            WatchdogFailure::Io(_) => "OS 오류",
            WatchdogFailure::Interrupted => INTERRUPTED_TYPE_NAME,
        }
    }
}

impl fmt::Display for WatchdogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.failure {
            WatchdogFailure::InvalidTimeout(error) => write!(f, "{error}"),
            WatchdogFailure::Launch(error) => write!(f, "{error}"),
            WatchdogFailure::Timeout { threshold, .. } => {
                write!(f, "Command '{}' timed out after {} seconds", py_repr_str_list(&self.argv), float_repr(*threshold))
            }
            WatchdogFailure::Stall { message, .. } | WatchdogFailure::Cleanup(message) | WatchdogFailure::Io(message) => f.write_str(message),
            WatchdogFailure::Interrupted => Ok(()),
        }
    }
}

impl std::error::Error for WatchdogError {}

/// 시도 하나의 실패(부분 출력과 정리 실패 글을 싣는다).
struct Failed {
    failure: WatchdogFailure,
    stdout: String,
    stderr: String,
    cleanup: Option<String>,
}

impl Failed {
    fn bare(failure: WatchdogFailure) -> Failed {
        Failed { failure, stdout: String::new(), stderr: String::new(), cleanup: None }
    }
}

enum Attempt {
    Done(Completed),
    Stalled { stdout: String, stderr: String },
}

/// 마지막 진행(없으면 시작) 뒤 침묵. 0 아래로 내리지 않는다(읽기 스레드가 `now` 뒤 시각을 쓴 경합).
fn silence_seconds(proc: &dyn WatchedProcess, now: f64, start: f64) -> f64 {
    (now - proc.last_event_at().unwrap_or(start)).max(0.0)
}

/// 트리를 끊고 파이프 EOF 까지 거둔다. 정리 실패는 부분 출력과 함께 `Cleanup`.
fn terminate_and_drain(proc: &mut dyn WatchedProcess, argv: &[String]) -> Result<(String, String), Failed> {
    let cleanup = |proc: &dyn WatchedProcess, message: String| {
        let (stdout, stderr) = proc.partial_output();
        Failed { failure: WatchdogFailure::Cleanup(message), stdout, stderr, cleanup: None }
    };
    if let Err(message) = proc.kill_tree() {
        return Err(cleanup(proc, message));
    }
    proc.drain(KILL_GRACE.as_secs_f64()).map_err(|error| {
        let message = match error {
            DrainError::TimedOut => {
                format!("프로세스 그룹 kill 후 파이프가 {}s 안에 닫히지 않음: {}", KILL_GRACE.as_secs(), py_repr_str_list(argv))
            }
            DrainError::Status(message) => message,
        };
        cleanup(proc, message)
    })
}

/// 몸통 실패(Io·Ctrl+C) — 트리를 끊고 거둔 뒤 실패를 돌려준다. 정리도 실패하면 그 글을 `cleanup` 에 싣는다.
fn body_failure(proc: &mut dyn WatchedProcess, argv: &[String], failure: WatchdogFailure) -> Failed {
    let mut failed = Failed::bare(failure);
    if let Err(cleanup) = terminate_and_drain(proc, argv) {
        if let WatchdogFailure::Cleanup(message) = cleanup.failure {
            failed.cleanup = Some(message);
        }
    }
    failed
}

/// 잠자기 자리 — Ctrl+C 깃발이 서 있으면 잠자지 않고 알린다.
fn pause(clock: &dyn MonotonicClock, poll: f64, interrupt: Option<&InterruptGuard>) -> Result<(), WatchdogFailure> {
    if interrupt.is_some_and(InterruptGuard::interrupted) {
        return Err(WatchdogFailure::Interrupted);
    }
    clock.sleep(poll);
    Ok(())
}

/// 실행 전체의 stall 기록.
#[derive(Default)]
struct StallRecord {
    reason: String,
    threshold: f64,
    silence: Option<f64>,
    stdout: String,
    stderr: String,
}

/// 시도 하나의 몸통(Python `run_with_first_event_watchdog` 의 try 블록).
fn run_attempt(
    run: &WatchdogRun,
    idle_timeout: Option<f64>,
    proc: &mut dyn WatchedProcess,
    clock: &dyn MonotonicClock,
    log: &mut dyn FnMut(&str),
    interrupt: Option<&InterruptGuard>,
    stall: &mut StallRecord,
) -> Result<Attempt, Failed> {
    let argv = run.argv;
    let start = clock.now();
    let overall_deadline = start + run.overall_timeout;
    let fail_body = |proc: &mut dyn WatchedProcess, failure| body_failure(proc, argv, failure);
    if let Some(first_event_timeout) = run.first_event_timeout {
        let first_deadline = start + first_event_timeout;
        loop {
            if proc.first_event_ready() {
                break;
            }
            match proc.exited() {
                Ok(true) => break,
                Ok(false) => {}
                Err(message) => return Err(fail_body(proc, WatchdogFailure::Io(message))),
            }
            let now = clock.now();
            let first_expired = now >= first_deadline;
            let wall_expired = now >= overall_deadline;
            if first_expired && (!wall_expired || first_deadline < overall_deadline) {
                // 성긴 잠자기로 둘 다 지났더라도 더 이른 첫 이벤트 종류를 고른다.
                stall.threshold = first_event_timeout;
                stall.silence = Some(silence_seconds(proc, now, start));
                stall.reason = format!("첫 이벤트 임계 {first_event_timeout:.0}s 초과");
                let (stdout, stderr) = terminate_and_drain(proc, argv)?;
                return Ok(Attempt::Stalled { stdout, stderr });
            }
            if wall_expired {
                let silence = silence_seconds(proc, now, start);
                let (stdout, stderr) = terminate_and_drain(proc, argv)?;
                log(&format!(
                    "{LOG_PREFIX} overall watchdog: 벽시계 백스톱 {:.0}s 초과 — 프로세스 그룹 kill. 부분 산출물은 보존. 자동 재시도 안 함.",
                    run.overall_timeout
                ));
                let failure = WatchdogFailure::Timeout { axis: TimeoutAxis::Wall, threshold: run.overall_timeout, silence: Some(silence) };
                return Err(Failed { failure, stdout, stderr, cleanup: None });
            }
            if let Err(failure) = pause(clock, run.poll_interval, interrupt) {
                return Err(fail_body(proc, failure));
            }
        }
    }
    loop {
        match proc.finished() {
            Ok(true) => break,
            Ok(false) => {}
            Err(message) => return Err(fail_body(proc, WatchdogFailure::Io(message))),
        }
        let now = clock.now();
        let silence = silence_seconds(proc, now, start);
        if let Some(idle) = idle_timeout.filter(|idle| silence >= *idle) {
            let (stdout, stderr) = terminate_and_drain(proc, argv)?;
            log(&format!("{LOG_PREFIX} idle watchdog: {silence:.0}s 무진행(임계 {idle:.0}s) — 프로세스 그룹 kill. 부분 산출물은 보존."));
            let failure = WatchdogFailure::Timeout { axis: TimeoutAxis::Idle, threshold: idle, silence: Some(silence) };
            return Err(Failed { failure, stdout, stderr, cleanup: None });
        }
        if now >= overall_deadline {
            let (stdout, stderr) = terminate_and_drain(proc, argv)?;
            // 무진행 상한이 없으면 Python 의 단일 블로킹 거두기 갈래와 같이 기록 없이, 정리 뒤 시각의 침묵을 싣는다.
            let silence = match idle_timeout {
                Some(_) => {
                    log(&format!(
                        "{LOG_PREFIX} overall watchdog: 벽시계 백스톱 {:.0}s 초과 — 프로세스 그룹 kill. 부분 산출물은 보존.",
                        run.overall_timeout
                    ));
                    silence
                }
                None => silence_seconds(proc, clock.now(), start),
            };
            let failure = WatchdogFailure::Timeout { axis: TimeoutAxis::Wall, threshold: run.overall_timeout, silence: Some(silence) };
            return Err(Failed { failure, stdout, stderr, cleanup: None });
        }
        if let Err(failure) = pause(clock, run.poll_interval, interrupt) {
            return Err(fail_body(proc, failure));
        }
    }
    let remaining = (overall_deadline - clock.now()).max(0.0);
    let (stdout, stderr) = proc.drain(remaining).map_err(|error| {
        let message = match error {
            DrainError::TimedOut => format!("끝난 자식의 파이프를 거두지 못했다: {}", py_repr_str_list(argv)),
            DrainError::Status(message) => message,
        };
        fail_body(proc, WatchdogFailure::Io(message))
    })?;
    let Some(returncode) = proc.returncode() else {
        return Err(fail_body(proc, WatchdogFailure::Io("끝난 자식의 종료 코드가 없다".into())));
    };
    let silence = Some(silence_seconds(proc, clock.now(), start));
    Ok(Attempt::Done(Completed { argv: argv.to_vec(), returncode, stdout, stderr, silence }))
}

/// argv 를 감시하며 실행한다 — 첫 이벤트 stall(유한 재시도)과 무진행을 유한하게 닫는다(설계 4.5절).
///
/// `on_spawn_attempt` 는 첫 시도의 띄우기 바로 앞에서 한 번만 부른다. `child_existed` 는 첫 띄우기가 성공한 뒤의 모든 실패에서
/// 참이다(재시도의 기동 실패 포함). 시간 초과·stall·Ctrl+C·몸통 실패는 돌려주기 전에 트리를 끊는다. 정상 끝에서는 끊지 않는다.
pub fn run_with_first_event_watchdog(
    run: &WatchdogRun,
    launcher: &mut dyn Launcher,
    clock: &dyn MonotonicClock,
    log: &mut dyn FnMut(&str),
    on_spawn_attempt: &mut dyn FnMut(),
    interrupt: Option<&InterruptGuard>,
) -> Result<Completed, WatchdogError> {
    let error = |failed: Failed, child_existed: bool| WatchdogError {
        failure: failed.failure,
        child_existed,
        stdout: failed.stdout,
        stderr: failed.stderr,
        cleanup: failed.cleanup,
        argv: run.argv.to_vec(),
    };
    let idle_timeout = match run.idle_timeout {
        None => None,
        Some(value) => match normalize_timeout_number(value) {
            Some(normalized) => Some(normalized as f64),
            None => return Err(error(Failed::bare(WatchdogFailure::InvalidTimeout(TimeoutValueError::idle(value))), false)),
        },
    };
    let attempts = u64::from(run.retries) + 1;
    let mut child_created = false;
    let mut stall = StallRecord::default();
    for attempt in 1..=attempts {
        if attempt == 1 {
            on_spawn_attempt();
        }
        if interrupt.is_some_and(InterruptGuard::interrupted) {
            return Err(error(Failed::bare(WatchdogFailure::Interrupted), child_created));
        }
        let mut proc = match launcher.launch(run.argv) {
            Ok(proc) => proc,
            Err(launch) => return Err(error(Failed::bare(WatchdogFailure::Launch(launch)), child_created)),
        };
        child_created = true;
        match run_attempt(run, idle_timeout, proc.as_mut(), clock, log, interrupt, &mut stall) {
            Ok(Attempt::Done(completed)) => return Ok(completed),
            Ok(Attempt::Stalled { stdout, stderr }) => {
                stall.stdout.push_str(&stdout);
                stall.stderr.push_str(&stderr);
                log(&format!("{LOG_PREFIX} stall watchdog: {} kill·재시도 {attempt}/{attempts}", stall.reason));
            }
            Err(failed) => return Err(error(failed, true)),
        }
    }
    let silence_label = stall.silence.map_or(String::new(), |silence| format!(", 중단 시 침묵 {silence:.1}s"));
    let message = format!(
        "startup stall 이 {attempts}회 연속 발생(실제 작동: {}{silence_label}) — 재시도 소진.  startup network fetch stall 의심(upstream #13841). 더 기다리려면 환경 변수 {FIRST_EVENT_TIMEOUT_ENV} 에 초를 적고 다시 실행한다",
        stall.reason
    );
    let failure = WatchdogFailure::Stall { attempts, threshold: stall.threshold, silence: stall.silence, message: py_rstrip(&message).to_string() };
    Err(error(Failed { failure, stdout: stall.stdout, stderr: stall.stderr, cleanup: None }, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::{ExecSearch, RealLauncher, SpawnSpec};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    /// 가짜 단조 시계 — `sleep` 이 시계를 민다(Python `_FakeClock`).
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

    /// 대본 가짜 프로세스(Python `_ScriptedProc`) — 시작 기준 상대 초에 조각이 도착하고 `exit_at` 에 끝난다.
    struct ScriptedProc {
        clock: Arc<FakeClock>,
        start: f64,
        event_times: Vec<f64>,
        exit_at: Option<f64>,
        rc: i32,
        chunk: &'static str,
        /// 조각이 stderr 로만 온다(첫 이벤트가 아니다).
        stderr_only: bool,
        /// 이 시각부터 상태 읽기가 실패한다.
        state_error_at: Option<f64>,
        kill_error: Option<&'static str>,
        drain_error: Option<DrainError>,
        killed: bool,
        kills: Arc<AtomicUsize>,
    }

    impl ScriptedProc {
        fn new(clock: &Arc<FakeClock>, event_times: &[f64], exit_at: Option<f64>) -> ScriptedProc {
            ScriptedProc {
                clock: Arc::clone(clock),
                start: clock.now(),
                event_times: event_times.to_vec(),
                exit_at,
                rc: 0,
                chunk: "EVENT\n",
                stderr_only: false,
                state_error_at: None,
                kill_error: None,
                drain_error: None,
                killed: false,
                kills: Arc::new(AtomicUsize::new(0)),
            }
        }
        fn elapsed(&self) -> f64 {
            self.clock.now() - self.start
        }
        fn delivered(&self) -> usize {
            self.event_times.iter().filter(|t| **t <= self.elapsed()).count()
        }
        fn poll(&self) -> Option<i32> {
            if self.killed {
                return Some(-9);
            }
            self.exit_at.filter(|at| self.elapsed() >= *at).map(|_| self.rc)
        }
        fn state(&self) -> Result<(), String> {
            match self.state_error_at {
                Some(at) if self.elapsed() >= at => Err("상태 읽기 실패".into()),
                _ => Ok(()),
            }
        }
    }

    impl WatchedProcess for ScriptedProc {
        fn first_event_ready(&self) -> bool {
            (!self.stderr_only && self.delivered() > 0) || self.poll().is_some()
        }
        fn last_event_at(&self) -> Option<f64> {
            self.event_times.iter().filter(|t| **t <= self.elapsed()).next_back().map(|t| self.start + t)
        }
        fn exited(&mut self) -> Result<bool, String> {
            self.state()?;
            Ok(self.poll().is_some())
        }
        fn finished(&mut self) -> Result<bool, String> {
            self.exited()
        }
        fn kill_tree(&mut self) -> Result<(), String> {
            self.kills.fetch_add(1, Ordering::SeqCst);
            if let Some(message) = self.kill_error {
                return Err(message.into());
            }
            self.killed = true;
            self.state_error_at = None;
            Ok(())
        }
        fn drain(&mut self, _timeout: f64) -> Result<(String, String), DrainError> {
            if let Some(error) = &self.drain_error {
                return Err(error.clone());
            }
            Ok(self.partial_output())
        }
        fn partial_output(&self) -> (String, String) {
            let text = self.chunk.repeat(self.delivered());
            if self.stderr_only { (String::new(), text) } else { (text, String::new()) }
        }
        fn returncode(&self) -> Option<i32> {
            self.poll()
        }
    }

    /// 시도마다 다음 대본을 내는 실행기. 띄운 차례를 `order` 에 적는다.
    struct ScriptedLauncher {
        queue: Vec<Result<ScriptedProc, LaunchError>>,
        launches: usize,
        order: Arc<Mutex<Vec<&'static str>>>,
    }

    impl ScriptedLauncher {
        fn new(queue: Vec<Result<ScriptedProc, LaunchError>>) -> ScriptedLauncher {
            ScriptedLauncher { queue, launches: 0, order: Arc::new(Mutex::new(Vec::new())) }
        }
    }

    impl Launcher for ScriptedLauncher {
        fn launch(&mut self, _argv: &[String]) -> Result<Box<dyn WatchedProcess>, LaunchError> {
            self.launches += 1;
            self.order.lock().unwrap().push("launch");
            assert!(!self.queue.is_empty(), "대본보다 많이 띄웠다");
            let mut next = self.queue.remove(0)?;
            next.start = next.clock.now();
            Ok(Box::new(next))
        }
    }

    fn argv() -> Vec<String> {
        vec!["drv".to_string()]
    }

    struct Outcome {
        result: Result<Completed, WatchdogError>,
        logs: Vec<String>,
        spawn_calls: usize,
    }

    fn run_with(run: &WatchdogRun, launcher: &mut ScriptedLauncher, clock: &FakeClock, interrupt: Option<&InterruptGuard>) -> Outcome {
        let mut logs = Vec::new();
        let mut spawn_calls = 0;
        let order = Arc::clone(&launcher.order);
        let result = run_with_first_event_watchdog(
            run,
            launcher,
            clock,
            &mut |line| logs.push(line.to_string()),
            &mut || {
                spawn_calls += 1;
                order.lock().unwrap().push("handoff");
            },
            interrupt,
        );
        Outcome { result, logs, spawn_calls }
    }

    fn run_of(argv: &[String], first: Option<f64>, overall: f64, retries: u32, idle: Option<f64>, poll: f64) -> WatchdogRun<'_> {
        WatchdogRun { argv, first_event_timeout: first, overall_timeout: overall, retries, idle_timeout: idle, poll_interval: poll }
    }

    fn timeout_of(error: &WatchdogError) -> (TimeoutAxis, f64, Option<f64>) {
        match error.failure {
            WatchdogFailure::Timeout { axis, threshold, silence } => (axis, threshold, silence),
            ref other => panic!("시간 초과가 아니다: {other:?}"),
        }
    }

    #[test]
    fn progressing_stream_survives_far_beyond_idle_threshold() {
        let clock = Arc::new(FakeClock::default());
        let times: Vec<f64> = (0..20).map(|i| f64::from(i) * 5.0).collect();
        let proc = ScriptedProc::new(&clock, &times, Some(100.0));
        let kills = Arc::clone(&proc.kills);
        let argv = argv();
        let out = run_with(&run_of(&argv, None, 1000.0, 0, Some(10.0), 1.0), &mut ScriptedLauncher::new(vec![Ok(proc)]), &clock, None);
        assert_eq!(out.result.unwrap().returncode, 0);
        assert_eq!(kills.load(Ordering::SeqCst), 0);
        assert!(out.logs.is_empty());
    }

    #[test]
    fn idle_stream_is_killed_with_loud_and_partial_output() {
        let clock = Arc::new(FakeClock::default());
        let mut proc = ScriptedProc::new(&clock, &[0.0], None);
        proc.chunk = "PARTIAL\n";
        let kills = Arc::clone(&proc.kills);
        let argv = argv();
        let out = run_with(&run_of(&argv, None, 1000.0, 0, Some(10.0), 1.0), &mut ScriptedLauncher::new(vec![Ok(proc)]), &clock, None);
        let error = out.result.unwrap_err();
        let (axis, threshold, silence) = timeout_of(&error);
        assert_eq!((axis, threshold, error.type_name()), (TimeoutAxis::Idle, 10.0, "IdleTimeoutExpired"));
        assert!(silence.unwrap() >= 10.0);
        assert_eq!(error.stdout, "PARTIAL\n");
        assert_eq!(kills.load(Ordering::SeqCst), 1);
        assert_eq!(out.logs, ["[pm-orch] idle watchdog: 10s 무진행(임계 10s) — 프로세스 그룹 kill. 부분 산출물은 보존."]);
        assert_eq!(error.to_string(), "Command '['drv']' timed out after 10.0 seconds");
        assert!(error.child_existed);
    }

    /// 무진행 상한이 없어도 벽시계 판정은 진단(축·임계·침묵·부분 출력)을 싣고, 기록 줄은 내지 않는다(S9).
    #[test]
    fn idle_none_wall_timeout_is_wrapped_with_actual_diagnostics() {
        let clock = Arc::new(FakeClock::default());
        let mut proc = ScriptedProc::new(&clock, &[10.0], None);
        proc.chunk = "PROGRESS\n";
        let kills = Arc::clone(&proc.kills);
        let argv = argv();
        let out = run_with(&run_of(&argv, None, 50.0, 0, None, 1.0), &mut ScriptedLauncher::new(vec![Ok(proc)]), &clock, None);
        let error = out.result.unwrap_err();
        assert_eq!(timeout_of(&error), (TimeoutAxis::Wall, 50.0, Some(40.0)));
        assert_eq!(error.stdout, "PROGRESS\n");
        assert_eq!(kills.load(Ordering::SeqCst), 1);
        assert!(out.logs.is_empty());
    }

    #[test]
    fn wall_clock_backstop_closes_even_while_progressing() {
        let clock = Arc::new(FakeClock::default());
        let times: Vec<f64> = (0..1000).map(f64::from).collect();
        let proc = ScriptedProc::new(&clock, &times, None);
        let kills = Arc::clone(&proc.kills);
        let argv = argv();
        let out = run_with(&run_of(&argv, None, 50.0, 0, Some(10.0), 1.0), &mut ScriptedLauncher::new(vec![Ok(proc)]), &clock, None);
        let error = out.result.unwrap_err();
        assert_eq!(timeout_of(&error).0, TimeoutAxis::Wall);
        assert_eq!(kills.load(Ordering::SeqCst), 1);
        assert_eq!(out.logs, ["[pm-orch] overall watchdog: 벽시계 백스톱 50s 초과 — 프로세스 그룹 kill. 부분 산출물은 보존."]);
    }

    /// `now` 뒤 읽기 스레드가 더 늦은 시각을 쓴 경합은 음수가 아니라 0초다.
    #[test]
    fn silence_audit_clamps_reader_clock_race_to_zero() {
        let clock = Arc::new(FakeClock::default());
        let mut proc = ScriptedProc::new(&clock, &[10.25], None);
        *clock.0.lock().unwrap() = 11.0;
        proc.start = 0.0;
        assert_eq!(silence_seconds(&proc, 10.0, 1.0), 0.0);
    }

    #[test]
    fn first_event_stall_behaviour_unchanged_with_idle() {
        let clock = Arc::new(FakeClock::default());
        let stalled = ScriptedProc::new(&clock, &[], None);
        let ok = ScriptedProc::new(&clock, &[0.0], Some(1.0));
        let argv = argv();
        let mut launcher = ScriptedLauncher::new(vec![Ok(stalled), Ok(ok)]);
        let out = run_with(&run_of(&argv, Some(5.0), 100.0, 1, Some(50.0), 1.0), &mut launcher, &clock, None);
        assert_eq!(out.result.unwrap().returncode, 0);
        assert_eq!(launcher.launches, 2);
        assert_eq!(out.logs, ["[pm-orch] stall watchdog: 첫 이벤트 임계 5s 초과 kill·재시도 1/2"]);
    }

    #[test]
    fn first_event_stall_preserves_output_received_before_kill() {
        let clock = Arc::new(FakeClock::default());
        let mut proc = ScriptedProc::new(&clock, &[0.0], None);
        proc.stderr_only = true;
        proc.chunk = "BOOT-DIAGNOSTIC\n";
        let argv = vec!["opencode".to_string(), "run".to_string()];
        let out = run_with(&run_of(&argv, Some(2.0), 30.0, 0, Some(10.0), 1.0), &mut ScriptedLauncher::new(vec![Ok(proc)]), &clock, None);
        let error = out.result.unwrap_err();
        assert_eq!(error.type_name(), "StallWatchdogError");
        assert_eq!((error.stdout.as_str(), error.stderr.as_str()), ("", "BOOT-DIAGNOSTIC\n"));
    }

    #[test]
    fn startup_wait_wall_kind_stops_after_first_attempt() {
        let clock = Arc::new(FakeClock::default());
        let procs: Vec<ScriptedProc> = (0..3).map(|_| ScriptedProc::new(&clock, &[], None)).collect();
        let kills: Vec<Arc<AtomicUsize>> = procs.iter().map(|proc| Arc::clone(&proc.kills)).collect();
        let argv = argv();
        let mut launcher = ScriptedLauncher::new(procs.into_iter().map(Ok).collect());
        let out = run_with(&run_of(&argv, Some(90.0), 30.0, 2, Some(900.0), 1.0), &mut launcher, &clock, None);
        let error = out.result.unwrap_err();
        assert_eq!(launcher.launches, 1);
        assert_eq!(kills.iter().map(|k| k.load(Ordering::SeqCst)).collect::<Vec<_>>(), [1, 0, 0]);
        assert_eq!(timeout_of(&error).0, TimeoutAxis::Wall);
        assert_eq!(timeout_of(&error).1, 30.0);
        assert_eq!(out.logs.len(), 1);
        assert!(out.logs[0].contains("자동 재시도 안 함"));
    }

    /// 한 잠자기가 첫 이벤트 창(5초)과 벽시계(6초)를 함께 넘겨도 먼저 지난 첫 이벤트 종류를 고르고 재시도한다(S3).
    #[test]
    fn coarse_poll_uses_earlier_first_event_deadline() {
        let clock = Arc::new(FakeClock::default());
        let first = ScriptedProc::new(&clock, &[], None);
        let kills = Arc::clone(&first.kills);
        let second = ScriptedProc::new(&clock, &[0.0], Some(0.0));
        let argv = argv();
        let mut launcher = ScriptedLauncher::new(vec![Ok(first), Ok(second)]);
        let out = run_with(&run_of(&argv, Some(5.0), 6.0, 1, None, 10.0), &mut launcher, &clock, None);
        assert_eq!(out.result.unwrap().returncode, 0);
        assert_eq!(launcher.launches, 2);
        assert_eq!(kills.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn first_event_timeout_none_skips_startup_window() {
        let clock = Arc::new(FakeClock::default());
        let proc = ScriptedProc::new(&clock, &[500.0], Some(501.0));
        let argv = argv();
        let out = run_with(&run_of(&argv, None, 1000.0, 2, None, 1.0), &mut ScriptedLauncher::new(vec![Ok(proc)]), &clock, None);
        let completed = out.result.unwrap();
        assert_eq!((completed.returncode, completed.stdout.as_str()), (0, "EVENT\n"));
    }

    #[test]
    fn completed_process_carries_silence_observation() {
        let clock = Arc::new(FakeClock::default());
        let proc = ScriptedProc::new(&clock, &[0.0, 3.0], Some(7.0));
        let argv = argv();
        let out = run_with(&run_of(&argv, None, 100.0, 0, Some(50.0), 1.0), &mut ScriptedLauncher::new(vec![Ok(proc)]), &clock, None);
        assert_eq!(out.result.unwrap().silence, Some(4.0));
    }

    fn three_hour_local_gpu_run(clock: &Arc<FakeClock>) -> ScriptedProc {
        ScriptedProc::new(clock, &[0.0, 3600.0, 7200.0], Some(3.0 * 3600.0))
    }

    fn profile(name: &str) -> HarnessProfile {
        HARNESS_PROFILES.iter().find(|(harness, _)| *harness == name).unwrap().1
    }

    #[test]
    fn three_hour_local_delegation_survives_under_local_profile() {
        let clock = Arc::new(FakeClock::default());
        let proc = three_hour_local_gpu_run(&clock);
        let kills = Arc::clone(&proc.kills);
        let local = profile("opencode");
        let argv = argv();
        let run = run_of(&argv, None, local.wall_timeout, 0, Some(local.idle_timeout), 60.0);
        let out = run_with(&run, &mut ScriptedLauncher::new(vec![Ok(proc)]), &clock, None);
        assert_eq!(out.result.unwrap().returncode, 0);
        assert_eq!(kills.load(Ordering::SeqCst), 0);
        assert!(out.logs.is_empty());
    }

    #[test]
    fn three_hour_scenario_would_die_under_cloud_profile() {
        let clock = Arc::new(FakeClock::default());
        let proc = three_hour_local_gpu_run(&clock);
        let kills = Arc::clone(&proc.kills);
        let argv = argv();
        let run = run_of(&argv, None, CLOUD_WALL_TIMEOUT_SEC, 0, Some(CLOUD_IDLE_TIMEOUT_SEC), 60.0);
        let error = run_with(&run, &mut ScriptedLauncher::new(vec![Ok(proc)]), &clock, None).result.unwrap_err();
        let (axis, _, silence) = timeout_of(&error);
        assert_eq!(axis, TimeoutAxis::Idle);
        assert!(silence.unwrap() >= CLOUD_IDLE_TIMEOUT_SEC);
        assert_eq!(kills.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn local_gpu_profile_wall_backstop_still_finite() {
        let clock = Arc::new(FakeClock::default());
        let times: Vec<f64> = (0..200).map(|i| f64::from(i) * 600.0).collect();
        let proc = ScriptedProc::new(&clock, &times, None);
        let kills = Arc::clone(&proc.kills);
        let local = profile("opencode");
        let argv = argv();
        let run = run_of(&argv, None, local.wall_timeout, 0, Some(local.idle_timeout), 60.0);
        let error = run_with(&run, &mut ScriptedLauncher::new(vec![Ok(proc)]), &clock, None).result.unwrap_err();
        assert_eq!(timeout_of(&error).0, TimeoutAxis::Wall);
        assert_eq!(kills.load(Ordering::SeqCst), 1);
    }

    /// 깨진 무진행 상한은 띄우기 전 `ValueError` 이고 `on_spawn_attempt` 를 부르지 않는다(자식 없음).
    #[test]
    fn watchdog_api_rejects_invalid_idle_timeout_at_shared_boundary() {
        let argv = vec!["never-spawned".to_string()];
        for (value, text) in [(f64::NAN, "nan"), (f64::INFINITY, "inf"), (0.5, "0.5"), (1.5, "1.5"), (0.0, "0.0")] {
            let clock = Arc::new(FakeClock::default());
            let mut launcher = ScriptedLauncher::new(Vec::new());
            let out = run_with(&run_of(&argv, None, 10.0, 0, Some(value), 1.0), &mut launcher, &clock, None);
            let error = out.result.unwrap_err();
            assert_eq!(error.to_string(), format!("idle_timeout={text}: 유한한 정수 초(최소 1) 필요"));
            assert_eq!((error.type_name(), error.child_existed, launcher.launches, out.spawn_calls), ("값 오류", false, 0, 0));
        }
    }

    /// 벽시계가 첫 이벤트 창 이하면 재시도가 없으므로 예산도 한 시도만 센다(S4).
    #[test]
    fn wall_before_startup_window_has_single_attempt() {
        assert_eq!(watchdog_execution_budget(30.0, Some(90.0), 2), 40.0);
        assert_eq!(watchdog_execution_budget(30.0, Some(30.0), 2), 40.0);
        assert_eq!(watchdog_execution_budget(100.0, Some(10.0), 2), 100.0 + 20.0 + 30.0);
        let clock = Arc::new(FakeClock::default());
        let argv = argv();
        let mut launcher = ScriptedLauncher::new((0..3).map(|_| Ok(ScriptedProc::new(&clock, &[], None))).collect());
        let error = run_with(&run_of(&argv, Some(5.0), 2.0, 2, None, 1.0), &mut launcher, &clock, None).result.unwrap_err();
        assert_eq!((launcher.launches, timeout_of(&error).0), (1, TimeoutAxis::Wall));
    }

    #[test]
    fn on_spawn_attempt_fires_immediately_before_the_child() {
        let clock = Arc::new(FakeClock::default());
        let argv = argv();
        let mut launcher = ScriptedLauncher::new(vec![Ok(ScriptedProc::new(&clock, &[0.0], Some(1.0)))]);
        let out = run_with(&run_of(&argv, Some(5.0), 30.0, 0, None, 1.0), &mut launcher, &clock, None);
        assert_eq!(out.result.unwrap().returncode, 0);
        assert_eq!(*launcher.order.lock().unwrap(), ["handoff", "launch"]);
    }

    /// 재시도에서는 다시 부르지 않는다(S5).
    #[test]
    fn on_spawn_attempt_fires_once_across_stall_retries() {
        let clock = Arc::new(FakeClock::default());
        let argv = argv();
        let mut launcher = ScriptedLauncher::new((0..3).map(|_| Ok(ScriptedProc::new(&clock, &[], None))).collect());
        let out = run_with(&run_of(&argv, Some(5.0), 100.0, 2, None, 1.0), &mut launcher, &clock, None);
        assert_eq!(out.result.unwrap_err().type_name(), "StallWatchdogError");
        assert_eq!(out.spawn_calls, 1);
        assert_eq!(*launcher.order.lock().unwrap(), ["handoff", "launch", "launch", "launch"]);
    }

    #[test]
    fn preparation_failure_never_hands_off_ownership() {
        let clock = Arc::new(FakeClock::default());
        let argv = argv();
        let mut launcher = ScriptedLauncher::new(Vec::new());
        let out = run_with(&run_of(&argv, None, 30.0, 0, Some(0.5), 1.0), &mut launcher, &clock, None);
        assert!(out.result.is_err());
        assert_eq!((out.spawn_calls, launcher.launches), (0, 0));
    }

    /// 앞 시도가 자식을 띄웠으면 뒤 시도의 기동 실패도 "자식 있었음" 이다(S6).
    #[test]
    fn second_attempt_launch_failure_keeps_child_existed() {
        let clock = Arc::new(FakeClock::default());
        let argv = argv();
        let missing = LaunchError::NotFound { name: "drv".into() };
        let mut launcher = ScriptedLauncher::new(vec![Ok(ScriptedProc::new(&clock, &[], None)), Err(missing)]);
        let error = run_with(&run_of(&argv, Some(5.0), 100.0, 1, None, 1.0), &mut launcher, &clock, None).result.unwrap_err();
        assert!(matches!(error.failure, WatchdogFailure::Launch(LaunchError::NotFound { .. })));
        assert_eq!((error.type_name(), error.child_existed), ("OS 오류", true));
    }

    /// 기동 실패 넷(없음·실행 권한·폴더 아님·폴더)과 Python 표 밖 기동 실패(D10: ENOEXEC 등)는 모두 "자식 없음" 이다.
    #[test]
    fn exec_failure_from_the_launcher_is_marked_as_no_child() {
        use std::io::{Error, ErrorKind};
        let failures = vec![
            LaunchError::NotFound { name: "drv".into() },
            LaunchError::Exec { program: "/x".into(), error: Error::from(ErrorKind::PermissionDenied) },
            LaunchError::Cwd { cwd: "/x".into(), error: Error::from(ErrorKind::NotADirectory) },
            LaunchError::Exec { program: "/x".into(), error: Error::from(ErrorKind::IsADirectory) },
            LaunchError::Exec { program: "/x".into(), error: Error::other("Exec format error") },
            LaunchError::Thread(Error::other("스레드")),
        ];
        let names = ["OS 오류", "OS 오류", "OS 오류", "OS 오류", "OS 오류", "OS 오류"];
        for (failure, name) in failures.into_iter().zip(names) {
            let clock = Arc::new(FakeClock::default());
            let argv = argv();
            let mut launcher = ScriptedLauncher::new(vec![Err(failure)]);
            let out = run_with(&run_of(&argv, Some(5.0), 100.0, 2, None, 1.0), &mut launcher, &clock, None);
            let error = out.result.unwrap_err();
            assert_eq!((error.type_name(), error.child_existed, out.spawn_calls, launcher.launches), (name, false, 1, 1));
        }
    }

    /// 실제 실행기로 NUL argv 를 넘기면 띄우기 전에 거절되고 "자식 없음" 이다.
    #[test]
    fn nul_inputs_are_rejected_before_the_spawn_boundary() {
        let d = crate::tempdir::TempDir::new();
        let clock: Arc<dyn MonotonicClock> = Arc::new(crate::process::SystemClock);
        let cases: Vec<(Vec<String>, Option<std::path::PathBuf>, Vec<(std::ffi::OsString, std::ffi::OsString)>, &str)> = vec![
            (vec!["drv".into(), "a\0".into()], None, Vec::new(), "NUL 바이트가 들어 있다: argv[1]"),
            (vec!["d\0rv".into()], None, Vec::new(), "NUL 바이트가 들어 있다: argv[0]"),
            (vec!["drv".into()], Some(d.path().join("c\0")), Vec::new(), "NUL 바이트가 들어 있다: cwd"),
            (vec!["drv".into()], None, vec![("K\0".into(), "v".into())], "NUL 바이트가 들어 있다: env key 'K\\x00'"),
            (vec!["drv".into()], None, vec![("K".into(), "\0".into())], "NUL 바이트가 들어 있다: env['K']"),
        ];
        for (argv, cwd, env, want) in cases {
            let spec = SpawnSpec { argv: argv.clone(), cwd, env, stdin: None, grace: KILL_GRACE };
            let mut launcher = RealLauncher { spec, search: ExecSearch { path: None, pathext: None, base: d.path() }, clock: Arc::clone(&clock) };
            let run = run_of(&argv, None, 10.0, 0, None, 1.0);
            let error = run_with_first_event_watchdog(&run, &mut launcher, clock.as_ref(), &mut |_| {}, &mut || {}, None).unwrap_err();
            assert_eq!((error.to_string().as_str(), error.type_name(), error.child_existed), (want, "값 오류", false));
        }
    }

    #[test]
    fn watchdog_stall_exhausts_to_error() {
        let clock = Arc::new(FakeClock::default());
        let argv = argv();
        let mut launcher = ScriptedLauncher::new((0..3).map(|_| Ok(ScriptedProc::new(&clock, &[], None))).collect());
        let out = run_with(&run_of(&argv, Some(90.0), 1000.0, 2, None, 0.5), &mut launcher, &clock, None);
        let error = out.result.unwrap_err();
        assert_eq!(
            error.to_string(),
            "startup stall 이 3회 연속 발생(실제 작동: 첫 이벤트 임계 90s 초과, 중단 시 침묵 90.0s) — 재시도 소진.  startup network fetch stall 의심(upstream #13841). 더 기다리려면 환경 변수 PM_OC_FIRST_EVENT_TIMEOUT 에 초를 적고 다시 실행한다"
        );
        assert!(matches!(error.failure, WatchdogFailure::Stall { attempts: 3, threshold, silence: Some(_), .. } if threshold == 90.0));
        assert!(error.child_existed);
        assert_eq!(out.logs.len(), 3);
        assert_eq!(out.logs[2], "[pm-orch] stall watchdog: 첫 이벤트 임계 90s 초과 kill·재시도 3/3");
    }

    #[test]
    fn watchdog_retry_success_after_one_stall() {
        let clock = Arc::new(FakeClock::default());
        let argv = argv();
        let mut launcher = ScriptedLauncher::new(vec![Ok(ScriptedProc::new(&clock, &[], None)), Ok(ScriptedProc::new(&clock, &[1.0], Some(2.0)))]);
        let out = run_with(&run_of(&argv, Some(3.0), 100.0, 2, None, 1.0), &mut launcher, &clock, None);
        assert_eq!(out.result.unwrap().stdout, "EVENT\n");
        assert_eq!(launcher.launches, 2);
    }

    #[test]
    fn watchdog_first_event_within_window_returns() {
        let clock = Arc::new(FakeClock::default());
        let argv = argv();
        let mut launcher = ScriptedLauncher::new(vec![Ok(ScriptedProc::new(&clock, &[2.0], Some(4.0)))]);
        let out = run_with(&run_of(&argv, Some(3.0), 100.0, 2, None, 1.0), &mut launcher, &clock, None);
        assert_eq!(out.result.unwrap().returncode, 0);
        assert!(out.logs.is_empty());
    }

    #[test]
    fn watchdog_overall_timeout_during_drain_raises() {
        let clock = Arc::new(FakeClock::default());
        let proc = ScriptedProc::new(&clock, &[0.0], None);
        let kills = Arc::clone(&proc.kills);
        let argv = argv();
        let error = run_with(&run_of(&argv, Some(5.0), 20.0, 2, None, 1.0), &mut ScriptedLauncher::new(vec![Ok(proc)]), &clock, None)
            .result
            .unwrap_err();
        assert_eq!(timeout_of(&error).0, TimeoutAxis::Wall);
        assert_eq!(kills.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn watchdog_fast_exit_without_event_drains() {
        let clock = Arc::new(FakeClock::default());
        let mut proc = ScriptedProc::new(&clock, &[], Some(0.5));
        proc.rc = 3;
        let argv = argv();
        let out = run_with(&run_of(&argv, Some(5.0), 20.0, 2, None, 1.0), &mut ScriptedLauncher::new(vec![Ok(proc)]), &clock, None);
        assert_eq!(out.result.unwrap().returncode, 3);
        assert!(out.logs.is_empty());
    }

    /// 부모가 끝난 뒤에도 정리 실패는 조용히 넘기지 않는다(S17, Python `test_process_group_cleanup_failure_is_loud…`).
    #[test]
    fn process_group_cleanup_failure_is_loud() {
        let clock = Arc::new(FakeClock::default());
        let mut proc = ScriptedProc::new(&clock, &[0.0], None);
        proc.kill_error = Some("프로세스 그룹 kill 실패(pgid=7): Operation not permitted (os error 1)");
        let argv = argv();
        let error = run_with(&run_of(&argv, None, 100.0, 0, Some(10.0), 1.0), &mut ScriptedLauncher::new(vec![Ok(proc)]), &clock, None)
            .result
            .unwrap_err();
        assert_eq!(error.type_name(), "ProcessCleanupError");
        assert_eq!(error.to_string(), "프로세스 그룹 kill 실패(pgid=7): Operation not permitted (os error 1)");
        assert_eq!((error.stdout.as_str(), error.child_existed), ("EVENT\n", true));
        // 거두기 시간 초과도 정리 실패다(부분 출력 실음).
        let clock = Arc::new(FakeClock::default());
        let mut proc = ScriptedProc::new(&clock, &[0.0], None);
        proc.drain_error = Some(DrainError::TimedOut);
        let error = run_with(&run_of(&argv, None, 100.0, 0, Some(10.0), 1.0), &mut ScriptedLauncher::new(vec![Ok(proc)]), &clock, None)
            .result
            .unwrap_err();
        assert_eq!(error.to_string(), "프로세스 그룹 kill 후 파이프가 5s 안에 닫히지 않음: ['drv']");
        assert_eq!(error.stdout, "EVENT\n");
    }

    /// 거두기 중 상태 읽기 실패는 그 글을 그대로 싣는다(F-001): 끊은 뒤 거두기는 정리 실패, 끝난 자식 거두기는 `Io`.
    #[test]
    fn drain_status_failure_keeps_its_message() {
        const STATUS: &str = "하네스 상태 읽기 실패: No child processes (os error 10)";
        let argv = argv();
        let clock = Arc::new(FakeClock::default());
        let mut proc = ScriptedProc::new(&clock, &[0.0], None);
        proc.drain_error = Some(DrainError::Status(STATUS.into()));
        let error = run_with(&run_of(&argv, None, 100.0, 0, Some(10.0), 1.0), &mut ScriptedLauncher::new(vec![Ok(proc)]), &clock, None)
            .result
            .unwrap_err();
        assert_eq!((error.type_name(), error.to_string().as_str()), ("ProcessCleanupError", STATUS));
        let clock = Arc::new(FakeClock::default());
        let mut proc = ScriptedProc::new(&clock, &[0.0], Some(1.0));
        proc.drain_error = Some(DrainError::Status(STATUS.into()));
        let error = run_with(&run_of(&argv, None, 100.0, 0, None, 1.0), &mut ScriptedLauncher::new(vec![Ok(proc)]), &clock, None)
            .result
            .unwrap_err();
        assert_eq!((error.type_name(), error.to_string().as_str(), error.child_existed), ("OS 오류", STATUS, true));
    }

    /// 읽기·쓰기·상태 읽기 오류는 트리를 끊고 `Io`(자식 있었음)다(D13). 첫 이벤트 창·거두기 고리 어느 쪽이든 같다.
    #[test]
    fn body_failure_after_a_successful_launch_is_marked_as_spawned() {
        for (first, at) in [(Some(5.0), 0.0), (Some(5.0), 2.0), (None, 0.0), (None, 3.0)] {
            let clock = Arc::new(FakeClock::default());
            let mut proc = ScriptedProc::new(&clock, if first.is_some() { &[] } else { &[0.0] }, None);
            proc.state_error_at = Some(at);
            let kills = Arc::clone(&proc.kills);
            let argv = argv();
            let error = run_with(&run_of(&argv, first, 100.0, 1, Some(50.0), 1.0), &mut ScriptedLauncher::new(vec![Ok(proc)]), &clock, None)
                .result
                .unwrap_err();
            assert_eq!((error.type_name(), error.to_string().as_str(), error.child_existed), ("OS 오류", "상태 읽기 실패", true), "{first:?} {at}");
            assert_eq!(kills.load(Ordering::SeqCst), 1);
            assert!(error.cleanup.is_none());
        }
    }

    /// 몸통 실패 뒤 정리까지 실패하면 앞 실패를 돌려주고 정리 글을 `cleanup` 에 싣는다(Python `raise primary from cleanup_error`).
    #[test]
    fn cleanup_failure_after_a_body_failure_keeps_the_spawned_mark() {
        let clock = Arc::new(FakeClock::default());
        let mut proc = ScriptedProc::new(&clock, &[0.0], None);
        proc.state_error_at = Some(1.0);
        proc.kill_error = Some("정리 실패");
        let argv = argv();
        let error = run_with(&run_of(&argv, None, 100.0, 0, Some(50.0), 1.0), &mut ScriptedLauncher::new(vec![Ok(proc)]), &clock, None)
            .result
            .unwrap_err();
        assert_eq!((error.type_name(), error.cleanup.as_deref(), error.child_existed), ("OS 오류", Some("정리 실패"), true));
    }

    /// Ctrl+C 깃발(PM 확인 3, D9): 띄우기 전이면 띄우지 않고, 감시 중이면 트리를 끊고 `Interrupted` 다.
    #[test]
    fn interrupt_flag_kills_tree_and_returns_interrupted() {
        let flag = Arc::new(AtomicBool::new(true));
        let guard = InterruptGuard::with_flag(Arc::clone(&flag));
        let clock = Arc::new(FakeClock::default());
        let argv = argv();
        let mut launcher = ScriptedLauncher::new(vec![Ok(ScriptedProc::new(&clock, &[], None))]);
        let error = run_with(&run_of(&argv, None, 100.0, 0, Some(50.0), 1.0), &mut launcher, &clock, Some(&guard)).result.unwrap_err();
        assert_eq!((error.type_name(), error.child_existed, launcher.launches), ("중단", false, 0));
        flag.store(false, Ordering::SeqCst);
        let proc = ScriptedProc::new(&clock, &[0.0], None);
        let kills = Arc::clone(&proc.kills);
        let mut launcher = ScriptedLauncher::new(vec![Ok(proc)]);
        let raiser = Arc::clone(&flag);
        let mut logs = Vec::new();
        let ticking = TickClock { inner: Arc::clone(&clock), raise_at: 3.0, flag: raiser };
        let run = run_of(&argv, Some(10.0), 100.0, 0, Some(50.0), 1.0);
        let error = run_with_first_event_watchdog(&run, &mut launcher, &ticking, &mut |line| logs.push(line.to_string()), &mut || {}, Some(&guard))
            .unwrap_err();
        assert!(matches!(error.failure, WatchdogFailure::Interrupted));
        assert_eq!((error.child_existed, kills.load(Ordering::SeqCst)), (true, 1));
        assert!(logs.is_empty());
    }

    /// `raise_at` 에 이르면 깃발을 세우는 가짜 시계(Ctrl+C 가 감시 중에 오는 경우).
    struct TickClock {
        inner: Arc<FakeClock>,
        raise_at: f64,
        flag: Arc<AtomicBool>,
    }

    impl MonotonicClock for TickClock {
        fn now(&self) -> f64 {
            self.inner.now()
        }
        fn sleep(&self, seconds: f64) {
            self.inner.sleep(seconds);
            if self.inner.now() >= self.raise_at {
                self.flag.store(true, Ordering::SeqCst);
            }
        }
    }

    /// 표 최댓값이 기본값이다(모르는 하네스·리뷰어 기본, Python 은 표에서 파생).
    #[test]
    fn defaults_are_the_most_permissive_profile() {
        let idle = HARNESS_PROFILES.iter().map(|(_, p)| p.idle_timeout).fold(0.0, f64::max);
        let wall = HARNESS_PROFILES.iter().map(|(_, p)| p.wall_timeout).fold(0.0, f64::max);
        assert_eq!((DEFAULT_IDLE_TIMEOUT_SEC, DEFAULT_WALL_TIMEOUT_SEC), (idle, wall));
        assert_eq!(HARNESS_CAP_MARGIN_SEC, 10);
        assert_eq!(process_cleanup_budget_per_attempt(), 10.0);
    }

    /// D11·D12(PM 확인 2): 깨진 환경 변수·local.conf 시간 값은 기본값이 아니라 오류다. 공백만인 환경 변수는 없음이다.
    #[test]
    fn broken_env_and_conf_values_are_errors() {
        for raw in ["bogus", "0", "-3", "nan", "inf"] {
            let env = Env::from_pairs([(FIRST_EVENT_TIMEOUT_ENV, raw)]);
            assert_eq!(
                first_event_timeout_default(&env).unwrap_err().message(),
                format!("PM_OC_FIRST_EVENT_TIMEOUT 값 '{raw}' 이 양의 유한한 초가 아니다 — 고치거나 지운 뒤 다시 실행한다")
            );
        }
        assert_eq!(first_event_timeout_default(&Env::from_pairs([(FIRST_EVENT_TIMEOUT_ENV, "  ")])).unwrap(), 90.0);
        assert_eq!(first_event_timeout_default(&Env::from_pairs([(FIRST_EVENT_TIMEOUT_ENV, " 10.5 ")])).unwrap(), 10.5);
        for raw in ["-3", "x", "1.5", "4294967296"] {
            let env = Env::from_pairs([(STALL_RETRIES_ENV, raw)]);
            assert_eq!(
                stall_retries_default(&env).unwrap_err().message(),
                format!("PM_OC_STALL_RETRIES 값 '{raw}' 이 음이 아닌 정수가 아니다 — 고치거나 지운 뒤 다시 실행한다")
            );
        }
        assert_eq!(stall_retries_default(&Env::from_pairs([(STALL_RETRIES_ENV, "0")])).unwrap(), 0);
        for raw in ["abc", "0.5", "nan", "-5", "1e400"] {
            let conf = vec![("harness.codex.idle_timeout".to_string(), format!(" {raw} "))];
            assert_eq!(
                resolve_harness_profile("codex", &conf, None, None, None).unwrap_err().message(),
                format!("local.conf harness.codex.idle_timeout='{raw}' 은 유한한 정수 초(최소 1)가 아니다 — 고치거나 지운 뒤 다시 실행한다")
            );
        }
        let wall = vec![("delegate.timeout".to_string(), "x".to_string())];
        assert!(resolve_harness_profile("codex", &wall, None, None, Some("delegate.timeout")).is_err());
    }

    /// 세션 표가 지원 하네스를 모두 갖고 각 하네스에 감지 변수가 있다(Python `test_runtime_harness_cap_table_matches_session_markers`,
    /// 두 표가 한 표가 되어 감지 표와 상한 표의 어긋남은 꼴로 막힌다).
    #[test]
    fn session_table_covers_every_harness() {
        let mut names: Vec<&str> = HARNESS_SESSIONS.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        let mut registered = pm_core::install_rules::REGISTERED_HARNESSES;
        registered.sort_unstable();
        assert_eq!(names, registered);
        assert!(HARNESS_SESSIONS.iter().all(|(_, session)| !session.markers.is_empty()));
    }

    #[test]
    fn timeout_axis_names() {
        assert_eq!([TimeoutAxis::Idle, TimeoutAxis::Wall, TimeoutAxis::FirstEvent].map(TimeoutAxis::as_str), ["idle", "wall", "first-event"]);
    }
}
