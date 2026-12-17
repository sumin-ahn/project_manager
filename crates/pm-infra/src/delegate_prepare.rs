//! 위임 라운드 사본 준비와 놓기 (Python `app/delegate_prepare.py` 의 `prepare_ticket_copy`·`prepare_cluster_copy`·
//! `abandon_ticket_copy` 와 R4-03 에서 받은 `cluster_store.ticket_cluster_from_text`).
//!
//! 준비는 거절 판정을 모두 board 예약 앞에 둔다. board 잠금 두 번(상태 읽기, 다시 확인과 예약) 사이에 run-dir 을 만들고 빈 양식을
//! 그리며, 예약은 멤버 전부를 다시 확인한 같은 잠금 안에서만 한다. 그다음 사본을 깔고 위임 라운드 기록 행을 덧붙이고, 정식 티켓의
//! 새 빈 양식이 있으면 board 동기를 한 번 부른다(board 잠금 밖).
//!
//! 놓기는 되돌릴 수 없는 삭제를 마지막에 두고 앞을 모두 멱등 기록으로 만든다(다시 실행은 남은 일을 끝낸다).
//! `_refund_check_rejected_ticket_copy` 는 R4-09 가 옮긴다.

use crate::board_git;
use crate::clock::{iso_utc_auto, today_local};
use crate::cluster_store::cluster_live_members;
use crate::ctx::Ctx;
use crate::delegate_copy_git::cluster_git;
use crate::delegate_copy_store::{
    abandon_liveness_problem, append_record, assert_slot_run_dir_chain_is_plain, assert_ticket_copy_root_ignored, board_relative_path,
    delegate_round_record, expected_slot_round_path, lexists, pm_home_root, prune_empty_run_dir, read_board_round_text,
    read_slot_round_text, recorded_discard_reason, reopen_refusal, required_ordinal, reserved_round_residue, reserved_round_residue_unrecorded,
    row_ordinal, row_text, same_lexical_path, secure_machine_dir, set_key, write_exclusive_file, CopyCwd, CopyError, DirHandle, COPY_FILE_MODE,
    COPY_INPUT_MODE, RUN_DIR_LABEL,
};
use crate::delegate_records::{cluster_run_relative_dir, is_valid_cluster_id, path_parts, row_ticket_relative_dir, ticket_run_relative_dir, valid_discard_reason, TICKET_COPY_ROLES};
use crate::fs::{board_lock, force_rmtree, read_bytes, utf8_error_message, FsError};
use crate::paths::{display, resolve_lenient, tickets_dir};
use crate::review_evidence::{architect_tests_from_rounds, delegate_verification};
use crate::round_maintenance::rounds_mutation_sync_paths;
use crate::round_store::{reopen_round, reopen_round_locked, replace_round, reserve_round_locked};
use crate::stores::{load_rounds, RoundsLoadError};
use crate::ticket_store::{find_ticket_exact, load_cluster};
use pm_core::delegate_rounds::{
    cluster_budget_refusal, cluster_record_absent, cluster_round_sequence, ClusterCopyPlan, TicketAbandonResult, TicketCopyPlan,
    ABANDON_DISCARD_REASON_FLAG, ABANDON_SUPERSEDED_BY_FLAG, BASE_REV_ROLES, TICKET_COPY_ROUNDS_DIRNAME,
    TICKET_COPY_SPEC_NAME, TICKET_PREPARE_STATUSES,
};
use pm_core::cluster_rules::ticket_cluster;
use pm_core::delegate_errors::DelegateError;
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::markdown_text::normalized_newlines;
use pm_core::review::{ADDITIONAL_REVIEWER_ROLE, REVIEW_ROLES};
use pm_core::review_contract::{round_text_with_refused_marker, round_text_without_refused_marker};
use pm_core::review_state::{next_review_finding_id, review_engine_error};
use pm_core::round_form::{render_round_form, RoundFormError};
use pm_core::round_rules::{parse_round_filename, previous_round_of_role, Round};
use pm_core::ticket_rules::parse_ticket_text;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use pm_pycompat::pyjson::JValue;
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};

const DRAFT_STATUS: &str = "draft";
const ARCHITECT_ROLE: &str = "architect";
const DEVELOPER_ROLE: &str = "developer";
const RESEARCHER_ROLE: &str = "researcher";
const TICKET_PLACEHOLDER: &str = "<T-NNNN>";

/// 준비 요청 — 역할, 확인을 거친 `--cwd`, 이 run 의 소유 프로세스(cross 위임만), 다시 열 순번.
pub struct PrepareRequest<'a> {
    pub role: &'a str,
    pub cwd: &'a CopyCwd,
    pub owner_pid: Option<u32>,
    pub reopen_ordinal: Option<u64>,
}

/// 놓기 요청 — 사본 경로, 확인을 거친 `--cwd`, 종료 확인, 처분 선언 둘(서로 배타).
pub struct AbandonRequest<'a> {
    pub copy: &'a Path,
    pub cwd: &'a CopyCwd,
    pub assume_dead: bool,
    pub superseded_by: Option<u64>,
    pub discard_reason: Option<&'a str>,
}

// ── 공용 도우미 ──────────────────────────────────────────────────────────

/// board 잠금 안에서 `body` 를 돌린다. 몸통의 위임 거절은 잠금을 놓은 뒤 그대로 올린다(엔진 오류로 바꾸지 않는다).
pub(crate) fn locked<T>(home: &Home, body: impl FnOnce() -> Result<T, CopyError>) -> Result<T, CopyError> {
    let outcome = board_lock(home, || match body() {
        Ok(value) => Ok(Ok(value)),
        Err(CopyError::Delegate(error)) => Ok(Err(error)),
        Err(CopyError::Pm(error)) => Err(error),
    })?;
    outcome.map_err(CopyError::Delegate)
}

/// 라운드 읽기 실패 — 규약 위반은 Python 이 잡지 않는 `RoundsError` 라 그 이름의 엔진 오류다.
pub(crate) fn rounds_error(error: RoundsLoadError) -> CopyError {
    match error {
        RoundsLoadError::Rounds(error) => EngineError::new("RoundsError", error.0).into(),
        RoundsLoadError::Engine(error) => error.into(),
    }
}

/// 명세 바이트를 UTF-8 로 읽는다. 실패는 `PM 홈 티켓 읽기 실패: <경로>: <원인>` 거절.
fn read_spec(source: &Path) -> Result<String, CopyError> {
    let refusal = |detail: String| CopyError::delegate(format!("PM 홈 티켓 읽기 실패: {}: {detail}", display(source)));
    let bytes = read_bytes(source).map_err(|error| refusal(error.to_string()))?;
    String::from_utf8(bytes).map_err(|error| refusal(utf8_error_message(error.as_bytes(), &error.utf8_error())))
}

/// 상태가 준비를 받는가(open·claimed, draft 는 architect 만).
fn status_refusal(ticket: &str, role: &str, status: &str) -> Option<CopyError> {
    let allowed = TICKET_PREPARE_STATUSES.contains(&status) || (status == DRAFT_STATUS && role == ARCHITECT_ROLE);
    (!allowed).then(|| {
        CopyError::delegate(format!("티켓 라운드 준비는 open/claimed 또는 draft×architect만 허용: {ticket} role={role} currently in {status}/"))
    })
}

/// `cluster_store.ticket_cluster_from_text(tid, text)` — 명세 머리말의 묶음 ID(없으면 크기 1 묶음 `C-<티켓>`). 머리말을 읽지
/// 못하면 크기 1 묶음으로 바꾸지 않고 거절한다(D3).
fn ticket_cluster_from_text(ticket: &str, text: &str, source: &Path) -> Result<String, CopyError> {
    let refusal = |detail: String| CopyError::delegate(format!("PM 홈 티켓 머리말 읽기 실패: {}: {detail}", display(source)));
    let (fm, _body) = parse_ticket_text(text, &display(source)).map_err(|error| refusal(error.to_string()))?;
    match fm {
        Value::Map(_) => Ok(ticket_cluster(ticket, Some(&fm))),
        _ => Err(refusal("머리말이 매핑이 아닙니다".to_string())),
    }
}

