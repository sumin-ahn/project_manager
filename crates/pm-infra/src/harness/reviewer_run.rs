//! 추가 리뷰어 하네스 실행 (Python `infra/harness/reviewer_run.py` 의 R4-07 몫): 실행 설정 해소, 실행 예산, 호출층 상한 안내, 두 채널
//! 산출, 감시 실행과 결과 글.
//!
//! 설정은 한 번 해소해 안내·예산·실행이 함께 쓴다(Python 은 세 번 다시 읽는다, D14). 깨진 진행 신호 값(D5)·첫 이벤트 환경 값(D8)·
//! 무진행 값(D9)은 띄우기 전에 엔진 오류다. `started` 는 감시가 준 "자식 있었음" 이고(D10: 네 종류 밖 기동 실패도 자식이 없으면
//! 거짓), 정리 실패가 앞 실패에 딸리면 두 글을 함께 싣는다(D12). 옮기지 않은 것: 주입 실행기의 서명 호환(C2), 예외 표식 재판정(C4),
//! 자유 문자열 명령의 갈래(C5).

use crate::env::Env;
use crate::harness::delegate_run::{py_format_g, Runtime};
use crate::harness::watchdog::{
    first_event_timeout_default, format_partial_output, harness_cap_advisory as watchdog_cap_advisory, idle_timeout_for_signal,
    resolve_harness_profile, run_with_first_event_watchdog, stall_retries_default, watchdog_execution_budget, CapAdvisoryText, TimeoutAxis,
    TimeoutValueError, WatchdogError, WatchdogFailure, WatchdogRun, POLL_INTERVAL_SEC, REVIEWER_FALLBACK_PROFILE,
};
use crate::process::{ChildEnv, LaunchError, SpawnSpec, KILL_GRACE};
use crate::reviewer_target::ReviewerTarget;
use pm_core::conf_schema::{self, PROGRESS_SIGNAL_EVENT_STREAM, PROGRESS_SIGNAL_KINDS};
use pm_core::exit::EngineError;
use pm_core::reviewer_budget::{ADDITIONAL_REVIEWER_IDLE_TIMEOUT_KEY, ADDITIONAL_REVIEWER_PROGRESS_SIGNAL_KEY, ADDITIONAL_REVIEWER_TIMEOUT_KEY};
use pm_pycompat::pyfmt::{py_repr_str, py_repr_str_list, py_strip};
use std::path::Path;

/// 실행 파일 해소 실패 진단의 머리("설정상 리뷰어 없음" 과 다른 사건).
pub const REVIEWER_LAUNCH_FAILURE_MARKER: &str = "리뷰어 실행 파일 해소 실패";
/// 표시 전용 채널 구분자(판정 경계로 쓰지 않는다).
const STDERR_SECTION_MARKER: &str = "\n[stderr]\n";
/// 실행 파일 없음 · 그 밖의 기동 실패 · 그 밖의 실패의 기록 rc.
const LAUNCH_NOT_FOUND_RC: i32 = 127;
const LAUNCH_REFUSED_RC: i32 = 126;
const FAILURE_RC: i32 = 1;

/// 한 번 해소한 실행 설정.
#[derive(Clone, Debug, PartialEq)]
pub struct ReviewerSettings {
    /// 진행 신호 — 명시 키(검증) 또는 `event-stream`(구조화 argv 셋 모두).
    pub progress_signal: &'static str,
    /// 벽시계 백스톱(초) — 명시 인자 > 프로필(legacy 키 → 하네스별 키가 이김).
    pub wall_timeout: u64,
    /// 무진행 상한(초). 신호가 none 이면 없다.
    pub idle_timeout: Option<f64>,
    /// 첫 이벤트 창(초) — 프로필이 첫 이벤트 감시를 선언할 때만(opencode).
    pub first_event_timeout: Option<f64>,
    pub retries: u32,
}

fn engine(error: impl std::fmt::Display, kind: &str) -> EngineError {
    EngineError::new(kind, error.to_string())
}

/// 진행 신호 — 명시 키가 종류 안이면 그 값, 비면 `event-stream`, 그 밖은 엔진 오류(D5).
fn progress_signal(conf: &[(String, String)]) -> Result<&'static str, EngineError> {
    let explicit = py_strip(conf_schema::get(conf, ADDITIONAL_REVIEWER_PROGRESS_SIGNAL_KEY).unwrap_or_default());
    if explicit.is_empty() {
        return Ok(PROGRESS_SIGNAL_EVENT_STREAM);
    }
    PROGRESS_SIGNAL_KINDS.iter().copied().find(|kind| *kind == explicit).ok_or_else(|| {
        EngineError::new(
            "ValueError",
            format!(
                "local.conf {ADDITIONAL_REVIEWER_PROGRESS_SIGNAL_KEY}={} 은 {} 중 하나가 아니다 — 고치거나 지운 뒤 다시 실행한다",
                py_repr_str(explicit),
                py_repr_str_list(&PROGRESS_SIGNAL_KINDS)
            ),
        )
    })
}

/// 실행 설정을 한 번에 해소한다. `timeout`·`idle_timeout` 은 명령 인자(`--timeout`, `--idle-timeout`) 값이다. 깨진 설정·환경 값은
/// 엔진 오류다(D5, D8, D9, R4-05 D12).
pub fn reviewer_settings(
    env: &Env,
    conf: &[(String, String)],
    target: &ReviewerTarget,
    timeout: Option<u64>,
    idle_timeout: Option<f64>,
) -> Result<ReviewerSettings, EngineError> {
    let profile = resolve_harness_profile(
        target.name(),
        conf,
        Some(REVIEWER_FALLBACK_PROFILE),
        Some(ADDITIONAL_REVIEWER_IDLE_TIMEOUT_KEY),
        Some(ADDITIONAL_REVIEWER_TIMEOUT_KEY),
    )
    .map_err(EngineError::from)?;
    let progress_signal = progress_signal(conf)?;
    let wall_timeout = timeout.unwrap_or(profile.wall_timeout as u64);
    let idle_timeout = idle_timeout_for_signal(progress_signal, Some(idle_timeout.unwrap_or(profile.idle_timeout)))
        .map_err(|error| engine(error, TimeoutValueError::TYPE_NAME))?;
    let (first_event_timeout, retries) = if profile.startup_watchdog {
        (Some(first_event_timeout_default(env).map_err(EngineError::from)?), stall_retries_default(env).map_err(EngineError::from)?)
    } else {
        (None, 0)
    };
    Ok(ReviewerSettings { progress_signal, wall_timeout, idle_timeout, first_event_timeout, retries })
}

