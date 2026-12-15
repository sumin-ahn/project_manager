//! 위임 하네스 실행과 결과 수집 (Python `infra/harness/delegate_run.py` 와 `app/delegate_execute._execute_attempt`·`_delegate_task_env`).
//!
//! `run_attempt` 는 하네스 한 번을 띄우고 raw 와 기록 행을 남긴다(설계 표 5-1). raw 예약과 미마감 기록 행은 띄우기 전에 만들고,
//! 띄우기 전 거부는 rc 1 로 마감하며, 감시 중 Ctrl+C 는 정리 뒤 기록을 미마감으로 둔다. 결과 분류(대체 하네스 자격)는 엔진 표시
//! (기동·시간 초과·멈춤)와 rc ≠ 0 결과의 stderr·error 사건 진단 칸의 양성 패턴뿐이고 rc 0 은 분류하지 않는다.
//!
//! Python 판과 다르게 가는 곳: 하네스 stdout 은 `\n` 으로만 나눈다(D6), 정규식 `\s` 는 `regex` crate 규칙이다(D7), 기동 실패는 종류와
//! 상관없이 rc 127 기동 실패다(D11).

use crate::ctx::Ctx;
use crate::delegate_config::{format_meta, RawMeta};
use crate::harness::contract::{extract_harness_result, harness_supports_resume, with_harness_runtime_role, HarnessReply, Usage};
use crate::harness::delegate_env::{child_env, harness_profile};
use crate::harness::delegate_temp::{cleanup_attempt_transport, ReadRoleTemp, StepFailure, TransportPrompt};
use crate::harness::delegate_transport::{
    apply_read_tmp_env, opencode_transport_launch_target, prepare_attempt_transport, preflight_codex_read_exec_root, TransportSpec,
};
use crate::harness::watchdog::{
    first_event_timeout_default, idle_timeout_for_signal, run_with_first_event_watchdog, stall_retries_default, TimeoutAxis,
    WatchdogFailure, WatchdogRun, POLL_INTERVAL_SEC,
};
use crate::process::{ExecSearch, InterruptGuard, Launcher, MonotonicClock, RealLauncher, SpawnSpec, KILL_GRACE};
use crate::raw_output::{finish_raw_record, raw_storage, reserve_raw_output, start_raw_record, write_reserved_raw, RawFinish, RawRecordError, RawStart};
use pm_core::delegate_errors::DelegateError;
use pm_core::delegate_run_rules::{
    read_tmp_harness, DELEGATE_RAW_SURFACE, FAILURE_CLASS_AUTH, FAILURE_CLASS_LAUNCH, FAILURE_CLASS_QUOTA, FAILURE_CLASS_STALL,
    FAILURE_CLASS_TIMEOUT, FRESH_REASON_FIELD, OPENCODE_STALL_MARKER, OPENCODE_TRANSPORT_PROMPT_FIELD, READ_TMP_RESIDUE_RC,
    RESUME_FIELD_BASE_REV, RESUME_FIELD_MUST_FIX, RESUME_FIELD_REPLY_EXTRACTED, RESUME_FIELD_RESUME_FROM, RESUME_FIELD_RESUME_MATCHED,
    RESUME_FIELD_RUN_ID, RESUME_FIELD_SESSION_ID, RESUME_FIELD_TICKET, RESUME_FIELD_TICKET_COPY, RESUME_FIELD_USAGE,
};
use pm_core::exit::EngineError;
use pm_core::platform::Os;
use pm_core::reviewer_result::{extract_must_fix_items, is_none_items};
use pm_pycompat::pyfmt::{py_rstrip, py_strip};
use pm_pycompat::pyjson::{loads, py_truthy, JValue};
use regex::Regex;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

/// 엔진이 끝까지 간 기동 실패의 종료 코드(셸 관례 "명령 없음").
const LAUNCH_FAILURE_RC: i32 = 127;
/// 엔진이 만든 실패 결과의 종료 코드.
const ENGINE_FAILURE_RC: i32 = 1;
/// 띄우기 전 거부 기록 행.
const PRE_SPAWN_FINISH_NOTE: &str = "pre-spawn rejection";
const PRE_SPAWN_REJECTED_FIELD: &str = "pre_spawn_rejected";
const PRE_SPAWN_BINDING_FAIL_CLOSED: &str = "fail-closed";
/// 슬롯 주인 task 를 자식에게 알리는 환경 변수.
use crate::lease_store::SLOT_WRITE_DELEGATE_TASK_ENV;

/// 하네스 결과(Python `RunResult` 사전 — 키 상수 대신 칸).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunResult {
    pub returncode: i32,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub launch_failed: bool,
    pub stalled: bool,
    pub idle_killed: bool,
    pub cleanup_failed: bool,
    pub silence_sec: Option<f64>,
    pub timeout_axis: Option<TimeoutAxis>,
    pub timeout_threshold_sec: Option<f64>,
}

/// 대체 하네스 가능한 인프라 실패 클래스.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureClass {
    Launch,
    Timeout,
    Stall,
    Quota,
    Auth,
}

impl FailureClass {
    /// 안내·감사에 쓰는 안정 글(`FAILURE_CLASS_*`).
    pub fn text(self) -> &'static str {
        match self {
            FailureClass::Launch => FAILURE_CLASS_LAUNCH,
            FailureClass::Timeout => FAILURE_CLASS_TIMEOUT,
            FailureClass::Stall => FAILURE_CLASS_STALL,
            FailureClass::Quota => FAILURE_CLASS_QUOTA,
            FailureClass::Auth => FAILURE_CLASS_AUTH,
        }
    }
}

/// 세션 재개 실패 뒤 새로 다시 실행할 자격.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RerunReason {
    IdMismatch,
    SessionMissing,
}

impl RerunReason {
    pub fn text(self) -> &'static str {
        match self {
            RerunReason::IdMismatch => "회신 세션 id 불일치",
            RerunReason::SessionMissing => "재개 대상 세션 없음",
        }
    }
}

// ── 실패 분류 ─────────────────────────────────────────────────────────────

fn compiled(patterns: &[&str]) -> Vec<Regex> {
    patterns.iter().map(|pattern| Regex::new(pattern).expect("상수 패턴")).collect()
}

/// 한도 양성 패턴(Python `_INFRA_QUOTA_PATTERNS`). claude 내부 enum 은 단독 줄 고정, opencode 응답 본문 passthrough 는 글 안.
static QUOTA_PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    compiled(&[
        r"(?i)\brate_limit_(?:reached|exceeded)\b",
        r"(?i)\brate limit (?:has been )?(?:reached|exceeded)\b",
        r"(?i)\byou(?:'ve| have) hit your usage limit\b",
        r"(?i)\busage limit (?:has been )?reached\b",
        r"(?i)\binsufficient_quota\b",
        r"(?i)\b429\b[^\n]{0,120}\btoo many requests\b",
        r"(?i)\btoo many requests\b[^\n]{0,120}\b429\b",
        r"(?im)^\s*rate_limit\s*$",
        r"(?im)^\s*billing_error\s*$",
        r"(?i)\brate_limit_error\b",
        r"(?i)\bcredit balance (?:is )?too low\b",
    ])
});

/// 인증 양성 패턴(Python `_INFRA_AUTH_PATTERNS`).
static AUTH_PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    compiled(&[
        r"(?i)\b(?:unexpected status\s+)?401 unauthorized\b",
        r"(?i)\binvalid_api_key\b",
        r"(?i)\bnot logged in\b",
        r"(?i)\blogin required\b",
        r#"(?i)\bplease run [`'"]?codex login\b"#,
        r"(?i)(?:\bauthentication\b[^\n]{0,80}\binvalid_state\b|\binvalid_state\b[^\n]{0,80}\bauthentication\b)",
        r"(?im)^\s*authentication_failed\s*$",
        r"(?i)\bauthentication_error\b",
    ])
});

/// 재개 대상 세션 없음 양성 패턴(Python `_RESUME_SESSION_MISSING_PATTERNS`).
static SESSION_MISSING_PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    compiled(&[
        r"(?i)\bno conversation found\b",
        r"(?i)\bsession not found\b",
        r"(?i)\bconversation not found\b",
        r"(?i)\bno rollout found for thread id\b[^\r\n]*\(code\s+-32600\)",
    ])
});

/// 회신·프롬프트 본문을 실어 나르는 사건 칸 — error 사건 안이어도 스캔에서 뺀다.
const REPLY_TEXT_KEYS: [&str; 4] = ["result", "text", "content", "reply"];
const ERROR_WORD: &str = "error";

fn text_has_error(value: Option<&JValue>) -> bool {
    value.and_then(JValue::as_str).is_some_and(|text| text.to_lowercase().contains(ERROR_WORD))
}

/// `_is_error_event` — 하네스의 진단(error) 사건인가.
fn is_error_event(event: &JValue) -> bool {
    if matches!(event.get("is_error"), Some(JValue::Bool(true))) {
        return true;
    }
    if event.get("error").is_some_and(py_truthy) {
        return true;
    }
    if text_has_error(event.get("type")) || text_has_error(event.get("subtype")) {
        return true;
    }
    matches!(event.get("item"), Some(item @ JValue::Obj(_)) if text_has_error(item.get("type")))
}

/// `_diagnostic_strings` — 사건에서 진단 글만(회신 본문 칸은 버림).
fn diagnostic_strings<'a>(node: &'a JValue, key: Option<&str>, out: &mut Vec<&'a str>) {
    match node {
        JValue::Str(text) => {
            if !key.is_some_and(|key| REPLY_TEXT_KEYS.contains(&key)) {
                out.push(text);
            }
        }
        JValue::Obj(pairs) => {
            for (child_key, child) in pairs {
                diagnostic_strings(child, Some(child_key), out);
            }
        }
        JValue::Arr(items) => {
            for child in items {
                diagnostic_strings(child, key, out);
            }
        }
        _ => {}
    }
}

/// `_failure_scan_text` — stderr 전문 + stdout 의 error 사건 진단 칸만. 줄은 `\n` 으로만 나누고(D6) JSON 이 아닌 줄은 건너뛴다.
fn failure_scan_text(result: &RunResult) -> String {
    let mut parts: Vec<String> = vec![result.stderr.clone()];
    for raw in result.stdout.split('\n') {
        let line = py_strip(raw);
        if line.is_empty() {
            continue;
        }
        let Ok(event) = loads(line) else { continue };
        if matches!(event, JValue::Obj(_)) && is_error_event(&event) {
            let mut collected = Vec::new();
            diagnostic_strings(&event, None, &mut collected);
            parts.extend(collected.into_iter().map(str::to_string));
        }
    }
    parts.join("\n")
}

/// `is_resume_session_missing` — 재개 대상이 없다고 확정된 실패인가(rc 0 은 아님).
pub fn is_resume_session_missing(result: &RunResult) -> bool {
    if result.returncode == 0 {
        return false;
    }
    let text = failure_scan_text(result);
    SESSION_MISSING_PATTERNS.iter().any(|pattern| pattern.is_match(&text))
}

/// `resume_rerun_reason` — 깨끗한 완료의 명시적 세션 id 불일치, 또는 확정된 세션 없음일 때만 새로 다시 실행할 자격.
pub fn resume_rerun_reason(result: &RunResult, observed: Option<&str>, requested: &str) -> Option<RerunReason> {
    if is_resume_session_missing(result) {
        return Some(RerunReason::SessionMissing);
    }
    if result.returncode != 0 {
        return None;
    }
    match observed {
        Some(observed) if observed != requested => Some(RerunReason::IdMismatch),
        _ => None,
    }
}

/// `classify_infrastructure_failure` — rc 0 검사가 맨 앞이다. 그다음 엔진 표시(기동·시간 초과·멈춤), 그다음 양성 패턴.
pub fn classify_infrastructure_failure(result: &RunResult) -> Option<FailureClass> {
    if result.returncode == 0 {
        return None;
    }
    if result.launch_failed {
        return Some(FailureClass::Launch);
    }
    if result.timed_out {
        return Some(FailureClass::Timeout);
    }
    if result.stalled || result.stderr.contains(OPENCODE_STALL_MARKER) {
        return Some(FailureClass::Stall);
    }
    let output = failure_scan_text(result);
    if QUOTA_PATTERNS.iter().any(|pattern| pattern.is_match(&output)) {
        return Some(FailureClass::Quota);
    }
    if AUTH_PATTERNS.iter().any(|pattern| pattern.is_match(&output)) {
        return Some(FailureClass::Auth);
    }
    None
}

// ── 결과 글 ───────────────────────────────────────────────────────────────

/// Python `format(value, "g")` — 유효 숫자 6자리, 지수가 -4 미만이거나 6 이상이면 지수 꼴, 끝 0 과 소수점은 뗀다.
pub(crate) fn py_format_g(value: f64) -> String {
    const PRECISION: i32 = 6;
    if value.is_nan() {
        return "nan".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "inf" } else { "-inf" }.to_string();
    }
    if value == 0.0 {
        return if value.is_sign_negative() { "-0" } else { "0" }.to_string();
    }
    let scientific = format!("{:.*e}", (PRECISION - 1) as usize, value);
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let strip = |text: &str| -> String {
        if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_string() } else { text.to_string() }
    };
    if (-4..PRECISION).contains(&exponent) {
        let decimals = (PRECISION - 1 - exponent).max(0) as usize;
        strip(&format!("{value:.decimals$}"))
    } else {
        let sign = if exponent < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", strip(mantissa), exponent.abs())
    }
}

/// `_timeout_result_summary` — 시간 초과 결과의 종류·임계(·실측 침묵) 한 줄. 시간 초과 결과가 아니면(종류·임계 없음) None.
pub fn timeout_result_summary(result: &RunResult) -> Option<String> {
    let (axis, threshold) = (result.timeout_axis?, result.timeout_threshold_sec?);
    let mut text = match axis {
        TimeoutAxis::Idle => format!("무진행 임계 {}s", py_format_g(threshold)),
        _ => format!("벽시계 백스톱 {}s", py_format_g(threshold)),
    };
    if let Some(silence) = result.silence_sec {
        text.push_str(&format!(" · 실측 침묵 {}s", py_format_g(silence)));
    }
    Some(text)
}