/// Python 예외 이름(경고 줄의 `<이름>: <글>`).
pub(crate) fn error_type_name(error: &CopyError) -> String {
    match error {
        CopyError::Delegate(_) => DelegateError::TYPE_NAME.to_string(),
        CopyError::Pm(PmError::Engine(error)) => error.kind.clone(),
        CopyError::Pm(PmError::Reject(_)) => "SystemExit".to_string(),
    }
}

// ── 준비 ────────────────────────────────────────────────────────────────

/// `prepare_ticket_copy(home, ticket=, role=, cwd=, owner_pid=, reopen_ordinal=)` — 티켓 하나의 준비(그 티켓이 속한 묶음의 크기 1
/// 준비). 묶음은 명세 머리말이 말한다.
pub fn prepare_ticket_copy(ctx: &Ctx, ticket: &str, request: &PrepareRequest) -> Result<TicketCopyPlan, CopyError> {
    let Some((_, source)) = find_ticket_exact(&ctx.home, ticket)? else {
        return Err(CopyError::delegate(format!("ticket not found: {ticket}")));
    };
    let spec = read_spec(&source)?;
    let cluster = ticket_cluster_from_text(ticket, &spec, &source)?;
    let plan = prepare_cluster_copy(ctx, &cluster, Some(&[ticket.to_string()]), request)?;
    plan.rounds.into_iter().next().ok_or_else(|| EngineError::new("IndexError", "tuple index out of range").into())
}

/// 예약한 멤버의 좌표(예약 뒤 실패 진단의 입력).
struct Reserved {
    ticket: String,
    board_path: PathBuf,
    ordinal: u64,
    board_rel: String,
}

/// 멤버 하나의 티켓 자리(사본 폴더와 앞 라운드 폴더).
struct Seat {
    dir: PathBuf,
    handle: DirHandle,
    rounds_dir: PathBuf,
    rounds_handle: DirHandle,
}

/// 실패를 넣어 보는 자리(시험만 쓴다. 공개 함수는 `no_fault` 를 넘긴다). 자리마다 넣은 OS 오류가 그 자리의 실제 실패와 같은
/// 길로 간다. 시험은 이 자리에서 파일을 바꾸는 부작용도 넣는다(예약 앞 판정과 잠금 안 다시 판정 사이의 변경).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// 빈 양식 그리기 앞(run-dir 은 있고 예약 앞).
    Form,
    /// 잠금 안 예약 바로 뒤.
    Reserved,
    /// 사본 깔기 첫 쓰기 앞.
    Laydown,
    /// n 번째(0부터) 기록 행 덧붙이기 앞.
    Record(usize),
    /// board 동기 앞.
    Sync,
    /// 예약 앞 실패 뒤 run-dir 정리 앞.
    Cleanup,
    /// 놓기 — 기록 행 마감 뒤(첫 사본 읽기 뒤).
    AbandonAfterRecord,
    /// 놓기 — board 동기 앞.
    AbandonSync,
    /// 놓기 — run-dir 지우기 직전 다시 읽기 앞.
    AbandonBeforeRecheck,
    /// 놓기 — run-dir 지우기 앞.
    AbandonRemoval,
}

type Fault<'a> = &'a dyn Fn(Stage) -> std::io::Result<()>;

fn no_fault(_stage: Stage) -> std::io::Result<()> {
    Ok(())
}

/// 준비의 앞 몫(예약 앞)에서 정한 값.
struct Judged {
    members: Vec<String>,
    specs: Vec<String>,
    existing: Vec<Vec<Round>>,
    base_rev: String,
    verification: Option<pm_core::verify_rules::Resolved>,
    regression_command: Option<String>,
}

/// `prepare_cluster_copy(home, cluster=, tickets=, role=, cwd=, owner_pid=, reopen_ordinal=)` — board 에 티켓별 라운드 순번을 빈
/// 양식으로 예약하고 같은 파일들을 run-dir 하나에 깐다.
pub fn prepare_cluster_copy(ctx: &Ctx, cluster: &str, tickets: Option<&[String]>, request: &PrepareRequest) -> Result<ClusterCopyPlan, CopyError> {
    prepare_cluster_copy_with(ctx, cluster, tickets, request, &no_fault)
}

fn prepare_cluster_copy_with(
    ctx: &Ctx,
    cluster: &str,
    tickets: Option<&[String]>,
    request: &PrepareRequest,
    fault: Fault,
) -> Result<ClusterCopyPlan, CopyError> {
    let role = request.role;
    let cwd = request.cwd.repo_root();
    let judged = judge_before_reservation(ctx, cluster, tickets, request)?;
    let cluster = py_strip(cluster);
    let run_id = crate::random::uuid4_hex()?;
    assert_ticket_copy_root_ignored(ctx.git, cwd, cluster, &run_id, &judged.members[0])?;
    let (run_dir, _run_handle) = secure_machine_dir(cwd, &path_parts(&cluster_run_relative_dir(cluster, &run_id)), RUN_DIR_LABEL)?;
    let mut reserved: Vec<Reserved> = Vec::new();
    let laid = lay_down(ctx, cluster, &run_id, &run_dir, &judged, request, &mut reserved, fault);
    let (plans, form_sync_paths) = match laid {
        Ok(laid) => laid,
        Err(error) => return Err(after_failure(ctx, &run_dir, &reserved, role, error, fault)),
    };
    for (index, (plan, record)) in plans.iter().zip(&reserved).enumerate() {
        let mut row = JValue::Obj(vec![
            ("ticket".into(), JValue::Str(plan.ticket.clone())),
            ("role".into(), JValue::Str(role.to_string())),
            ("ordinal".into(), JValue::Int(i128::from(plan.ordinal))),
            ("run_id".into(), JValue::Str(run_id.clone())),
            ("cluster".into(), JValue::Str(cluster.to_string())),
            ("copy".into(), JValue::Str(display(&plan.path))),
            ("board_rel".into(), JValue::Str(record.board_rel.clone())),
            ("prepared_at".into(), JValue::Str(iso_utc_auto(ctx.clock.now()))),
            ("collected_at".into(), JValue::Null),
        ]);
        if let Some(pid) = request.owner_pid {
            set_key(&mut row, "owner_pid", JValue::Int(i128::from(pid)));
        }
        if !judged.base_rev.is_empty() {
            set_key(&mut row, "base_rev", JValue::Str(judged.base_rev.clone()));
        }
        let appended = fault(Stage::Record(index)).map_err(|error| CopyError::delegate(error.to_string())).and_then(|()| append_record(&ctx.home, &row));
        if let Err(error) = appended {
            return Err(match error {
                CopyError::Delegate(error) => CopyError::delegate(format!(
                    "{error}; run-dir={}{}",
                    display(&run_dir),
                    reserved_round_residue_unrecorded(&record.board_rel, plan.ordinal, role)
                )),
                other => other,
            });
        }
    }
    if !form_sync_paths.is_empty() {
        let message = format!("ticket-prepare {cluster} {role}");
        let synced = fault(Stage::Sync)
            .map_err(|error| PmError::from(EngineError::new("OSError", error.to_string())))
            .and_then(|()| rounds_mutation_sync_paths(&ctx.home, ctx.git, ctx.env, ctx.clock, ctx.out, &message, &form_sync_paths));
        let ready = synced.map_err(|error| {
            let detail = match error {
                PmError::Engine(error) => error.detail,
                PmError::Reject(text) => text,
            };
            let residue: Vec<String> = reserved.iter().map(|record| reserved_round_residue(&record.board_rel, record.ordinal)).collect();
            CopyError::delegate(format!("준비 완료 후 보드 기록 실패: {detail}; run-dir={}{}", display(&run_dir), residue.join(" · ")))
        })?;
        ctx.out.err_line(if !board_git::enabled(&ctx.home, ctx.env)? {
            "ticket prepare: 별도 board-git 없음 (기존 no-op 기록)"
        } else if ready {
            "ticket prepare: 새 빈 양식 로컬 기록 완료 (원격 동기 보류는 board sync 경고로 안내)"
        } else {
            "ticket prepare: 새 빈 양식 로컬 기록 보류 (local-only/uncommitted)"
        });
    }
    Ok(ClusterCopyPlan { run_dir, cluster: cluster.to_string(), run_id, role: role.to_string(), rounds: plans })
}