/// `_reviewer_execution_budget` — 리뷰 한 번의 실행+재시도별 정리 예산(위임과 같은 공용 식, 정수 버림).
pub fn reviewer_execution_budget(settings: &ReviewerSettings) -> u64 {
    watchdog_execution_budget(settings.wall_timeout as f64, settings.first_event_timeout, settings.retries) as u64
}

/// 호출층 상한 안내 — 세션 하네스의 상한 변수가 해석 불가이거나 예산보다 작으면 경고 글(여러 하네스면 줄마다). 실행은 막지 않는다.
pub fn harness_cap_advisory(env: &Env, settings: &ReviewerSettings) -> Option<String> {
    let invalid = |harness: &str, cap_key: &str, raw: Option<&str>, required: i64| {
        format!(
            "[additional-reviewer] 경고: {harness} 호출층 상한 {cap_key}={} 해석 불가 — 리뷰 실행+재시도별 정리+기록 여유 {required}s 이상을 \
             Bash tool timeout으로 명시하세요.",
            raw.map_or("None".to_string(), py_repr_str)
        )
    };
    let low = |harness: &str, cap_key: &str, cap_seconds: f64, required: i64| {
        format!(
            "[additional-reviewer] 경고: {harness} 호출층 최대상한 {cap_key}={}s < 리뷰 실행+재시도별 정리+기록 여유 {required}s — 엔진 진단/부분 \
             산출물 보존 전에 하네스가 kill할 수 있습니다. Bash tool 호출에 장시간 timeout을 명시하세요.",
            py_format_g(cap_seconds)
        )
    };
    watchdog_cap_advisory(env, reviewer_execution_budget(settings) as f64, &CapAdvisoryText { missing: None, invalid: &invalid, low: &low })
}

/// 리뷰어 산출 — 회신(stdout)과 진행 로그(stderr)를 칸으로 나눠 둔다. 판정은 `answer` 만 본다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReviewerOutput {
    pub answer: String,
    pub log: String,
}

impl ReviewerOutput {
    /// 사람이 읽는 표시(raw 기록) — `answer` + `\n[stderr]\n` + `log`(로그가 있을 때). 다시 나누지 않는다.
    pub fn combined(&self) -> String {
        if self.log.is_empty() { self.answer.clone() } else { format!("{}{STDERR_SECTION_MARKER}{}", self.answer, self.log) }
    }
}

/// 감시 실행 한 번의 결과. `started` 는 이 실행에서 자식이 떴는가(거짓일 때만 라운드 환불).
#[derive(Clone, Debug, PartialEq)]
pub struct ReviewerRun {
    pub ok: bool,
    pub output: ReviewerOutput,
    pub started: bool,
    /// 기록 행 rc(종료 코드, 또는 127·126·1).
    pub rc: i32,
    pub silence: Option<f64>,
}

/// 결과 밖 실패.
#[derive(Debug)]
pub enum ReviewerRunError {
    /// 감시 중 Ctrl+C — 트리를 끊은 뒤다.
    Interrupted { child_existed: bool },
    /// 띄우기 전 실패(작업 폴더 경로, 시간 값 확인).
    BeforeSpawn(EngineError),
}

fn failed(answer: String, log: String, started: bool, rc: i32, silence: Option<f64>) -> ReviewerRun {
    ReviewerRun { ok: false, output: ReviewerOutput { answer, log }, started, rc, silence }
}

/// 시간 초과 진단 + 중단 시점까지의 부분 출력.
fn timeout_answer(settings: &ReviewerSettings, axis: TimeoutAxis, threshold: f64, silence: Option<f64>, stdout: &str, stderr: &str) -> String {
    let head = match axis {
        TimeoutAxis::Idle => {
            let measured = silence.map_or("관측 불가".to_string(), |value| format!("{value:.0}초"));
            format!(
                "[리뷰어 타임아웃 — 무진행 임계 {threshold:.0}초 넘음 · 실측 침묵 {measured}] 벽시계 상한 {}초는 미도달. 재시도: `--idle-timeout <초>` \
                 또는 local.conf `{ADDITIONAL_REVIEWER_IDLE_TIMEOUT_KEY}=<초>` (양의 정수).",
                settings.wall_timeout
            )
        }
        TimeoutAxis::Wall | TimeoutAxis::FirstEvent => {
            let label = silence.map_or(" · 중단 시 침묵 관측 불가".to_string(), |value| format!(" · 중단 시 실측 침묵 {value:.0}초"));
            format!(
                "[리뷰어 타임아웃 — 벽시계 백스톱 {threshold:.0}초 초과{label}] 재시도: `--timeout <초>` 또는 local.conf `{ADDITIONAL_REVIEWER_TIMEOUT_KEY}=<초>` \
                 (양의 정수)."
            )
        }
    };
    format_partial_output(&head, stdout, stderr)
}

/// 정리 실패 진단(부분 stdout 이 있으면 줄을 바꿔 붙인다).
fn cleanup_answer(message: &str, stdout: &str) -> String {
    let mut answer = format!(
        "[리뷰어 프로세스 정리 실패: {message} — 잔존 프로세스 가능성 때문에 자동 재시도/대체 동작 금지, 사람 확인 필요. 부분 산출물 보존]"
    );
    if !stdout.is_empty() {
        answer.push('\n');
        answer.push_str(stdout);
    }
    answer
}

