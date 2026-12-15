//! 위임 실행 흐름과 결과 수집 (Python `app/delegate_execute.py` 의 이 티켓 몫과 `delegate_prepare._refund_check_rejected_ticket_copy`).
//!
//! 시도 흐름(`execute_and_collect`)은 primary(재개면 재개 시도) → 재개의 확정된 실패면 새로 다시 한 번(쓰는 역할의 id 불일치는 멈춤) →
//! 인프라 실패이고 대체 하네스가 있으면 대체 하네스 한 번 → 결과 글이다. 실패 종료 글은 모두 `fail_loud` 를 지나 무음 대체 금지 안내가
//! 붙는다. 하네스 한 번은 R4-06 `run_attempt` 이다.
//!
//! Python 판과 다르게 가는 곳: 이어 가기 기록을 읽지 못하거나 칸 꼴이 다르면 새 세션으로 넘기지 않고 오류다(D8), 시도 중 Ctrl+C 는
//! traceback 이 아니라 값(`FlowEnd::Interrupted`)으로 올라와 명령이 한 줄 글과 종료 130 으로 끝낸다(D5). 하네스 감지 표와 상한 표는
//! R4-05 `HARNESS_SESSIONS` 한 표다.

use crate::ctx::Ctx;
use crate::delegate_collect::ClusterCollectOutcome;
use crate::delegate_copy_store::{CopyCwd, CopyError};
use crate::delegate_prepare::{abandon_ticket_copy, error_type_name, AbandonRequest};
use crate::delegate_prompt::with_round_copy_preamble;
use crate::env::Env;
use crate::harness::contract::{harness_supports_resume, is_resumable_session_id};
use crate::harness::delegate_env::max_declared_execution_path_budget;
use crate::harness::delegate_run::{
    classify_infrastructure_failure, extract_reply, py_format_g, resume_rerun_reason, run_attempt, timeout_result_summary, AttemptError,
    AttemptSpec, DelegateAttempt, RerunReason, RunResult, Runtime,
};
use crate::harness::watchdog::{CapAdvisoryText, HARNESS_SESSIONS};
use crate::out::Out;
use crate::paths::{display, resolve_lenient};
use crate::raw_output::{raw_records, raw_storage};
use pm_core::conf_schema::HARNESS_CHOICES;
use pm_core::delegate_errors::DelegateError;
use pm_core::delegate_rounds::{ClusterCopyPlan, TicketCopyPlan, ABANDON_ASSUME_DEAD_FLAG};
use pm_core::delegate_run_rules::{
    build_resume_change_payload, resume_unusable_reason, select_resume_record, ResumePlan, NO_SILENT_SUBSTITUTE_NOTE, RESUME_ATTEMPT,
    RESUME_FIELD_BASE_REV, RESUME_FIELD_MUST_FIX, RESUME_FIELD_SESSION_ID, RESUME_FIELD_TICKET, RESUME_FRESH_FALLBACK_ATTEMPT,
    RESUME_MUTATING_ROLES,
};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::home::Home;
use pm_core::review::INTERNAL_REVIEW_ROLE;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use pm_pycompat::pyjson::{py_repr_value, py_str_value, JValue};
use std::path::{Path, PathBuf};

const PRIMARY_ATTEMPT: &str = "primary";
const LOCAL_CONF_SOURCE: &str = "local-conf";
/// 기록 행 칸 꼴 오류의 종류 이름(Python 은 그 행을 조용히 빈 값으로 읽었다, D8).
const RECORD_SHAPE_ERROR: &str = "ValueError";

/// `fail_loud(message)` — 위임 실패 종료의 단일 출구. 글과 무음 대체 금지 안내를 표준 오류에 쓰고 종료 1 이다.
pub fn fail_loud(out: &Out, message: &str) -> Exit {
    out.err_line(&format!("{message}\n{NO_SILENT_SUBSTITUTE_NOTE}"));
    Exit::Rejected
}

/// `_local_conf_path(home)` — 해소된 PM 소유자의 local.conf 실경로.
pub fn local_conf_path(home: &Home) -> Result<PathBuf, EngineError> {
    resolve_lenient(&home.local_conf)
}

/// `_session_harnesses(env)` — 세션 표시 변수(비지 않은 값)가 있는 하네스(표 차례).
pub fn session_harnesses(env: &Env) -> Vec<&'static str> {
    HARNESS_SESSIONS
        .iter()
        .filter(|(_, session)| session.markers.iter().any(|marker| env.get_os(marker).is_some_and(|value| !value.is_empty())))
        .map(|(name, _)| *name)
        .collect()
}

/// `_session_harness(env)` — 세션 표시가 정확히 한 하네스와 맞을 때만 그 하네스.
pub fn session_harness(env: &Env) -> Option<&'static str> {
    match session_harnesses(env).as_slice() {
        [only] => Some(only),
        _ => None,
    }
}

/// `native_advisory(harness, role)` — 대상 하네스가 PM 하네스와 같으면 native 위임 규칙 안내 한 줄(막지 않음). 공개 하네스 밖은 None.
pub fn native_advisory(env: &Env, harness: &str, _role: &str) -> Option<String> {
    if !HARNESS_CHOICES.contains(&harness) {
        return None;
    }
    (session_harness(env) == Some(harness)).then(|| {
        format!(
            "[pm-delegate] target 하네스({harness}) == PM 하네스 — 설계·구현·리뷰·조사는 native 위임이 규칙이다(어댑터 스킬 카드 transport 절 · \
             advisory)."
        )
    })
}

/// `harness_cap_advisory(home, execution_budget=)` — 세션 안에서 부르면 호출층 상한(BASH_MAX_TIMEOUT_MS)이 이번 실행 예산과 선언 최악
/// 가운데 큰 값보다 낮을 때 안내. 세션 표시가 없으면 None.
pub fn harness_cap_advisory(ctx: &Ctx, execution_budget: u64) -> Result<Option<String>, EngineError> {
    if session_harnesses(ctx.env).is_empty() {
        return Ok(None);
    }
    let required = max_declared_execution_path_budget(&ctx.home, ctx.env)?.max(execution_budget);
    let missing = |harness: &str, key: &str, required: i64| {
        format!("[pm-delegate] 경고: {harness} 하네스 상한 {key} 미해소 — 엔진 최악 실행 경로+정리 여유 {required}s 이상으로 설정해야 하네스 선행 kill을 막습니다.")
    };
    let invalid = |harness: &str, key: &str, raw: Option<&str>, required: i64| {
        let shown = raw.map_or_else(|| "None".to_string(), py_repr_str);
        format!("[pm-delegate] 경고: {harness} 하네스 상한 {key}={shown} 해석 불가 — 유한한 정수 ms로 {required}s 이상 설정하세요.")
    };
    let low = |harness: &str, key: &str, cap: f64, required: i64| {
        format!(
            "[pm-delegate] 경고: {harness} 하네스 상한 {}s < 엔진 최악 실행 경로+정리 여유 {required}s — 엔진 무진행 진단/부분 산출물 보존 전에 하네스가 kill할 수 \
             있습니다. {key}를 최소 {}ms로 상향하세요.",
            py_format_g(cap),
            required * 1000
        )
    };
    let text = CapAdvisoryText { missing: Some(&missing), invalid: &invalid, low: &low };
    Ok(crate::harness::watchdog::harness_cap_advisory(ctx.env, required as f64, &text))
}

/// `_cwd_in_git_repo(cwd)` — `--cwd` 가 git 저장소 뿌리이거나 그 아래인가(`rev-parse --show-toplevel` 이 0 이고 출력이 있음). git 을
/// 띄우지 못한 실패는 "저장소 아님" 이 아니라 오류다(D3).
pub fn cwd_in_git_repo(git: &dyn crate::git::GitRunner, cwd: &Path) -> Result<bool, EngineError> {
    let output = git.run(cwd, &["rev-parse", "--show-toplevel"], &[], None)?;
    Ok(output.code == 0 && !py_strip(&output.stdout).is_empty())
}