/// 예약 앞의 판정 — 역할, `base_rev`, 묶음 ID·멤버, 상태와 명세(잠금 ①), 라운드, 예산·순서 또는 다시 열기 대상, developer 검증 값과
/// architect 계약.
fn judge_before_reservation(ctx: &Ctx, cluster: &str, tickets: Option<&[String]>, request: &PrepareRequest) -> Result<Judged, CopyError> {
    let role = request.role;
    let supported = TICKET_COPY_ROLES.contains(&role) && role != ADDITIONAL_REVIEWER_ROLE && role != RESEARCHER_ROLE;
    if !supported {
        return Err(CopyError::delegate(format!("티켓 라운드 준비 미지원 역할: {role}")));
    }
    let cwd = request.cwd.repo_root();
    let base_rev = if BASE_REV_ROLES.contains(&role) { py_strip(&cluster_git(ctx.git, cwd, &["rev-parse", "HEAD"])?).to_string() } else { String::new() };
    let cluster = py_strip(cluster);
    if !is_valid_cluster_id(cluster) {
        return Err(CopyError::delegate(format!("클러스터 id 형식이 아닙니다: {}", py_repr_str(cluster))));
    }
    let members: Vec<String> = match tickets {
        Some(tickets) if !tickets.is_empty() => tickets.to_vec(),
        _ => cluster_live_members(&ctx.home, cluster, ctx.out)?,
    };
    if members.is_empty() {
        return Err(CopyError::delegate(format!(
            "클러스터 멤버가 없습니다: {cluster} — `board.py cluster show {cluster}` 로 묶음 기록을 확인하세요"
        )));
    }
    let specs = locked(&ctx.home, || {
        let mut specs = Vec::new();
        for ticket in &members {
            let Some((status, source)) = find_ticket_exact(&ctx.home, ticket)? else {
                return Err(CopyError::delegate(format!("ticket not found: {ticket}")));
            };
            if let Some(refusal) = status_refusal(ticket, role, &status) {
                return Err(refusal);
            }
            specs.push(read_spec(&source)?);
        }
        Ok(specs)
    })?;
    let tickets_dir = tickets_dir(&ctx.home);
    let mut existing = Vec::new();
    for ticket in &members {
        existing.push(load_rounds(&tickets_dir, ticket).map_err(rounds_error)?);
    }
    let sequence = budget_sequence(ctx, cluster)?;
    for (ticket, rounds) in members.iter().zip(&existing) {
        match request.reopen_ordinal {
            Some(ordinal) => {
                if let Err(error) = reopen_round(&ctx.home, &tickets_dir, ticket, role, ordinal)? {
                    return Err(reopen_refusal(ticket, &error));
                }
            }
            None => {
                if let Some(refusal) = cluster_budget_refusal(cluster, ticket, role, rounds, &sequence) {
                    return Err(CopyError::delegate(refusal));
                }
            }
        }
    }
    let (mut verification, mut regression_command) = (None, None);
    if role == DEVELOPER_ROLE {
        if let Some(found) = delegate_verification(ctx, cwd)? {
            regression_command = found.command().map(str::to_string);
            verification = Some(found.resolved);
        }
        for (ticket, rounds) in members.iter().zip(&existing) {
            if let Err(error) = architect_tests_from_rounds(rounds, regression_command.is_some()) {
                return Err(match error {
                    CopyError::Delegate(error) => CopyError::delegate(format!("{ticket}: {error}")),
                    other => other,
                });
            }
        }
    }
    Ok(Judged { members, specs, existing, base_rev, verification, regression_command })
}

/// 묶음 기록의 고정 수열 — 읽는 자리에서 읽는다(캐시 없음). 기록이 없으면 정지 글이다.
fn budget_sequence(ctx: &Ctx, cluster: &str) -> Result<Vec<&'static str>, CopyError> {
    let Some(record) = load_cluster(&ctx.home, cluster, ctx.out)? else {
        return Err(CopyError::delegate(cluster_record_absent(cluster)));
    };
    Ok(cluster_round_sequence(record.get("budget"), cluster)?)
}

/// run-dir 안 자리 만들기 → 빈 양식 그리기 → 잠금 ② 다시 확인과 예약 → 사본 깔기. 예약한 멤버는 `reserved` 에 쌓인다(실패 진단의
/// 입력).
fn lay_down(
    ctx: &Ctx,
    cluster: &str,
    run_id: &str,
    run_dir: &Path,
    judged: &Judged,
    request: &PrepareRequest,
    reserved: &mut Vec<Reserved>,
    fault: Fault,
) -> Result<(Vec<TicketCopyPlan>, Vec<PathBuf>), CopyError> {
    let role = request.role;
    let cwd = request.cwd.repo_root();
    let mut seats = Vec::new();
    for ticket in &judged.members {
        let relative = ticket_run_relative_dir(cluster, run_id, ticket);
        let (dir, handle) = secure_machine_dir(cwd, &path_parts(&relative), RUN_DIR_LABEL)?;
        let (rounds_dir, rounds_handle) = secure_machine_dir(cwd, &path_parts(&relative.join(TICKET_COPY_ROUNDS_DIRNAME)), RUN_DIR_LABEL)?;
        seats.push(Seat { dir, handle, rounds_dir, rounds_handle });
    }
    fault(Stage::Form).map_err(|error| FsError::io(error, run_dir))?;
    let mut forms: Vec<String> = Vec::new();
    let mut next_finding_ids: Vec<String> = Vec::new();
    for ((ticket, spec), rounds) in judged.members.iter().zip(&judged.specs).zip(&judged.existing) {
        if request.reopen_ordinal.is_none() {
            let today = today_local(ctx.clock)?;
            let form = render_round_form(role, spec, &today, previous_round_of_role(rounds, role), rounds, judged.regression_command.as_deref())
                .map_err(|error| match error {
                    RoundFormError::Rounds(error) => CopyError::delegate(error.0.replace(TICKET_PLACEHOLDER, ticket)),
                    RoundFormError::Engine(error) => error.into(),
                })?;
            for warning in &form.warnings {
                ctx.out.err_line(warning);
            }
            forms.push(form.text);
        } else {
            forms.push(String::new());
        }
        next_finding_ids.push(if REVIEW_ROLES.contains(&role) {
            next_review_finding_id(spec, role, rounds).map_err(|error| {
                if error.json_too_deep { CopyError::from(review_engine_error(error)) } else { CopyError::delegate(error.message) }
            })?
        } else {
            String::new()
        });
    }
    let tickets_dir = tickets_dir(&ctx.home);
    let mut form_sync_paths = Vec::new();
    locked(&ctx.home, || {
        let sequence = budget_sequence(ctx, cluster)?;
        let mut formal = Vec::new();
        for (ticket, spec) in judged.members.iter().zip(&judged.specs) {
            let _ = spec;
            let Some((status, _)) = find_ticket_exact(&ctx.home, ticket)? else {
                return Err(CopyError::delegate(format!("ticket not found: {ticket}")));
            };
            if let Some(refusal) = status_refusal(ticket, role, &status) {
                return Err(refusal);
            }
            formal.push(status != DRAFT_STATUS);
            if request.reopen_ordinal.is_some() {
                continue;
            }
            let fresh = load_rounds(&tickets_dir, ticket).map_err(rounds_error)?;
            if let Some(refusal) = cluster_budget_refusal(cluster, ticket, role, &fresh, &sequence) {
                return Err(CopyError::delegate(refusal));
            }
        }
        for (index, ticket) in judged.members.iter().enumerate() {
            let board_path = match request.reopen_ordinal {
                None => reserve_round_locked(&tickets_dir, ticket, role, &forms[index])?
                    .map_err(|error| CopyError::from(EngineError::new("RoundsError", error.0)))?,
                Some(ordinal) => {
                    let path = reopen_round_locked(&tickets_dir, ticket, role, ordinal)?.map_err(|error| reopen_refusal(ticket, &error))?;
                    forms[index] = read_board_round_text(&path)?;
                    path
                }
            };
            let name = board_path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            reserved.push(Reserved { ticket: ticket.clone(), board_path: board_path.clone(), ordinal: 0, board_rel: display(&board_path) });
            let record = reserved.last_mut().expect("방금 넣었다");
            if let Some((ordinal, _)) = parse_round_filename(&name) {
                record.ordinal = ordinal;
            }
            record.board_rel = board_relative_path(&ctx.home, &board_path)?;
            fault(Stage::Reserved).map_err(|error| FsError::io(error, &board_path))?;
            if request.reopen_ordinal.is_none() && formal[index] {
                form_sync_paths.push(board_path);
            }
        }
        Ok(())
    })?;
    let mut plans = Vec::new();
    for (index, record) in reserved.iter().enumerate() {
        let seat = &seats[index];
        let name = record.board_path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let residue = reserved_round_residue_unrecorded(&record.board_rel, record.ordinal, role);
        let failed = |label: &str, dir: &Path, error: FsError| CopyError::delegate(format!("{label}: {}: {error}{residue}", display(dir)));
        fault(Stage::Laydown).map_err(|error| failed("티켓 라운드 사본 생성 실패", &seat.dir, FsError::io(error, &seat.dir)))?;
        write_exclusive_file(&seat.dir, &seat.handle, &name, forms[index].as_bytes(), COPY_FILE_MODE)
            .and_then(|()| write_exclusive_file(&seat.dir, &seat.handle, TICKET_COPY_SPEC_NAME, judged.specs[index].as_bytes(), COPY_INPUT_MODE))
            .map_err(|error| failed("티켓 라운드 사본 생성 실패", &seat.dir, error))?;
        for item in judged.existing[index].iter().filter(|item| item.file_name != name) {
            write_exclusive_file(&seat.rounds_dir, &seat.rounds_handle, &item.file_name, item.text.as_bytes(), COPY_INPUT_MODE)
                .map_err(|error| failed("이전 라운드 사본 생성 실패", &seat.rounds_dir, error))?;
        }
        plans.push(TicketCopyPlan {
            path: resolve_lenient(&seat.dir.join(&name))?,
            run_dir: seat.dir.clone(),
            ticket: record.ticket.clone(),
            role: role.to_string(),
            ordinal: record.ordinal,
            board_path: record.board_path.clone(),
            run_id: run_id.to_string(),
            next_finding_id: next_finding_ids[index].clone(),
            verification: judged.verification.clone(),
            cluster: cluster.to_string(),
            cluster_run_dir: run_dir.to_path_buf(),
        });
    }
    Ok((plans, form_sync_paths))
}