/// 자식이 없던 기동 실패의 진단 한 줄(실행 파일 없음과 그 밖의 거절을 가른다).
fn launch_answer(argv0: &str, launch: &LaunchError) -> (String, i32) {
    match launch {
        LaunchError::NotFound { .. } => (
            format!(
                "[{REVIEWER_LAUNCH_FAILURE_MARKER}: '{argv0}' 로 자식을 띄우지 못했습니다 — 설치·PATH·경로 표기 확인. 추가 리뷰어 교차검증은 실행되지 \
                 않았습니다(호출 없음)]"
            ),
            LAUNCH_NOT_FOUND_RC,
        ),
        other => (
            format!("[리뷰어 명령 '{argv0}' 를 실행할 수 없음 ({}: {other}) — 실행 권한·경로 확인. 호출은 일어나지 않았습니다]", other.type_name()),
            LAUNCH_REFUSED_RC,
        ),
    }
}

/// 감시 실패를 나눈 값(표시 글과 Python 예외 이름은 나누기 전에 읽는다).
struct FailureParts {
    failure: WatchdogFailure,
    child_existed: bool,
    stdout: String,
    stderr: String,
    cleanup: Option<String>,
    shown: String,
    type_name: &'static str,
}

impl From<WatchdogError> for FailureParts {
    fn from(error: WatchdogError) -> Self {
        let (shown, type_name) = (error.to_string(), error.type_name());
        FailureParts {
            failure: error.failure,
            child_existed: error.child_existed,
            stdout: error.stdout,
            stderr: error.stderr,
            cleanup: error.cleanup,
            shown,
            type_name,
        }
    }
}

/// 감시 실패 → 결과 값(설계 표 6-5). Ctrl+C 와 시간 값 확인 실패만 결과 밖이다.
fn failure_run(argv: &[String], settings: &ReviewerSettings, error: FailureParts, rt: &mut Runtime) -> Result<ReviewerRun, ReviewerRunError> {
    let (shown, type_name) = (error.shown.as_str(), error.type_name);
    let started = error.child_existed;
    if let Some(cleanup) = &error.cleanup {
        if matches!(error.failure, WatchdogFailure::Interrupted) {
            // Ctrl+C 는 끝내되 정리 실패는 숨기지 않는다(감시 기록 줄).
            (rt.log)(&cleanup_answer(cleanup, ""));
        } else {
            let answer = format!("{}\n[앞 실패: {type_name}: {shown}]", cleanup_answer(cleanup, &error.stdout));
            return Ok(failed(answer, error.stderr, started, FAILURE_RC, None));
        }
    }
    Ok(match error.failure {
        WatchdogFailure::Timeout { axis, threshold, silence } => {
            failed(timeout_answer(settings, axis, threshold, silence, &error.stdout, &error.stderr), String::new(), started, FAILURE_RC, silence)
        }
        WatchdogFailure::Stall { .. } | WatchdogFailure::Io(_) => failed(format!("[리뷰어 실행 오류: {shown}]"), String::new(), started, FAILURE_RC, None),
        WatchdogFailure::Cleanup(message) => failed(cleanup_answer(&message, &error.stdout), error.stderr, started, FAILURE_RC, None),
        WatchdogFailure::Launch(_) if started => failed(format!("[리뷰어 실행 오류: {shown}]"), String::new(), true, FAILURE_RC, None),
        WatchdogFailure::Launch(launch) => {
            let (answer, rc) = launch_answer(argv.first().map_or("", String::as_str), &launch);
            failed(answer, String::new(), false, rc, None)
        }
        WatchdogFailure::InvalidTimeout(timeout) => return Err(ReviewerRunError::BeforeSpawn(engine(timeout, TimeoutValueError::TYPE_NAME))),
        WatchdogFailure::Interrupted => return Err(ReviewerRunError::Interrupted { child_existed: started }),
    })
}