/// `_timeout_failure_result` — 무진행·벽시계 중단. 끊을 때까지 받은 출력을 보존한다.
fn timeout_failure_result(harness: &str, axis: TimeoutAxis, threshold: f64, silence: Option<f64>, stdout: String, stderr: &str) -> RunResult {
    let reason = if axis == TimeoutAxis::Idle {
        let measured = silence.map_or_else(|| "관측 불가".to_string(), |value| format!("{value:.0}s"));
        format!(
            "[{harness} 무진행 임계 {threshold:.0}s 넘음 · 실측 침묵 {measured} — 정상 작업이었다면 local.conf harness.{harness}.idle_timeout=<초> 로 상향]"
        )
    } else {
        let silence_label = silence.map_or_else(|| " · 중단 시 침묵 관측 불가".to_string(), |value| format!(" · 중단 시 실측 침묵 {value:.0}s"));
        format!("[{harness} 벽시계 백스톱 {threshold:.0}s 초과{silence_label} — 늘리려면 local.conf harness.{harness}.wall_timeout=<초>]")
    };
    RunResult {
        returncode: ENGINE_FAILURE_RC,
        stdout,
        stderr: py_rstrip(&format!("{reason} {stderr}")).to_string(),
        timed_out: true,
        idle_killed: axis == TimeoutAxis::Idle,
        silence_sec: silence,
        timeout_axis: Some(axis),
        timeout_threshold_sec: Some(threshold),
        ..RunResult::default()
    }
}

/// `_launch_failure_result` — 기동 실패(엔진 표시, rc 127).
fn launch_failure_result(harness: &str, cause: &str) -> RunResult {
    RunResult {
        returncode: LAUNCH_FAILURE_RC,
        stderr: format!("하네스 {harness} 실행 불가: {cause} — 설치/PATH 확인"),
        launch_failed: true,
        ..RunResult::default()
    }
}

/// `_midrun_failure_result` — 띄운 뒤 실행 중 I/O 실패. 분류 표시가 없다(대체 하네스로 같은 프롬프트를 두 번 보내지 않는다).
fn midrun_failure_result(harness: &str, cause: &str) -> RunResult {
    RunResult {
        returncode: ENGINE_FAILURE_RC,
        stderr: format!(
            "하네스 {harness} 실행 중 I/O 오류: {cause} — 프롬프트가 이미 넘어갔을 수 있어 자동 대체 동작을 하지 않습니다(중복 호출 차단). 결과를 \
             확인하고 수동 재시도하세요."
        ),
        ..RunResult::default()
    }
}

/// `_cleanup_failure_result` — 끊기·거두기 실패. 부분 출력과 대체 하네스 비대상 표시.
fn cleanup_failure_result(harness: &str, cause: &str, stdout: String, stderr: &str) -> RunResult {
    RunResult {
        returncode: ENGINE_FAILURE_RC,
        stdout,
        stderr: py_rstrip(&format!(
            "[{harness} 프로세스 정리 실패: {cause} — 잔존 프로세스 가능성 때문에 자동 대체 동작 금지, 사람 확인 필요] {stderr}"
        ))
        .to_string(),
        cleanup_failed: true,
        ..RunResult::default()
    }
}

/// 첫 이벤트 멈춤이 재시도를 다 쓴 결과.
fn stall_failure_result(message: &str, threshold: f64, silence: Option<f64>, stdout: String, stderr: &str) -> RunResult {
    RunResult {
        returncode: ENGINE_FAILURE_RC,
        stdout,
        stderr: py_rstrip(&format!("{OPENCODE_STALL_MARKER} {message}] {stderr}")).to_string(),
        stalled: true,
        silence_sec: silence,
        timeout_axis: Some(TimeoutAxis::FirstEvent),
        timeout_threshold_sec: Some(threshold),
        ..RunResult::default()
    }
}

// ── 회신 ─────────────────────────────────────────────────────────────────

/// `extract_reply(harness, stdout)` — 공용 추출기. 회신이 없으면 None, 모르는 하네스는 `DelegateError`.
pub fn extract_reply(harness: &str, stdout: &str) -> Result<Option<String>, DelegateError> {
    crate::harness::contract::extract_harness_reply(harness, stdout).map_err(|error| DelegateError::new(error.to_string()))
}

/// `_observe_harness_result` — 빈 stdout 은 관측 없음.
fn observe_harness_result(harness: &str, stdout: &str) -> Result<HarnessReply, EngineError> {
    if stdout.is_empty() {
        return Ok(HarnessReply { reply: None, session_id: None, usage: None });
    }
    Ok(extract_harness_result(harness, stdout)?)
}

/// `_observed_must_fix_items` — 생산 시점에 뽑은 must-fix 항목. 통과 응답의 `- 없음` 은 항목이 아니다.
fn observed_must_fix_items(reply: Option<&str>) -> Vec<String> {
    let Some(reply) = reply.filter(|text| !py_strip(text).is_empty()) else { return Vec::new() };
    let items: Vec<String> = extract_must_fix_items(reply).into_iter().filter(|item| !py_strip(item).is_empty()).collect();
    if is_none_items(&items) { Vec::new() } else { items }
}

pub(crate) fn usage_value(usage: &Usage) -> JValue {
    let pairs: Vec<(&str, u64)> = match usage {
        Usage::Claude(claude) => claude.fields(),
        Usage::Codex(codex) => codex.fields().to_vec(),
    };
    JValue::Obj(pairs.into_iter().map(|(name, value)| (name.to_string(), JValue::Int(i128::from(value)))).collect())
}

/// `_finished_record_fields` — 실행 뒤에만 아는 칸. `reply_extracted` 는 언제나 싣는다.
fn finished_record_fields(observed: &HarnessReply, resume_session_id: Option<&str>) -> Vec<(String, JValue)> {
    let mut fields = vec![(RESUME_FIELD_REPLY_EXTRACTED.to_string(), JValue::Bool(observed.reply.is_some()))];
    if let Some(session_id) = &observed.session_id {
        fields.push((RESUME_FIELD_SESSION_ID.to_string(), JValue::Str(session_id.clone())));
    }
    if let Some(usage) = &observed.usage {
        let value = usage_value(usage);
        if !matches!(&value, JValue::Obj(pairs) if pairs.is_empty()) {
            fields.push((RESUME_FIELD_USAGE.to_string(), value));
        }
    }
    let items = observed_must_fix_items(observed.reply.as_deref());
    if !items.is_empty() {
        fields.push((RESUME_FIELD_MUST_FIX.to_string(), JValue::Arr(items.into_iter().map(JValue::Str).collect())));
    }
    if let Some(requested) = resume_session_id {
        fields.push((RESUME_FIELD_RESUME_MATCHED.to_string(), JValue::Bool(observed.session_id.as_deref() == Some(requested))));
    }
    fields
}

// ── 시도 한 번 ───────────────────────────────────────────────────────────

/// 하네스 한 번의 결과와 감사 raw.
#[derive(Clone, Debug)]
pub struct DelegateAttempt {
    pub harness: String,
    pub model: String,
    pub argv: Vec<String>,
    pub result: RunResult,
    pub raw_path: PathBuf,
    /// 회신이 말한 세션 id(관측 실패는 None).
    pub session_id: Option<String>,
}

/// `_execute_attempt` 의 인자.
pub struct AttemptSpec<'a> {
    pub harness: &'a str,
    pub model: &'a str,
    pub reasoning: Option<&'a str>,
    pub role: &'a str,
    pub cwd: &'a Path,
    pub prompt: &'a str,
    pub timeout: u64,
    pub output_dir: Option<&'a Path>,
    pub attempt: &'a str,
    pub primary_raw: Option<&'a Path>,
    pub local_conf_path: Option<&'a Path>,
    pub profile_source: &'a str,
    pub resume_session_id: Option<&'a str>,
    pub ticket: Option<&'a str>,
    pub fresh_reason: Option<&'a str>,
    pub base_rev: Option<&'a str>,
    pub cluster_run_dir: Option<&'a Path>,
    pub run_id: Option<&'a str>,
    pub round_copy_path: Option<&'a str>,
}

/// 띄우기 값을 받아 그 시도의 실행기를 만든다(시험은 대본 실행기를 돌려준다).
pub trait LauncherFactory {
    fn launcher(&self, spec: SpawnSpec) -> Box<dyn Launcher + '_>;
}

/// 제품 실행기 공장 — 실행 파일 찾기는 자식 환경의 PATH 로 한다.
pub struct RealLaunchers<'a> {
    /// 이 프로세스의 PATHEXT(Windows).
    pub pathext: Option<&'a str>,
    /// 상대 경로를 붙일 폴더.
    pub base: &'a Path,
    pub clock: Arc<dyn MonotonicClock>,
}

/// 띄우기 값과 실행 파일 찾기를 함께 쥔 실제 실행기.
struct OwnedRealLauncher<'a> {
    spec: SpawnSpec,
    path: Option<OsString>,
    pathext: Option<&'a str>,
    base: &'a Path,
    clock: Arc<dyn MonotonicClock>,
}

impl Launcher for OwnedRealLauncher<'_> {
    fn launch(&mut self, argv: &[String]) -> Result<Box<dyn crate::process::WatchedProcess>, crate::process::LaunchError> {
        let search = ExecSearch { path: self.path.as_deref(), pathext: self.pathext, base: self.base };
        RealLauncher { spec: self.spec.clone(), search, clock: Arc::clone(&self.clock) }.launch(argv)
    }
}

impl LauncherFactory for RealLaunchers<'_> {
    fn launcher(&self, spec: SpawnSpec) -> Box<dyn Launcher + '_> {
        let path = crate::process::child_path(&spec.env).map(|value| value.to_os_string());
        Box::new(OwnedRealLauncher { spec, path, pathext: self.pathext, base: self.base, clock: Arc::clone(&self.clock) })
    }
}

/// 실행 쪽 바깥 자원.
pub struct Runtime<'a> {
    pub launchers: &'a dyn LauncherFactory,
    pub clock: &'a dyn MonotonicClock,
    pub interrupt: Option<&'a InterruptGuard>,
    /// 감시 기록 줄(stderr).
    pub log: &'a mut dyn FnMut(&str),
}

/// 시도 실패.
#[derive(Debug)]
pub enum AttemptError {
    /// 준비 실패와 띄우기 전 거부(거부면 기록은 이미 마감).
    Delegate(DelegateError),
    /// raw·기록 파일 실패, 설정·시간 값 오류.
    Engine(EngineError),
    /// 감시 중 Ctrl+C. 정리 뒤이고 기록은 미마감이다.
    Interrupted { raw_path: PathBuf },
}

impl From<StepFailure> for AttemptError {
    fn from(failure: StepFailure) -> Self {
        match failure {
            StepFailure::Delegate(error) => AttemptError::Delegate(error),
            StepFailure::Engine(error) => AttemptError::Engine(error),
        }
    }
}

impl From<EngineError> for AttemptError {
    fn from(error: EngineError) -> Self {
        AttemptError::Engine(error)
    }
}

impl From<DelegateError> for AttemptError {
    fn from(error: DelegateError) -> Self {
        AttemptError::Delegate(error)
    }
}

impl From<AttemptError> for EngineError {
    fn from(error: AttemptError) -> Self {
        match error {
            AttemptError::Delegate(error) => error.into(),
            AttemptError::Engine(error) => error,
            AttemptError::Interrupted { .. } => EngineError::new(crate::process::INTERRUPTED_TYPE_NAME, String::new()),
        }
    }
}

/// 하네스 실행의 결과 밖 실패.
enum RunFailure {
    Engine(EngineError),
    Interrupted,
}

impl From<EngineError> for RunFailure {
    fn from(error: EngineError) -> Self {
        RunFailure::Engine(error)
    }
}

/// 띄울 값.
struct Launch<'a> {
    argv: &'a [String],
    stdin: Option<String>,
    cwd: PathBuf,
    env: crate::process::ChildEnv,
}

/// `_default_run_fn` — 프로필을 풀고 감시 함수로 한 번 띄워 결과로 바꾼다. 기동 실패·시간 초과·멈춤·정리 실패·실행 중 실패는 결과
/// 값이고, 설정·시간 값 오류와 Ctrl+C 만 결과 밖이다.
/// 하네스 프로필에서 푼 감시 시간 값(첫 이벤트 창, stall 재시도, 무진행 상한).
struct WatchTimes {
    first_event_timeout: Option<f64>,
    retries: u32,
    idle_timeout: Option<f64>,
}

/// 감시 시간 값을 푼다. 띄우기 전에 아는 설정 오류(local.conf 읽기 실패 D3, 깨진 시간 값, 깨진 `PM_OC_*` 값)는 raw 예약 앞에서
/// 엔진 오류로 끝난다(설계 9.2절 "시도 전 오류").
fn watch_times(ctx: &Ctx, harness: &str) -> Result<WatchTimes, EngineError> {
    let profile = harness_profile(&ctx.home, harness, None)?;
    let (first_event_timeout, retries) = if profile.startup_watchdog {
        (Some(first_event_timeout_default(ctx.env).map_err(EngineError::from)?), stall_retries_default(ctx.env).map_err(EngineError::from)?)
    } else {
        (None, 0)
    };
    let idle_timeout = idle_timeout_for_signal(profile.progress_signal, Some(profile.idle_timeout))
        .map_err(|error| EngineError::new(crate::harness::watchdog::TimeoutValueError::TYPE_NAME, error.to_string()))?;
    Ok(WatchTimes { first_event_timeout, retries, idle_timeout })
}