/// 준비 실패 뒤 — 예약 앞이면 이 호출만의 run-dir 을 지운다(정리 실패면 경고 줄 뒤 정리 실패를 원 오류를 원인으로 달아 올린다).
/// 예약 뒤면 run-dir 을 남기고 예약한 라운드 좌표를 경고 줄로 남긴다(D6 글).
fn after_failure(ctx: &Ctx, run_dir: &Path, reserved: &[Reserved], role: &str, error: CopyError, fault: Fault) -> CopyError {
    if reserved.is_empty() {
        let present = match lexists(run_dir) {
            Ok(present) => present,
            Err(check) => return check,
        };
        if present {
            if let Err(cleanup) = fault(Stage::Cleanup).map_err(|error| FsError::io(error, run_dir)).and_then(|()| force_rmtree(run_dir)) {
                ctx.out.err_line(&format!(
                    "경고: 라운드 준비 실패(예약 전) 후 run-dir 정리 실패 — 잔류할 수 있습니다: {}: {}: {cleanup}",
                    display(run_dir),
                    cleanup.type_name()
                ));
                return EngineError::from(cleanup).caused_by(format!("{}: {error}", error_type_name(&error))).into();
            }
        }
        return error;
    }
    let residue: Vec<String> = reserved
        .iter()
        .map(|record| format!("{}{}", record.ticket, reserved_round_residue_unrecorded(&record.board_rel, record.ordinal, role)))
        .collect();
    ctx.out.err_line(&format!(
        "경고: board 라운드 예약 후 준비가 실패했습니다({}: {error}) · run-dir={} · {}",
        error_type_name(&error),
        display(run_dir),
        residue.join(" · ")
    ));
    error
}

// ── 놓기 ────────────────────────────────────────────────────────────────

/// `abandon_ticket_copy(home, copy_path=, cwd=, assume_dead=, superseded_by_ordinal=, discard_reason=)` — 이어 갈 수 없는 준비를
/// 기록 행·board 라운드·run-dir 세 자산에서 명시적으로 정리한다. 다시 실행은 남은 일을 끝낸다.
pub fn abandon_ticket_copy(ctx: &Ctx, request: &AbandonRequest) -> Result<TicketAbandonResult, CopyError> {
    abandon_ticket_copy_with(ctx, request, &no_fault)
}