/// `_resolve_timeout(home, args, conf, harness)` — 위임 turn 벽시계 백스톱(초). `--timeout` 이 이기고, 없으면 그 하네스 프로필의 벽시계
/// 값이다(깨진 설정 값은 R4-05 해소기의 오류).
pub fn resolve_timeout(home: &Home, cli_timeout: Option<u64>, conf: &[(String, String)], harness: &str) -> Result<u64, EngineError> {
    if let Some(timeout) = cli_timeout {
        return Ok(timeout);
    }
    let profile = crate::harness::delegate_env::harness_profile(home, harness, Some(conf))?;
    crate::harness::watchdog::normalize_timeout_number(profile.wall_timeout).ok_or_else(|| {
        EngineError::new(crate::harness::watchdog::TimeoutValueError::TYPE_NAME, format!("{harness} 벽시계 값이 정수 초가 아니다: {}", profile.wall_timeout))
    })
}

/// `_resume_unavailable(reason)` — 재사용 불가 사유 한 줄(막지 않음).
fn resume_unavailable(out: &Out, reason: &str) {
    out.err_line(&format!("세션 재사용 미적용: {reason} — fresh 스폰 + full payload 로 진행합니다."));
}

fn shape_error(record: &JValue, field: &str, expected: &str, value: &JValue) -> EngineError {
    EngineError::new(
        RECORD_SHAPE_ERROR,
        format!("raw 출력 기록 행 {} 의 {field} 칸이 {expected} 이 아니다: {}", py_str_value(record.get("id")), py_repr_value(value)),
    )
}

/// 글 칸 — 없거나 null 이면 None, 글이면 그 값, 그 밖은 꼴 오류(D8).
fn optional_text<'a>(record: &'a JValue, field: &str) -> Result<Option<&'a str>, EngineError> {
    match record.get(field) {
        None | Some(JValue::Null) => Ok(None),
        Some(JValue::Str(text)) => Ok(Some(text)),
        Some(other) => Err(shape_error(record, field, "글", other)),
    }
}

/// must_fix 칸 — 없거나 null 이면 빈 목록, 글 목록이면 그 값, 그 밖은 꼴 오류(D8).
fn must_fix_items(record: &JValue) -> Result<Vec<&str>, EngineError> {
    match record.get(RESUME_FIELD_MUST_FIX) {
        None | Some(JValue::Null) => Ok(Vec::new()),
        Some(JValue::Arr(items)) => items
            .iter()
            .map(|item| item.as_str().ok_or_else(|| shape_error(record, RESUME_FIELD_MUST_FIX, "글 목록", item)))
            .collect(),
        Some(other) => Err(shape_error(record, RESUME_FIELD_MUST_FIX, "글 목록", other)),
    }
}

/// `resolve_resume_plan(home, selector, harness=, role=, task_text=, output_dir=)` — `--resume-from` 을 확정된 재사용 한 건으로. 재개 미지원
/// 하네스, 기록 없음, 후보 없음, 세션 id 꼴 불일치는 안내 한 줄 뒤 None(새 세션). 기록이 없으면 잠금을 잡기 전에 끝낸다(미리보기 부작용
/// 없음). 기록을 읽지 못하거나 행의 칸 꼴이 다르면 오류다(D8).
pub fn resolve_resume_plan(
    ctx: &Ctx,
    selector: Option<&str>,
    harness: &str,
    role: &str,
    task_text: &str,
    output_dir: Option<&Path>,
) -> Result<Option<ResumePlan>, EngineError> {
    let Some(selector) = selector.filter(|value| !value.is_empty()) else { return Ok(None) };
    if !harness_supports_resume(harness) {
        resume_unavailable(ctx.out, &format!("{harness} 하네스는 재개 argv 가 미검증(선언표 미지원)"));
        return Ok(None);
    }
    let (_raw_dir, record_path) = raw_storage(&ctx.home, output_dir)?;
    if !crate::fs::is_file(&record_path)? {
        resume_unavailable(ctx.out, &format!("raw 출력 기록 없음({}) — 이 위치에 아직 위임 기록이 없음", display(&record_path)));
        return Ok(None);
    }
    let rows = raw_records(&record_path, false, true)?;
    let Some(record) = select_resume_record(&rows, selector, role, harness) else {
        let reason = resume_unusable_reason(&rows, selector, role, harness).unwrap_or_else(|| {
            format!("{} 의 성공 마감 위임 레코드(role={role}·harness={harness}) 없음 — 기록 보존 창 밖이거나 아직 없는 라운드", py_repr_str(selector))
        });
        resume_unavailable(ctx.out, &reason);
        return Ok(None);
    };
    let session = record.get(RESUME_FIELD_SESSION_ID);
    let Some(session_id) = session.and_then(JValue::as_str).filter(|value| is_resumable_session_id(value)) else {
        let shown = session.map_or_else(|| "None".to_string(), py_repr_value);
        resume_unavailable(ctx.out, &format!("레코드 {} 의 세션 id 형식 불일치({shown})", py_str_value(record.get("id"))));
        return Ok(None);
    };
    let items = must_fix_items(record)?;
    let base_rev = optional_text(record, RESUME_FIELD_BASE_REV)?;
    let ticket = optional_text(record, RESUME_FIELD_TICKET)?.filter(|value| !value.is_empty());
    Ok(Some(ResumePlan {
        session_id: session_id.to_string(),
        record_id: py_str_value(record.get("id")),
        change_prompt: build_resume_change_payload(&items, base_rev, task_text),
        ticket: ticket.map(str::to_string),
    }))
}

/// 하네스·모델·추론 강도.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub harness: String,
    pub model: String,
    pub reasoning: Option<String>,
}

/// `_execute_and_collect` 의 인자.
pub struct Execution<'a> {
    pub role: &'a str,
    pub primary: &'a Target,
    pub fallback: Option<&'a Target>,
    /// 설정된 대체 하네스를 이번 실행에서 쓰지 않는 사유(있으면 인프라 실패 때 그 사유를 알린다).
    pub fallback_skip: Option<&'a str>,
    pub cwd: &'a Path,
    pub prompt: &'a str,
    pub timeout: u64,
    pub fallback_timeout: u64,
    pub output_dir: Option<&'a Path>,
    pub local_conf_path: &'a Path,
    pub profile_source: &'a str,
    pub resume: Option<&'a ResumePlan>,
    pub ticket: Option<&'a str>,
    pub fresh_reason: Option<&'a str>,
    pub base_rev: Option<&'a str>,
    pub ticket_copy: Option<&'a TicketCopyPlan>,
    pub cluster_plan: Option<&'a ClusterCopyPlan>,
}

/// 시도 흐름의 끝 — 종료 코드, 또는 Ctrl+C(시도 중이면 그 시도의 raw, 띄우기 전이면 None).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FlowEnd {
    Exit(Exit),
    Interrupted { raw_path: Option<PathBuf> },
}

/// `_round_write_scope(ticket_copy, role)` — 라운드 준비가 있었던 리뷰 실행만 쓰기 자리(묶음 run-dir)를 연다.
fn round_write_scope<'a>(ticket_copy: Option<&'a TicketCopyPlan>, role: &str) -> Option<&'a Path> {
    ticket_copy.filter(|_| role == INTERNAL_REVIEW_ROLE).map(|plan| plan.cluster_run_dir.as_path())
}

/// 시도 하나의 바뀌는 값.
struct AttemptInput<'a> {
    target: &'a Target,
    prompt: String,
    timeout: u64,
    attempt: &'a str,
    primary_raw: Option<&'a Path>,
    profile_source: &'a str,
    resume_session_id: Option<&'a str>,
}

enum AttemptEnd {
    Done(Box<DelegateAttempt>),
    Failed(String),
    Interrupted(Option<PathBuf>),
}