fn run_harness(harness: &str, timeout: u64, times: &WatchTimes, launch: Launch, rt: &mut Runtime) -> Result<RunResult, RunFailure> {
    let run = WatchdogRun {
        argv: launch.argv,
        first_event_timeout: times.first_event_timeout,
        overall_timeout: timeout as f64,
        retries: times.retries,
        idle_timeout: times.idle_timeout,
        poll_interval: POLL_INTERVAL_SEC,
    };
    let spec = SpawnSpec { argv: launch.argv.to_vec(), cwd: Some(launch.cwd), env: launch.env, stdin: launch.stdin, grace: KILL_GRACE };
    let mut launcher = rt.launchers.launcher(spec);
    let outcome = run_with_first_event_watchdog(&run, launcher.as_mut(), rt.clock, rt.log, &mut || {}, rt.interrupt);
    let error = match outcome {
        Ok(completed) => {
            return Ok(RunResult {
                returncode: completed.returncode,
                stdout: completed.stdout,
                stderr: completed.stderr,
                silence_sec: completed.silence,
                ..RunResult::default()
            });
        }
        Err(error) => error,
    };
    let shown = error.to_string();
    Ok(match error.failure {
        WatchdogFailure::Timeout { axis, threshold, silence } => {
            timeout_failure_result(harness, axis, threshold, silence, error.stdout, &error.stderr)
        }
        WatchdogFailure::Stall { threshold, silence, .. } => stall_failure_result(&shown, threshold, silence, error.stdout, &error.stderr),
        WatchdogFailure::Launch(_) => launch_failure_result(harness, &shown),
        WatchdogFailure::Io(_) => midrun_failure_result(harness, &shown),
        WatchdogFailure::Cleanup(_) => cleanup_failure_result(harness, &shown, error.stdout, &error.stderr),
        WatchdogFailure::InvalidTimeout(timeout_error) => {
            return Err(RunFailure::Engine(EngineError::new(crate::harness::watchdog::TimeoutValueError::TYPE_NAME, timeout_error.to_string())));
        }
        WatchdogFailure::Interrupted => return Err(RunFailure::Interrupted),
    })
}

/// 띄우기 전 결정한 실행 좌표(읽기 역할 codex 는 격리 폴더).
fn retargets(harness: &str, read_tmp: Option<&ReadRoleTemp>) -> bool {
    read_tmp.is_some() && read_tmp_harness(harness).is_some_and(|row| row.retarget_exec_root)
}

fn opt_text(path: Option<&Path>) -> Option<String> {
    path.map(crate::paths::display)
}

/// 기록 시작 칸(값 있는 것만, Python 순서).
fn start_extra(spec: &AttemptSpec, prompt: Option<&TransportPrompt>) -> Vec<(String, JValue)> {
    let prompt_path = prompt.map(|prompt| crate::paths::display(&prompt.path));
    [
        (RESUME_FIELD_TICKET, spec.ticket.map(str::to_string)),
        (RESUME_FIELD_BASE_REV, spec.base_rev.map(str::to_string)),
        (RESUME_FIELD_RESUME_FROM, spec.resume_session_id.map(str::to_string)),
        (FRESH_REASON_FIELD, spec.fresh_reason.map(str::to_string)),
        (RESUME_FIELD_RUN_ID, spec.run_id.map(str::to_string)),
        (RESUME_FIELD_TICKET_COPY, spec.round_copy_path.map(str::to_string)),
        (OPENCODE_TRANSPORT_PROMPT_FIELD, prompt_path),
    ]
    .into_iter()
    .filter_map(|(key, value)| value.map(|value| (key.to_string(), JValue::Str(value))))
    .collect()
}

/// raw 머리 인자.
fn raw_meta<'a>(
    spec: &'a AttemptSpec,
    argv: &'a [String],
    rc: i32,
    elapsed: f64,
    io: (&'a str, &'a str),
    silence: (Option<f64>, bool),
    transport: (Option<&'a str>, Option<&'a str>, Option<&'a str>),
    primary_raw: Option<&'a str>,
) -> RawMeta<'a> {
    RawMeta {
        argv,
        rc,
        harness: spec.harness,
        model: spec.model,
        elapsed,
        stdout: io.0,
        stderr: io.1,
        attempt: spec.attempt,
        primary_raw,
        reasoning: spec.reasoning,
        local_conf_path: spec.local_conf_path,
        profile_source: spec.profile_source,
        silence_sec: silence.0,
        idle_killed: silence.1,
        transport_sandbox_path: transport.0,
        transport_prompt_path: transport.1,
        transport_binding_mode: transport.2,
    }
}