fn abandon_ticket_copy_with(ctx: &Ctx, request: &AbandonRequest, fault: Fault) -> Result<TicketAbandonResult, CopyError> {
    let cwd = request.cwd.repo_root();
    let home_root = resolve_lenient(&pm_home_root(&ctx.home))?;
    if request.superseded_by.is_some() && request.discard_reason.is_some() {
        return Err(CopyError::delegate(format!(
            "처분 선언은 하나여야 합니다 — {ABANDON_SUPERSEDED_BY_FLAG}(재실행 대체)와 {ABANDON_DISCARD_REASON_FLAG}(폐기)를 함께 줄 수 없습니다"
        )));
    }
    if let Some(reason) = request.discard_reason {
        if !valid_discard_reason(&JValue::Str(reason.to_string())) {
            return Err(CopyError::delegate(format!(
                "폐기 사유는 비어 있지 않은 한 줄이어야 합니다: {ABANDON_DISCARD_REASON_FLAG}={}",
                py_repr_str(reason)
            )));
        }
    }
    let given = request.copy;
    let row = delegate_round_record(ctx, given)?;
    if row.get("collected_at") != Some(&JValue::Null) {
        return Err(CopyError::delegate(format!("이미 돌려받은 준비는 포기할 수 없습니다: {}", display(given))));
    }
    let expected = expected_slot_round_path(cwd, &row)?;
    if !given.is_absolute() || !same_lexical_path(given, &expected) {
        return Err(CopyError::delegate(format!(
            "위임 라운드 기록이 인가한 라운드 경로와 불일치 — 포기하지 않습니다: 요청={} · 기록 인가={}",
            display(given),
            display(&expected)
        )));
    }
    let run_dir = expected.parent().map_or_else(PathBuf::new, Path::to_path_buf);
    if lexists(&run_dir)? {
        assert_slot_run_dir_chain_is_plain(cwd, &row_ticket_relative_dir(&row))?;
    }
    let board_path = board_path_under(&home_root, &row);
    if board_path.file_name() != expected.file_name() {
        return Err(name_mismatch(&board_path, &expected));
    }
    let (ticket, role) = (row_text(&row, "ticket").to_string(), row_text(&row, "role").to_string());
    let ordinal = required_ordinal(&row)?;
    if let Some(superseded_by) = request.superseded_by {
        if superseded_by < 1 || superseded_by == ordinal {
            return Err(CopyError::delegate(format!(
                "대체 라운드 ordinal 이 올바르지 않습니다(자기 자신이거나 1 미만): {ABANDON_SUPERSEDED_BY_FLAG}={superseded_by} · 이 라운드 ordinal={ordinal}"
            )));
        }
        let mut ordinals: Vec<u64> = load_rounds(&tickets_dir(&ctx.home), &ticket).map_err(rounds_error)?.iter().map(|item| item.ordinal).collect();
        ordinals.sort_unstable();
        ordinals.dedup();
        if !ordinals.contains(&superseded_by) {
            let shown: Vec<String> = ordinals.iter().map(u64::to_string).collect();
            return Err(CopyError::delegate(format!(
                "대체 라운드가 존재하지 않습니다 — 없는 ordinal 을 대체본으로 대지 않습니다: {ABANDON_SUPERSEDED_BY_FLAG}={superseded_by} · ticket={ticket} · 준비된 순번=[{}]",
                shown.join(", ")
            )));
        }
    }
    let mut changed = false;
    let mut sync_ready = false;
    let observed_slot_text = if lexists(&expected)? { Some(read_slot_round_text(&expected)?) } else { None };
    let (mut superseded_this_call, mut discard_this_call) = (false, false);
    if row.get("abandoned_at").is_none() {
        let reserved = if lexists(&board_path)? { Some(read_board_round_text(&board_path)?) } else { None };
        match (&observed_slot_text, &reserved) {
            (None, None) => {
                if request.discard_reason.is_none() {
                    return Err(CopyError::delegate(format!(
                        "슬롯 사본도 board 라운드 파일도 없어 지울 자산이 없습니다 — 이 예약을 왜 폐기하는지 {ABANDON_DISCARD_REASON_FLAG} 로 밝히고 다시 부르세요: ticket={ticket} · role={role} · ordinal={ordinal} · copy={}",
                        display(&expected)
                    )));
                }
                discard_this_call = true;
            }
            (None, Some(_)) => return Err(CopyError::delegate(format!("슬롯 라운드 파일이 없습니다(포기 판정 불능): {}", display(&expected)))),
            (Some(_), None) => return Err(CopyError::delegate(format!("board 라운드 파일이 없습니다(예약 소실): {}", display(&board_path)))),
            (Some(slot), Some(board)) if normalized_newlines(slot) != normalized_newlines(board) => {
                if request.discard_reason.is_some() {
                    discard_this_call = true;
                } else if request.superseded_by.is_some() {
                    superseded_this_call = true;
                } else {
                    let name = board_path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
                    return Err(CopyError::delegate(format!(
                        "산출이 있어 포기할 수 없습니다(빈 양식 그대로가 아님) — `ticket collect` 로 돌려받거나, 재실행으로 대체된 라운드라면 그 대체본 ordinal 을 {ABANDON_SUPERSEDED_BY_FLAG} 로, 폐기하는 라운드라면 그 사유를 {ABANDON_DISCARD_REASON_FLAG} 로 밝히고 다시 부르세요: ticket={ticket} {name}"
                    )));
                }
            }
            _ => {}
        }
        if !request.assume_dead {
            if let Some(problem) = abandon_liveness_problem(&ctx.home, &row, &expected)? {
                return Err(CopyError::delegate(problem));
            }
        }
        if superseded_this_call {
            ctx.out.err_line(&format!(
                "[pm-delegate] 대체-확인: 산출이 빈 양식과 달라도 포기합니다 — ticket={ticket} role={role} ordinal={ordinal} 을 ordinal={} 대체본으로 간주합니다(산출은 board 판정 범위에 오르지 않습니다): copy={}",
                request.superseded_by.unwrap_or_default(),
                display(given)
            ));
        }
        if discard_this_call {
            ctx.out.err_line(&format!(
                "[pm-delegate] 폐기-확인: 이 라운드를 폐기합니다 — ticket={ticket} role={role} ordinal={ordinal} · 사유={}(산출이 있으면 board 라운드 파일로 옮기고 판정 범위에는 오르지 않습니다): copy={}",
                request.discard_reason.unwrap_or_default(),
                display(given)
            ));
        }
        let mut abandoned = row.clone();
        set_key(&mut abandoned, "abandoned_at", JValue::Str(iso_utc_auto(ctx.clock.now())));
        if superseded_this_call {
            set_key(&mut abandoned, "superseded_by_ordinal", JValue::Int(i128::from(request.superseded_by.unwrap_or_default())));
        }
        if discard_this_call {
            set_key(&mut abandoned, "discard_reason", JValue::Str(request.discard_reason.unwrap_or_default().to_string()));
        }
        append_record(&ctx.home, &abandoned)?;
        changed = true;
        fault(Stage::AbandonAfterRecord).map_err(|error| FsError::io(error, &expected))?;
    }
    let superseded_recorded = if superseded_this_call { request.superseded_by } else { row_ordinal(&row, "superseded_by_ordinal")? };
    let discarded_recorded = discard_this_call || recorded_discard_reason(&row);
    let tickets_dir = tickets_dir(&ctx.home);
    let (kept_reason, reserved_now, unlinked) = locked(&ctx.home, || {
        if !lexists(&board_path)? {
            return Ok((None, None, false));
        }
        let existing = load_rounds(&tickets_dir, &ticket).map_err(rounds_error)?;
        let max_ordinal = existing.iter().map(|item| item.ordinal).max().unwrap_or(ordinal);
        if !discarded_recorded && ordinal >= max_ordinal {
            std::fs::remove_file(&board_path).map_err(|error| {
                CopyError::delegate(format!("board 라운드 파일 삭제 실패: {}: {}", display(&board_path), FsError::io(error, &board_path)))
            })?;
            return Ok((None, None, true));
        }
        let reason = if discarded_recorded { "폐기 처분(산출 이관 대상)".to_string() } else { format!("중간 순번(현재 최대 순번={max_ordinal})") };
        Ok((Some(reason), Some(read_board_round_text(&board_path)?), false))
    })?;
    changed |= unlinked;
    let mut marker_issued = false;
    let baseline = match reserved_now {
        Some(reserved_now) => {
            let baseline = round_text_without_refused_marker(&reserved_now, &role).to_string();
            if baseline == reserved_now {
                let moved = match (&observed_slot_text, discarded_recorded) {
                    (Some(observed), true) => observed.clone(),
                    _ => reserved_now.clone(),
                };
                replace_round(&board_path, &round_text_with_refused_marker(&moved, &role)).map_err(|error| {
                    CopyError::delegate(format!("board 라운드 표시 줄 쓰기 실패: {}: {}", display(&board_path), error.detail))
                })?;
                marker_issued = true;
                changed = true;
            }
            Some(baseline)
        }
        None => None,
    };
    let board_present = lexists(&board_path)?;
    let run_dir_present = lexists(&run_dir)?;
    if (!board_present && (unlinked || run_dir_present)) || (baseline.is_some() && (marker_issued || run_dir_present)) {
        let message = format!("ticket-abandon {ticket} {role}");
        fault(Stage::AbandonSync).map_err(|error| EngineError::new("RuntimeError", error.to_string()))?;
        sync_ready = rounds_mutation_sync_paths(&ctx.home, ctx.git, ctx.env, ctx.clock, ctx.out, &message, std::slice::from_ref(&board_path))?;
    }
    if lexists(&run_dir)? {
        fault(Stage::AbandonBeforeRecheck).map_err(|error| FsError::io(error, &expected))?;
        if lexists(&expected)? {
            let current = normalized_newlines(&read_slot_round_text(&expected)?);
            let mut references = vec![observed_slot_text.clone()];
            if superseded_recorded.is_none() && !discarded_recorded {
                if let Some(baseline) = &baseline {
                    references.push(Some(baseline.clone()));
                }
            }
            if references.iter().any(|reference| reference.as_ref().is_none_or(|text| normalized_newlines(text) != current)) {
                return Err(CopyError::delegate(format!(
                    "슬롯 라운드 파일이 빈 양식과 달라져 run-dir 을 지우지 않았습니다(산출 보존) — 산출을 직접 꺼낸 뒤 정리하세요: copy={} · run-dir={}",
                    display(&expected),
                    display(&run_dir)
                )));
            }
        }
        fault(Stage::AbandonRemoval).map_err(|error| FsError::io(error, &run_dir)).and_then(|()| force_rmtree(&run_dir)).map_err(|error| {
            CopyError::delegate(format!("run-dir 삭제 실패: {}: {error} — 같은 명령을 다시 실행하면 남은 정리를 이어 갑니다", display(&run_dir)))
        })?;
        prune_empty_run_dir(&run_dir)?;
        changed = true;
    }
    let board_present = lexists(&board_path)?;
    let run_dir_removed = !lexists(&run_dir)?;
    let record_closed = delegate_round_record(ctx, given)?.get("abandoned_at").is_some();
    let board_converged = board_present == kept_reason.is_some();
    Ok(TicketAbandonResult {
        changed,
        sync_ready,
        board_removed: !board_present,
        run_dir_removed,
        converged: record_closed && run_dir_removed && board_converged,
    })
}

/// 기록 행 `board_rel` 의 경로(링크를 푼 PM 홈 기준, Python `pm_home_root / PurePosixPath(board_rel).parts`).
pub(crate) fn board_path_under(home_root: &Path, row: &JValue) -> PathBuf {
    let mut path = home_root.to_path_buf();
    for part in row_text(row, "board_rel").split('/').filter(|part| !part.is_empty() && *part != ".") {
        path.push(part);
    }
    path
}

/// 기록 행의 board 경로 이름과 사본 이름이 다르다.
pub(crate) fn name_mismatch(board_path: &Path, expected: &Path) -> CopyError {
    let name = |path: &Path| path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    CopyError::delegate(format!("위임 라운드 기록의 board 경로와 라운드 이름 불일치: board={} · 기대={}", name(board_path), name(expected)))
}