fn attempt(ctx: &Ctx, run: &Execution, input: AttemptInput, rt: &mut Runtime) -> AttemptEnd {
    if rt.interrupt.is_some_and(|guard| guard.interrupted()) {
        return AttemptEnd::Interrupted(None);
    }
    let round_copy = run.ticket_copy.map(|plan| display(&plan.path));
    let spec = AttemptSpec {
        harness: &input.target.harness,
        model: &input.target.model,
        reasoning: input.target.reasoning.as_deref(),
        role: run.role,
        cwd: run.cwd,
        prompt: &input.prompt,
        timeout: input.timeout,
        output_dir: run.output_dir,
        attempt: input.attempt,
        primary_raw: input.primary_raw,
        local_conf_path: Some(run.local_conf_path),
        profile_source: input.profile_source,
        resume_session_id: input.resume_session_id,
        ticket: run.ticket,
        fresh_reason: run.fresh_reason,
        base_rev: run.base_rev,
        cluster_run_dir: round_write_scope(run.ticket_copy, run.role),
        run_id: run.ticket_copy.map(|plan| plan.run_id.as_str()),
        round_copy_path: round_copy.as_deref(),
    };
    match run_attempt(ctx, &spec, rt) {
        Ok(done) => AttemptEnd::Done(Box::new(done)),
        Err(AttemptError::Delegate(error)) => AttemptEnd::Failed(error.message().to_string()),
        Err(AttemptError::Engine(error)) => AttemptEnd::Failed(error.detail),
        Err(AttemptError::Interrupted { raw_path }) => AttemptEnd::Interrupted(Some(raw_path)),
    }
}

/// 시간 초과 결과의 종류·임계 한 줄(종류·임계가 없는 결과는 그 시도의 벽시계 값).
fn timeout_summary(result: &RunResult, timeout: u64) -> String {
    timeout_result_summary(result).unwrap_or_else(|| format!("벽시계 백스톱 {timeout}s"))
}

fn session_shown(session: Option<&str>) -> &str {
    session.filter(|value| !value.is_empty()).unwrap_or("없음")
}

/// `_execute_and_collect` — primary(·재개 실패 뒤 새로 다시·대체 하네스) 실행과 결과 글. 종료 코드는 0(회신) 또는 1(실패 글).
pub fn execute_and_collect(ctx: &Ctx, run: &Execution, rt: &mut Runtime) -> Result<FlowEnd, PmError> {
    let out = ctx.out;
    let wrap = |text: &str| with_round_copy_preamble(text, run.ticket_copy, run.cluster_plan);
    let first_prompt = wrap(run.resume.map_or(run.prompt, |resume| resume.change_prompt.as_str()));
    let first = AttemptInput {
        target: run.primary,
        prompt: first_prompt,
        timeout: run.timeout,
        attempt: if run.resume.is_some() { RESUME_ATTEMPT } else { PRIMARY_ATTEMPT },
        primary_raw: None,
        profile_source: run.profile_source,
        resume_session_id: run.resume.map(|resume| resume.session_id.as_str()),
    };
    let mut primary = match attempt(ctx, run, first, rt) {
        AttemptEnd::Done(done) => *done,
        AttemptEnd::Failed(text) => return Ok(FlowEnd::Exit(fail_loud(out, &format!("오류: 위임 실행 준비/raw 출력 기록 실패: {text}")))),
        AttemptEnd::Interrupted(raw_path) => return Ok(FlowEnd::Interrupted { raw_path }),
    };
    if let Some(resume) = run.resume {
        let rerun = resume_rerun_reason(&primary.result, primary.session_id.as_deref(), &resume.session_id);
        if let Some(reason) = rerun.filter(|_| classify_infrastructure_failure(&primary.result).is_none()) {
            if RESUME_MUTATING_ROLES.contains(&run.role) && reason == RerunReason::IdMismatch {
                return Ok(FlowEnd::Exit(fail_loud(
                    out,
                    &format!(
                        "오류: 세션 재사용 실패({}·{}) — 요청 {} · 회신 {}.\n  · 회신이 다른 세션에서 왔다. 이 실행이 이미 작업 트리나 라운드 파일을 고쳤을 수 있어 fresh \
                         재실행을 자동으로 하지 않는다(중복·충돌 기록 차단).\n  · 먼저 작업 트리(`git status` · `git diff`)와 이 역할의 라운드 파일을 확인한다. 남은 변경이 없으면 \
                         `--resume-from` 없이 같은 위임을 다시 부르고, 부분 적용이 있으면 그 상태를 반영해 프롬프트를 고쳐 부른다.\n  · resume raw: {}",
                        run.role,
                        reason.text(),
                        resume.session_id,
                        session_shown(primary.session_id.as_deref()),
                        display(&primary.raw_path)
                    ),
                )));
            }
            out.err_line(&format!(
                "세션 재사용 실패({}): 요청 {} · 회신 {} — fresh 스폰 + full payload 로 이 라운드를 1회 다시 실행합니다(적재 비용 1회 추가). resume raw: {}",
                reason.text(),
                resume.session_id,
                session_shown(primary.session_id.as_deref()),
                display(&primary.raw_path)
            ));
            let resume_raw = primary.raw_path.clone();
            let again = AttemptInput {
                target: run.primary,
                prompt: wrap(run.prompt),
                timeout: run.timeout,
                attempt: RESUME_FRESH_FALLBACK_ATTEMPT,
                primary_raw: Some(&resume_raw),
                profile_source: run.profile_source,
                resume_session_id: None,
            };
            primary = match attempt(ctx, run, again, rt) {
                AttemptEnd::Done(done) => *done,
                AttemptEnd::Failed(text) => return Ok(FlowEnd::Exit(fail_loud(out, &format!("오류: 위임 실행 준비/raw 출력 기록 실패: {text}")))),
                AttemptEnd::Interrupted(raw_path) => return Ok(FlowEnd::Interrupted { raw_path }),
            };
        }
    }
    let result = &primary.result;
    let raw_path = display(&primary.raw_path);
    let failure_class = classify_infrastructure_failure(result);
    if let (Some(class), None, Some(skip)) = (failure_class, run.fallback, run.fallback_skip) {
        out.err_line(&format!("대체 동작 안 함: 인프라 실패({})이지만 {skip}. 기존 fail-loud 로 진행한다.", class.text()));
    }
    if let (Some(class), Some(fallback)) = (failure_class, run.fallback) {
        return fallback_flow(ctx, run, &primary, class.text(), fallback, rt);
    }
    if result.timed_out {
        let summary = timeout_summary(result, run.timeout);
        return Ok(FlowEnd::Exit(fail_loud(out, &format!("오류: 위임 turn 타임아웃({summary}) — 프로세스그룹 종료. raw: {raw_path}"))));
    }
    if result.cleanup_failed {
        return Ok(FlowEnd::Exit(fail_loud(
            out,
            &format!(
                "오류: 위임 프로세스 정리 실패 — primary가 아직 살아 있을 수 있어 자동 대체 동작을 실행하지 않습니다(중복 실행·과금·worktree 동시 편집 차단). 사람 확인 \
                 필요. raw: {raw_path}"
            ),
        )));
    }
    if result.returncode != 0 {
        return Ok(FlowEnd::Exit(fail_loud(out, &format!("오류: 위임 하네스 실패(rc={}). raw: {raw_path}", result.returncode))));
    }
    let reply = if result.stdout.is_empty() {
        None
    } else {
        match extract_reply(&run.primary.harness, &result.stdout) {
            Ok(reply) => reply,
            Err(error) => return Ok(FlowEnd::Exit(fail_loud(out, &format!("오류: reply 추출 실패: {error}. raw: {raw_path}")))),
        }
    };
    let Some(reply) = reply.filter(|text| !py_strip(text).is_empty()) else {
        return Ok(FlowEnd::Exit(fail_loud(out, &format!("오류: 위임 reply 미추출(빈 출력·파싱 실패). raw: {raw_path}"))));
    };
    out.line(&reply);
    out.err_line(&format!("[pm-delegate] raw: {raw_path}"));
    Ok(FlowEnd::Exit(Exit::Success))
}