/// 감시 함수로 리뷰어를 한 번 띄운다. `on_spawn_attempt` 는 첫 띄우기 바로 앞에서 한 번 불린다(재시도에서도 한 번). 시간 초과·stall·
/// 정리 실패·기동 실패·실행 중 실패는 결과 값이고, 정상 끝이 아니면 돌려주기 전에 트리를 끊었다.
pub fn run_reviewer(
    argv: &[String],
    stdin: Option<&str>,
    cwd: &Path,
    child_env: &ChildEnv,
    settings: &ReviewerSettings,
    rt: &mut Runtime,
    on_spawn_attempt: &mut dyn FnMut(),
) -> Result<ReviewerRun, ReviewerRunError> {
    let cwd = std::path::absolute(cwd).map_err(|error| ReviewerRunError::BeforeSpawn(crate::fs::FsError::io(error, cwd).into()))?;
    let run = WatchdogRun {
        argv,
        first_event_timeout: settings.first_event_timeout,
        overall_timeout: settings.wall_timeout as f64,
        retries: settings.retries,
        idle_timeout: settings.idle_timeout,
        poll_interval: POLL_INTERVAL_SEC,
    };
    let spec = SpawnSpec { argv: argv.to_vec(), cwd: Some(cwd), env: child_env.clone(), stdin: stdin.map(str::to_string), grace: KILL_GRACE };
    let outcome = {
        let mut launcher = rt.launchers.launcher(spec);
        run_with_first_event_watchdog(&run, launcher.as_mut(), rt.clock, rt.log, on_spawn_attempt, rt.interrupt)
    };
    match outcome {
        Ok(completed) => Ok(ReviewerRun {
            ok: completed.returncode == 0,
            output: ReviewerOutput { answer: completed.stdout, log: completed.stderr },
            started: true,
            rc: completed.returncode,
            silence: completed.silence,
        }),
        Err(error) => failure_run(argv, settings, error.into(), rt),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::delegate_fixture::{with_runtime, FakeLaunchers, Fixture, Script};
    use crate::harness::watchdog::{harness_cap_required_budget, FIRST_EVENT_TIMEOUT_ENV, HARNESS_PROFILES, STALL_RETRIES_ENV};
    use crate::process::InterruptGuard;
    use crate::reviewer_target::resolve_reviewer_target;
    use pm_core::conf_schema::{PROGRESS_SIGNAL_NONE, PROGRESS_SIGNAL_PLAINTEXT};
    use pm_core::reviewer_result::{detect_output_contamination, ADDITIONAL_REVIEWER_HARNESS_KEY, ADDITIONAL_REVIEWER_MODEL_KEY};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    fn conf(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
    }

    fn target(harness: &str) -> ReviewerTarget {
        resolve_reviewer_target(&conf(&[(ADDITIONAL_REVIEWER_HARNESS_KEY, harness), (ADDITIONAL_REVIEWER_MODEL_KEY, "m")])).unwrap()
    }

    fn env(pairs: &[(&str, &str)]) -> Env {
        Env::from_pairs(pairs.iter().map(|(name, value)| (name.to_string(), value.to_string())))
    }

    fn settings(harness: &str, pairs: &[(&str, &str)]) -> ReviewerSettings {
        reviewer_settings(&env(&[]), &conf(pairs), &target(harness), None, None).unwrap()
    }

    /// 감시 실행 하나(가짜 실행기). 첫 띄우기 앞 콜백 횟수도 돌려준다.
    fn run(scripts: Vec<Script>, settings: &ReviewerSettings) -> (Result<ReviewerRun, ReviewerRunError>, usize, FakeLaunchers) {
        let launchers = FakeLaunchers::new(scripts);
        let fixture = Fixture::new();
        let argv: Vec<String> = ["codex", "exec"].iter().map(|s| s.to_string()).collect();
        let mut calls = 0;
        let outcome = with_runtime(&launchers, |rt| run_reviewer(&argv, Some("프롬프트"), fixture.root(), &Vec::new(), settings, rt, &mut || calls += 1));
        (outcome, calls, launchers)
    }

    /// 프로필 순서 — 리뷰어 키 다음에 하네스별 키가 이긴다(측정 A), 명시 인자가 모두를 이긴다. 설정이 없으면 하네스 프로필의 벽시계
    /// 백스톱이다(Python `test_timeout_uses_local_conf_when_cli_unspecified`·`test_timeout_uses_default_when_not_configured`).
    #[test]
    fn settings_follow_profile_order_and_explicit_arguments() {
        let codex = settings("codex", &[]);
        assert_eq!(codex, ReviewerSettings { progress_signal: "event-stream", wall_timeout: 3600, idle_timeout: Some(900.0), first_event_timeout: None, retries: 0 });
        let layered = settings("codex", &[("additional_reviewer.idle_timeout", "30"), ("harness.codex.idle_timeout", "45"), ("additional_reviewer.timeout", "120")]);
        assert_eq!((layered.idle_timeout, layered.wall_timeout), (Some(45.0), 120));
        let explicit = reviewer_settings(&env(&[]), &[], &target("claude"), Some(77), Some(12.0)).unwrap();
        assert_eq!((explicit.wall_timeout, explicit.idle_timeout), (77, Some(12.0)));
        // 명령 인자 `--timeout` 은 local.conf 값도 이긴다(Python `test_timeout_cli_override_beats_local_conf`).
        let over_conf = reviewer_settings(&env(&[]), &conf(&[("additional_reviewer.timeout", "71")]), &target("codex"), Some(37), None).unwrap();
        assert_eq!(over_conf.wall_timeout, 37);
        let opencode = settings("opencode", &[]);
        assert_eq!((opencode.wall_timeout, opencode.idle_timeout, opencode.first_event_timeout, opencode.retries), (14400, Some(5400.0), Some(90.0), 2));
    }

    /// Python `test_timeout_default_floor_pins_measurement_basis` — 리뷰어 벽시계 기본값 하한(실측 기반 600초 이상).
    #[test]
    fn timeout_default_floor_pins_measurement_basis() {
        for (harness, _) in HARNESS_PROFILES {
            assert!(settings(harness, &[]).wall_timeout >= 600, "{harness}");
        }
    }

    /// Python `test_reviewer_profile_facade_reads_local_conf`·`test_unknown_reviewer_can_only_opt_into_progress_explicitly`·
    /// `test_reviewer_idle_timeout_uses_resolved_profile_signal`(바꿔 옮김) — 설정 목록의 값·명시 신호를 쓰고, 신호 none 이면 무진행 상한이 없다.
    #[test]
    fn explicit_progress_signal_and_conf_values_are_used() {
        let plain = settings("claude", &[("harness.claude.wall_timeout", "4321"), (ADDITIONAL_REVIEWER_PROGRESS_SIGNAL_KEY, PROGRESS_SIGNAL_PLAINTEXT)]);
        assert_eq!((plain.wall_timeout, plain.progress_signal), (4321, PROGRESS_SIGNAL_PLAINTEXT));
        let none = settings("codex", &[(ADDITIONAL_REVIEWER_PROGRESS_SIGNAL_KEY, PROGRESS_SIGNAL_NONE)]);
        assert_eq!((none.progress_signal, none.idle_timeout), (PROGRESS_SIGNAL_NONE, None));
        assert_eq!(settings("codex", &[(ADDITIONAL_REVIEWER_PROGRESS_SIGNAL_KEY, "  ")]).progress_signal, PROGRESS_SIGNAL_EVENT_STREAM);
    }

    /// D5: 깨진 진행 신호 값은 argv 추론 대신 엔진 오류다.
    #[test]
    fn broken_progress_signal_is_an_engine_error() {
        let error = reviewer_settings(&env(&[]), &conf(&[(ADDITIONAL_REVIEWER_PROGRESS_SIGNAL_KEY, "stream")]), &target("codex"), None, None).unwrap_err();
        assert_eq!(error.kind, "ValueError");
        assert_eq!(
            error.detail,
            "local.conf additional_reviewer.progress_signal='stream' 은 ['event-stream', 'none', 'plaintext'] 중 하나가 아니다 — 고치거나 지운 뒤 다시 실행한다"
        );
    }

    /// D8: opencode 첫 이벤트 환경 값이 깨지면 기본값 대신 엔진 오류(첫 이벤트 감시가 없는 하네스는 읽지 않는다).
    #[test]
    fn broken_first_event_environment_is_an_engine_error() {
        for (name, raw) in [(FIRST_EVENT_TIMEOUT_ENV, "soon"), (STALL_RETRIES_ENV, "-1")] {
            let error = reviewer_settings(&env(&[(name, raw)]), &[], &target("opencode"), None, None).unwrap_err();
            assert_eq!(error.kind, "HarnessContractError", "{name}");
            assert!(error.detail.starts_with(name), "{}", error.detail);
            assert!(reviewer_settings(&env(&[(name, raw)]), &[], &target("codex"), None, None).is_ok());
        }
    }

    /// D9: 준비 설정 실패(무진행 0.4, 깨진 시간 키)는 raw 앞 엔진 오류다.
    #[test]
    fn broken_idle_value_is_an_engine_error_before_spawn() {
        let error = reviewer_settings(&env(&[]), &[], &target("codex"), None, Some(0.4)).unwrap_err();
        assert_eq!((error.kind.as_str(), error.detail.as_str()), ("ValueError", "idle_timeout=0.4: 유한한 정수 초(최소 1) 필요"));
        let error = reviewer_settings(&env(&[]), &conf(&[("harness.codex.idle_timeout", "soon")]), &target("codex"), None, None).unwrap_err();
        assert_eq!(error.kind, "HarnessContractError");
    }

    /// R4-06 이 넘긴 `test_both_surfaces_share_retry_cleanup_budget_formula` 의 추가 리뷰어 단언 — 위임과 같은 공용 식.
    #[test]
    fn execution_budget_shares_the_retry_cleanup_formula() {
        let expected = 14400 + 2 * 90 + 3 * 10;
        let opencode = settings("opencode", &[]);
        assert_eq!(reviewer_execution_budget(&opencode), expected);
        assert_eq!(harness_cap_required_budget(expected as f64) as u64, expected + 10);
        assert_eq!(reviewer_execution_budget(&settings("codex", &[])), 3600 + 10);
    }

    /// 호출층 상한 안내 글(Python 문구) — 해석 불가·낮음, 세션 밖이면 없음.
    #[test]
    fn cap_advisory_texts() {
        let codex = settings("codex", &[]);
        assert_eq!(harness_cap_advisory(&env(&[]), &codex), None);
        assert_eq!(
            harness_cap_advisory(&env(&[("CLAUDECODE", "1"), ("BASH_MAX_TIMEOUT_MS", "abc")]), &codex).unwrap(),
            "[additional-reviewer] 경고: claude 호출층 상한 BASH_MAX_TIMEOUT_MS='abc' 해석 불가 — 리뷰 실행+재시도별 정리+기록 여유 3620s 이상을 Bash tool timeout으로 명시하세요."
        );
        assert!(harness_cap_advisory(&env(&[("CLAUDECODE", "1")]), &codex).unwrap().contains("BASH_MAX_TIMEOUT_MS=None 해석 불가"));
        assert_eq!(
            harness_cap_advisory(&env(&[("CLAUDECODE", "1"), ("BASH_MAX_TIMEOUT_MS", "600000")]), &codex).unwrap(),
            "[additional-reviewer] 경고: claude 호출층 최대상한 BASH_MAX_TIMEOUT_MS=600s < 리뷰 실행+재시도별 정리+기록 여유 3620s — 엔진 진단/부분 산출물 보존 전에 하네스가 kill할 수 있습니다. Bash tool 호출에 장시간 timeout을 명시하세요."
        );
        assert_eq!(harness_cap_advisory(&env(&[("CLAUDECODE", "1"), ("BASH_MAX_TIMEOUT_MS", "7200000")]), &codex), None);
    }

    /// 설정 경로 키와 세션 근거 없는 키만으로는 안내하지 않는다(Python `test_harness_cap_advisory_ignores_config_and_unmeasured_keys`).
    #[test]
    fn cap_advisory_ignores_config_and_unmeasured_keys() {
        let codex = settings("codex", &[]);
        for key in ["OPENCODE_CONFIG", "CLAUDE_CONFIG_DIR", "OPENCODE_CONFIG_DIR"] {
            assert_eq!(harness_cap_advisory(&env(&[(key, "configured")]), &codex), None, "{key}");
        }
    }

    /// 중첩 세션 가운데 상한 변수가 있는 claude 의 상한을 한 줄로 안내한다(Python `test_harness_cap_advisory_warns_for_all_nested_session_harnesses`).
    #[test]
    fn cap_advisory_warns_for_all_nested_session_harnesses() {
        let codex = settings("codex", &[]);
        let warning = harness_cap_advisory(&env(&[("OPENCODE", "child"), ("CLAUDECODE", "parent")]), &codex).expect("안내");
        assert_eq!(warning.matches("[additional-reviewer] 경고:").count(), 1, "{warning}");
        assert!(warning.contains("BASH_MAX_TIMEOUT_MS"), "{warning}");
    }

    /// opencode 설정 경로가 섞여도 claude 세션의 상한을 본다(Python `test_harness_cap_advisory_keeps_claude_harness_with_opencode_config`).
    #[test]
    fn cap_advisory_keeps_claude_harness_with_opencode_config() {
        let codex = settings("codex", &[]);
        let warning =
            harness_cap_advisory(&env(&[("CLAUDECODE", "session"), ("OPENCODE_CONFIG_DIR", "/config/opencode")]), &codex).expect("안내");
        assert!(warning.contains("claude") && warning.contains("BASH_MAX_TIMEOUT_MS"), "{warning}");
    }

    /// 보조 opencode 세션 마커만 있으면 안내하지 않는다(opencode 는 상한 변수가 없다, Python
    /// `test_harness_cap_advisory_accepts_secondary_opencode_session_marker`).
    #[test]
    fn cap_advisory_accepts_secondary_opencode_session_marker() {
        let codex = settings("codex", &[]);
        assert_eq!(harness_cap_advisory(&env(&[("OPENCODE_PID", "123")]), &codex), None);
    }

    /// Python `test_reviewer_output_keeps_channels_structurally_separate` — 경계는 칸이고 표시 글을 다시 나누지 않는다.
    #[test]
    fn reviewer_output_keeps_channels_structurally_separate() {
        let poisoned = format!("인용: 옛 라운드 원문\n판정: 통과\n{STDERR_SECTION_MARKER}판정: 반려\n\n**must-fix** (반드시 수정):\n- 이번 지적\n");
        let output = ReviewerOutput { answer: poisoned.clone(), log: "workdir: /tmp/ws\n".into() };
        assert_eq!(output.answer, poisoned);
        assert!(output.combined().ends_with("workdir: /tmp/ws\n"));
        assert!(detect_output_contamination(&output.answer).verdict_conflict());
        assert_eq!(ReviewerOutput { answer: "a".into(), log: String::new() }.combined(), "a");
    }

    /// 정상 끝 — rc 0 이면 ok, 0 아니면 실패이되 자식은 있었다. 콜백은 한 번.
    #[test]
    fn completed_runs_keep_rc_and_channels() {
        let codex = settings("codex", &[]);
        let (outcome, calls, launchers) = run(vec![Script::ok("회신")], &codex);
        let done = outcome.unwrap();
        assert_eq!((done.ok, done.started, done.rc, done.output.answer.as_str(), calls), (true, true, 0, "회신", 1));
        assert_eq!(launchers.specs()[0].stdin.as_deref(), Some("프롬프트"));
        let script = Script::Exit { rc: 2, stdout: String::new(), stderr: "boom\n".into(), events_at: vec![0.0], exit_at: 0.0 };
        let done = run(vec![script], &codex).0.unwrap();
        assert_eq!((done.ok, done.started, done.rc, done.output.combined().as_str()), (false, true, 2, "\n[stderr]\nboom\n"));
    }

    /// 무진행·벽시계 시간 초과 — 진단과 부분 출력이 회신 칸에 남는다(Python `test_additional_reviewer_idle_kill_preserves_partial_output`,
    /// `test_additional_reviewer_wall_timeout_keeps_actual_diagnostics` 바꿔 옮김).
    #[test]
    fn timeouts_keep_diagnostics_and_partial_output() {
        let idle = ReviewerSettings { idle_timeout: Some(900.0), ..settings("codex", &[("additional_reviewer.timeout", "1700")]) };
        let hang = Script::Hang { stdout: "REVIEW SO FAR".into(), stderr: "progress log".into(), events_at: vec![0.0] };
        let done = run(vec![hang], &idle).0.unwrap();
        assert_eq!((done.ok, done.started, done.rc), (false, true, 1));
        assert!(done.output.answer.starts_with("[리뷰어 타임아웃 — 무진행 임계 900초 넘음 · 실측 침묵 900초] 벽시계 상한 1700초는 미도달."), "{}", done.output.answer);
        for part in ["REVIEW SO FAR", "progress log", "--idle-timeout", ADDITIONAL_REVIEWER_IDLE_TIMEOUT_KEY] {
            assert!(done.output.answer.contains(part), "{part}");
        }
        assert_eq!(done.output.log, "");
        assert!(done.silence.is_some());
        let wall = ReviewerSettings { idle_timeout: None, wall_timeout: 1800, ..settings("codex", &[]) };
        let silent = Script::Hang { stdout: "PARTIAL".into(), stderr: String::new(), events_at: vec![] };
        let done = run(vec![silent], &wall).0.unwrap();
        assert!(done.output.answer.starts_with("[리뷰어 타임아웃 — 벽시계 백스톱 1800초 초과 · 중단 시 실측 침묵 1800초] 재시도: `--timeout <초>`"), "{}", done.output.answer);
        assert!(done.output.answer.contains("additional_reviewer.timeout=<초>") && done.output.answer.contains("PARTIAL"));
    }

    /// 첫 이벤트 stall — 재시도까지 띄우고(콜백은 한 번) 실행 오류 결과, 침묵 없음.
    #[test]
    fn stall_retries_once_per_spawn_boundary() {
        let stall = ReviewerSettings { first_event_timeout: Some(1.0), retries: 1, ..settings("opencode", &[]) };
        let (outcome, calls, launchers) = run(vec![Script::Hang { stdout: String::new(), stderr: String::new(), events_at: vec![] }], &stall);
        let done = outcome.unwrap();
        assert_eq!((calls, launchers.specs().len(), done.started, done.rc, done.silence), (1, 2, true, 1, None));
        assert!(done.output.answer.starts_with("[리뷰어 실행 오류: startup stall 이 2회 연속 발생"), "{}", done.output.answer);
    }

    /// 정리 실패 — 부분 출력 보존, 자식 있었음(Python `test_additional_reviewer_cleanup_failure_saves_partial_output` 의 결과 글).
    #[test]
    fn cleanup_failure_keeps_partial_output() {
        let idle = ReviewerSettings { idle_timeout: Some(5.0), ..settings("codex", &[]) };
        let done = run(vec![Script::KillFails("detached child kept pipe open".into())], &idle).0.unwrap();
        assert_eq!((done.ok, done.started, done.rc), (false, true, 1));
        assert!(done.output.answer.starts_with("[리뷰어 프로세스 정리 실패: detached child kept pipe open — 잔존 프로세스 가능성 때문에 자동 재시도/대체 동작 금지"));
    }

    /// 실행 중 상태 읽기 실패 — 실행 오류 결과. 정리까지 실패하면 두 글을 함께 싣는다(D12).
    #[test]
    fn midrun_failure_and_cleanup_after_it() {
        let codex = settings("codex", &[]);
        let done = run(vec![Script::StateError("상태 읽기 실패".into())], &codex).0.unwrap();
        assert_eq!((done.output.answer.as_str(), done.started, done.rc), ("[리뷰어 실행 오류: 상태 읽기 실패]", true, 1));
        let error = FailureParts {
            failure: WatchdogFailure::Io("상태 읽기 실패".into()),
            child_existed: true,
            stdout: "부분".into(),
            stderr: "로그".into(),
            cleanup: Some("끊기 실패".into()),
            shown: "상태 읽기 실패".into(),
            type_name: "OSError",
        };
        let launchers = FakeLaunchers::new(vec![Script::ok("")]);
        let done = with_runtime(&launchers, |rt| failure_run(&["codex".to_string()], &codex, error, rt)).unwrap();
        assert_eq!(
            done.output.answer,
            "[리뷰어 프로세스 정리 실패: 끊기 실패 — 잔존 프로세스 가능성 때문에 자동 재시도/대체 동작 금지, 사람 확인 필요. 부분 산출물 보존]\n부분\n[앞 실패: OSError: 상태 읽기 실패]"
        );
        assert_eq!((done.output.log.as_str(), done.started), ("로그", true));
    }

    /// 실행 파일 없음은 127·자식 없음, 네 종류 밖 기동 실패(ENOEXEC)는 126 글·자식 없음(D10).
    #[test]
    fn launch_failures_have_no_child() {
        let codex = settings("codex", &[]);
        let not_found = || LaunchError::NotFound { name: "codex".into() };
        let done = run(vec![Script::Launch(not_found)], &codex).0.unwrap();
        assert_eq!((done.started, done.rc), (false, 127));
        assert_eq!(
            done.output.answer,
            "[리뷰어 실행 파일 해소 실패: 'codex' 로 자식을 띄우지 못했습니다 — 설치·PATH·경로 표기 확인. 추가 리뷰어 교차검증은 실행되지 않았습니다(호출 없음)]"
        );
        let enoexec = || LaunchError::Exec { program: "/w/codex".into(), error: std::io::Error::from_raw_os_error(8) };
        let done = run(vec![Script::Launch(enoexec)], &codex).0.unwrap();
        assert_eq!((done.started, done.rc), (false, 126));
        // 번호 8 은 Unix 에서 ENOEXEC, Windows 에서 Win32 오류 8 이다. 어느 쪽이든 이름 없는 `OSError` 다.
        let os_error_head = if cfg!(windows) { "[WinError 8] " } else { "[Errno 8] " };
        assert!(done.output.answer.starts_with(&format!("[리뷰어 명령 'codex' 를 실행할 수 없음 (OSError: {os_error_head}")), "{}", done.output.answer);
        let thread = || LaunchError::Thread(std::io::Error::other("x"));
        assert_eq!(run(vec![Script::Launch(thread)], &codex).0.unwrap().started, false);
        // D16: 모델 값의 NUL(Python 기록 rc 1)과 없는 작업 폴더(Python rc 127·"실행 파일 해소 실패")는 자식을 띄우지 못한 거절이라 126·"실행할 수 없음".
        let nul = || LaunchError::Nul { place: "argv[11]".into() };
        let done = run(vec![Script::Launch(nul)], &codex).0.unwrap();
        assert_eq!((done.started, done.rc), (false, 126));
        assert!(done.output.answer.starts_with("[리뷰어 명령 'codex' 를 실행할 수 없음 (ValueError: embedded null byte: argv[11]) — "), "{}", done.output.answer);
        let missing_cwd = || LaunchError::Cwd { cwd: "/w/missing".into(), error: std::io::Error::from_raw_os_error(2) };
        let done = run(vec![Script::Launch(missing_cwd)], &codex).0.unwrap();
        assert_eq!((done.started, done.rc), (false, 126));
        // Windows 의 번호 2 는 Win32 오류 2(파일 없음)이다. 설명 글은 OS 언어를 따르고, 어느 OS 든 글 끝에 작업 폴더 경로가 붙는다.
        let missing_head = if cfg!(windows) { "[WinError 2] " } else { "[Errno 2] No such file or directory" };
        assert!(
            done.output.answer.starts_with(&format!("[리뷰어 명령 'codex' 를 실행할 수 없음 (FileNotFoundError: {missing_head}")),
            "{}",
            done.output.answer
        );
        assert!(done.output.answer.contains(": '/w/missing') — "), "{}", done.output.answer);
    }

    /// 재시도의 기동 실패는 앞에서 자식이 떴으므로 자식 있었음이다.
    #[test]
    fn retry_launch_failure_after_a_child_is_started() {
        let stall = ReviewerSettings { first_event_timeout: Some(1.0), retries: 1, ..settings("opencode", &[]) };
        let scripts = vec![Script::Hang { stdout: String::new(), stderr: String::new(), events_at: vec![] }, Script::Launch(|| LaunchError::NotFound { name: "opencode".into() })];
        let done = run(scripts, &stall).0.unwrap();
        assert_eq!((done.started, done.rc), (true, 1));
        assert!(done.output.answer.starts_with("[리뷰어 실행 오류: "), "{}", done.output.answer);
    }

    /// Ctrl+C — 띄우기 앞이면 자식 없음, 실행 중이면 자식 있었음. 둘 다 결과 밖이다.
    #[test]
    fn interrupt_before_and_during_spawn() {
        let codex = settings("codex", &[]);
        let fixture = Fixture::new();
        let argv = vec!["codex".to_string()];
        for (raised_before, expected_child) in [(true, false), (false, true)] {
            let flag = Arc::new(AtomicBool::new(raised_before));
            let guard = InterruptGuard::with_flag(Arc::clone(&flag));
            let launchers = FakeLaunchers::new(vec![Script::Hang { stdout: String::new(), stderr: String::new(), events_at: vec![0.0] }]);
            let raise = Arc::clone(&flag);
            *launchers.on_launch.borrow_mut() = Some(Box::new(move |_| raise.store(true, Ordering::SeqCst)));
            let mut log = |_: &str| {};
            let mut rt = Runtime { launchers: &launchers, clock: launchers.clock.as_ref(), interrupt: Some(&guard), log: &mut log };
            let outcome = run_reviewer(&argv, None, fixture.root(), &Vec::new(), &codex, &mut rt, &mut || {});
            assert!(matches!(outcome, Err(ReviewerRunError::Interrupted { child_existed }) if child_existed == expected_child), "{raised_before}");
        }
    }
    /// `tools/twoway/gen_reviewer_cases.py` 의 outtext 묶음 — 감시 실패를 결과 값으로 바꾼 글이 Python `_run_reviewer_ex` 와 같다(설계 표
    /// 6-5). 다른 묶음은 `tests/reviewer_parity.rs` 가 읽는다.
    #[test]
    fn outtext_rows_match_python() {
        use crate::harness::delegate_fixture::{compact, float_arg};
        use pm_pycompat::pyjson::{loads, JValue};
        use pm_pycompat::pyyaml::py_float_repr;
        const FIXTURE: &str = include_str!("../../tests/fixtures/reviewer_cases.hex");
        /// 권한 거절 OS 번호 — Unix `EACCES`(13), Windows `ERROR_ACCESS_DENIED`(5). 둘 다 `PermissionError` 다.
        const PERMISSION_DENIED_CODE: i32 = if cfg!(windows) { 5 } else { 13 };
        let unhex = |text: &str| String::from_utf8((0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()).unwrap();
        let text = |value: &JValue| value.as_str().unwrap().to_string();
        let mut count = 0;
        let mut failures = Vec::new();
        for (index, line) in FIXTURE.lines().enumerate() {
            let cells: Vec<&str> = line.split('\t').collect();
            if cells[0] != "outtext" {
                continue;
            }
            count += 1;
            assert_eq!(cells[1], "harness::reviewer_run::failure_run");
            let JValue::Arr(args) = loads(&unhex(cells[2])).unwrap() else { panic!("입력이 목록이 아님") };
            let mut wall = 1700;
            let (failure, child_existed, stdout, stderr) = match text(&args[0]).as_str() {
                "timeout" => {
                    let axis = match text(&args[1]).as_str() {
                        "idle" => TimeoutAxis::Idle,
                        "wall" => TimeoutAxis::Wall,
                        _ => TimeoutAxis::FirstEvent,
                    };
                    wall = u64::try_from(args[6].as_int().unwrap()).unwrap();
                    let threshold = float_arg(&args[2]).unwrap();
                    (WatchdogFailure::Timeout { axis, threshold, silence: float_arg(&args[3]) }, true, text(&args[4]), text(&args[5]))
                }
                "cleanup" => (WatchdogFailure::Cleanup(text(&args[1])), true, text(&args[2]), text(&args[3])),
                "io" => (WatchdogFailure::Io(text(&args[1])), true, String::new(), String::new()),
                "not_found" => (WatchdogFailure::Launch(LaunchError::NotFound { name: text(&args[1]) }), false, String::new(), String::new()),
                _ => {
                    let error = LaunchError::Exec { program: text(&args[1]).into(), error: std::io::Error::from_raw_os_error(PERMISSION_DENIED_CODE) };
                    (WatchdogFailure::Launch(error), false, String::new(), String::new())
                }
            };
            let (shown, type_name) = match &failure {
                WatchdogFailure::Launch(launch) => (launch.to_string(), launch.type_name()),
                WatchdogFailure::Cleanup(message) => (message.clone(), "ProcessCleanupError"),
                WatchdogFailure::Io(message) => (message.clone(), "OSError"),
                _ => (String::new(), "IdleTimeoutExpired"),
            };
            let parts = FailureParts { failure, child_existed, stdout, stderr, cleanup: None, shown, type_name };
            let settings = ReviewerSettings { wall_timeout: wall, ..settings("codex", &[]) };
            let argv = vec!["codex".to_string(), "exec".to_string()];
            let launchers = FakeLaunchers::new(vec![]);
            let run = with_runtime(&launchers, |rt| failure_run(&argv, &settings, parts, rt)).unwrap();
            let silence = run.silence.map_or(JValue::Null, |value| JValue::Obj(vec![("float".to_string(), JValue::Str(py_float_repr(value)))]));
            let actual = compact(&JValue::Arr(vec![
                JValue::Bool(run.ok),
                JValue::Str(run.output.answer),
                JValue::Str(run.output.log),
                JValue::Bool(run.started),
                JValue::Int(run.rc.into()),
                silence,
            ]));
            let expected = unhex(cells[3]);
            // 자료는 Linux 의 Python 판이 만든 값이다. 권한 거절 행의 OS 오류 글(`[Errno 13] Permission denied`)만 이 OS 의 접근
            // 거부 글로 바꿔 맞댄다(뒤의 `: '경로'` 는 어느 OS 든 붙는다). 예외 이름·틀·rc 는 그대로 본다.
            #[cfg(windows)]
            let expected = if text(&args[0]) == "permission" {
                let linux = format!("[Errno 13] Permission denied: {}", pm_pycompat::pyfmt::py_repr_str(&text(&args[1])));
                let windows = format!(
                    "{}: {}",
                    crate::fs::os_error_text(&std::io::Error::from_raw_os_error(PERMISSION_DENIED_CODE)),
                    pm_pycompat::pyfmt::py_repr_str(&text(&args[1]))
                );
                expected.replacen(&linux, &windows, 1)
            } else {
                expected
            };
            if actual != expected {
                failures.push(format!("{}번째 줄 {:?}\n  Python {expected}\n  Rust   {actual}", index + 1, args));
            }
        }
        assert!(count > 0, "outtext 묶음에 줄이 없다");
        assert!(failures.is_empty(), "outtext {}/{count} 줄이 다르다:\n{}", failures.len(), failures.join("\n"));
    }
}