/// 기록 마감 충돌 경고(수동 마감 보존). 그 밖의 기록 실패는 엔진 오류다.
fn finish_or_warn(ctx: &Ctx, record_path: &Path, record_id: &str, finish: &RawFinish, tail: &str) -> Result<(), EngineError> {
    match finish_raw_record(record_path, record_id, finish, ctx.clock) {
        Ok(()) => Ok(()),
        Err(RawRecordError::AlreadyFinished(text)) => {
            ctx.out.err_line(&format!("경고: 기록 마감 충돌 — {text} ({tail})"));
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

/// `_execute_attempt` — 하네스 한 번을 실행하고 raw 와 기록 행을 남긴다. 단계와 실패 처리는 설계 표 5-1.
pub fn run_attempt(ctx: &Ctx, spec: &AttemptSpec, rt: &mut Runtime) -> Result<DelegateAttempt, AttemptError> {
    if spec.resume_session_id.is_some() && !harness_supports_resume(spec.harness) {
        return Err(DelegateError::new(format!(
            "{} 하네스는 세션 재사용 미지원인데 재개 id 가 전달됐다 — 미검증 argv 를 만들지 않는다.",
            spec.harness
        ))
        .into());
    }
    // 슬롯 주인 task 는 준비 산출물을 만들기 전에 푼다 — 기록 판독 실패가 되감을 것을 남기지 않는다.
    let owner = crate::lease_store::slot_owner_task(&ctx.home.root, spec.cwd).map_err(EngineError::from)?;
    let transport_spec = TransportSpec {
        harness: spec.harness,
        model: spec.model,
        reasoning: spec.reasoning,
        role: spec.role,
        cwd: spec.cwd,
        prompt: spec.prompt,
        resume: spec.resume_session_id,
        cluster_run_dir: spec.cluster_run_dir,
    };
    let prepared = prepare_attempt_transport(ctx, &transport_spec)?;
    let (mut argv, stdin, mut prompt, read_tmp) = (prepared.argv, prepared.stdin, prepared.prompt, prepared.read_tmp);
    let env_and_raw = (|| -> Result<_, AttemptError> {
        let env = match child_env(Os::CURRENT, spec.harness, ctx.env, ctx.cwd)? {
            Ok(env) => env,
            Err(error) => return Err(error.into()),
        };
        let env = apply_read_tmp_env(env, spec.harness, read_tmp.as_ref());
        let mut env = with_harness_runtime_role(&env, spec.harness, spec.role).map_err(EngineError::from)?;
        if let Some(task) = &owner {
            env.retain(|(name, _)| name != SLOT_WRITE_DELEGATE_TASK_ENV);
            env.push((OsString::from(SLOT_WRITE_DELEGATE_TASK_ENV), OsString::from(task)));
        }
        // 띄우기 전에 아는 오류(감시 시간 설정, codex 읽기 역할 사전 확인의 git 기동 실패 D13)는 raw 예약 앞에서 끝낸다.
        // 사전 확인의 위임 거부는 값으로 받아 두었다가 기록을 rc 1 로 마감한다(표 5-1).
        let times = watch_times(ctx, spec.harness)?;
        let preflight = if retargets(spec.harness, read_tmp.as_ref()) { preflight_codex_read_exec_root(ctx, spec.cwd)?.err() } else { None };
        let raw_path = reserve_raw_output(&ctx.home, spec.harness, spec.output_dir)?;
        let (_raw_dir, record_path) = raw_storage(&ctx.home, spec.output_dir)?;
        let extra = start_extra(spec, prompt.as_ref());
        let start = RawStart {
            surface: DELEGATE_RAW_SURFACE,
            harness: spec.harness,
            model: spec.model,
            role: spec.role,
            raw_path: &raw_path,
            attempt: spec.attempt,
            extra: &extra,
        };
        let record_id = start_raw_record(&record_path, &start, ctx.clock).map_err(EngineError::from)?;
        Ok((env, times, preflight, raw_path, record_path, record_id))
    })();
    let (env, times, preflight, raw_path, record_path, record_id) = match env_and_raw {
        Ok(values) => values,
        Err(error) => {
            cleanup_attempt_transport(prompt, read_tmp, ctx.out);
            return Err(error);
        }
    };
    let primary_raw = opt_text(spec.primary_raw);
    let started = rt.clock.now();

    // 띄우기 전 확인 — codex 읽기 역할의 저장소 최상위, opencode 전달 경로 재확인. 거부는 rc 1 로 마감한 뒤 정리한다.
    let launch_cwd = match &read_tmp {
        Some(temp) if retargets(spec.harness, read_tmp.as_ref()) => temp.path.clone(),
        _ => spec.cwd.to_path_buf(),
    };
    let mut launch_cwd = launch_cwd;
    let rejection = match preflight {
        None => match prompt.as_mut() {
            Some(transport) => match opencode_transport_launch_target(transport, &argv) {
                Ok((launch_argv, sandbox)) => {
                    argv = launch_argv;
                    launch_cwd = sandbox;
                    None
                }
                Err(error) => Some(error),
            },
            None => None,
        },
        Some(error) => Some(error),
    };
    if let Some(error) = rejection {
        if let Some(transport) = prompt.as_mut() {
            transport.launch_binding_mode.get_or_insert(PRE_SPAWN_BINDING_FAIL_CLOSED);
        }
        let elapsed = rt.clock.now() - started;
        let stderr = format!("pm_delegate pre-spawn rejection: {}: {}", DelegateError::TYPE_NAME, error.message());
        let transport = transport_texts(prompt.as_ref());
        let meta = raw_meta(
            spec,
            &argv,
            ENGINE_FAILURE_RC,
            elapsed,
            ("", &stderr),
            (None, false),
            (transport.0.as_deref(), transport.1.as_deref(), transport.2),
            primary_raw.as_deref(),
        );
        let written = format_meta(&meta, ctx.clock).and_then(|content| write_reserved_raw(&raw_path, &content).map_err(EngineError::from));
        let extra = [(PRE_SPAWN_REJECTED_FIELD.to_string(), JValue::Bool(true))];
        let finish = RawFinish { rc: ENGINE_FAILURE_RC, elapsed_sec: elapsed, silence_sec: None, finish_note: Some(PRE_SPAWN_FINISH_NOTE), extra: &extra };
        let finished = finish_or_warn(ctx, &record_path, &record_id, &finish, "수동 마감 보존·pre-spawn 거부 raw는 기록 시도됨");
        cleanup_attempt_transport(prompt, read_tmp, ctx.out);
        written?;
        finished?;
        return Err(error.into());
    }

    let launch = Launch { argv: &argv, stdin, cwd: absolute_cwd(&launch_cwd)?, env };
    let outcome = run_harness(spec.harness, spec.timeout, &times, launch, rt);
    let elapsed = rt.clock.now() - started;
    let transport = transport_texts(prompt.as_ref());
    // 정리는 실행이 어떻게 끝났든 한다(Ctrl+C 포함). 잔재가 있으면 그 시도는 실패다.
    let residue = cleanup_attempt_transport(prompt, read_tmp, ctx.out);
    let mut result = match outcome {
        Ok(result) => result,
        Err(RunFailure::Engine(error)) => return Err(error.into()),
        Err(RunFailure::Interrupted) => return Err(AttemptError::Interrupted { raw_path }),
    };
    if let Some(reason) = residue {
        if result.returncode == 0 {
            result.returncode = READ_TMP_RESIDUE_RC;
        }
        result.stderr = if result.stderr.is_empty() { reason } else { format!("{}\n{reason}", result.stderr) };
    }
    let meta = raw_meta(
        spec,
        &argv,
        result.returncode,
        elapsed,
        (&result.stdout, &result.stderr),
        (result.silence_sec, result.idle_killed),
        (transport.0.as_deref(), transport.1.as_deref(), transport.2),
        primary_raw.as_deref(),
    );
    write_reserved_raw(&raw_path, &format_meta(&meta, ctx.clock)?).map_err(EngineError::from)?;
    let observed = observe_harness_result(spec.harness, &result.stdout)?;
    let extra = finished_record_fields(&observed, spec.resume_session_id);
    let finish = RawFinish { rc: result.returncode, elapsed_sec: elapsed, silence_sec: result.silence_sec, finish_note: None, extra: &extra };
    finish_or_warn(ctx, &record_path, &record_id, &finish, "수동 마감 보존·회신은 raw 파일 참조")?;
    Ok(DelegateAttempt {
        harness: spec.harness.to_string(),
        model: spec.model.to_string(),
        argv,
        result,
        raw_path,
        session_id: observed.session_id,
    })
}

/// raw 머리의 전달 칸(sandbox, prompt, 결합 방식).
fn transport_texts(prompt: Option<&TransportPrompt>) -> (Option<String>, Option<String>, Option<&'static str>) {
    match prompt {
        Some(prompt) => (Some(crate::paths::display(&prompt.sandbox)), Some(crate::paths::display(&prompt.path)), prompt.launch_binding_mode),
        None => (None, None, None),
    }
}

/// 띄우기 작업 폴더는 절대 경로다(`SpawnSpec.cwd`).
fn absolute_cwd(path: &Path) -> Result<PathBuf, EngineError> {
    std::path::absolute(path).map_err(|error| crate::fs::FsError::io(error, path).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::delegate_fixture::{FakeLaunchers, Fixture, Script};
    use crate::process::LaunchError;

    fn failed(stdout: &str, stderr: &str) -> RunResult {
        RunResult { returncode: 1, stdout: stdout.to_string(), stderr: stderr.to_string(), ..RunResult::default() }
    }

    fn json_text(text: &str) -> String {
        pm_pycompat::pyjson::dumps_str(text)
    }

    fn codex_stdout(reply: &str) -> String {
        [
            r#"{"type": "thread.started", "thread_id": "th1"}"#.to_string(),
            format!(r#"{{"type": "item.completed", "item": {{"type": "agent_message", "text": {}}}}}"#, json_text(reply)),
            r#"{"type": "turn.completed", "usage": {"input_tokens": 10}}"#.to_string(),
        ]
        .join("\n")
    }

    fn claude_stdout(reply: &str) -> String {
        format!(r#"{{"type": "result", "result": {}, "session_id": "s1"}}"#, json_text(reply))
    }

    fn claude_api_retry_event(error: &str) -> String {
        format!(
            r#"{{"type": "system", "subtype": "api_retry", "attempt": 10, "max_retries": 10, "retry_delay_ms": 32126, "error_status": 401, "error": {}, "session_id": "5b1f6a05-measured-shape", "uuid": "4dbf088f-measured-shape"}}"#,
            json_text(error)
        )
    }

    fn claude_assistant_error_event(error: &str) -> String {
        format!(
            r#"{{"type": "assistant", "message": {{"model": "<synthetic>", "content": [{{"type": "text", "text": "Not logged in · Please run /login"}}]}}, "error": {}, "is_api_error_message": true, "session_id": "0d512ef0-measured-shape", "uuid": "97241cee-measured-shape"}}"#,
            json_text(error)
        )
    }

    fn opencode_api_error_event(body: &str) -> String {
        format!(
            r#"{{"type": "error", "timestamp": 1794993852316, "sessionID": "ses_measured_shape", "error": {{"type": "provider.error", "message": "provider error", "status": 400, "response": {{"body": {}}}}}}}"#,
            json_text(body)
        )
    }

    fn class(result: &RunResult) -> Option<&'static str> {
        classify_infrastructure_failure(result).map(FailureClass::text)
    }

    /// Python `test_infrastructure_failure_classifier_positive_only`.
    #[test]
    fn classifier_is_positive_only() {
        let timed_out = RunResult { timed_out: true, ..failed("", "") };
        assert_eq!(class(&timed_out), Some("타임아웃"));
        let launch = RunResult { returncode: 127, launch_failed: true, ..failed("", "실행 불가") };
        assert_eq!(class(&launch), Some("스폰 실패/바이너리 부재"));
        let cleanup = RunResult { cleanup_failed: true, ..failed("PARTIAL", "정리 실패") };
        assert_eq!(class(&cleanup), None);
        assert_eq!(class(&failed("", "rate_limit_exceeded")), Some("한도/레이트리밋"));
        assert_eq!(class(&failed("", "You've hit your usage limit.")), Some("한도/레이트리밋"));
        assert_eq!(class(&failed("", "unexpected status 401 Unauthorized")), Some("인증 실패"));
        assert_eq!(class(&failed("", "tests rejected: must-fix")), None);
    }

    /// Python `test_rc_zero_success_is_never_classified`·`test_rc_zero_beats_explicit_failure_signal`(S4).
    #[test]
    fn rc_zero_beats_explicit_failure_signal() {
        for stderr in ["경고: rate_limit_exceeded 상태에 근접했습니다. 남은 quota 를 확인하세요", "warning: rate limit reached for this window; the turn completed anyway"] {
            assert!(QUOTA_PATTERNS[0].is_match(stderr) || QUOTA_PATTERNS[1].is_match(stderr));
            let result = RunResult { returncode: 0, stdout: codex_stdout("완료"), stderr: stderr.to_string(), ..RunResult::default() };
            assert_eq!(class(&result), None);
        }
        let base = RunResult { returncode: 0, stdout: claude_stdout("완료"), ..RunResult::default() };
        for signalled in [
            RunResult { timed_out: true, ..base.clone() },
            RunResult { launch_failed: true, ..base.clone() },
            RunResult { stalled: true, ..base.clone() },
        ] {
            assert_eq!(class(&signalled), None);
        }
    }

    /// Python `test_failure_scan_excludes_reply_and_prompt_echo`(S5)·`test_error_event_reply_field_is_not_scanned`.
    #[test]
    fn failure_scan_excludes_reply_and_prompt_echo() {
        let quote = "패턴 rate_limit_exceeded 와 401 Unauthorized 를 문서화했다";
        let echo = format!(r#"{{"type": "item.completed", "item": {{"type": "user_message", "text": {}}}}}"#, json_text(quote));
        let echoed = format!("{}\n{echo}", codex_stdout(quote));
        assert_eq!(class(&failed(&echoed, "")), None);
        assert_eq!(class(&failed(&echoed, quote)), Some("한도/레이트리밋"));
        let error_event = r#"{"type": "error", "message": "stream error: rate_limit_exceeded"}"#;
        assert_eq!(class(&failed(&format!("{}\n{error_event}", codex_stdout(quote)), "")), Some("한도/레이트리밋"));
        let reply_field = r#"{"type": "result", "is_error": true, "session_id": "s1", "result": "리뷰 결과: rate_limit_exceeded 처리를 보강하라"}"#;
        assert_eq!(class(&failed(reply_field, "")), None);
    }

    /// Python `test_claude_api_retry_authentication_failed_is_auth`·`test_claude_assistant_authentication_failed_is_auth`·
    /// `test_claude_error_enums_are_quota`·`test_opencode_provider_*_passthrough_*`.
    #[test]
    fn measured_event_shapes_are_classified() {
        assert_eq!(class(&failed(&claude_api_retry_event("authentication_failed"), "")), Some(FAILURE_CLASS_AUTH));
        assert_eq!(class(&failed(&claude_assistant_error_event("authentication_failed"), "")), Some(FAILURE_CLASS_AUTH));
        for error in ["rate_limit", "billing_error"] {
            assert_eq!(class(&failed(&claude_api_retry_event(error), "")), Some(FAILURE_CLASS_QUOTA), "{error}");
            assert_eq!(class(&failed(&claude_assistant_error_event(error), "")), Some(FAILURE_CLASS_QUOTA), "{error}");
        }
        let auth = r#"{"type": "error", "error": {"type": "authentication_error", "message": "API key is invalid."}}"#;
        assert_eq!(class(&failed(&opencode_api_error_event(auth), "")), Some(FAILURE_CLASS_AUTH));
        for body in [r#"{"type": "error", "error": {"type": "rate_limit_error"}}"#, r#"{"type": "error", "error": {"message": "Credit balance is too low"}}"#] {
            assert_eq!(class(&failed(&opencode_api_error_event(body), "")), Some(FAILURE_CLASS_QUOTA));
        }
    }

    /// Python `test_new_infra_terms_in_reply_fields_are_not_classified`·`test_complement_enums_stay_unclassified`·
    /// `test_prose_rate_limit_mention_is_not_quota`·`test_opencode_model_not_found_remains_unclassified`.
    #[test]
    fn reply_quotes_complements_and_prose_stay_unclassified() {
        for (key, quote) in [
            ("result", "authentication_failed"),
            ("text", "authentication_error"),
            ("result", "rate_limit"),
            ("text", "rate_limit_error"),
            ("result", "billing_error"),
            ("text", "credit balance is too low"),
            ("result", "credit balance too low"),
            ("text", "Not logged in"),
        ] {
            let event = format!(r#"{{"type": "error", "is_error": true, "session_id": "echo-only", "{key}": {}}}"#, json_text(&format!("문서에 {quote} 패턴을 인용했다")));
            assert_eq!(class(&failed(&event, "")), None, "{quote}");
        }
        for unlisted in ["overloaded", "server_error", "invalid_request", "oauth_org_not_allowed", "API key is invalid."] {
            assert_eq!(class(&failed(&claude_api_retry_event(unlisted), "")), None, "{unlisted}");
        }
        let prose = "configuration key rate_limit is invalid";
        assert_eq!(class(&failed("", prose)), None);
        let event = format!(r#"{{"type": "error", "is_error": true, "message": {}}}"#, json_text(prose));
        assert_eq!(class(&failed(&event, "")), None);
        let catalog = r#"{"type": "error", "timestamp": 1785456000000, "sessionID": "ses_catalog_error", "error": {"name": "UnknownError", "data": {"message": "Model not found: unconfigured-provider/missing-model"}}}"#;
        assert_eq!(class(&failed(catalog, "")), None);
    }

    /// Python `test_bare_rate_limit_pattern_has_token_boundary`.
    #[test]
    fn bare_rate_limit_pattern_has_token_boundary() {
        let bare = &QUOTA_PATTERNS[7];
        let dedicated = &QUOTA_PATTERNS[9];
        assert_eq!((bare.as_str(), dedicated.as_str()), (r"(?im)^\s*rate_limit\s*$", r"(?i)\brate_limit_error\b"));
        assert!(!bare.is_match("rate_limit_options_menu"));
        assert!(!bare.is_match("rate_limit_error"));
        assert!(!bare.is_match("configuration key rate_limit is invalid"));
        assert!(bare.is_match("diag\nrate_limit\ndiag"));
        assert!(bare.is_match("diag\nrate_limit\r\ndiag"));
        assert!(dedicated.is_match("rate_limit_error"));
    }

    /// D7: 단독 줄 패턴 앞뒤의 정보 구분 문자(U+001C~U+001F)는 `regex` `\s` 가 받지 않아 분류되지 않는다.
    #[test]
    fn bare_enum_with_info_separator_is_not_classified() {
        assert_eq!(class(&failed("", "diag\n\u{1c}rate_limit\u{1f}\ndiag")), None);
        assert_eq!(class(&failed("", "diag\n rate_limit \ndiag")), Some(FAILURE_CLASS_QUOTA));
    }

    /// D6: 사건 줄 안의 U+2028·U+0085 원문은 줄을 나누지 않아 그 error 사건을 본다. 겹침 깊이를 넘는 줄은 건너뛴다.
    #[test]
    fn scan_keeps_event_with_u2028() {
        let event = "{\"type\": \"error\", \"message\": \"a\u{2028}b\u{85} rate_limit_exceeded\"}";
        assert_eq!(class(&failed(event, "")), Some(FAILURE_CLASS_QUOTA));
        let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
        assert_eq!(class(&failed(&deep, "")), None);
    }

    /// Python `test_launch_failure_needs_explicit_signal_not_rc127`·`test_midrun_io_error_result_carries_no_launch_signal`.
    #[test]
    fn launch_needs_explicit_signal_and_midrun_has_none() {
        let own_127 = RunResult { returncode: 127, stdout: codex_stdout("bash: 명령 없음"), stderr: "script exited 127".into(), ..RunResult::default() };
        assert_eq!(class(&own_127), None);
        let signalled = launch_failure_result("codex", "[Errno 2] No such file: 'codex'");
        assert!(signalled.launch_failed);
        assert_eq!(class(&signalled), Some(FAILURE_CLASS_LAUNCH));
        let midrun = midrun_failure_result("codex", "[Errno 32] Broken pipe");
        assert!(!midrun.launch_failed);
        assert_eq!(class(&midrun), None);
    }

    /// Python `test_rerun_reason_is_the_single_eligibility_funnel`.
    #[test]
    fn rerun_reason_is_the_single_eligibility_funnel() {
        const SESSION: &str = "11111111-2222-3333-4444-555555555555";
        const OTHER: &str = "99999999-2222-3333-4444-555555555555";
        let ok = RunResult::default();
        assert_eq!(resume_rerun_reason(&ok, Some(OTHER), SESSION), Some(RerunReason::IdMismatch));
        assert_eq!(resume_rerun_reason(&ok, Some(SESSION), SESSION), None);
        assert_eq!(resume_rerun_reason(&ok, None, SESSION), None);
        assert_eq!(resume_rerun_reason(&failed("", "boom"), None, SESSION), None);
        assert_eq!(resume_rerun_reason(&failed("", "No conversation found"), None, SESSION), Some(RerunReason::SessionMissing));
        assert_eq!(RerunReason::SessionMissing.text(), "재개 대상 세션 없음");
        let rollout = failed("", "Error: thread/resume failed: no rollout found for thread id 1 (code -32600)");
        assert!(is_resume_session_missing(&rollout));
        assert!(!is_resume_session_missing(&failed("", "no rollout found for thread id 1 (code -1)")));
    }

    /// Python `format(x, "g")`.
    #[test]
    fn format_g_follows_python() {
        for (value, expected) in [
            (2.0, "2"),
            (3600.0, "3600"),
            (14400.0, "14400"),
            (1234567.0, "1.23457e+06"),
            (0.5, "0.5"),
            (2.0123456, "2.01235"),
            (0.00001, "1e-05"),
            (0.0001, "0.0001"),
            (999999.5, "1e+06"),
            (0.0, "0"),
        ] {
            assert_eq!(py_format_g(value), expected, "{value}");
        }
    }

    /// 시간 초과 결과 글(Python `_timeout_result_summary`).
    #[test]
    fn timeout_summary_names_the_actual_axis() {
        let wall = timeout_failure_result("codex", TimeoutAxis::Wall, 2.0, Some(2.0), String::new(), "");
        assert_eq!(timeout_result_summary(&wall).as_deref(), Some("벽시계 백스톱 2s · 실측 침묵 2s"));
        let idle = timeout_failure_result("claude", TimeoutAxis::Idle, 3.0, None, String::new(), "");
        assert_eq!(timeout_result_summary(&idle).as_deref(), Some("무진행 임계 3s"));
        assert_eq!(timeout_result_summary(&RunResult::default()), None);
    }

    fn result_value(result: &RunResult) -> JValue {
        let float = |value: Option<f64>| value.map_or(JValue::Null, |v| JValue::Obj(vec![("float".into(), JValue::Str(pm_pycompat::pyyaml::py_float_repr(v)))]));
        JValue::Arr(
            [
                ("returncode", JValue::Int(i128::from(result.returncode))),
                ("stdout", JValue::Str(result.stdout.clone())),
                ("stderr", JValue::Str(result.stderr.clone())),
                ("timed_out", JValue::Bool(result.timed_out)),
                ("launch_failed", JValue::Bool(result.launch_failed)),
                ("stalled", JValue::Bool(result.stalled)),
                ("idle_killed", JValue::Bool(result.idle_killed)),
                ("cleanup_failed", JValue::Bool(result.cleanup_failed)),
                ("silence_sec", float(result.silence_sec)),
                ("timeout_axis", result.timeout_axis.map_or(JValue::Null, |axis| JValue::Str(axis.as_str().into()))),
                ("timeout_threshold_sec", float(result.timeout_threshold_sec)),
            ]
            .into_iter()
            .map(|(key, value)| JValue::Arr(vec![JValue::Str(key.into()), value]))
            .collect(),
        )
    }

    /// 자료의 결과 쌍 목록 → `RunResult`.
    fn result_from(pairs: &JValue) -> RunResult {
        use crate::harness::delegate_fixture::float_arg;
        let JValue::Arr(items) = pairs else { panic!("쌍 목록이 아님") };
        let get = |key: &str| items.iter().find_map(|pair| match pair {
            JValue::Arr(kv) if kv[0].as_str() == Some(key) => Some(kv[1].clone()),
            _ => None,
        }).unwrap();
        let axis = match get("timeout_axis").as_str() {
            Some("idle") => Some(TimeoutAxis::Idle),
            Some("wall") => Some(TimeoutAxis::Wall),
            Some("first-event") => Some(TimeoutAxis::FirstEvent),
            _ => None,
        };
        RunResult {
            returncode: get("returncode").as_int().unwrap() as i32,
            silence_sec: float_arg(&get("silence_sec")),
            timeout_axis: axis,
            timeout_threshold_sec: float_arg(&get("timeout_threshold_sec")),
            ..RunResult::default()
        }
    }

    /// 두 판 대조 `result` 묶음 — 감시 실패를 결과로 바꾸는 글과 칸, 시간 초과 요약(Python `_default_run_fn` 의 except 갈래).
    #[test]
    fn result_rows_match_python() {
        use crate::harness::delegate_fixture::{check_dexec_bundle, float_arg};
        check_dexec_bundle("result", &|name, a| {
            let text = |index: usize| a[index].as_str().unwrap();
            match name {
                "delegate_run::timeout_failure_result" => {
                    let axis = if text(1) == "idle" { TimeoutAxis::Idle } else { TimeoutAxis::Wall };
                    result_value(&timeout_failure_result(text(0), axis, float_arg(&a[2]).unwrap(), float_arg(&a[3]), text(4).into(), text(5)))
                }
                "delegate_run::stall_failure_result" => {
                    result_value(&stall_failure_result(text(0), float_arg(&a[1]).unwrap(), float_arg(&a[2]), text(3).into(), text(4)))
                }
                "delegate_run::launch_failure_result" => result_value(&launch_failure_result(text(0), text(1))),
                "delegate_run::midrun_failure_result" => result_value(&midrun_failure_result(text(0), text(1))),
                "delegate_run::cleanup_failure_result" => result_value(&cleanup_failure_result(text(0), text(1), text(2).into(), text(3))),
                "delegate_run::timeout_result_summary" => JValue::Str(timeout_result_summary(&result_from(&a[0])).unwrap()),
                other => panic!("모르는 이름 {other}"),
            }
        });
    }

    // ── 감시 함수와 결과 매핑(대본 실행기) ─────────────────────────────────

    fn run_with(fixture: &Fixture, harness: &str, timeout: u64, launchers: &FakeLaunchers) -> RunResult {
        let git = crate::git::scripted::ScriptedGit::new();
        let ctx = fixture.ctx(&git);
        let argv = vec![harness.to_string()];
        let launch = Launch { argv: &argv, stdin: Some("p".into()), cwd: fixture.root().to_path_buf(), env: Vec::new() };
        let times = watch_times(&ctx, harness).unwrap();
        crate::harness::delegate_fixture::with_runtime(launchers, |rt| match run_harness(harness, timeout, &times, launch, rt) {
            Ok(result) => result,
            Err(RunFailure::Engine(error)) => panic!("{error:?}"),
            Err(RunFailure::Interrupted) => panic!("interrupted"),
        })
    }

    /// Python `test_default_run_fn_launch_error_all_drivers`·`test_spawn_stage_errors_still_classified_as_launch` — 세 하네스 모두
    /// 기동 실패는 rc 127 기동 실패 표시다.
    #[test]
    fn launch_error_all_drivers() {
        let fixture = Fixture::new();
        for harness in ["codex", "claude", "opencode"] {
            let launchers = FakeLaunchers::new(vec![Script::Launch(|| LaunchError::NotFound { name: "drv".into() })]);
            let result = run_with(&fixture, harness, 600, &launchers);
            assert_eq!((result.returncode, result.launch_failed, result.timed_out), (127, true, false), "{harness}");
            assert!(result.stderr.starts_with(&format!("하네스 {harness} 실행 불가: [Errno 2] drv 실행 파일 PATH 부재")), "{}", result.stderr);
            assert!(result.stderr.ends_with(" — 설치/PATH 확인"));
            assert_eq!(class(&result), Some(FAILURE_CLASS_LAUNCH));
        }
    }

    /// D11: 네 종류 밖 기동 실패(실행 형식 오류)도 기동 실패 분류다.
    #[test]
    fn exec_format_error_is_a_launch_failure() {
        let fixture = Fixture::new();
        let launchers = FakeLaunchers::new(vec![Script::Launch(|| LaunchError::Exec {
            program: PathBuf::from("/bin/drv"),
            error: std::io::Error::from_raw_os_error(ENOEXEC_CODE),
        })]);
        let result = run_with(&fixture, "codex", 600, &launchers);
        assert_eq!((result.returncode, result.launch_failed), (127, true));
        assert_eq!(class(&result), Some(FAILURE_CLASS_LAUNCH));
    }

    /// 실행 형식 오류 번호(Linux 8, Windows ERROR_BAD_EXE_FORMAT 193).
    const ENOEXEC_CODE: i32 = if cfg!(windows) { 193 } else { 8 };

    /// Python `test_default_run_fn_timeout_all_drivers`·`test_delegate_timeout_preserves_partial_output_and_silence` — 무진행 상한이
    /// 프로필 값(claude·codex 900s, opencode 5400s)으로 감시에 가고, 끊을 때까지의 출력과 침묵을 보존한다.
    #[test]
    fn idle_timeout_follows_profile_and_keeps_partial_output() {
        let fixture = Fixture::new();
        for (harness, idle, events) in [("codex", 900.0, vec![0.0]), ("claude", 900.0, vec![0.0]), ("opencode", 5400.0, vec![0.0])] {
            let launchers = FakeLaunchers::new(vec![Script::Hang { stdout: "PARTIAL".into(), stderr: "warn".into(), events_at: events }]);
            let result = run_with(&fixture, harness, 100_000, &launchers);
            assert!(result.timed_out && result.idle_killed, "{harness}");
            assert_eq!((result.timeout_axis, result.timeout_threshold_sec), (Some(TimeoutAxis::Idle), Some(idle)));
            assert_eq!(result.stdout, "PARTIAL");
            let silence = result.silence_sec.unwrap();
            assert!((silence - idle).abs() < 1.0, "{silence}");
            assert!(result.stderr.starts_with(&format!("[{harness} 무진행 임계 {idle:.0}s 넘음 · 실측 침묵 ")), "{}", result.stderr);
            assert!(result.stderr.ends_with(&format!("local.conf harness.{harness}.idle_timeout=<초> 로 상향] warn")));
            assert_eq!(class(&result), Some(FAILURE_CLASS_TIMEOUT));
        }
    }

    /// Python `test_delegate_harness_conf_override_reaches_the_watchdog`·`test_delegate_wall_clock_timeout_is_labelled_apart_from_idle`
    /// — 설정 덮어쓰기가 감시에 가고, 벽시계 초과는 무진행과 다른 글이다.
    #[test]
    fn conf_override_reaches_watchdog_and_wall_is_labelled_apart() {
        let fixture = Fixture::new();
        fixture.write_conf("harness.codex.idle_timeout = 7\n");
        let launchers = FakeLaunchers::new(vec![Script::Hang { stdout: String::new(), stderr: String::new(), events_at: vec![0.0] }]);
        let idle = run_with(&fixture, "codex", 600, &launchers);
        assert_eq!(idle.timeout_threshold_sec, Some(7.0));
        let launchers = FakeLaunchers::new(vec![Script::Hang { stdout: String::new(), stderr: String::new(), events_at: vec![0.0] }]);
        let wall = run_with(&fixture, "claude", 2, &launchers);
        assert_eq!((wall.timeout_axis, wall.idle_killed), (Some(TimeoutAxis::Wall), false));
        assert!(wall.stderr.starts_with("[claude 벽시계 백스톱 2s 초과 · 중단 시 실측 침묵 2s — 늘리려면 local.conf harness.claude.wall_timeout=<초>]"));
        assert_eq!(timeout_result_summary(&wall).as_deref(), Some("벽시계 백스톱 2s · 실측 침묵 2s"));
    }

    /// Python `test_delegate_startup_window_follows_declaration`·`test_opencode_first_event_stall_is_infrastructure_class` — 첫 이벤트
    /// 창은 opencode 만이고, 재시도를 다 쓰면 멈춤 분류다.
    #[test]
    fn startup_window_follows_declaration() {
        let fixture = Fixture::new();
        let silent = || Script::Hang { stdout: String::new(), stderr: String::new(), events_at: Vec::new() };
        let launchers = FakeLaunchers::new(vec![silent()]);
        let stalled = run_with(&fixture, "opencode", 14_400, &launchers);
        assert_eq!(launchers.specs().len(), 3, "첫 시도 + 기본 재시도 2");
        assert!(stalled.stalled && !stalled.timed_out);
        assert_eq!((stalled.timeout_axis, stalled.timeout_threshold_sec), (Some(TimeoutAxis::FirstEvent), Some(90.0)));
        assert!(stalled.stderr.starts_with("[opencode 첫-이벤트 stall: startup stall 이 3회 연속 발생"), "{}", stalled.stderr);
        assert_eq!(class(&stalled), Some(FAILURE_CLASS_STALL));
        for harness in ["codex", "claude"] {
            let launchers = FakeLaunchers::new(vec![silent()]);
            let result = run_with(&fixture, harness, 14_400, &launchers);
            assert_eq!(launchers.specs().len(), 1, "{harness}");
            assert_eq!(result.timeout_axis, Some(TimeoutAxis::Idle), "{harness}");
        }
    }

    /// Python `test_delegate_success_carries_silence_observation`·`test_default_run_fn_midrun_oserror_is_not_launch` 와 정리 실패.
    #[test]
    fn success_silence_midrun_and_cleanup_results() {
        let fixture = Fixture::new();
        let launchers = FakeLaunchers::new(vec![Script::Exit { rc: 0, stdout: "OUT".into(), stderr: String::new(), events_at: vec![0.0, 3.0], exit_at: 5.0 }]);
        let ok = run_with(&fixture, "claude", 600, &launchers);
        assert_eq!((ok.returncode, ok.stdout.as_str()), (0, "OUT"));
        assert!(ok.silence_sec.is_some());
        let launchers = FakeLaunchers::new(vec![Script::StateError("상태 읽기 실패".into())]);
        let midrun = run_with(&fixture, "codex", 600, &launchers);
        assert_eq!((midrun.returncode, midrun.launch_failed), (1, false));
        assert!(midrun.stderr.starts_with("하네스 codex 실행 중 I/O 오류: 상태 읽기 실패 — 프롬프트가 이미 넘어갔을 수 있어"));
        assert_eq!(class(&midrun), None);
        let launchers = FakeLaunchers::new(vec![Script::KillFails("끊기 실패".into())]);
        let cleanup = run_with(&fixture, "codex", 2, &launchers);
        assert!(cleanup.cleanup_failed);
        assert!(cleanup.stderr.starts_with("[codex 프로세스 정리 실패: 끊기 실패 — 잔존 프로세스 가능성 때문에 자동 대체 동작 금지, 사람 확인 필요]"));
        assert_eq!(class(&cleanup), None);
    }
}

#[cfg(test)]
mod attempt_tests {
    use super::*;
    use crate::board_git::testhome::sh;
    use crate::git::scripted::{ok, ScriptedGit};
    use crate::git::{GitRunner, RealGit};
    use crate::harness::delegate_fixture::{env_value, FakeLaunchers, Fixture, Script};
    use crate::raw_output::raw_records;
    use std::sync::atomic::{AtomicBool, Ordering};

    const SESSION_ID: &str = "11111111-2222-4333-8444-555555555555";
    const TICKET_ID: &str = "T-0777";

    fn base<'a>(harness: &'a str, model: &'a str, role: &'a str, cwd: &'a Path, output_dir: &'a Path) -> AttemptSpec<'a> {
        AttemptSpec {
            harness,
            model,
            reasoning: None,
            role,
            cwd,
            prompt: "p",
            timeout: 60,
            output_dir: Some(output_dir),
            attempt: "primary",
            primary_raw: None,
            local_conf_path: None,
            profile_source: "local-conf",
            resume_session_id: None,
            ticket: None,
            fresh_reason: None,
            base_rev: None,
            cluster_run_dir: None,
            run_id: None,
            round_copy_path: None,
        }
    }

    fn run(fixture: &Fixture, git: &dyn GitRunner, launchers: &FakeLaunchers, spec: &AttemptSpec) -> Result<DelegateAttempt, AttemptError> {
        let ctx = fixture.ctx(git);
        crate::harness::delegate_fixture::with_runtime(launchers, |rt| run_attempt(&ctx, spec, rt))
    }

    fn rows(output_dir: &Path) -> Vec<JValue> {
        raw_records(&output_dir.join("raw_outputs.json"), false, true).unwrap()
    }

    fn claude_wire(reply: &str, usage: bool) -> String {
        let mut events = vec![format!(r#"{{"type": "system", "subtype": "init", "session_id": "{SESSION_ID}"}}"#)];
        if usage {
            events.push(r#"{"type": "assistant", "message": {"usage": {"input_tokens": 4, "cache_creation_input_tokens": 1204, "cache_read_input_tokens": 26079, "output_tokens": 311}}}"#.into());
        }
        events.push(format!(r#"{{"type": "result", "result": {}, "session_id": "{SESSION_ID}"}}"#, pm_pycompat::pyjson::dumps_str(reply)));
        events.join("\n")
    }

    fn codex_wire(reply: &str) -> String {
        format!(
            "{{\"type\": \"thread.started\", \"thread_id\": \"th-usage\"}}\n{{\"type\": \"item.completed\", \"item\": {{\"type\": \"agent_message\", \"text\": {}}}}}\n{{\"type\": \"turn.completed\", \"usage\": {{\"input_tokens\": 12481, \"cached_input_tokens\": 9600, \"cache_write_input_tokens\": 0, \"output_tokens\": 105, \"reasoning_output_tokens\": 92}}}}",
            pm_pycompat::pyjson::dumps_str(reply)
        )
    }

    fn opencode_wire(reply: &str) -> String {
        format!(r#"{{"type": "text", "sessionID": "ses_1", "part": {{"type": "text", "text": {}}}}}"#, pm_pycompat::pyjson::dumps_str(reply))
    }

    /// 쓰기 역할 codex 의 git 메타데이터 조회에 `dir` 을 답하는 가짜 git.
    fn codex_git(dir: &Path) -> ScriptedGit {
        let answer: &'static str = Box::leak(format!("{0}\n{0}\n", crate::paths::display(dir)).into_boxed_str());
        ScriptedGit::new().answer(&["rev-parse", "--path-format=absolute", "--git-common-dir", "--git-dir"], move || ok(0, answer, ""))
    }

    fn int(value: i128) -> JValue {
        JValue::Int(value)
    }

    fn folder(fixture: &Fixture, name: &str) -> PathBuf {
        // `a/b` 를 성분으로 이어 붙인다(Windows 경로 글에 `/` 가 섞이지 않게).
        let path = name.split('/').fold(fixture.dir.path().to_path_buf(), |path, part| path.join(part));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn committed(fixture: &Fixture, path: &Path) {
        std::fs::create_dir_all(path).unwrap();
        sh(&fixture.env, path, &["init", "-q"]);
        std::fs::write(path.join("seed.txt"), "seed\n").unwrap();
        sh(&fixture.env, path, &["add", "seed.txt"]);
        sh(&fixture.env, path, &["commit", "-q", "-m", "base"]);
    }

    /// Python `test_structured_fields_live_on_the_single_delegate_record_row`·`test_codex_delegate_record_row_carries_the_flat_five_field_contract`.
    #[test]
    fn structured_fields_live_on_the_single_record_row() {
        let fixture = Fixture::new();
        let (cwd, out) = (folder(&fixture, "cwd"), fixture.dir.path().join("raw"));
        let git = ScriptedGit::new();
        let reply = "판정: 반려\n**must-fix**:\n- 세션 id 판정을 rc 로 하지 마라\n- 기록 0 채우기 금지";
        let launchers = FakeLaunchers::new(vec![Script::ok(&claude_wire(reply, true))]);
        let spec = AttemptSpec { ticket: Some(TICKET_ID), base_rev: Some("deadbeef"), ..base("claude", "opus", "code-reviewer", &cwd, &out) };
        let attempt = run(&fixture, &git, &launchers, &spec).unwrap();
        let found = rows(&out);
        assert_eq!(found.len(), 1);
        let row = &found[0];
        assert_eq!(row.get("session_id").and_then(JValue::as_str), Some(SESSION_ID));
        assert_eq!(attempt.session_id.as_deref(), Some(SESSION_ID));
        let usage = JValue::Obj(vec![("input".into(), int(4)), ("cache_creation".into(), int(1204)), ("cache_read".into(), int(26079)), ("output".into(), int(311))]);
        assert_eq!(row.get("usage"), Some(&usage));
        let items = JValue::Arr(vec![JValue::Str("세션 id 판정을 rc 로 하지 마라".into()), JValue::Str("기록 0 채우기 금지".into())]);
        assert_eq!(row.get("must_fix_items"), Some(&items));
        assert_eq!((row.get("base_rev").and_then(JValue::as_str), row.get("ticket").and_then(JValue::as_str)), (Some("deadbeef"), Some(TICKET_ID)));
        assert_eq!(row.get("rc").and_then(JValue::as_int), Some(0));
        assert_eq!(row.get("reply_extracted"), Some(&JValue::Bool(true)));
        // codex 다섯 칸 usage.
        let out = fixture.dir.path().join("raw-codex");
        let launchers = FakeLaunchers::new(vec![Script::ok(&codex_wire("완료"))]);
        run(&fixture, &codex_git(&cwd), &launchers, &base("codex", "gpt-x", "developer", &cwd, &out)).unwrap();
        let codex = JValue::Obj(vec![
            ("input".into(), int(12481)),
            ("cached_input".into(), int(9600)),
            ("cache_write_input".into(), int(0)),
            ("output".into(), int(105)),
            ("reasoning_output".into(), int(92)),
        ]);
        assert_eq!(rows(&out)[0].get("usage"), Some(&codex));
    }

    /// Python `test_run_id_and_copy_land_on_the_same_row_when_a_round_plan_is_known`·`test_run_id_and_copy_are_absent_when_no_round_plan_is_passed`.
    #[test]
    fn run_id_and_copy_land_only_when_known() {
        let fixture = Fixture::new();
        let cwd = folder(&fixture, "cwd");
        let git = ScriptedGit::new();
        let run_id = "a".repeat(32);
        let copy = crate::paths::display(&fixture.dir.path().join("slot/01-developer.md"));
        let out = fixture.dir.path().join("raw1");
        let launchers = FakeLaunchers::new(vec![Script::ok(&claude_wire("완료", false))]);
        let spec = AttemptSpec { ticket: Some(TICKET_ID), run_id: Some(&run_id), round_copy_path: Some(&copy), ..base("claude", "opus", "developer", &cwd, &out) };
        assert_eq!(run(&fixture, &git, &launchers, &spec).unwrap().session_id.as_deref(), Some(SESSION_ID));
        let row = &rows(&out)[0];
        assert_eq!((row.get("run_id").and_then(JValue::as_str), row.get("copy").and_then(JValue::as_str)), (Some(run_id.as_str()), Some(copy.as_str())));
        let out = fixture.dir.path().join("raw2");
        let spec = AttemptSpec { ticket: Some(TICKET_ID), ..base("claude", "opus", "developer", &cwd, &out) };
        run(&fixture, &git, &launchers, &spec).unwrap();
        let row = &rows(&out)[0];
        assert!(row.get("run_id").is_none() && row.get("copy").is_none());
    }

    /// Python `test_a_pass_replys_none_marker_is_not_a_must_fix_item`·`test_rc_zero_without_a_reply_is_recorded_as_an_invalid_success`.
    #[test]
    fn pass_marker_and_missing_reply_are_recorded_as_such() {
        assert_eq!(observed_must_fix_items(Some("판정: 통과\n\n**must-fix** (반드시 수정):\n- 없음\n")), Vec::<String>::new());
        assert_eq!(observed_must_fix_items(Some("판정: 반려\n\n**must-fix** (반드시 수정):\n- 실 지적\n")), ["실 지적"]);
        let fixture = Fixture::new();
        let cwd = folder(&fixture, "cwd");
        let git = ScriptedGit::new();
        let out = fixture.dir.path().join("raw1");
        let launchers = FakeLaunchers::new(vec![Script::ok(&claude_wire("판정: 통과\n\n**must-fix** (반드시 수정):\n- 없음\n", false))]);
        run(&fixture, &git, &launchers, &AttemptSpec { ticket: Some(TICKET_ID), ..base("claude", "opus", "code-reviewer", &cwd, &out) }).unwrap();
        assert!(rows(&out)[0].get("must_fix_items").is_none());
        let out = fixture.dir.path().join("raw2");
        let truncated = format!(r#"{{"type": "system", "subtype": "init", "session_id": "{SESSION_ID}"}}"#);
        let launchers = FakeLaunchers::new(vec![Script::ok(&truncated)]);
        run(&fixture, &git, &launchers, &AttemptSpec { ticket: Some(TICKET_ID), ..base("claude", "opus", "code-reviewer", &cwd, &out) }).unwrap();
        let row = rows(&out)[0].clone();
        assert_eq!((row.get("rc").and_then(JValue::as_int), row.get("session_id").and_then(JValue::as_str)), (Some(0), Some(SESSION_ID)));
        assert_eq!(row.get("reply_extracted"), Some(&JValue::Bool(false)));
        assert!(pm_core::delegate_run_rules::select_resume_record(&[row], TICKET_ID, "code-reviewer", "claude").is_none());
    }

    /// Python `test_execute_attempt_refuses_resume_id_on_unsupported_harness`.
    #[test]
    fn refuses_resume_id_on_unsupported_harness() {
        let fixture = Fixture::new();
        let cwd = folder(&fixture, "cwd");
        let out = fixture.dir.path().join("raw");
        let launchers = FakeLaunchers::new(vec![Script::ok("")]);
        let spec = AttemptSpec { resume_session_id: Some(SESSION_ID), ..base("opencode", "prov/m", "code-reviewer", &cwd, &out) };
        match run(&fixture, &ScriptedGit::new(), &launchers, &spec) {
            Err(AttemptError::Delegate(error)) => assert!(error.message().contains("세션 재사용 미지원")),
            other => panic!("{other:?}"),
        }
        assert!(launchers.specs().is_empty() && !out.exists());
    }

    /// Python `test_execute_attempt_writes_silence_into_raw`·`test_completed_delegate_keeps_existing_raw_audit_header`.
    #[test]
    fn raw_keeps_audit_header_silence_and_partial_output() {
        let fixture = Fixture::new();
        let cwd = folder(&fixture, "cwd");
        let out = fixture.dir.path().join("raw");
        let launchers = FakeLaunchers::new(vec![Script::Hang { stdout: "PART".into(), stderr: "boom".into(), events_at: vec![0.0] }]);
        let spec = AttemptSpec { timeout: 1700, ..base("codex", "m", "developer", &cwd, &out) };
        let attempt = run(&fixture, &codex_git(&cwd), &launchers, &spec).unwrap();
        let raw = std::fs::read_to_string(&attempt.raw_path).unwrap();
        assert!(raw.contains("# silence_sec: 900.0 (무진행 판정으로 중단)"), "{raw}");
        assert!(raw.contains("PART"));
        let completed = fixture.dir.path().join("raw2");
        let stdout = "{\"type\": \"thread.started\", \"thread_id\": \"thread\"}\n{\"type\": \"item.completed\", \"item\": {\"type\": \"agent_message\", \"text\": \"done\"}}";
        let launchers = FakeLaunchers::new(vec![Script::Exit { rc: 0, stdout: stdout.into(), stderr: String::new(), events_at: vec![0.0], exit_at: 0.2 }]);
        let attempt = run(&fixture, &codex_git(&cwd), &launchers, &base("codex", "gpt-x", "developer", &cwd, &completed)).unwrap();
        let content = std::fs::read_to_string(&attempt.raw_path).unwrap();
        assert!(content.contains("# rc: 0") && content.contains("# elapsed_sec:") && content.contains("# silence_sec: 0.2"), "{content}");
        let row = &rows(&completed)[0];
        assert_eq!(row.get("rc").and_then(JValue::as_int), Some(0));
        assert!(matches!(row.get("silence_sec"), Some(JValue::Float(value)) if (*value - 0.2).abs() < 1e-9));
    }

    /// Python `test_opencode_raw_reservation_failure_rolls_back_transport`·`test_read_tmp_cleanup_on_raw_reservation_failure` — raw 폴더
    /// 자리에 파일을 두어 예약을 실제로 실패시킨다.
    #[test]
    fn raw_reservation_failure_rolls_back_transport_and_read_tmp() {
        let fixture = Fixture::new();
        let cwd = folder(&fixture, "sandbox");
        let blocked = fixture.dir.path().join("raw");
        std::fs::write(&blocked, "not a folder").unwrap();
        for (harness, role) in [("opencode", "developer"), ("claude", "code-reviewer")] {
            let launchers = FakeLaunchers::new(vec![Script::ok("")]);
            let outcome = run(&fixture, &ScriptedGit::new(), &launchers, &base(harness, "m", role, &cwd, &blocked));
            assert!(matches!(outcome, Err(AttemptError::Engine(_))), "{harness}");
            assert!(launchers.specs().is_empty());
            assert_eq!(std::fs::read_dir(&cwd).unwrap().count(), 0, "{harness}");
            assert_eq!(fixture.temp_leftovers(), Vec::<String>::new());
        }
    }

    /// Python `test_opencode_pre_spawn_symlink_rejection_closes_raw_record`·`test_non_repo_cwd_blocks_before_spawn`(S13) — codex
    /// 읽기 역할의 저장소 아닌 폴더로 같은 마감 행.
    #[test]
    fn pre_spawn_rejection_closes_the_record() {
        let fixture = Fixture::new();
        let git = RealGit::new(&fixture.env).unwrap();
        let cwd = folder(&fixture, "worktree");
        let out = fixture.dir.path().join("raw");
        let launchers = FakeLaunchers::new(vec![Script::ok("")]);
        match run(&fixture, &git, &launchers, &base("codex", "gpt-x", "code-reviewer", &cwd, &out)) {
            Err(AttemptError::Delegate(error)) => assert!(error.message().contains("git 저장소가 아님"), "{}", error.message()),
            other => panic!("{other:?}"),
        }
        assert!(launchers.specs().is_empty());
        let found = rows(&out);
        assert_eq!(found.len(), 1);
        let row = &found[0];
        assert_eq!(row.get("pre_spawn_rejected"), Some(&JValue::Bool(true)));
        assert_eq!(row.get("rc").and_then(JValue::as_int), Some(1));
        assert_eq!(row.get("finish_note").and_then(JValue::as_str), Some("pre-spawn rejection"));
        let raw = std::fs::read_to_string(row.get("raw_path").and_then(JValue::as_str).unwrap()).unwrap();
        assert!(raw.contains("pm_delegate pre-spawn rejection: DelegateError: codex read 역할 preflight 실패"));
        assert_eq!(fixture.temp_leftovers(), Vec::<String>::new());
    }

    /// D13 — codex 읽기 역할 사전 확인에서 git 을 띄우지 못하면 엔진 오류다(Python 은 rc 127 기동 실패로 마감). raw 예약 앞에서 끝나
    /// 하네스를 띄우지 않고 기록 행·raw 파일·격리 폴더를 남기지 않는다.
    #[test]
    fn codex_read_preflight_without_git_is_an_engine_error() {
        let fixture = Fixture::new();
        let cwd = folder(&fixture, "worktree");
        let out = fixture.dir.path().join("raw");
        let git = ScriptedGit::new().answer(&["rev-parse", "--show-toplevel"], || Err(crate::git::GitError::Missing));
        let launchers = FakeLaunchers::new(vec![Script::ok("")]);
        match run(&fixture, &git, &launchers, &base("codex", "gpt-x", "code-reviewer", &cwd, &out)) {
            Err(AttemptError::Engine(error)) => assert_eq!(error.kind, "FileNotFoundError", "{error:?}"),
            other => panic!("{other:?}"),
        }
        assert!(launchers.specs().is_empty());
        assert!(!out.join("raw_outputs.json").exists());
        assert_eq!(std::fs::read_dir(&out).map(|entries| entries.count()).unwrap_or(0), 0);
        assert_eq!(fixture.temp_leftovers(), Vec::<String>::new());
    }

    /// D14 — 하네스 표준 입력에는 합성 프롬프트를 줄 끝을 바꾸지 않은 바이트 그대로 싣는다(Windows 의 Python 판은 `\r\n` 으로 바꿔 보냄).
    #[test]
    fn stdin_prompt_keeps_lf_line_endings() {
        let fixture = Fixture::new();
        let cwd = folder(&fixture, "plain");
        let out = fixture.dir.path().join("raw");
        let launchers = FakeLaunchers::new(vec![Script::ok(&claude_wire("완료", false))]);
        let prompt = "첫 줄\n둘째 줄\n";
        let spec = AttemptSpec { prompt, ..base("claude", "opus", "developer", &cwd, &out) };
        run(&fixture, &ScriptedGit::new(), &launchers, &spec).unwrap();
        let stdin = launchers.specs()[0].stdin.clone().unwrap();
        assert_eq!(stdin.as_bytes(), prompt.as_bytes());
        assert!(!stdin.contains('\r'));
    }

    /// Python `test_subdirectory_cwd_toplevel_mismatch_blocks`·`test_code_reviewer_needs_no_staged_changes`·
    /// `test_developer_role_never_reaches_preflight`·`test_claude_and_opencode_reviewer_not_subject_to_this_class`.
    #[test]
    fn preflight_applies_only_to_codex_read_roles() {
        let fixture = Fixture::new();
        let git = RealGit::new(&fixture.env).unwrap();
        let repo = fixture.dir.path().join("repo");
        committed(&fixture, &repo);
        let sub = folder(&fixture, "repo/sub");
        let out = fixture.dir.path().join("raw");
        let launchers = FakeLaunchers::new(vec![Script::ok(&codex_wire("검토 완료"))]);
        match run(&fixture, &git, &launchers, &base("codex", "gpt-x", "code-reviewer", &sub, &out)) {
            Err(AttemptError::Delegate(error)) => assert!(error.message().contains("실행 root 불일치")),
            other => panic!("{other:?}"),
        }
        run(&fixture, &git, &launchers, &base("codex", "gpt-x", "code-reviewer", &repo, &out)).unwrap();
        assert_eq!(launchers.specs().len(), 1);
        let plain = folder(&fixture, "plain");
        run(&fixture, &codex_git(&plain), &launchers, &base("codex", "gpt-x", "developer", &plain, &out)).unwrap();
        assert_eq!(launchers.specs().len(), 2);
        for (harness, wire) in [("claude", claude_wire("검토 완료", false)), ("opencode", opencode_wire("검토 완료"))] {
            let launchers = FakeLaunchers::new(vec![Script::ok(&wire)]);
            run(&fixture, &ScriptedGit::new(), &launchers, &base(harness, "m", "code-reviewer", &plain, &out)).unwrap();
            assert_eq!(launchers.specs().len(), 1, "{harness}");
        }
    }

    /// Python `test_failure_git_error_stops_before_child_spawn`.
    #[test]
    fn git_error_stops_before_child_spawn() {
        let fixture = Fixture::new();
        let repo = folder(&fixture, "repo");
        let git = ScriptedGit::new().answer(&["rev-parse", "--path-format=absolute", "--git-common-dir", "--git-dir"], || ok(128, "", "fatal: boom"));
        let launchers = FakeLaunchers::new(vec![Script::ok("")]);
        let out = fixture.dir.path().join("raw");
        match run(&fixture, &git, &launchers, &base("codex", "gpt-x", "developer", &repo, &out)) {
            Err(AttemptError::Delegate(error)) => assert!(error.message().contains("fatal: boom")),
            other => panic!("{other:?}"),
        }
        assert!(launchers.specs().is_empty());
    }

    /// Python `test_opencode_symlink_cwd_preserves_lexical_process_and_file_paths`.
    #[cfg(unix)]
    #[test]
    fn opencode_symlink_cwd_keeps_lexical_paths() {
        let fixture = Fixture::new();
        let real = folder(&fixture, "real-workspace");
        let linked = fixture.dir.path().join("workspace-link");
        std::os::unix::fs::symlink(&real, &linked).unwrap();
        let launchers = FakeLaunchers::new(vec![Script::ok(&opencode_wire("완료"))]);
        let out = fixture.dir.path().join("raw");
        let attempt = run(&fixture, &ScriptedGit::new(), &launchers, &base("opencode", "prov/m", "developer", &linked, &out)).unwrap();
        let spec = &launchers.specs()[0];
        assert_eq!(spec.cwd.as_deref(), Some(linked.as_path()));
        let file_arg = &spec.argv[spec.argv.iter().position(|t| t == "--file").unwrap() + 1];
        assert!(Path::new(file_arg).starts_with(&linked) && !spec.argv.contains(&"--dir".to_string()));
        assert_eq!(&attempt.argv[attempt.argv.iter().position(|t| t == "--file").unwrap() + 1], file_arg);
        assert!(!real.join(".project_manager").exists());
    }

    /// Python `test_opencode_non_root_cwd_transport_is_hidden_while_running`·`test_opencode_pm_uninstalled_repo_leaves_no_marker_skeleton`.
    #[test]
    fn opencode_transport_is_hidden_while_running_and_leaves_nothing() {
        let fixture = Fixture::new();
        let repo = fixture.dir.path().join("repo");
        committed(&fixture, &repo);
        let cwd = folder(&fixture, "repo/pkg");
        let env = crate::env::Env::from_pairs(fixture.env.iter().map(|(k, v)| (k.to_os_string(), v.to_os_string())));
        let repo_for_hook = repo.clone();
        let launchers = FakeLaunchers::new(vec![Script::ok(&opencode_wire("완료"))]);
        let statuses = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = Arc::clone(&statuses);
        *launchers.on_launch.borrow_mut() = Some(Box::new(move |spec: &SpawnSpec| {
            let file = &spec.argv[spec.argv.iter().position(|t| t == "--file").unwrap() + 1];
            assert!(Path::new(file).is_file());
            seen.lock().unwrap().push(sh(&env, &repo_for_hook, &["status", "--porcelain=v1", "--untracked-files=all"]));
        }));
        let out = fixture.dir.path().join("raw");
        for target in [&cwd, &repo] {
            run(&fixture, &ScriptedGit::new(), &launchers, &base("opencode", "prov/m", "developer", target, &out)).unwrap();
            assert!(!target.join(".project_manager").exists());
        }
        assert_eq!(*statuses.lock().unwrap(), ["", ""]);
        assert_eq!(sh(&fixture.env, &repo, &["status", "--porcelain=v1", "--untracked-files=all"]), "");
    }

    /// Python `test_opencode_pm_home_raw_and_cwd_transport_are_separate_and_cross_recorded`.
    #[test]
    fn opencode_pm_home_raw_and_cwd_transport_are_separate_and_cross_recorded() {
        let fixture = Fixture::new();
        let cwd = folder(&fixture, "work/slot-1");
        let launchers = FakeLaunchers::new(vec![Script::ok(&opencode_wire("완료"))]);
        let record_path = fixture.home.local_dir.join("raw_outputs.json");
        let seen = Arc::new(std::sync::Mutex::new(None));
        let (keep, records) = (Arc::clone(&seen), record_path.clone());
        let local = fixture.home.local_dir.clone();
        *launchers.on_launch.borrow_mut() = Some(Box::new(move |spec: &SpawnSpec| {
            let prompt = PathBuf::from(&spec.argv[spec.argv.iter().position(|t| t == "--file").unwrap() + 1]);
            assert!(spec.stdin.is_none());
            assert_eq!(std::fs::read_to_string(&prompt).unwrap(), "role preamble + task");
            let row = raw_records(&records, false, true).unwrap().remove(0);
            assert_eq!(row.get("transport_prompt_path").and_then(JValue::as_str), Some(crate::paths::display(&prompt).as_str()));
            assert_eq!(Path::new(row.get("raw_path").and_then(JValue::as_str).unwrap()).parent().unwrap(), local.join("delegate"));
            *keep.lock().unwrap() = Some(prompt);
        }));
        let spec = AttemptSpec { prompt: "role preamble + task", output_dir: None, ..base("opencode", "prov/m", "developer", &cwd, &cwd) };
        let attempt = run(&fixture, &ScriptedGit::new(), &launchers, &spec).unwrap();
        let prompt = seen.lock().unwrap().clone().unwrap();
        let raw = std::fs::read_to_string(&attempt.raw_path).unwrap();
        assert!(raw.contains(&format!("# transport_sandbox_path_lexical: {}", crate::paths::display(&cwd))), "{raw}");
        assert!(raw.contains(&format!("# transport_prompt_path_lexical: {}", crate::paths::display(&prompt))));
        assert!(raw.contains("# transport_binding_mode: lexical"));
        assert!(!prompt.exists() && attempt.raw_path.is_file());
    }

    /// Python `test_opencode_execution_injects_exact_runtime_role_after_env_sanitizing`·`test_opencode_model_lookup_and_child_see_same_xdg_config_home`
    /// 의 자식 쪽.
    #[test]
    fn opencode_runtime_role_is_injected_after_sanitizing() {
        let mut fixture = Fixture::new();
        // 시험 프로세스 환경에 같은 이름이 있으면 앞에 있는 그 값이 읽히므로, 덮어쓸 이름을 먼저 뺀다.
        let replaced = ["OPENCODE_CONFIG_CONTENT", "XDG_CONFIG_HOME", "XDG_DATA_HOME"];
        let mut pairs: Vec<(OsString, OsString)> = fixture
            .env
            .iter()
            .filter(|(k, _)| !replaced.iter().any(|name| k.eq_ignore_ascii_case(name)))
            .map(|(k, v)| (k.to_os_string(), v.to_os_string()))
            .collect();
        pairs.extend([
            ("OPENCODE_CONFIG_CONTENT".into(), "UNTRUSTED_SECRET_CONFIG".into()),
            ("XDG_CONFIG_HOME".into(), "/xdg-config".into()),
            ("XDG_DATA_HOME".into(), "/xdg-data".into()),
        ]);
        fixture.env = crate::env::Env::from_pairs(pairs);
        let cwd = folder(&fixture, "cwd");
        let launchers = FakeLaunchers::new(vec![Script::ok(&opencode_wire("DONE"))]);
        let out = fixture.dir.path().join("raw");
        let spec = AttemptSpec { reasoning: Some("high"), ..base("opencode", "provider/model", "code-reviewer", &cwd, &out) };
        run(&fixture, &ScriptedGit::new(), &launchers, &spec).unwrap();
        let spawned = &launchers.specs()[0];
        assert_eq!(spawned.argv[spawned.argv.iter().position(|t| t == "--agent").unwrap() + 1], "code-reviewer");
        let content = env_value(&spawned.env, "OPENCODE_CONFIG_CONTENT").unwrap();
        assert!(!content.contains("UNTRUSTED_SECRET_CONFIG"));
        let agent = pm_pycompat::pyjson::loads(&content).unwrap();
        let agent = agent.get("agent").and_then(|a| a.get("code-reviewer")).unwrap();
        assert_eq!(agent.get("mode").and_then(JValue::as_str), Some("all"));
        let permission = agent.get("permission").unwrap();
        assert_eq!((permission.get("edit").and_then(JValue::as_str), permission.get("task").and_then(JValue::as_str)), (Some("allow"), Some("deny")));
        assert_eq!(env_value(&spawned.env, "XDG_CONFIG_HOME").as_deref(), Some("/xdg-config"));
        assert_eq!(env_value(&spawned.env, "XDG_DATA_HOME").as_deref(), Some("/xdg-data"));
    }

    /// Python `test_codex_read_attempt_reanchors_execution_root_env_preamble_and_cleanup`·`test_acl_platform_codex_read_attempt_*`·
    /// `test_acl_platform_preamble_is_the_real_path_not_the_unavailable_note`.
    #[test]
    fn codex_read_attempt_reanchors_execution_root_env_and_cleanup() {
        let fixture = Fixture::new();
        let git = RealGit::new(&fixture.env).unwrap();
        let cwd = fixture.dir.path().join("worktree");
        committed(&fixture, &cwd);
        let launchers = FakeLaunchers::new(vec![Script::ok(&codex_wire("검토 완료"))]);
        let seen = Arc::new(std::sync::Mutex::new(None));
        let keep = Arc::clone(&seen);
        *launchers.on_launch.borrow_mut() = Some(Box::new(move |spec: &SpawnSpec| {
            let read_tmp = PathBuf::from(env_value(&spec.env, "TMPDIR").unwrap());
            assert!(read_tmp.is_dir());
            std::fs::create_dir(read_tmp.join("pytest-artifact")).unwrap();
            std::fs::write(read_tmp.join("pytest-artifact/result.txt"), "green").unwrap();
            *keep.lock().unwrap() = Some((spec.clone(), read_tmp));
        }));
        let out = fixture.dir.path().join("raw");
        let spec = AttemptSpec { prompt: "role preamble + task", ..base("codex", "gpt-x", "code-reviewer", &cwd, &out) };
        run(&fixture, &git, &launchers, &spec).unwrap();
        let (spawned, read_tmp) = seen.lock().unwrap().clone().unwrap();
        let argv = &spawned.argv;
        assert_eq!(argv[argv.iter().position(|t| t == "-s").unwrap() + 1], "workspace-write");
        assert!(!argv.contains(&"--add-dir".to_string()));
        assert_eq!(argv[argv.iter().position(|t| t == "-C").unwrap() + 1], crate::paths::display(&read_tmp));
        assert_eq!(spawned.cwd.as_deref(), Some(read_tmp.as_path()));
        for key in ["TMPDIR", "TMP", "TEMP"] {
            assert_eq!(env_value(&spawned.env, key), Some(crate::paths::display(&read_tmp)), "{key}");
        }
        assert_eq!(env_value(&spawned.env, "PYTHONDONTWRITEBYTECODE").as_deref(), Some("1"));
        let prompt = spawned.stdin.unwrap();
        assert!(prompt.contains(&crate::paths::display(&read_tmp)));
        assert!(prompt.contains(&format!("cd {}", pm_core::shell_render::render_shell_token(Os::CURRENT, &crate::paths::display(&cwd)))));
        assert!(!prompt.replace(&crate::paths::display(&read_tmp), "").replace(&crate::paths::display(&cwd), "").contains("pytest"));
        assert!(!read_tmp.exists());
        assert_eq!(fixture.temp_leftovers(), Vec::<String>::new());
    }

    /// Python `test_claude_read_attempt_add_dir_and_cleanup`·`test_opencode_read_attempt_uses_measured_allowed_tmp_and_shared_cleanup`(S3)
    /// 와 Windows ACL 갈래 둘(같은 단언, 실행 OS 의 전략).
    #[test]
    fn claude_and_opencode_read_attempts_use_their_measured_tmp() {
        let fixture = Fixture::new();
        let cwd = folder(&fixture, "worktree");
        let temp_root = crate::harness::delegate_temp::read_tmp_root(&fixture.home).unwrap();
        let out = fixture.dir.path().join("raw");
        let launchers = FakeLaunchers::new(vec![Script::ok(&claude_wire("검토 완료", false))]);
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let keep = Arc::clone(&seen);
        *launchers.on_launch.borrow_mut() = Some(Box::new(move |spec: &SpawnSpec| {
            let writable = PathBuf::from(env_value(&spec.env, "TMP").unwrap());
            std::fs::write(writable.join("pytest.tmp"), "ok").unwrap();
            keep.lock().unwrap().push(spec.clone());
        }));
        run(&fixture, &ScriptedGit::new(), &launchers, &base("claude", "opus", "code-reviewer", &cwd, &out)).unwrap();
        let claude = seen.lock().unwrap()[0].clone();
        let read_tmp = PathBuf::from(env_value(&claude.env, "TMPDIR").unwrap());
        assert_eq!(claude.argv[claude.argv.iter().position(|t| t == "--add-dir").unwrap() + 1], crate::paths::display(&read_tmp));
        assert!(claude.stdin.unwrap().contains(&crate::paths::display(&read_tmp)) && !read_tmp.exists());
        let launchers_oc = FakeLaunchers::new(vec![Script::ok(&opencode_wire("검토 완료"))]);
        let keep = Arc::clone(&seen);
        *launchers_oc.on_launch.borrow_mut() = Some(Box::new(move |spec: &SpawnSpec| {
            let read_tmp = PathBuf::from(env_value(&spec.env, "TMPDIR").unwrap());
            let writable = PathBuf::from(env_value(&spec.env, "TMP").unwrap());
            assert_eq!(writable, read_tmp.join("opencode"));
            assert_eq!(env_value(&spec.env, "TEMP"), Some(crate::paths::display(&writable)));
            let prompt = PathBuf::from(&spec.argv[spec.argv.iter().position(|t| t == "--file").unwrap() + 1]);
            let text = std::fs::read_to_string(&prompt).unwrap();
            assert!(text.contains(&crate::paths::display(&writable)));
            std::fs::write(writable.join("pytest-artifact"), "ok").unwrap();
            keep.lock().unwrap().push(spec.clone());
        }));
        run(&fixture, &ScriptedGit::new(), &launchers_oc, &base("opencode", "prov/m", "code-reviewer", &cwd, &out)).unwrap();
        let opencode = seen.lock().unwrap()[1].clone();
        let read_tmp = PathBuf::from(env_value(&opencode.env, "TMPDIR").unwrap());
        assert_eq!(read_tmp.parent().unwrap(), temp_root.join("opencode"));
        assert!(!read_tmp.exists() && !temp_root.join("opencode").exists() && !cwd.join(".project_manager").exists());
        assert_eq!(fixture.temp_leftovers(), Vec::<String>::new());
    }

    /// Python `test_env_resolution_failure_leaves_no_attempt_residue` — 부모 환경에서 PATH 를 빼 필수 키를 실제로 없앤다.
    #[test]
    fn env_resolution_failure_leaves_no_attempt_residue() {
        let mut fixture = Fixture::new();
        let pairs: Vec<(OsString, OsString)> =
            fixture.env.iter().filter(|(k, _)| !k.eq_ignore_ascii_case("PATH")).map(|(k, v)| (k.to_os_string(), v.to_os_string())).collect();
        fixture.env = crate::env::Env::from_pairs(pairs);
        let cwd = folder(&fixture, "worktree");
        let out = fixture.dir.path().join("raw");
        let launchers = FakeLaunchers::new(vec![Script::ok("")]);
        match run(&fixture, &ScriptedGit::new(), &launchers, &base("opencode", "prov/m", "code-reviewer", &cwd, &out)) {
            Err(AttemptError::Delegate(error)) => assert!(error.message().contains("PATH(부모 env 없음)")),
            other => panic!("{other:?}"),
        }
        assert!(launchers.specs().is_empty());
        assert_eq!(fixture.temp_leftovers(), Vec::<String>::new());
        assert!(!cwd.join(".project_manager").exists() && !out.exists());
    }

    /// Python `test_read_tmp_cleanup_on_runner_exception`·`test_acl_platform_read_tmp_cleanup_on_runner_exception`(기동 실패)·
    /// `test_read_tmp_cleanup_on_timeout_child_kill_result`.
    #[test]
    fn read_tmp_is_cleaned_after_launch_failure_and_timeout() {
        let fixture = Fixture::new();
        let cwd = folder(&fixture, "worktree");
        let out = fixture.dir.path().join("raw");
        let write_artifact = |spec: &SpawnSpec| {
            std::fs::write(PathBuf::from(env_value(&spec.env, "TMP").unwrap()).join("runner-artifact"), "partial").unwrap();
        };
        let launchers = FakeLaunchers::new(vec![Script::Launch(|| LaunchErrorFor::not_found())]);
        *launchers.on_launch.borrow_mut() = Some(Box::new(write_artifact));
        let attempt = run(&fixture, &ScriptedGit::new(), &launchers, &base("claude", "opus", "code-reviewer", &cwd, &out)).unwrap();
        assert!(attempt.result.launch_failed);
        assert_eq!(fixture.temp_leftovers(), Vec::<String>::new());
        let launchers = FakeLaunchers::new(vec![Script::Hang { stdout: String::new(), stderr: String::new(), events_at: vec![0.0] }]);
        *launchers.on_launch.borrow_mut() = Some(Box::new(write_artifact));
        let attempt = run(&fixture, &ScriptedGit::new(), &launchers, &AttemptSpec { timeout: 1, ..base("claude", "opus", "code-reviewer", &cwd, &out) }).unwrap();
        assert!(attempt.result.timed_out);
        assert_eq!(fixture.temp_leftovers(), Vec::<String>::new());
    }

    struct LaunchErrorFor;
    impl LaunchErrorFor {
        fn not_found() -> crate::process::LaunchError {
            crate::process::LaunchError::NotFound { name: "claude".into() }
        }
    }

    /// Python `test_read_tmp_cleanup_removes_a_read_only_subtree`.
    #[cfg(unix)]
    #[test]
    fn read_only_subtree_left_by_the_harness_is_removed() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = Fixture::new();
        let cwd = folder(&fixture, "worktree");
        let out = fixture.dir.path().join("raw");
        let launchers = FakeLaunchers::new(vec![Script::ok(&claude_wire("검토 완료", false))]);
        *launchers.on_launch.borrow_mut() = Some(Box::new(|spec: &SpawnSpec| {
            let artifact = PathBuf::from(env_value(&spec.env, "TMPDIR").unwrap()).join("pytest_full/read-only");
            std::fs::create_dir_all(&artifact).unwrap();
            std::fs::write(artifact.join("inner.txt"), "green").unwrap();
            std::fs::set_permissions(&artifact, std::fs::Permissions::from_mode(0o500)).unwrap();
        }));
        let attempt = run(&fixture, &ScriptedGit::new(), &launchers, &base("claude", "opus", "code-reviewer", &cwd, &out)).unwrap();
        assert_eq!(attempt.result.returncode, 0);
        assert_eq!(fixture.temp_leftovers(), Vec::<String>::new());
    }

    /// Python `test_read_tmp_that_cannot_be_removed_fails_the_attempt`(S7·S10) — 하네스가 격리 폴더를 다른 폴더로 바꿔치기한다.
    #[test]
    fn read_tmp_that_cannot_be_removed_fails_the_attempt() {
        let fixture = Fixture::new();
        let cwd = folder(&fixture, "worktree");
        let out = fixture.dir.path().join("raw");
        let launchers = FakeLaunchers::new(vec![Script::ok(&claude_wire("검토 완료", false))]);
        *launchers.on_launch.borrow_mut() = Some(Box::new(|spec: &SpawnSpec| {
            let read_tmp = PathBuf::from(env_value(&spec.env, "TMPDIR").unwrap());
            std::fs::rename(&read_tmp, read_tmp.with_file_name("swapped-away")).unwrap();
            std::fs::create_dir(&read_tmp).unwrap();
        }));
        let attempt = run(&fixture, &ScriptedGit::new(), &launchers, &base("claude", "opus", "code-reviewer", &cwd, &out)).unwrap();
        assert_ne!(attempt.result.returncode, 0);
        assert!(attempt.result.stderr.contains("정리 실패"));
        let residue = fixture.temp_leftovers().into_iter().find(|name| name.starts_with("pm_delegate_read_")).unwrap();
        assert!(attempt.result.stderr.contains(&residue));
        assert!(fixture.stderr().contains("경고: read 역할 임시 디렉터리 정리 실패"));
        assert_eq!(classify_infrastructure_failure(&attempt.result), None);
        assert_eq!(rows(&out)[0].get("rc").and_then(JValue::as_int), Some(1));
    }

    /// Python `test_delegate_kill_leaves_discoverable_unfinished_record_before_runner`(S9) — 감시 중 Ctrl+C.
    #[test]
    fn kill_leaves_discoverable_unfinished_record_before_runner() {
        let fixture = Fixture::new();
        let cwd = folder(&fixture, "repo");
        let launchers = FakeLaunchers::new(vec![Script::Hang { stdout: String::new(), stderr: String::new(), events_at: vec![0.0] }]);
        let flag = Arc::new(AtomicBool::new(false));
        let (raise, records) = (Arc::clone(&flag), fixture.home.local_dir.join("raw_outputs.json"));
        *launchers.on_launch.borrow_mut() = Some(Box::new(move |_spec: &SpawnSpec| {
            let rows = raw_records(&records, false, true).unwrap();
            assert_eq!(rows.len(), 1);
            assert!(rows[0].get("finished_at").is_none());
            raise.store(true, Ordering::SeqCst);
        }));
        let guard = InterruptGuard::with_flag(Arc::clone(&flag));
        let git = codex_git(&cwd);
        let ctx = fixture.ctx(&git);
        let spec = AttemptSpec { output_dir: None, ..base("codex", "gpt-x", "developer", &cwd, &cwd) };
        let mut log = |_: &str| {};
        let mut rt = Runtime { launchers: &launchers, clock: launchers.clock.as_ref(), interrupt: Some(&guard), log: &mut log };
        let raw_path = match run_attempt(&ctx, &spec, &mut rt) {
            Err(AttemptError::Interrupted { raw_path }) => raw_path,
            other => panic!("{other:?}"),
        };
        let unfinished = raw_records(&fixture.home.local_dir.join("raw_outputs.json"), true, true).unwrap();
        assert_eq!(unfinished.len(), 1);
        assert_eq!(unfinished[0].get("raw_path").and_then(JValue::as_str), Some(crate::paths::display(&raw_path).as_str()));
        assert!(raw_path.is_file());
    }

    /// Python `test_delegate_env_names_the_task_that_holds_the_slot` 의 자식 환경(S15) — 슬롯 안이면 `PM_DELEGATE_TASK`, 슬롯 밖이면 없음.
    #[test]
    fn delegate_env_names_the_task_that_holds_the_slot() {
        let fixture = Fixture::new();
        let slot = folder(&fixture, "home/work/app_1");
        std::fs::write(
            fixture.home.local_dir.join("worktree-leases.json"),
            r#"{"leases": [{"slot": "work/app_1", "session": "alpha", "state": "leased"}], "tasks": [{"name": "alpha"}]}"#,
        )
        .unwrap();
        let out = fixture.dir.path().join("raw");
        let launchers = FakeLaunchers::new(vec![Script::ok(&codex_wire("DONE"))]);
        run(&fixture, &codex_git(&slot), &launchers, &base("codex", "gpt-x", "developer", &slot, &out)).unwrap();
        assert_eq!(env_value(&launchers.specs()[0].env, "PM_DELEGATE_TASK").as_deref(), Some("alpha"));
        let outside = folder(&fixture, "home/elsewhere");
        let launchers = FakeLaunchers::new(vec![Script::ok(&codex_wire("DONE"))]);
        run(&fixture, &codex_git(&outside), &launchers, &base("codex", "gpt-x", "developer", &outside, &out)).unwrap();
        assert_eq!(env_value(&launchers.specs()[0].env, "PM_DELEGATE_TASK"), None);
    }
}