/// 인프라 실패의 대체 하네스 한 번(두 번째 대체 없음).
fn fallback_flow(ctx: &Ctx, run: &Execution, primary: &DelegateAttempt, class: &str, fallback: &Target, rt: &mut Runtime) -> Result<FlowEnd, PmError> {
    let out = ctx.out;
    let primary_raw = display(&primary.raw_path);
    out.err_line(&format!("대체 동작: {}→{}({}) — 사유: {class}", run.primary.harness, fallback.harness, fallback.model));
    out.err_line(&format!("대체 하네스 {}(model={}) 로 프롬프트 실행 중 (과금·1단 대체 동작).", fallback.harness, fallback.model));
    if let Some(advisory) = native_advisory(ctx.env, &fallback.harness, run.role) {
        out.err_line(&advisory);
    }
    let label = format!("fallback-from-{}:{class}", run.primary.harness);
    let input = AttemptInput {
        target: fallback,
        prompt: with_round_copy_preamble(run.prompt, run.ticket_copy, run.cluster_plan),
        timeout: run.fallback_timeout,
        attempt: &label,
        primary_raw: Some(&primary.raw_path),
        profile_source: LOCAL_CONF_SOURCE,
        resume_session_id: None,
    };
    let done = match attempt(ctx, run, input, rt) {
        AttemptEnd::Done(done) => *done,
        AttemptEnd::Failed(text) => {
            return Ok(FlowEnd::Exit(fail_loud(out, &format!("오류: 대체 동작 실행 준비/raw 출력 기록 실패: {text}. primary raw: {primary_raw}"))))
        }
        AttemptEnd::Interrupted(raw_path) => return Ok(FlowEnd::Interrupted { raw_path }),
    };
    let fallback_raw = display(&done.raw_path);
    let raws = format!("primary raw: {primary_raw} · fallback raw: {fallback_raw}");
    let result = &done.result;
    if result.timed_out {
        let summary = timeout_summary(result, run.fallback_timeout);
        return Ok(FlowEnd::Exit(fail_loud(out, &format!("오류: 대체 동작 위임 turn 타임아웃({summary}) — 두 번째 대체 동작 없음. {raws}"))));
    }
    if result.returncode != 0 {
        return Ok(FlowEnd::Exit(fail_loud(out, &format!("오류: 대체 하네스 실패(rc={}) — 두 번째 대체 동작 없음. {raws}", result.returncode))));
    }
    let reply = if result.stdout.is_empty() {
        None
    } else {
        match extract_reply(&fallback.harness, &result.stdout) {
            Ok(reply) => reply,
            Err(error) => return Ok(FlowEnd::Exit(fail_loud(out, &format!("오류: 대체 동작 reply 추출 실패: {error}. {raws}")))),
        }
    };
    let Some(reply) = reply.filter(|text| !py_strip(text).is_empty()) else {
        return Ok(FlowEnd::Exit(fail_loud(out, &format!("오류: 대체 동작 위임 reply 미추출(빈 출력·파싱 실패) — 두 번째 대체 동작 없음. {raws}"))));
    };
    out.line(&format!(
        "[pm-delegate] 실행 provenance: fallback={}(model={}) · primary={}(model={}) · 사유={class}",
        fallback.harness, fallback.model, run.primary.harness, run.primary.model
    ));
    out.line(&reply);
    out.err_line(&format!("[pm-delegate] {raws}"));
    Ok(FlowEnd::Exit(Exit::Success))
}

/// `_report_cluster_collect(outcomes)` — 묶음 돌려받기 결과를 자리마다 한 줄로. 거부가 하나라도 있으면 `묶음 돌려받기 거부 N건: …` 로
/// 실패한다(성공한 자리는 그대로).
pub fn report_cluster_collect(out: &Out, outcomes: &[ClusterCollectOutcome]) -> Result<(), DelegateError> {
    let mut refused: Vec<&str> = Vec::new();
    for outcome in outcomes {
        match &outcome.result {
            Err(refusal) => {
                refused.push(&outcome.ticket);
                out.err_line(&format!("오류: 위임 종료 ticket collect 거부: {}: {refusal}", outcome.ticket));
            }
            Ok(result) => out.err_line(&format!(
                "[pm-delegate] ticket collect: {} · sync_ready={} · copy={}",
                if result.changed { "applied" } else { "unchanged" },
                result.sync_ready,
                display(&outcome.copy)
            )),
        }
    }
    if refused.is_empty() {
        return Ok(());
    }
    Err(DelegateError::new(format!("묶음 돌려받기 거부 {}건: {}", refused.len(), refused.join(", "))))
}

/// `_delegation_collect_failure_message(exc, residue)` — 위임 끝 돌려받기 실패의 복구 안내.
pub fn delegation_collect_failure_message(error: &str, residue: &Path) -> String {
    format!(
        "오류: 위임 종료 ticket collect 실패 — board 라운드와 slot run-dir 을 그대로 보존했습니다. run-dir 을 진단한 뒤 같은 경로로 `ticket collect` 를 다시 \
         부르거나 새 prepare/위임으로 복구하세요. copy={} · {error}",
        display(residue)
    )
}