#[cfg(test)]
#[path = "../tests/support/copy_flow.rs"]
mod copy_flow;

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: &str = "---\nid: T-0001\ncluster: C-gen\n---\n# T-0001\n";

    /// 명세 머리말의 묶음 해소는 CRLF·BOM 명세에서도 LF 명세와 같다(Python `test_ticket_design_stage.py` 의
    /// `crlf_spec_reads_like_lf…`·`bom_spec_reads_like_plain_spec…` 의 묶음 몫).
    #[test]
    fn ticket_cluster_reads_crlf_and_bom_like_lf() {
        let source = Path::new("T-0001.md");
        assert_eq!(ticket_cluster_from_text("T-0001", SPEC, source).unwrap(), "C-gen");
        assert_eq!(ticket_cluster_from_text("T-0001", &SPEC.replace('\n', "\r\n"), source).unwrap(), "C-gen");
        assert_eq!(ticket_cluster_from_text("T-0001", &format!("\u{feff}{SPEC}"), source).unwrap(), "C-gen");
        let without = SPEC.replace("cluster: C-gen\n", "");
        assert_eq!(ticket_cluster_from_text("T-0001", &without, source).unwrap(), "C-T-0001");
    }

    /// 머리말 오류는 크기 1 묶음으로 바꾸지 않고 거절이다(D3).
    #[test]
    fn broken_frontmatter_is_a_refusal_not_a_size_one_cluster() {
        let source = Path::new("T-0001.md");
        let broken = SPEC.replace("cluster: C-gen", "estimate: [small");
        let error = ticket_cluster_from_text("T-0001", &broken, source).unwrap_err().to_string();
        assert!(error.starts_with("PM 홈 티켓 머리말 읽기 실패: T-0001.md: "), "{error}");
        let list = "---\n- a\n---\n# x\n";
        assert!(ticket_cluster_from_text("T-0001", list, source).unwrap_err().to_string().ends_with("머리말이 매핑이 아닙니다"));
    }

    /// 예약 뒤 실패 글은 다음 순번을 쓴다고 말하지 않는다(D6). 기록 행이 있는 동기 실패 글은 Python 그대로다.
    #[test]
    fn residue_after_reservation_names_the_occupied_stage() {
        let text = reserved_round_residue_unrecorded("b/tickets/rounds/T-0001/01-architect.md", 1, "architect");
        assert!(text.contains("이 티켓의 architect 단계를 차지합니다") && text.contains("추적 안 됨"), "{text}");
        assert!(!text.contains("다음 순번을 씁니다"));
        assert!(reserved_round_residue("r", 2).ends_with("산출 없음으로 남고 다음 준비는 다음 순번을 씁니다"));
    }

    // ── 실패 주입(설계 9.1절 자리 P) ────────────────────────────────────

    use super::copy_flow::{refusal, row_text, Called, Flow};
    use crate::delegate_copy_store::CopyCwd;
    use pm_core::delegate_rounds::{ClusterCopyPlan, TicketAbandonResult};

    fn boom(message: &str) -> std::io::Error {
        std::io::Error::other(message.to_string())
    }

    /// 한 자리에서만 실패를 넣는다.
    fn at(stage: Stage, message: &'static str) -> impl Fn(Stage) -> std::io::Result<()> {
        move |seen| if seen == stage { Err(boom(message)) } else { Ok(()) }
    }

    fn prepare_cluster_with(flow: &Flow, members: &[&str], role: &str, fault: Fault) -> Called<Result<ClusterCopyPlan, CopyError>> {
        let members: Vec<String> = members.iter().map(|member| member.to_string()).collect();
        flow.call(None, |ctx| {
            let cwd = CopyCwd::resolve(ctx, &flow.tree)?;
            prepare_cluster_copy_with(ctx, "C-gen", Some(&members), &PrepareRequest { role, cwd: &cwd, owner_pid: None, reopen_ordinal: None }, fault)
        })
    }

    fn abandon_with(flow: &Flow, copy: &Path, fault: Fault) -> Called<Result<TicketAbandonResult, CopyError>> {
        flow.call(None, |ctx| {
            let cwd = CopyCwd::resolve(ctx, &flow.tree)?;
            abandon_ticket_copy_with(ctx, &AbandonRequest { copy, cwd: &cwd, assume_dead: true, superseded_by: None, discard_reason: None }, fault)
        })
    }

    fn run_dirs(flow: &Flow) -> usize {
        std::fs::read_dir(flow.tree.join(".project_manager/.local/delegate-ticket-copies/C-gen")).map_or(0, Iterator::count)
    }

    fn board_rounds(flow: &Flow) -> usize {
        ["T-0001", "T-0002"].iter().map(|ticket| flow.round_names(ticket).len()).sum()
    }

    fn message(error: &CopyError) -> String {
        error.to_string()
    }

    /// 실패 자리마다 남는 것 — 예약 앞 실패는 run-dir 을 지우고 아무것도 남기지 않는다. 예약 뒤 실패(잠금 안 예약 직후, 사본
    /// 깔기, 첫·둘째 기록 행)는 board 라운드와 run-dir 을 남기고 진단이 남은 라운드와 run-dir 을 말한다. 동기 실패는 기록 행이 다 쓰인
    /// 뒤다(Python `test_t0928_prepare_boundaries_preserve_failure_evidence`(6), `test_board_lock_exit_failure_after_reserve_preserves_run_dir_and_diagnostics`,
    /// `test_board_relative_path_failure_after_reserve_preserves_original_exception`).
    #[test]
    fn prepare_failure_evidence_follows_the_failing_stage() {
        // (자리, board 라운드가 남는가, 기록 행 수, 동기가 일어났는가)
        // (자리, 남는 board 라운드 수, 기록 행 수). 잠금 안 예약 직후 실패는 첫 멤버 예약 뒤라 하나가 남는다.
        let cases = [
            (Stage::Form, 0, 0),
            (Stage::Reserved, 1, 0),
            (Stage::Laydown, 2, 0),
            (Stage::Record(0), 2, 0),
            (Stage::Record(1), 2, 1),
            (Stage::Sync, 2, 2),
        ];
        for (stage, kept, rows) in cases {
            let flow = Flow::pool("evidence");
            let log = flow.board_log().len();
            let fault = at(stage, "주입한 실패");
            let called = prepare_cluster_with(&flow, &["T-0001", "T-0002"], "architect", &fault);
            let error = called.value.unwrap_err();
            assert!(message(&error).contains("주입한 실패"), "{stage:?}: {}", message(&error));
            assert_eq!(flow.records().len(), rows, "{stage:?}");
            assert_eq!(flow.board_log().len(), log, "{stage:?}: 동기 커밋이 없다");
            assert_eq!(board_rounds(&flow), kept, "{stage:?}");
            if kept > 0 {
                assert_eq!(run_dirs(&flow), 1, "{stage:?}");
                let diagnostic = format!("{}{}", message(&error), called.err);
                assert!(diagnostic.contains("예약한 board 라운드는 남습니다"), "{stage:?}: {diagnostic}");
                // run-dir 은 OS 경로 표기로 싣는다(Windows 는 `\`).
                let run_parent = format!("{}{}", display(&Path::new("delegate-ticket-copies").join("C-gen")), std::path::MAIN_SEPARATOR);
                assert!(diagnostic.contains(&run_parent), "{stage:?}: {diagnostic}");
            } else {
                assert_eq!(run_dirs(&flow), 0, "{stage:?}");
            }
        }
    }

    /// 사본 깔기 실패는 예약한 라운드 좌표를 말하고 그 라운드는 단계를 차지한 채 남는다 — 다음 준비는 순서 거절이다(D6. Python 은
    /// 다음 순번 2 로 준비했다, `test_slot_write_failure_after_the_reservation_names_the_leftover_round`).
    #[test]
    fn prepare_laydown_failure_names_the_leftover_round() {
        let flow = Flow::pool("laydown");
        let fault = at(Stage::Laydown, "디스크 가득");
        let error = prepare_cluster_with(&flow, &["T-0001"], "architect", &fault).value.unwrap_err();
        let text = message(&error);
        assert!(text.starts_with("티켓 라운드 사본 생성 실패: "), "{text}");
        assert!(text.contains("01-architect.md(순번 1)") && text.contains("이 티켓의 architect 단계를 차지합니다"), "{text}");
        assert!(!text.contains("다음 순번"), "{text}");
        assert_eq!(flow.round_names("T-0001"), ["01-architect.md"]);
        assert!(refusal(flow.prepare("T-0001", "architect").value).contains("다음 라운드는 developer 인데 architect 을 요청했습니다"));
    }

    /// 예약 앞 실패 뒤 정리도 실패하면 경고 줄에 정리 실패의 종류를 적고 정리 실패를 올리며 원 오류를 원인으로 단다. run-dir 은
    /// 남는다(Python `test_prepare_rollback_control_exceptions_preserve_the_original_budget_error`. 예외 종류 셋은 Rust 에서 하나다).
    #[test]
    fn prepare_cleanup_failure_keeps_the_original_error_as_the_cause() {
        let flow = Flow::pool("cleanup");
        let fault = |stage: Stage| match stage {
            Stage::Form => Err(boom("예산 거부(주입)")),
            Stage::Cleanup => Err(boom("정리 폭발(주입)")),
            _ => Ok(()),
        };
        let called = prepare_cluster_with(&flow, &["T-0001"], "architect", &fault);
        match called.value.unwrap_err() {
            CopyError::Pm(PmError::Engine(error)) => {
                let lines = error.lines().join("\n");
                assert!(lines.contains("정리 폭발(주입)") && lines.contains("예산 거부(주입)"), "{lines}");
            }
            other => panic!("엔진 오류가 아니다: {other}"),
        }
        assert!(called.err.contains("run-dir 정리 실패 — 잔류할 수 있습니다") && called.err.contains("OSError"), "{}", called.err);
        assert_eq!(run_dirs(&flow), 1);
        assert_eq!(board_rounds(&flow), 0);
        assert!(flow.records().is_empty());
    }

    /// 예약 앞 판정 뒤 묶음 기록이 예산 0 으로 바뀌거나 사라지면 잠금 안 다시 판정이 거절하고 아무것도 예약하지 않는다(Python
    /// `test_the_lock_recheck_sees_a_budget_that_became_invalid`, `test_a_record_that_disappears_mid_prepare_refuses`).
    #[test]
    fn prepare_lock_recheck_sees_a_changed_record() {
        for vanish in [false, true] {
            let flow = Flow::pool("recheck");
            let record = flow.board.join("tickets/clusters/C-gen.md");
            let fault = |stage: Stage| {
                if stage == Stage::Form {
                    if vanish {
                        std::fs::remove_file(&record)?;
                    } else {
                        let text = std::fs::read_to_string(&record)?;
                        std::fs::write(&record, text.replace("architect: 1", "architect: 0"))?;
                    }
                }
                Ok(())
            };
            let error = refusal(prepare_cluster_with(&flow, &["T-0001"], "architect", &fault).value);
            if vanish {
                assert!(error.starts_with("묶음 기록이 없습니다: C-gen"), "{error}");
            } else {
                assert!(error.contains("architect=1"), "{error}");
            }
            assert!(flow.round_names("T-0001").is_empty());
            assert_eq!(run_dirs(&flow), 0);
        }
    }

    /// 동기 대상은 마지막 예약 때의 상태로 정한다 — draft 멤버는 동기하지 않고, 판정 뒤 상태가 바뀌면 바뀐 상태를 따른다(Python
    /// `test_t0928_prepare_boundaries_use_final_reservation_status`(4)).
    #[test]
    fn prepare_sync_targets_follow_the_final_reservation_status() {
        let set_status = |flow: &Flow, ticket: &str, to: &str| {
            let board = &flow.board;
            let (from_dir, to_dir) = if to == "draft" { ("open", ".drafts") } else { (".drafts", "open") };
            let from = board.join("tickets").join(from_dir).join(format!("{ticket}-t.md"));
            if from.exists() {
                std::fs::write(&from, spec_text_status(ticket, to)).unwrap();
                std::fs::rename(&from, board.join("tickets").join(to_dir).join(format!("{ticket}-t.md"))).unwrap();
            }
        };
        // (상태, 처음 draft 인 멤버, 판정 뒤 T-0002 를 옮길 상태, 동기 커밋에 오르는 멤버)
        let cases: [(&str, &[&str], Option<&str>, &[&str]); 4] = [
            ("draft", &["T-0001", "T-0002"], None, &[]),
            ("mixed", &["T-0002"], None, &["T-0001"]),
            ("final-draft", &[], Some("draft"), &["T-0001"]),
            ("final-formal", &["T-0002"], Some("open"), &["T-0001", "T-0002"]),
        ];
        for (name, drafts, later, synced) in cases {
            let flow = Flow::pool("status");
            for ticket in drafts {
                set_status(&flow, ticket, "draft");
            }
            let log = flow.board_log().len();
            let fault = |stage: Stage| {
                if let (Stage::Form, Some(to)) = (stage, later) {
                    set_status(&flow, "T-0002", to);
                }
                Ok(())
            };
            prepare_cluster_with(&flow, &["T-0001", "T-0002"], "architect", &fault).value.unwrap();
            let logs = flow.board_log();
            if synced.is_empty() {
                assert_eq!(logs.len(), log, "{name}");
                continue;
            }
            assert_eq!(logs.len(), log + 1, "{name}");
            let expected: Vec<String> = synced.iter().map(|ticket| format!("tickets/rounds/{ticket}/01-architect.md")).collect();
            assert_eq!(committed_rounds(&flow), expected, "{name}");
        }
    }

    /// board HEAD 커밋이 올린 라운드 파일(첫 동기가 함께 올리는 board 설정 파일 둘은 뺀다).
    fn committed_rounds(flow: &Flow) -> Vec<String> {
        let names = flow.git(&flow.board, &["show", "--format=", "--name-only", "HEAD"]);
        names.lines().filter(|name| name.starts_with("tickets/rounds/")).map(str::to_string).collect()
    }

    fn spec_text_status(ticket: &str, status: &str) -> String {
        super::copy_flow::spec_text(ticket, status)
    }

    /// 동기 앞에 기록 행과 사본(명세·앞 라운드)이 모두 있고, 동기는 한 번이며 대상은 예약한 board 경로 전부다(Python
    /// `test_t0928_formal_prepare_records_only_new_seeds_after_all_record_rows`(6)).
    #[test]
    fn prepare_syncs_once_after_every_record_row() {
        for size in [1usize, 2] {
            for role in ["architect", "developer", "code-reviewer"] {
                let flow = Flow::pool("records-first");
                let members = &["T-0001", "T-0002"][..size];
                let previous = ["architect", "developer", "code-reviewer"].iter().position(|item| *item == role).unwrap();
                for step in &["architect", "developer"][..previous] {
                    for ticket in members {
                        let plan = flow.prepare(ticket, step).value.unwrap();
                        flow.fill(&plan.path, "\n산출.\n");
                        flow.collect(&plan.path).value.unwrap();
                    }
                }
                let seen = std::cell::RefCell::new(Vec::new());
                let fault = |stage: Stage| {
                    if stage == Stage::Sync {
                        let rows = flow.records();
                        let fresh: Vec<_> = rows.iter().filter(|row| row_text(row, "role") == role && row_text(row, "collected_at") == "null").collect();
                        for row in &fresh {
                            let copy = PathBuf::from(row_text(row, "copy"));
                            assert!(copy.is_file() && copy.with_file_name("spec.md").is_file());
                            assert_eq!(std::fs::read_dir(copy.with_file_name("rounds")).unwrap().count(), previous);
                        }
                        seen.borrow_mut().push(fresh.len());
                    }
                    Ok(())
                };
                let log = flow.board_log().len();
                let plan = prepare_cluster_with(&flow, members, role, &fault).value.unwrap();
                assert_eq!(*seen.borrow(), vec![size], "{role} {size}");
                assert_eq!(flow.board_log().len(), log + 1);
                let mut expected: Vec<String> =
                    plan.rounds.iter().map(|item| format!("tickets/rounds/{}/{}", item.ticket, item.path.file_name().unwrap().to_string_lossy())).collect();
                expected.sort();
                assert_eq!(committed_rounds(&flow), expected, "{role} {size}");
            }
        }
    }

    /// 놓기 도중 살아 있는 쪽이 사본에 산출을 쓰면(기록 마감 뒤, run-dir 지우기 직전) 그 산출과 run-dir 을 지우지 않는다(Python
    /// `test_output_landing_before_the_removal_preserves_bytes_and_run_dir`(2)).
    #[test]
    fn abandon_keeps_output_that_lands_before_the_removal() {
        for stage in [Stage::AbandonAfterRecord, Stage::AbandonBeforeRecheck] {
            let flow = Flow::pool("landing");
            let plan = flow.prepare("T-0001", "architect").value.unwrap();
            let fault = |seen: Stage| {
                if seen == stage {
                    let mut text = std::fs::read_to_string(&plan.path)?;
                    text.push_str("\n살아 있는 산출\n");
                    std::fs::write(&plan.path, text)?;
                }
                Ok(())
            };
            let error = refusal(abandon_with(&flow, &plan.path, &fault).value);
            assert!(error.starts_with("슬롯 라운드 파일이 빈 양식과 달라져 run-dir 을 지우지 않았습니다(산출 보존)"), "{stage:?}: {error}");
            assert!(error.contains(&plan.path.display().to_string()));
            assert!(plan.path.parent().unwrap().is_dir());
            assert!(std::fs::read_to_string(&plan.path).unwrap().contains("살아 있는 산출"));
        }
    }

    /// 놓기의 동기 실패·run-dir 지우기 실패 뒤 다시 실행이 남은 정리를 끝낸다(Python `test_sync_failure_converges_on_the_next_call`,
    /// `test_run_dir_removal_failure_converges_on_the_next_call`).
    #[test]
    fn abandon_converges_after_a_sync_or_removal_failure() {
        for stage in [Stage::AbandonSync, Stage::AbandonRemoval] {
            let flow = Flow::pool("converge");
            let plan = flow.prepare("T-0001", "architect").value.unwrap();
            let fault = at(stage, "주입한 실패");
            let error = abandon_with(&flow, &plan.path, &fault).value.unwrap_err();
            let text = error.to_string();
            if stage == Stage::AbandonRemoval {
                assert!(text.starts_with("run-dir 삭제 실패: ") && text.ends_with("같은 명령을 다시 실행하면 남은 정리를 이어 갑니다"), "{text}");
            } else {
                assert!(text.contains("주입한 실패"), "{text}");
            }
            assert!(flow.board_round("T-0001", "01-architect.md").is_none());
            assert!(plan.path.parent().unwrap().is_dir());
            assert_ne!(row_text(flow.records().last().unwrap(), "abandoned_at"), "None");
            assert!(flow.records().last().unwrap().get("abandoned_at").is_some());
            let result = abandon_with(&flow, &plan.path, &no_fault).value.unwrap();
            assert!(result.converged && result.board_removed && result.run_dir_removed, "{stage:?}: {result:?}");
            if stage == Stage::AbandonSync {
                assert!(result.sync_ready);
            }
            assert!(!plan.path.parent().unwrap().exists());
        }
    }

    /// 놓기(대체 선언·폐기 사유 선택)를 실패 주입과 함께 부른다.
    fn abandon_declared(flow: &Flow, copy: &Path, superseded_by: Option<u64>, fault: Fault) -> Called<Result<TicketAbandonResult, CopyError>> {
        flow.call(None, |ctx| {
            let cwd = CopyCwd::resolve(ctx, &flow.tree)?;
            abandon_ticket_copy_with(ctx, &AbandonRequest { copy, cwd: &cwd, assume_dead: true, superseded_by, discard_reason: None }, fault)
        })
    }

    /// architect 사본(순번 1)을 준비하고 board 에 순번 2 를 손으로 둬 중간 순번으로 만든다.
    fn middle_architect(flow: &Flow) -> pm_core::delegate_rounds::TicketCopyPlan {
        let plan = flow.prepare("T-0001", "architect").value.unwrap();
        std::fs::write(flow.rounds_dir("T-0001").join("02-developer.md"), "## 구현 보충 (developer · 2026-01-01)\n\n산출\n").unwrap();
        plan
    }

    /// run-dir 지우기에서 멈춘 중간 순번 놓기의 다시 실행 — 표시 줄은 다시 쓰지 않고(한 줄뿐), 자기가 붙인 줄 때문에 산출 보존으로
    /// 뒤집히지 않는다(Python `test_marker_is_not_a_second_write_and_does_not_block_the_retry`).
    #[test]
    fn abandon_retry_does_not_write_the_marker_twice() {
        let flow = Flow::pool("marker-once");
        let plan = middle_architect(&flow);
        let form = std::fs::read(&plan.board_path).unwrap();
        let marker = format!("{}\n", refused_line()).into_bytes();
        let error = abandon_declared(&flow, &plan.path, None, &at(Stage::AbandonRemoval, "주입한 실패")).value.unwrap_err().to_string();
        assert!(error.starts_with("run-dir 삭제 실패: "), "{error}");
        assert_eq!(std::fs::read(&plan.board_path).unwrap(), [form.clone(), marker.clone()].concat());
        let result = abandon_declared(&flow, &plan.path, None, &no_fault).value.unwrap();
        assert!(result.converged && !result.board_removed && result.run_dir_removed, "{result:?}");
        assert!(!plan.run_dir.exists());
        assert_eq!(std::fs::read(&plan.board_path).unwrap(), [form, marker].concat());
    }

    /// 대체 선언으로 기록을 닫은 뒤 run-dir 지우기에서 멈추면, 다시 실행은 선언을 다시 주지 않아도 기록에서 되읽어 끝낸다(Python
    /// `test_superseded_abandon_retry_omits_the_flag_and_still_converges`).
    #[test]
    fn superseded_abandon_retry_reads_the_declaration_back() {
        let flow = Flow::pool("supersede-retry");
        let plan = middle_architect(&flow);
        flow.fill(&plan.path, "\n대체된 산출.\n");
        let error = abandon_declared(&flow, &plan.path, Some(2), &at(Stage::AbandonRemoval, "주입한 실패")).value.unwrap_err().to_string();
        assert!(error.starts_with("run-dir 삭제 실패: "), "{error}");
        assert!(flow.records().last().unwrap().get("abandoned_at").is_some());
        assert!(plan.run_dir.exists());
        let result = abandon_declared(&flow, &plan.path, None, &no_fault).value.unwrap();
        assert!(result.converged, "{result:?}");
        assert!(!plan.run_dir.exists());
        let open = flow.call(None, |ctx| crate::delegate_records::ticket_copy_records(&flow.home, ctx.out, Some("T-0001"), true).unwrap()).value;
        assert!(open.is_empty());
    }

    /// 기록에 남지 않은 대체 선언은 다시 실행의 인자만으로 산출을 지우지 못한다 — 빈 양식 그대로 닫은 뒤 산출이 착지하면 대체 선언을
    /// 줘도 run-dir 을 보존하고 대체 확인 글도 기록도 남기지 않는다(Python
    /// `test_a_retry_only_flag_cannot_delete_output_the_closing_call_never_confirmed`).
    #[test]
    fn a_retry_only_declaration_cannot_delete_late_output() {
        let flow = Flow::pool("retry-flag");
        let plan = middle_architect(&flow);
        let error = abandon_declared(&flow, &plan.path, None, &at(Stage::AbandonRemoval, "주입한 실패")).value.unwrap_err().to_string();
        assert!(error.starts_with("run-dir 삭제 실패: "), "{error}");
        let closed = flow.records().last().unwrap().clone();
        assert!(closed.get("abandoned_at").is_some() && closed.get("superseded_by_ordinal").is_none());
        flow.fill(&plan.path, "\n늦게 착지한 산출.\n");
        let called = abandon_declared(&flow, &plan.path, Some(2), &no_fault);
        let refused = refusal(called.value);
        assert!(refused.starts_with("슬롯 라운드 파일이 빈 양식과 달라져 run-dir 을 지우지 않았습니다"), "{refused}");
        assert!(!called.err.contains("대체-확인"), "{}", called.err);
        assert!(flow.records().last().unwrap().get("superseded_by_ordinal").is_none());
        assert!(plan.run_dir.exists());
    }

    fn refused_line() -> String {
        pm_core::review_contract::pm_review_refused_line("architect")
    }
}