/// `_refund_check_rejected_ticket_copy(home, seat, cwd=)` — 넘김 전에 끝나는 길의 환불(`abandon --assume-dead`). 성공이면 결과 한 줄,
/// 실패면 다시 시도할 명령을 안내한 뒤 그 실패를 올린다.
pub fn refund_unhanded_copy(ctx: &Ctx, seat: &TicketCopyPlan, cwd: &CopyCwd) -> Result<(), PmError> {
    let request = AbandonRequest { copy: &seat.path, cwd, assume_dead: true, superseded_by: None, discard_reason: None };
    match abandon_ticket_copy(ctx, &request) {
        Ok(result) => {
            ctx.out.err_line(&format!(
                "[pm-delegate] 위임 이탈(거부/예외) 후 ticket 예약 환불: board_removed={} · run_dir_removed={} · converged={} · copy={}",
                result.board_removed,
                result.run_dir_removed,
                result.converged,
                display(&seat.path)
            ));
            Ok(())
        }
        Err(error) => {
            let cause = match &error {
                CopyError::Pm(PmError::Engine(engine)) => format!("{}: {}", engine.kind, engine.detail),
                other => format!("{}: {other}", error_type_name(other)),
            };
            ctx.out.err_line(&format!(
                "경고: 위임 이탈(거부/예외) 후 ticket 예약 환불 실패 — board 라운드·run-dir 이 잔류할 수 있습니다. 같은 정리를 `ticket abandon --copy {} --cwd {} \
                 {ABANDON_ASSUME_DEAD_FLAG}` 로 다시 시도하세요: {cause}",
                display(&seat.path),
                display(cwd.repo_root())
            ));
            Err(error.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delegate_prompt::tests::plan;
    use crate::git::scripted::ScriptedGit;
    use crate::harness::delegate_fixture::{FakeLaunchers, Fixture, Script};
    use crate::process::InterruptGuard;
    use pm_core::delegate_rounds::TicketCollectResult;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    const SESSION_ID: &str = "11111111-2222-4333-8444-555555555555";
    const OTHER_SESSION: &str = "11111111-2222-4333-8444-666666666666";

    fn env(pairs: &[(&str, &str)]) -> Env {
        Env::from_pairs(pairs.iter().map(|(name, value)| (name.to_string(), value.to_string())))
    }

    fn claude_wire(reply: &str, session: &str) -> String {
        format!(
            "{{\"type\": \"system\", \"subtype\": \"init\", \"session_id\": \"{session}\"}}\n{{\"type\": \"result\", \"result\": {}, \"session_id\": \"{session}\"}}",
            pm_pycompat::pyjson::dumps_str(reply)
        )
    }

    fn fail(rc: i32, stderr: &str) -> Script {
        Script::Exit { rc, stdout: String::new(), stderr: stderr.into(), events_at: vec![0.0], exit_at: 0.0 }
    }

    fn target(harness: &str, model: &str) -> Target {
        Target { harness: harness.into(), model: model.into(), reasoning: None }
    }

    /// 흐름 한 번의 자리 — 임시 홈, 작업 폴더, raw 폴더.
    struct Flow {
        fixture: Fixture,
        cwd: PathBuf,
        raw: PathBuf,
        conf: PathBuf,
    }

    impl Flow {
        fn new() -> Flow {
            let fixture = Fixture::new();
            let cwd = fixture.dir.path().join("cwd");
            std::fs::create_dir_all(&cwd).unwrap();
            let raw = fixture.dir.path().join("raw");
            let conf = fixture.home.local_conf.clone();
            Flow { fixture, cwd, raw, conf }
        }

        fn execution<'a>(&'a self, role: &'a str, primary: &'a Target) -> Execution<'a> {
            Execution {
                role,
                primary,
                fallback: None,
                fallback_skip: None,
                cwd: &self.cwd,
                prompt: "PROMPT",
                timeout: 60,
                fallback_timeout: 60,
                output_dir: Some(&self.raw),
                local_conf_path: &self.conf,
                profile_source: LOCAL_CONF_SOURCE,
                resume: None,
                ticket: None,
                fresh_reason: None,
                base_rev: None,
                ticket_copy: None,
                cluster_plan: None,
            }
        }

        fn run(&self, run: &Execution, launchers: &FakeLaunchers, interrupt: Option<&InterruptGuard>) -> FlowEnd {
            let git = ScriptedGit::new();
            let ctx = self.fixture.ctx(&git);
            let mut log = |_: &str| {};
            let mut rt = Runtime { launchers, clock: launchers.clock.as_ref(), interrupt, log: &mut log };
            execute_and_collect(&ctx, run, &mut rt).unwrap()
        }

        fn rows(&self) -> Vec<JValue> {
            raw_records(&self.raw.join("raw_outputs.json"), false, true).unwrap()
        }

        fn attempts(&self) -> Vec<String> {
            let mut rows: Vec<String> = self.rows().iter().map(|row| py_str_value(row.get("attempt"))).collect();
            rows.reverse();
            rows
        }
    }

    fn exit(code: Exit) -> FlowEnd {
        FlowEnd::Exit(code)
    }

    /// `test_successful_delegation_stdout_reply`·`test_successful_delegation_prints_no_substitute_note`.
    #[test]
    fn success_prints_the_reply_and_no_substitute_note() {
        let flow = Flow::new();
        let primary = target("claude", "opus");
        let launchers = FakeLaunchers::new(vec![Script::ok(&claude_wire("판정: 통과", SESSION_ID))]);
        assert_eq!(flow.run(&flow.execution("developer", &primary), &launchers, None), exit(Exit::Success));
        let err = flow.fixture.stderr();
        assert!(err.starts_with("[pm-delegate] raw: ") && !err.contains(NO_SILENT_SUBSTITUTE_NOTE), "{err}");
        assert_eq!(flow.attempts(), ["primary"]);
    }

    /// 실패 끝 갈래마다 무음 대체 금지 안내가 붙고 종료 1(`test_pm_delegate_no_silent_substitute.py` 일곱을 하나로, T4).
    #[test]
    fn every_failure_end_fails_loud_with_the_substitute_note() {
        let cases: Vec<(Script, &str)> = vec![
            (fail(2, "boom"), "오류: 위임 하네스 실패(rc=2). raw: "),
            (Script::ok(""), "오류: 위임 reply 미추출(빈 출력·파싱 실패). raw: "),
            (Script::ok("not json"), "오류: 위임 reply 미추출(빈 출력·파싱 실패). raw: "),
            (Script::Launch(|| crate::process::LaunchError::NotFound { name: "claude".into() }), "오류: 위임 하네스 실패(rc=127). raw: "),
            (Script::Hang { stdout: String::new(), stderr: String::new(), events_at: vec![] }, "오류: 위임 turn 타임아웃(벽시계 백스톱 60s"),
            (Script::KillFails("끊기 실패".into()), "오류: 위임 프로세스 정리 실패 — primary가 아직 살아 있을 수 있어"),
            (fail(1, "rate_limit_exceeded"), "오류: 위임 하네스 실패(rc=1). raw: "),
        ];
        for (script, head) in cases {
            let flow = Flow::new();
            flow.fixture.write_conf("harness.claude.idle_timeout=600\n");
            let primary = target("claude", "opus");
            let launchers = FakeLaunchers::new(vec![script]);
            assert_eq!(flow.run(&flow.execution("developer", &primary), &launchers, None), exit(Exit::Rejected), "{head}");
            let err = flow.fixture.stderr();
            assert!(err.contains(head), "{head}: {err}");
            assert!(err.ends_with(&format!("{NO_SILENT_SUBSTITUTE_NOTE}\n")), "{err}");
            assert_eq!(launchers.specs().len(), 1, "{head}: 대체 시도 없음");
        }
    }

    /// `test_quota_failure_loud_fallback_and_reply_provenance`·`test_fallback_raw_points_back_to_primary_raw`·
    /// `test_timeout_uses_configured_fallback`·`test_spawn_exception_uses_configured_fallback`.
    #[test]
    fn infrastructure_failure_runs_the_fallback_once_with_provenance() {
        let flow = Flow::new();
        let (primary, fallback) = (target("claude", "opus"), target("claude", "sonnet"));
        let launchers = FakeLaunchers::new(vec![fail(1, "rate_limit_exceeded"), Script::ok(&claude_wire("대체 회신", SESSION_ID))]);
        let run = Execution { fallback: Some(&fallback), ..flow.execution("developer", &primary) };
        assert_eq!(flow.run(&run, &launchers, None), exit(Exit::Success));
        let err = flow.fixture.stderr();
        assert!(err.starts_with("대체 동작: claude→claude(sonnet) — 사유: 한도/레이트리밋\n대체 하네스 claude(model=sonnet) 로 프롬프트 실행 중 (과금·1단 대체 동작).\n"), "{err}");
        assert!(err.contains("[pm-delegate] primary raw: ") && err.contains(" · fallback raw: "));
        assert_eq!(flow.attempts(), ["primary", "fallback-from-claude:한도/레이트리밋"]);
        let rows = flow.rows();
        assert_eq!(rows[0].get("model").and_then(JValue::as_str), Some("sonnet"));
    }

    /// `test_fallback_failure_stops_without_chain`·`test_declared_fallback_failure_has_no_second_substitute`·
    /// `test_fallback_timeout_message_uses_fallback_harness_value`.
    #[test]
    fn fallback_failure_stops_without_a_second_substitute() {
        let flow = Flow::new();
        let (primary, fallback) = (target("claude", "opus"), target("claude", "sonnet"));
        let launchers = FakeLaunchers::new(vec![fail(1, "rate_limit_exceeded"), fail(3, "x"), Script::ok("never")]);
        let run = Execution { fallback: Some(&fallback), ..flow.execution("developer", &primary) };
        assert_eq!(flow.run(&run, &launchers, None), exit(Exit::Rejected));
        assert!(flow.fixture.stderr().contains("오류: 대체 하네스 실패(rc=3) — 두 번째 대체 동작 없음. primary raw: "));
        assert_eq!(launchers.specs().len(), 2);
        let flow = Flow::new();
        let launchers = FakeLaunchers::new(vec![fail(1, "rate_limit_exceeded"), Script::Hang { stdout: String::new(), stderr: String::new(), events_at: vec![] }]);
        let run = Execution { fallback: Some(&fallback), fallback_timeout: 7, ..flow.execution("developer", &primary) };
        assert_eq!(flow.run(&run, &launchers, None), exit(Exit::Rejected));
        assert!(flow.fixture.stderr().contains("오류: 대체 동작 위임 turn 타임아웃(벽시계 백스톱 7s"), "{}", flow.fixture.stderr());
    }

    /// `test_cleanup_failure_preserves_partial_raw_and_forbids_fallback_e2e`·`test_write_role_unclassified_failure_keeps_the_generic_fail_loud`·
    /// `test_unknown_failure_does_not_fallback`·`test_completed_must_fix_does_not_fallback`·`test_cleanup_failure_forbids_configured_fallback`·
    /// `test_midrun_io_error_does_not_fallback`·`test_cli_full_override_skips_fallback_loudly`·`test_unconfigured_quota_keeps_existing_fail_loud`.
    #[test]
    fn unclassified_failures_and_skips_do_not_fall_back() {
        let (primary, fallback) = (target("claude", "opus"), target("claude", "sonnet"));
        for script in [fail(2, "boom"), Script::ok(&claude_wire("판정: 반려\n- must-fix", SESSION_ID)), Script::KillFails("x".into()), Script::StateError("io".into())] {
            let flow = Flow::new();
            let launchers = FakeLaunchers::new(vec![script, Script::ok(&claude_wire("대체", SESSION_ID))]);
            let run = Execution { fallback: Some(&fallback), ..flow.execution("developer", &primary) };
            flow.run(&run, &launchers, None);
            assert_eq!(launchers.specs().len(), 1);
        }
        let flow = Flow::new();
        let launchers = FakeLaunchers::new(vec![fail(1, "rate_limit_exceeded")]);
        let run = Execution { fallback_skip: Some("CLI 완전지정"), ..flow.execution("developer", &primary) };
        assert_eq!(flow.run(&run, &launchers, None), exit(Exit::Rejected));
        assert!(flow.fixture.stderr().starts_with("대체 동작 안 함: 인프라 실패(한도/레이트리밋)이지만 CLI 완전지정. 기존 fail-loud 로 진행한다.\n"));
    }

    fn resume_plan() -> ResumePlan {
        ResumePlan { session_id: SESSION_ID.into(), record_id: "rec-1".into(), change_prompt: "CHANGE".into(), ticket: Some("T-0001".into()) }
    }

    /// `test_mutating_role_resume_mismatch_fails_loud`(넷 역할)·`test_t0650_codex_rc0_session_id_mismatch_still_blocks_write_fresh`.
    #[test]
    fn mutating_role_resume_mismatch_fails_loud() {
        for role in RESUME_MUTATING_ROLES {
            let flow = Flow::new();
            let primary = target("claude", "opus");
            let plan = resume_plan();
            let launchers = FakeLaunchers::new(vec![Script::ok(&claude_wire("회신", OTHER_SESSION))]);
            let run = Execution { resume: Some(&plan), ..flow.execution(role, &primary) };
            assert_eq!(flow.run(&run, &launchers, None), exit(Exit::Rejected), "{role}");
            let err = flow.fixture.stderr();
            assert!(err.starts_with(&format!("오류: 세션 재사용 실패({role}·회신 세션 id 불일치) — 요청 {SESSION_ID} · 회신 {OTHER_SESSION}.\n")), "{err}");
            assert_eq!(launchers.specs().len(), 1);
            assert_eq!(flow.attempts(), ["resume"]);
        }
    }

    /// `test_id_mismatch_rerun_survives_for_the_unclassified_roles` — 라운드 파일을 쓰는 네 역할 밖(추가 리뷰어)의 id 불일치는 새로 다시 1회.
    #[test]
    fn unclassified_role_id_mismatch_reruns_fresh() {
        for role in ["additional-reviewer"] {
            let flow = Flow::new();
            let primary = target("claude", "opus");
            let plan = resume_plan();
            let launchers = FakeLaunchers::new(vec![Script::ok(&claude_wire("회신", OTHER_SESSION)), Script::ok(&claude_wire("다시", SESSION_ID))]);
            let run = Execution { resume: Some(&plan), ..flow.execution(role, &primary) };
            let end = flow.run(&run, &launchers, None);
            assert_eq!(end, exit(Exit::Success), "{role}: {}", flow.fixture.stderr());
            assert!(flow.fixture.stderr().starts_with("세션 재사용 실패(회신 세션 id 불일치): 요청 "), "{}", flow.fixture.stderr());
            assert_eq!(flow.attempts(), ["resume", "fresh-after-resume-mismatch"]);
        }
    }

    /// `test_resume_failure_without_reply_falls_back_to_full_payload`·`test_a_confirmed_missing_session_still_reruns`·`test_t0650_codex_0147_missing_rollout_reruns_fresh_for_write_and_read`·
    /// `test_resume_round_sends_change_on_the_reused_session`·`test_resume_success_is_session_identity_not_rc`.
    #[test]
    fn confirmed_missing_session_reruns_fresh_with_the_full_payload() {
        let flow = Flow::new();
        let primary = target("claude", "opus");
        let plan = resume_plan();
        let launchers = FakeLaunchers::new(vec![fail(1, "No conversation found with session ID: x"), Script::ok(&claude_wire("회신", SESSION_ID))]);
        let run = Execution { resume: Some(&plan), ..flow.execution("architect", &primary) };
        assert_eq!(flow.run(&run, &launchers, None), exit(Exit::Success));
        assert!(flow.fixture.stderr().starts_with(&format!("세션 재사용 실패(재개 대상 세션 없음): 요청 {SESSION_ID} · 회신 없음 — fresh 스폰")));
        assert_eq!(flow.attempts(), ["resume", "fresh-after-resume-mismatch"]);
        let specs = launchers.specs();
        assert_eq!(specs[0].stdin.as_deref(), Some("CHANGE"));
        assert_eq!(specs[1].stdin.as_deref(), Some("PROMPT"));
        assert!(specs[0].argv.iter().any(|arg| arg == SESSION_ID) && !specs[1].argv.iter().any(|arg| arg == SESSION_ID));
    }

    /// `test_infrastructure_failure_goes_to_fallback_without_a_fresh_rerun`·`test_unclassified_failure_after_send_is_not_rerun`·
    /// `test_a_clean_completion_without_an_observed_id_is_not_rerun`·`test_write_role_infrastructure_failure_is_not_a_resume_failure`.
    #[test]
    fn resume_infrastructure_or_unclassified_failure_is_not_rerun() {
        let (primary, fallback) = (target("claude", "opus"), target("claude", "sonnet"));
        let plan = resume_plan();
        let flow = Flow::new();
        let launchers = FakeLaunchers::new(vec![fail(1, "rate_limit_exceeded"), Script::ok(&claude_wire("대체", SESSION_ID))]);
        let run = Execution { resume: Some(&plan), fallback: Some(&fallback), ..flow.execution("developer", &primary) };
        assert_eq!(flow.run(&run, &launchers, None), exit(Exit::Success));
        assert_eq!(flow.attempts(), ["resume", "fallback-from-claude:한도/레이트리밋"]);
        for script in [fail(2, "boom"), Script::ok("{\"type\": \"result\", \"result\": \"r\"}")] {
            let flow = Flow::new();
            let launchers = FakeLaunchers::new(vec![script]);
            let run = Execution { resume: Some(&plan), ..flow.execution("developer", &primary) };
            flow.run(&run, &launchers, None);
            assert_eq!(launchers.specs().len(), 1);
        }
    }

    /// 깃발이 선 뒤에는 시도를 띄우지 않는다(띄우기 전 Ctrl+C). 시도 중 Ctrl+C 는 그 시도의 raw 와 함께 올라온다.
    #[test]
    fn interrupt_flag_stops_before_and_during_an_attempt() {
        let flow = Flow::new();
        let primary = target("claude", "opus");
        let flag = Arc::new(AtomicBool::new(true));
        let guard = InterruptGuard::with_flag(Arc::clone(&flag));
        let launchers = FakeLaunchers::new(vec![Script::ok(&claude_wire("x", SESSION_ID))]);
        assert_eq!(flow.run(&flow.execution("developer", &primary), &launchers, Some(&guard)), FlowEnd::Interrupted { raw_path: None });
        assert!(launchers.specs().is_empty());
        let flow = Flow::new();
        flag.store(false, std::sync::atomic::Ordering::SeqCst);
        let launchers = FakeLaunchers::new(vec![Script::Hang { stdout: String::new(), stderr: String::new(), events_at: vec![] }]);
        let raised = Arc::clone(&flag);
        *launchers.on_launch.borrow_mut() = Some(Box::new(move |_| raised.store(true, std::sync::atomic::Ordering::SeqCst)));
        let FlowEnd::Interrupted { raw_path: Some(raw) } = flow.run(&flow.execution("developer", &primary), &launchers, Some(&guard)) else {
            panic!("시도 중 중단이어야 한다")
        };
        assert!(raw.starts_with(&flow.raw));
        assert!(matches!(flow.rows()[0].get("finished_at"), None | Some(JValue::Null)));
    }

    /// 모든 시도가 같은 사본 안내와 run id·사본 경로를 싣는다(`test_cross_delegation_binds_run_id_and_copy_to_its_delegate_rounds_reservation`·
    /// `test_resume_mismatch_fresh_rerun_binds_the_ticket_copy_run_id`·`test_infra_fallback_attempt_binds_the_ticket_copy_run_id`·
    /// `test_codex_reviewer_opens_the_whole_cluster_run_dir`).
    #[test]
    fn every_attempt_binds_the_copy_and_reviewers_get_the_cluster_run_dir() {
        let flow = Flow::new();
        let (primary, fallback) = (target("claude", "opus"), target("claude", "sonnet"));
        let seat = plan(&flow.cwd, "T-0001", "code-reviewer", "", None);
        let launchers = FakeLaunchers::new(vec![fail(1, "rate_limit_exceeded"), Script::ok(&claude_wire("회신", SESSION_ID))]);
        let run = Execution { fallback: Some(&fallback), ticket_copy: Some(&seat), ..flow.execution("code-reviewer", &primary) };
        assert_eq!(flow.run(&run, &launchers, None), exit(Exit::Success));
        let note = crate::delegate_prompt::round_copy_preamble(Some(&seat), None).unwrap();
        for spec in launchers.specs() {
            assert!(spec.stdin.as_deref().unwrap().contains(&format!("{note}\n\nPROMPT")), "{:?}", spec.stdin);
        }
        for row in flow.rows() {
            assert_eq!(row.get("run_id").and_then(JValue::as_str), Some(seat.run_id.as_str()));
            assert_eq!(row.get("copy").and_then(JValue::as_str), Some(display(&seat.path).as_str()));
        }
    }

    fn resume_fixture(rows: &str) -> Flow {
        let flow = Flow::new();
        std::fs::create_dir_all(&flow.raw).unwrap();
        std::fs::write(flow.raw.join("raw_outputs.json"), rows).unwrap();
        flow
    }

    fn resolve(flow: &Flow, selector: Option<&str>, harness: &str) -> Result<Option<ResumePlan>, EngineError> {
        let git = ScriptedGit::new();
        let ctx = flow.fixture.ctx(&git);
        resolve_resume_plan(&ctx, selector, harness, "developer", "TASK", Some(&flow.raw))
    }

    fn record(extra: &str) -> String {
        format!(
            r#"{{"version": 1, "records": [{{"id": "rec-1", "surface": "delegate", "harness": "claude", "model": "opus", "role": "developer", "raw_path": "/r", "attempt": "primary", "pid": 1, "started_at": "2026-12-01T00:00:00+00:00", "finished_at": "2026-12-01T00:01:00+00:00", "rc": 0, "elapsed_sec": 1.0, "silence_sec": null, "reply_extracted": true, "ticket": "T-0001", "session_id": "{SESSION_ID}"{extra}}}]}}"#
        )
    }

    /// `test_resume_round_record_inherits_the_ticket`·`test_record_id_selector_resume_also_inherits_the_ticket`·
    /// `test_base_rev_comes_from_the_prerun_worktree_capture` — 티켓·기록 id 지시자 모두 같은 계획, 바뀐 부분 문단, 상속 티켓.
    #[test]
    fn resume_plan_reads_the_latest_record_by_ticket_or_id() {
        let flow = resume_fixture(&record(r#", "base_rev": "abc", "must_fix_items": ["고쳐라"]"#));
        for selector in ["T-0001", "rec-1"] {
            let plan = resolve(&flow, Some(selector), "claude").unwrap().unwrap();
            assert_eq!((plan.session_id.as_str(), plan.record_id.as_str(), plan.ticket.as_deref()), (SESSION_ID, "rec-1", Some("T-0001")));
            assert_eq!(plan.change_prompt, build_resume_change_payload(&["고쳐라"], Some("abc"), "TASK"));
        }
        assert_eq!(resolve(&flow, None, "claude").unwrap(), None);
        assert_eq!(resolve(&flow, Some(""), "claude").unwrap(), None);
    }

    /// `test_unsupported_harness_stays_fresh_and_loud`·`test_absent_record_is_reported_before_any_lock_is_taken`·
    /// `test_resume_dry_run_leaves_no_trace_on_a_fresh_tree`·`test_missing_candidate_falls_back_to_fresh_with_notice`·
    /// `test_resume_resolution_surfaces_the_unusable_reason`·`test_corrupt_session_id_never_reaches_argv`.
    #[test]
    fn resume_plan_notices_and_goes_fresh() {
        let flow = Flow::new();
        assert_eq!(resolve(&flow, Some("T-0001"), "opencode").unwrap(), None);
        assert_eq!(resolve(&flow, Some("T-0001"), "claude").unwrap(), None);
        let err = flow.fixture.stderr();
        assert!(err.starts_with("세션 재사용 미적용: opencode 하네스는 재개 argv 가 미검증(선언표 미지원) — fresh 스폰 + full payload 로 진행합니다.\n"), "{err}");
        assert!(err.contains("세션 재사용 미적용: raw 출력 기록 없음("));
        assert!(!flow.raw.exists(), "기록이 없으면 잠금·폴더를 만들지 않는다");
        let none = resume_fixture(&record(""));
        assert_eq!(resolve(&none, Some("T-0099"), "claude").unwrap(), None);
        assert!(none.fixture.stderr().contains("세션 재사용 미적용: 'T-0099' 의 성공 마감 위임 레코드(role=developer·harness=claude) 없음"));
        let mismatched = resume_fixture(&record(r#", "resume_matched": false"#));
        assert_eq!(resolve(&mismatched, Some("T-0001"), "claude").unwrap(), None);
        assert!(mismatched.fixture.stderr().contains("세션 불일치로 끝난 라운드다(resume_matched=false)"));
        let corrupt = resume_fixture(&record("").replace(SESSION_ID, "not-a-uuid"));
        assert_eq!(resolve(&corrupt, Some("T-0001"), "claude").unwrap(), None);
        assert!(corrupt.fixture.stderr().contains("세션 재사용 미적용: 레코드 rec-1 의 세션 id 형식 불일치('not-a-uuid')"), "{}", corrupt.fixture.stderr());
    }

    /// D8: 이어 가기 기록을 읽지 못하거나 칸 꼴이 다르면 새 세션으로 넘기지 않고 오류다. 칸이 없거나 null 이면 없음이다.
    #[test]
    fn damaged_resume_record_is_an_error() {
        let broken = resume_fixture("{not json");
        assert!(resolve(&broken, Some("T-0001"), "claude").is_err());
        for (extra, field) in [(r#", "must_fix_items": "x""#, "must_fix_items"), (r#", "must_fix_items": [1]"#, "must_fix_items"), (r#", "base_rev": 5"#, "base_rev")] {
            let flow = resume_fixture(&record(extra));
            let error = resolve(&flow, Some("T-0001"), "claude").unwrap_err();
            assert_eq!(error.kind, "ValueError");
            assert!(error.detail.starts_with(&format!("raw 출력 기록 행 rec-1 의 {field} 칸이 ")), "{}", error.detail);
        }
        let nulls = resume_fixture(&record(r#", "must_fix_items": null, "base_rev": null"#).replace(r#""ticket": "T-0001""#, r#""ticket": """#));
        let plan = resolve(&nulls, Some("rec-1"), "claude").unwrap().unwrap();
        assert_eq!(plan.ticket, None);
    }

    /// `test_native_advisory_*` 아홉과 `test_cross_review_with_the_pm_harness_states_the_native_rule`.
    #[test]
    fn native_advisory_follows_measured_session_markers() {
        let advisory = |pairs: &[(&str, &str)], harness: &str| native_advisory(&env(pairs), harness, "code-reviewer");
        assert!(advisory(&[("CODEX_THREAD_ID", "t")], "codex").unwrap().starts_with("[pm-delegate] target 하네스(codex) == PM 하네스 — "));
        assert!(advisory(&[("CODEX_CI", "1")], "codex").is_some());
        assert!(advisory(&[("OPENCODE", "1")], "opencode").is_some() && advisory(&[("OPENCODE_PID", "9")], "opencode").is_some());
        assert!(advisory(&[("CLAUDECODE", "1"), ("OPENCODE_CONFIG_DIR", "/x")], "claude").is_some());
        assert_eq!(advisory(&[("OPENCODE_CONFIG_DIR", "/x"), ("CLAUDE_CODE_SESSION_ID", "s"), ("OPENCODE_CONFIG", "c")], "opencode"), None);
        assert_eq!(advisory(&[("CLAUDECODE", "1"), ("OPENCODE", "1")], "claude"), None);
        assert_eq!(advisory(&[("CLAUDECODE", "1")], "codex"), None);
        assert_eq!(advisory(&[("CLAUDECODE", "1")], "bogus"), None);
        assert_eq!(advisory(&[("CLAUDECODE", "")], "claude"), None);
        assert_eq!(session_harnesses(&env(&[("CODEX_CI", "1"), ("CLAUDECODE", "1")])), ["codex", "claude"]);
        assert_eq!(session_harness(&env(&[("CODEX_CI", "1")])), Some("codex"));
    }

    /// `test_runtime_harness_cap_*` 여섯 — 세션 표시가 있을 때만, 상한이 낮거나 없거나 깨지면 안내, opencode 는 상한 변수가 없다.
    #[test]
    fn harness_cap_advisory_is_loud_only_inside_a_session() {
        let fixture = Fixture::new();
        let git = ScriptedGit::new();
        let advise = |pairs: &[(&str, &str)], budget: u64| {
            let environment = env(pairs);
            let ctx = Ctx { env: &environment, ..fixture.ctx(&git) };
            harness_cap_advisory(&ctx, budget).unwrap()
        };
        assert_eq!(advise(&[], 10), None);
        let missing = advise(&[("CLAUDECODE", "1")], 10).unwrap();
        assert!(missing.starts_with("[pm-delegate] 경고: claude 하네스 상한 BASH_MAX_TIMEOUT_MS 미해소 — 엔진 최악 실행 경로+정리 여유 "), "{missing}");
        let low = advise(&[("CLAUDECODE", "1"), ("BASH_MAX_TIMEOUT_MS", "1000")], 10).unwrap();
        assert!(low.starts_with("[pm-delegate] 경고: claude 하네스 상한 1s < 엔진 최악 실행 경로+정리 여유 "), "{low}");
        assert!(advise(&[("CLAUDECODE", "1"), ("BASH_MAX_TIMEOUT_MS", "abc")], 10).unwrap().contains("BASH_MAX_TIMEOUT_MS='abc' 해석 불가"));
        assert_eq!(advise(&[("CLAUDECODE", "1"), ("BASH_MAX_TIMEOUT_MS", "999999999")], 10), None);
        let big = advise(&[("CLAUDECODE", "1"), ("BASH_MAX_TIMEOUT_MS", "999999999")], 2_000_000).unwrap();
        assert!(big.contains("2000010s"), "{big}");
        assert_eq!(advise(&[("OPENCODE", "1")], 10), None);
        assert_eq!(advise(&[("CLAUDE_CODE_ENTRYPOINT", "cli"), ("OPENCODE_CONFIG_DIR", "/x")], 10), None);
    }

    /// `test_a_refused_seat_collect_does_not_pass_as_success` — 묶음 돌려받기는 자리마다 한 줄, 거부가 있으면 실패.
    #[test]
    fn cluster_collect_report_fails_on_any_refusal() {
        let (out, err) = crate::board_git::testhome::captured();
        let ok = ClusterCollectOutcome { ticket: "T-0001".into(), copy: PathBuf::from("/c/1"), result: Ok(TicketCollectResult { changed: true, sync_ready: true }) };
        let refused = ClusterCollectOutcome { ticket: "T-0002".into(), copy: PathBuf::from("/c/2"), result: Err(DelegateError::new("링크")) };
        let error = report_cluster_collect(&out, &[ok, refused]).unwrap_err();
        assert_eq!(error.message(), "묶음 돌려받기 거부 1건: T-0002");
        assert_eq!(err.text(), "[pm-delegate] ticket collect: applied · sync_ready=true · copy=/c/1\n오류: 위임 종료 ticket collect 거부: T-0002: 링크\n");
        assert!(report_cluster_collect(&out, &[]).is_ok());
        let message = delegation_collect_failure_message("이유", Path::new("/c"));
        assert!(message.starts_with("오류: 위임 종료 ticket collect 실패 — board 라운드와 slot run-dir 을 그대로 보존했습니다.") && message.ends_with("copy=/c · 이유"));
    }

    /// `test_delegate_wall_timeout_resolution_is_per_harness`·`test_fallback_uses_its_own_harness_budget` — `--timeout` 이 이기고, 없으면
    /// 하네스마다 자기 벽시계 값(설정 덮어쓰기 포함). `test_conf_delegate_timeout_failsoft` 를 바꿔 옮김: 깨진 값은 기본값이 아니라 오류.
    #[test]
    fn wall_timeout_resolution_is_per_harness() {
        let fixture = Fixture::new();
        let conf = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>();
        assert_eq!(resolve_timeout(&fixture.home, Some(7), &conf(&[]), "codex").unwrap(), 7);
        assert_eq!(resolve_timeout(&fixture.home, None, &conf(&[]), "codex").unwrap(), 3600);
        assert_eq!(resolve_timeout(&fixture.home, None, &conf(&[]), "opencode").unwrap(), 14400);
        assert_eq!(resolve_timeout(&fixture.home, None, &conf(&[("harness.claude.wall_timeout", "120")]), "claude").unwrap(), 120);
        assert_eq!(resolve_timeout(&fixture.home, None, &conf(&[("harness.claude.wall_timeout", "120")]), "codex").unwrap(), 3600);
        assert!(resolve_timeout(&fixture.home, None, &conf(&[("delegate.timeout", "abc")]), "codex").is_err());
    }

    /// `test_cwd_in_git_repo_unit` 를 바꿔 옮김(D3): 저장소 안은 참, 밖은 거짓, git 을 띄우지 못하면 오류.
    #[test]
    fn cwd_in_git_repo_reads_the_top_level() {
        use crate::board_git::testhome::sh;
        let fixture = Fixture::new();
        let repo = fixture.dir.path().join("repo");
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        sh(&fixture.env, &repo, &["init", "-q"]);
        let mut pairs: Vec<(std::ffi::OsString, std::ffi::OsString)> =
            fixture.env.iter().map(|(name, value)| (name.to_os_string(), value.to_os_string())).collect();
        pairs.push(("GIT_CEILING_DIRECTORIES".into(), fixture.dir.path().as_os_str().to_os_string()));
        let ceiling = Env::from_pairs(pairs);
        let git = crate::git::RealGit::new(&ceiling).unwrap();
        assert!(cwd_in_git_repo(&git, &repo.join("sub")).unwrap());
        let plain = fixture.dir.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert!(!cwd_in_git_repo(&git, &plain).unwrap());
        let missing = Env::from_pairs([("PATH", fixture.dir.path().join("nothing").into_os_string())]);
        let none = crate::git::RealGit::new(&missing).unwrap();
        assert!(cwd_in_git_repo(&none, &repo).is_err());
    }

    #[test]
    fn fail_loud_appends_the_substitute_note() {
        let (out, err) = crate::board_git::testhome::captured();
        assert_eq!(fail_loud(&out, "오류: x"), Exit::Rejected);
        assert_eq!(err.text(), format!("오류: x\n{NO_SILENT_SUBSTITUTE_NOTE}\n"));
    }
}
