//! 세션 종료 핸드오프 (Python `cli/handoff.py` 의 `PmHandoff`·`require_handoff_user_ack`).
//!
//! 계획 단계(읽기·판정·글 만들기)를 모두 끝낸 뒤 쓰기 단계(task 종료 기록, log, 대시보드, pm_state, 대여 기록 다시 기록)를 한다.
//! 막는 조건은 모두 첫 쓰기 전에 판정한다(설계 I2). 출력은 Python 과 같은 차례로 낸다: 계획 단계는 `[0/7]`·`[1/7]`·`[1b/7]`·차수
//! 줄까지만 내고 나머지 판정 결과는 값으로 들고 있다가 쓰기 단계의 제자리에서 낸다(설계 11.3절). 검증 명령은 실행하지 않는다.
//!
//! Ctrl+C 는 계획 단계 끝 한 곳에서만 멈추고(쓰기 0), 쓰기 단계는 끝까지 간 뒤 130 이다(K6). 깃발이 선 뒤 오류로 끝나면 오류 글을
//! 낸 뒤 130 이다.

use crate::clock::today_local;
use crate::ctx::Ctx;
use crate::fs::{is_absent, read_text, read_text_keep_newlines, rewrite_keep_mode, write_atomic, FsError};
use crate::handoff_dirty::{dirty_tree_check, DirtyOutcome};
use crate::handoff_git::{ahead_commit_count, shipping_paths, status_short_lines};
use crate::handoff_log::{commit_handoff_log_change, preview_handoff_log_change, LogCommit, LogPlanInput};
use crate::lease_store::{runtime_skill_entry, runtime_skill_entry_prefix};
use crate::paths::{dashboard_file, display, log_file, slot_path, task_pm_state_file, wiki_dir};
use crate::pool_store::{find_task, read_leases, read_records, slots_for_task_strict, with_lease_lock, write_leases};
use crate::raw_output::{raw_records, raw_storage};
use crate::regression::{applied_command, slot_check_error, slot_record_state, tree_verification, TreeVerificationError};
use crate::session_identity::validate_task_name_engine;
use crate::handoff_claims::{claimed_tickets_for_session, dashboard_lock};
use crate::slot_snapshot::{compare_slot_git, snapshot_slot_git};
use crate::task_lifecycle::close_task_session_after_handoff;
use crate::task_store::task_archive_candidates;
use crate::worktree_pool::{slot_worktree, SlotOpError};
use crate::worktree_status::{slot_git_status, RepoReads};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::handoff_prompt::build_handoff_prompt_output;
use pm_core::handoff_text::{
    flatten_ack_reason, log_entry_count, update_session_window, verify_entry_line, verify_state_text, DirtyAckStampError,
    LOG_ARCHIVE_SUGGEST_THRESHOLD, PM_STATE_LINE_WARNING_THRESHOLD, UNFINISHED_RAW_DISPLAY_LIMIT,
};
use pm_core::home::Home;
use pm_core::identity_args::{InvalidTaskName, Workspace};
use pm_core::session_history::infer_next_task_session_num;
use pm_core::slot_dashboard::{render_dashboard_section, upsert_dashboard_section};
use pm_core::slot_git_rules::apply_git_snapshot;
use pm_core::verify_rules::Resolved;
use pm_core::worktree_records::{HeadRelation, Task, LEASE_STATE_LEASED};
use pm_pycompat::pyfmt::{py_repr_str, py_splitlines, py_strip};
use pm_pycompat::pyjson::{py_str_value, JValue};
use std::path::PathBuf;

/// 인계 프롬프트 템플릿을 꺼내는 플레이북 파일 이름(wiki 아래).
const PLAYBOOK_FILE: &str = "pm_playbook.md";
/// 손으로 할 일 목록이 가리키는 부트스트랩 스킬.
const BOOTSTRAP_SKILL: &str = "pm-bootstrap";
/// pm_state 길이 미리보기의 빠지는·더하는 줄 상한.
const WINDOW_PREVIEW_LINES: usize = 5;

/// 검사를 지난 핸드오프 대상 task 이름(Python 엔진 쪽 재검사를 형으로 대신한다, K7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffTask(String);

impl HandoffTask {
    /// R5-01 `validate_task_name_engine` 을 지난 이름만 만든다. 바깥 `Err` 는 등록부 읽기 실패(엔진 오류).
    pub fn validate(home: &Home, name: &str) -> Result<Result<HandoffTask, InvalidTaskName>, EngineError> {
        Ok(validate_task_name_engine(home, name)?.map(|()| HandoffTask(name.to_string())))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// 공백뿐이 아닌 `--ack-dirty` 사유를 한 줄로 편 값.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AckReason(String);

impl AckReason {
    /// 공백뿐이면 None. 아니면 `flatten_ack_reason` 으로 한 줄로 편 값.
    pub fn new(text: &str) -> Option<AckReason> {
        (!py_strip(text).is_empty()).then(|| AckReason(flatten_ack_reason(text)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// 핸드오프 요청. 차수와 세션 요약은 요청에 없다(pm_state 와 log 로만 정한다).
#[derive(Clone, Debug)]
pub struct HandoffRequest {
    pub task: HandoffTask,
    pub dry_run: bool,
    pub user_ack: Option<String>,
    pub ack_dirty: Option<AckReason>,
    pub force_handoff: bool,
    pub auto_trigger: bool,
}

/// task 가 보유한 슬롯 — 폴더가 없으면 `worktree` None(폴더는 있는데 `.git` 이 없으면 해소 때 엔진 오류다).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldSlot {
    pub slot: String,
    pub repo: String,
    pub worktree: Option<PathBuf>,
}

/// 미마감 raw 기록 알림 — 기록 파일 자리와 미마감 행(파일이 없으면 None).
struct RawSweep {
    record: PathBuf,
    rows: Option<Vec<JValue>>,
}

/// 계획 단계가 만든 값.
struct Plan {
    held: Vec<HeldSlot>,
    session_num: u64,
    date: String,
    summary: String,
    dirty_ack_note: Option<String>,
    verify_line: String,
    log: LogCommit,
    dashboard_section: String,
    state_path: PathBuf,
    state_text: String,
    window_text: String,
    prompt: String,
    raw: RawSweep,
}

fn slot_error(error: SlotOpError) -> PmError {
    slot_check_error(error).into()
}

/// 핸드오프 전체. `Ok(Success|Rejected|Interrupted)`, 처리하지 못한 실패는 `Err`. `interrupted` 는 Ctrl+C 깃발을 읽는다.
///
/// 종료 코드는 이 한 곳에서 정한다: 결과를 받은 뒤 깃발이 서 있으면 결과 종류(성공, 막힘, 오류)와 상관없이 130 이다. 이미 낸
/// 글은 그대로 두고, 오류는 그 글을 낸 뒤 130 이다(설계 I9).
pub fn run_handoff(ctx: &Ctx, request: &HandoffRequest, interrupted: &dyn Fn() -> bool) -> Result<Exit, PmError> {
    let result = handoff(ctx, request, interrupted);
    if !interrupted() {
        return result;
    }
    match &result {
        Err(PmError::Reject(text)) => ctx.out.err_line(text),
        Err(PmError::Engine(engine)) => {
            ctx.out.flush();
            for line in engine.lines() {
                ctx.out.err_line(&line);
            }
        }
        Ok(_) => {}
    }
    Ok(Exit::Interrupted)
}

/// 계획과 쓰기. 깃발은 계획 단계 끝(쓰기 0 으로 멈춤)과 쓰기 끝(끝까지 썼다는 글)에서만 읽는다. 종료 코드는 `run_handoff` 가 정한다.
fn handoff(ctx: &Ctx, request: &HandoffRequest, interrupted: &dyn Fn() -> bool) -> Result<Exit, PmError> {
    let plan = match plan(ctx, request)? {
        Ok(plan) => plan,
        Err(exit) => return Ok(exit),
    };
    if interrupted() {
        ctx.out.err_line(PLAN_STOPPED);
        return Ok(Exit::Rejected);
    }
    let exit = write(ctx, request, &plan)?;
    if exit == Exit::Success && interrupted() {
        ctx.out.err_line(if request.dry_run { PLAN_STOPPED } else { WRITE_FINISHED });
    }
    Ok(exit)
}

/// 계획 단계 끝에서 깃발을 본 글(쓰기 0).
const PLAN_STOPPED: &str = "[중단] Ctrl+C — 쓰기 전에 멈췄다. log/current.md·pm_state·dashboard·대여 기록 어느 것도 바꾸지 않았다.";
/// 쓰기 단계 중 깃발이 선 글(끝까지 씀).
const WRITE_FINISHED: &str = "[중단] Ctrl+C — 핸드오프 기록은 끝까지 썼다. 같은 명령으로 다시 실행하면 같은 차수로 갱신한다.";

// ── 계획 단계 ────────────────────────────────────────────────────────────

/// 계획 단계. 막히면 `Ok(Err(종료))`(글은 이미 냈다).
fn plan(ctx: &Ctx, request: &HandoffRequest) -> Result<Result<Plan, Exit>, PmError> {
    let out = ctx.out;
    let task = request.task.as_str();
    let record = match check_registration(ctx, task)? {
        Ok(record) => record,
        Err(exit) => return Ok(Err(exit)),
    };
    let held = held_slots(ctx, task)?;
    let date = today_local(ctx.clock)?;
    if !check_user_ack(ctx, task, request.user_ack.as_deref(), request.dry_run) {
        return Ok(Err(Exit::Rejected));
    }
    out.line(&format!(
        "[pm handoff] task {task} 핸드오프 시작 (dry_run={}, 보유 작업 폴더 {}개)",
        if request.dry_run { "True" } else { "False" },
        held.len()
    ));
    out.line("\n[0/7] dirty-tree 통과 조건 (남은 미커밋 변경 — 첫 mutation 전 판정)...");
    let dirty_ack_note = match dirty_tree_check(ctx, &held, request)? {
        DirtyOutcome::Pass { ack_note } => ack_note,
        DirtyOutcome::Blocked => return Ok(Err(Exit::Rejected)),
    };
    out.line("\n[1/7] 검증 기록 (바뀐 슬롯의 최근 기록 · 실행하지 않음)...");
    let changed = changed_slots(ctx, task, &held)?;
    let items = match verify_items(ctx, task, &changed)? {
        Ok(items) => items,
        Err(exit) => return Ok(Err(exit)),
    };
    for (slot, text) in &items {
        out.line(&format!("  · {slot} 검증: {text}"));
    }
    let verify_line = verify_entry_line(&items, if held.is_empty() { "보유 슬롯 없음" } else { "바뀐 슬롯 없음" });
    out.line("\n[1b/7] 출하 변경 surface (비차단·릴리즈 라이브 시험은 따로)...");
    if request.dry_run {
        out.line("  [dry-run] 출하 변경 surface skip (미리보기).");
    } else {
        shipping_lines(ctx, &held, &changed)?;
    }
    let state_path = task_pm_state_file(&ctx.home, task);
    let state_text = match read_text(&state_path) {
        Ok(text) => text,
        Err(FsError::Io { error, .. }) if is_absent(&error) => {
            out.err_line(&format!(
                "\n[중단] task pm_state가 없다: {} — 차수를 임의 지정하지 않고 task state를 먼저 복구하라.",
                display(&state_path)
            ));
            return Ok(Err(Exit::Rejected));
        }
        Err(error) => return Err(EngineError::from(error).into()),
    };
    let log_text = read_log_text(&ctx.home)?;
    let Some(session_num) = infer_next_task_session_num(Some(&state_text), Some(&log_text), task, if read_records(&ctx.home).map_err(EngineError::from)?.task_open(task) { None } else { record.closed_session })? else {
        out.err_line(&format!(
            "\n[중단] task {} pm_state에서 현재 차수를 추론할 수 없다 — task state를 복구하라.",
            py_repr_str(task)
        ));
        return Ok(Err(Exit::Rejected));
    };
    out.line(&format!("  ✓ task state+log 차수 자동 복구: {session_num}차"));
    let summary = format!("task {task} 세션 핸드오프");
    let input = LogPlanInput { session_num, date: &date, task, dirty_ack_note: dirty_ack_note.as_deref(), verify_line: &verify_line };
    let log = preview_handoff_log_change(&ctx.home, &input)?.map_err(stamp_error)?;
    let claims = claimed_tickets_for_session(&ctx.home, task)?;
    let dashboard_section = render_dashboard_section(task, session_num, &summary, &claims, &date);
    let window_text = window_or_error(&state_text, session_num, &date, &summary, &state_path)?;
    let playbook = read_text(&wiki_dir(&ctx.home).join(PLAYBOOK_FILE)).map_err(EngineError::from)?;
    let prompt = build_handoff_prompt_output(&playbook, session_num, &summary, &date, task, runtime_skill_entry_prefix(ctx.env));
    let raw = raw_sweep(ctx, request.dry_run)?;
    Ok(Ok(Plan {
        held,
        session_num,
        date,
        summary,
        dirty_ack_note,
        verify_line,
        log,
        dashboard_section,
        state_path,
        state_text,
        window_text,
        prompt,
        raw,
    }))
}

/// `_task_registration_status`·`_task_is_registered` — 대여 기록 task 행(엄격 읽기). 없으면 보관 폴더가 있는지에 따라 보관·미등록 거절.
fn check_registration(ctx: &Ctx, task: &str) -> Result<Result<Task, Exit>, PmError> {
    if let Some(record) = find_task(&ctx.home, task)? {
        return Ok(Ok(record));
    }
    let archives = task_archive_candidates(&ctx.home, task)?;
    let shown = py_repr_str(task);
    if archives.is_empty() {
        ctx.out.err_line(&format!(
            "\n[중단] 미등록 task {shown} — handoff는 task를 생성하지 않는다. bootstrap으로 task를 생성/재개한 뒤 다시 시도하라. \
(log/current.md·pm_state·dashboard 어떤 것도 건드리지 않는다.)"
        ));
    } else {
        let names: Vec<String> =
            archives.iter().map(|path| path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()).collect();
        ctx.out.err_line(&format!(
            "\n[중단] task {shown} 은(는) 종료 archive로 보관됨 ({}) — 새 task로 bootstrap하지 않는다. `pm config task reopen {task}` \
(복수 후보면 `--archive <basename>` 추가) 후 bootstrap으로 재진입하라. (log/current.md·pm_state·dashboard 어떤 것도 건드리지 않는다.)",
            names.join(", ")
        ));
    }
    Ok(Err(Exit::Rejected))
}

/// `_task_held_slots` — 엄격 해소한 보유 슬롯마다 슬롯 확인(git 을 부르기 전에 모든 슬롯을 본다, `.git` 없는 폴더는 엔진 오류).
fn held_slots(ctx: &Ctx, task: &str) -> Result<Vec<HeldSlot>, PmError> {
    let mut held = Vec::new();
    for lease in slots_for_task_strict(&ctx.home, task)? {
        let worktree = slot_worktree(ctx, &lease.slot).map_err(slot_error)?;
        held.push(HeldSlot { slot: lease.slot, repo: lease.repo, worktree });
    }
    Ok(held)
}

/// `require_handoff_user_ack` — 미리보기는 안내만, 실제 실행은 확인 값이 task 이름과 같아야 한다.
fn check_user_ack(ctx: &Ctx, task: &str, user_ack: Option<&str>, dry_run: bool) -> bool {
    let shown = py_repr_str(task);
    if dry_run {
        ctx.out.line(&format!(
            "[dry-run] 쓰기 0 미리보기는 사용자 ack 없이 허용한다. 실제 task {shown} 핸드오프를 실행하려면 사용자 명시 승인이 필요하다 — \
먼저 사용자에게 핸드오프 여부를 확인하라. 승인한 사용자만 `--user-ack {task}`를 대상값 그대로 붙여 실행하라(세션 자동 부착 금지)."
        ));
        return true;
    }
    if user_ack == Some(task) {
        ctx.out.line(&format!("[승인 감사] pm handoff: 사용자 승인 토큰이 task {shown} 대상값 {shown}에 연결됨."));
        return true;
    }
    let mismatch = match user_ack {
        Some(given) => format!(" 제공된 값 {}은 대상값 {shown}에 연결되지 않았다.", py_repr_str(given)),
        None => String::new(),
    };
    ctx.out.err_line(&format!(
        concat!(
            "[중단] pm handoff task {shown}: 세션 핸드오프에는 사용자 명시 승인이 필요하다.{mismatch}\n",
            "  1순위: 사용자에게 핸드오프 여부를 확인하라.\n",
            "  부차 수단: 승인한 사용자만 `--user-ack {task}`를 대상값 그대로 붙여 실행하라(세션 자동 부착 금지)."
        ),
        shown = shown,
        mismatch = mismatch,
        task = task
    ));
    false
}

/// `_slot_has_changes` — 기록 없음·branch 변경·head 가 match 아님·dirty 면 바뀐 슬롯과 그 사유.
fn slot_change(ctx: &Ctx, slot: &str) -> Result<(bool, String), PmError> {
    let compared = compare_slot_git(ctx, slot)?;
    if compared.unrecorded {
        return Ok((true, "상태 미기록·보수적 변경 취급".into()));
    }
    if !compared.branch_match {
        return Ok((true, "branch 변경".into()));
    }
    if compared.head_relation != HeadRelation::Match {
        return Ok((true, format!("head {}(전진/재설정)", compared.head_relation.as_str())));
    }
    let status = slot_git_status(ctx, slot, &mut RepoReads::default()).map_err(slot_error)?;
    if status.get("dirty") == Some(&JValue::Bool(true)) {
        return Ok((true, "dirty(미커밋 변경)".into()));
    }
    Ok((false, "head match·clean".into()))
}

/// `_classify_task_changed_slots` — 바뀐 보유 슬롯(차례 그대로). 바뀌지 않은 슬롯과 0개·전부 무변경은 줄로 알린다.
fn changed_slots(ctx: &Ctx, task: &str, held: &[HeldSlot]) -> Result<Vec<String>, PmError> {
    let shown = py_repr_str(task);
    if held.is_empty() {
        ctx.out.line(&format!("  · task {shown} 보유 슬롯 0개 — 검증 기록·출하 변경 대상 없음(skip)."));
        return Ok(Vec::new());
    }
    let mut changed = Vec::new();
    for slot in held {
        let (is_changed, reason) = slot_change(ctx, &slot.slot)?;
        if is_changed {
            changed.push(slot.slot.clone());
        } else {
            ctx.out.line(&format!("  · {} — 변경 흔적 없음({reason})·검증 기록 생략.", slot.slot));
        }
    }
    if changed.is_empty() {
        ctx.out.line(&format!(
            "  · task {shown} 보유 {}슬롯 전부 무변경 — 변경 슬롯 없음(검증 기록·출하 변경 대상 0).",
            held.len()
        ));
    }
    Ok(changed)
}

/// `_verify_items` — 바뀐 슬롯마다 검증 상태 한 마디(최근 기록만 읽는다). 대상·표기 오류는 `[중단]`(글은 낸다).
fn verify_items(ctx: &Ctx, task: &str, changed: &[String]) -> Result<Result<Vec<(String, String)>, Exit>, PmError> {
    let mut items = Vec::new();
    for slot in changed {
        let judged = match tree_verification(ctx, &slot_path(&ctx.home, slot)) {
            Ok(judged) => judged,
            Err(TreeVerificationError::Target(error)) => return Ok(Err(stop_before_writes(ctx, &error.to_string()))),
            Err(TreeVerificationError::Notation(error)) => return Ok(Err(stop_before_writes(ctx, &error.to_string()))),
            Err(TreeVerificationError::Pm(error)) => return Err(error),
        };
        let resolved = judged.resolved.unwrap_or(Resolved { value: None, source: None });
        let record = match applied_command(Some(&resolved)) {
            Some(command) => {
                let workspace = Workspace {
                    slot: slot.clone(),
                    repo: judged.target.as_ref().map(|(repo, _)| repo.clone()),
                    session: Some(task.to_string()),
                    readonly: false,
                };
                Some(slot_record_state(ctx, &workspace, command)?)
            }
            None => None,
        };
        items.push((slot.clone(), verify_state_text(&resolved, record.as_ref())));
    }
    Ok(Ok(items))
}

fn stop_before_writes(ctx: &Ctx, text: &str) -> Exit {
    ctx.out.err_line(&format!("\n[중단] {text} (log/current.md·pm_state.md 어떤 것도 건드리지 않는다.)"));
    Exit::Rejected
}

/// `_shipping_surface_for_slots` — 바뀐 슬롯마다 출하 변경 줄. 폴더 없는 슬롯은 판정하지 않는다(K1).
fn shipping_lines(ctx: &Ctx, held: &[HeldSlot], changed: &[String]) -> Result<(), PmError> {
    let out = ctx.out;
    if changed.is_empty() {
        out.line("  · task 변경 슬롯 0개 — 출하 변경 surface 대상 없음(미push 변경 없음).");
        return Ok(());
    }
    for slot in changed {
        out.line(&format!("  ▷ {slot} 출하 변경:"));
        let Some(tree) = held.iter().find(|held| &held.slot == slot).and_then(|held| held.worktree.as_ref()) else {
            out.line("  · 슬롯 폴더 없음 — 출하 변경을 판정하지 않는다.");
            continue;
        };
        let judged = shipping_paths(ctx.git, tree)?;
        if !judged.hits.is_empty() {
            out.line(&format!(
                "  ⚠ 미검증 출하 변경 {}파일 — 릴리즈 전 라이브 시험 필요: `pm board live-test record`.",
                judged.hits.len()
            ));
        } else if judged.baseline_unresolved {
            out.line("  ⚠ 미검증 출하 변경 가능성 (미push diff 분류 불명·baseline 해소불가) — 릴리즈 전 라이브 시험 확인 필요.");
        } else {
            out.line("  출하 변경 없음 (미push diff 가 비-출하·또는 push 없음) — release 라이브 불요.");
        }
    }
    Ok(())
}

/// log 글(차수 추론용). 없으면 엔진 오류(D7).
fn read_log_text(home: &Home) -> Result<String, PmError> {
    let path = log_file(home);
    match read_text_keep_newlines(&path) {
        Ok(text) => Ok(text),
        Err(FsError::Io { error, .. }) if is_absent(&error) => Err(EngineError::new(
            "OS 오류",
            format!("기록 파일 없음: {}", crate::paths::rel_to_repo(home, &path)),
        )
        .into()),
        Err(error) => Err(EngineError::from(error).into()),
    }
}

/// 구간 정리 — 실패는 쓰기 전 엔진 오류에 pm_state 경로 원인 줄(표 4.5, D5).
fn window_or_error(state: &str, session_num: u64, date: &str, summary: &str, path: &std::path::Path) -> Result<String, PmError> {
    update_session_window(state, session_num, date, summary)
        .map_err(|error| PmError::Engine(error.caused_by(format!("pm_state 파일: {}", display(path)))))
}

/// ack 사유를 적을 자리가 없음 — 같은 차수 항목은 머리 줄로 시작해 실제 log 로는 닿지 않는다. 닿으면 엔진 오류다.
fn stamp_error(error: DirtyAckStampError) -> PmError {
    EngineError::new(DirtyAckStampError::TYPE_NAME, error.to_string()).into()
}

/// `_unfinished_raw_step` 의 읽기 — 실제 실행은 raw 기록 잠금 안, 미리보기는 잠금 없이(D14). 깨진 기록은 쓰기 전 엔진 오류(D4).
fn raw_sweep(ctx: &Ctx, dry_run: bool) -> Result<RawSweep, PmError> {
    let (_, record) = raw_storage(&ctx.home, None)?;
    let exists = match std::fs::symlink_metadata(&record) {
        Ok(_) => true,
        Err(error) if is_absent(&error) => false,
        Err(error) => return Err(EngineError::from(FsError::io(error, &record)).into()),
    };
    let rows = if exists { Some(raw_records(&record, true, !dry_run).map_err(EngineError::from)?) } else { None };
    Ok(RawSweep { record, rows })
}

// ── 쓰기 단계 ────────────────────────────────────────────────────────────

fn write(ctx: &Ctx, request: &HandoffRequest, plan: &Plan) -> Result<Exit, PmError> {
    let out = ctx.out;
    let task = request.task.as_str();
    let number = plan.session_num;
    out.line("\n[세션] 종료 기록(닫힘) (log write 전)...");
    if request.dry_run {
        out.line(&format!("  [dry-run] 종료 기록 예고: {task} (실행 생략)."));
    } else if close_task_session_after_handoff(ctx, task, number).map_err(slot_error)?.is_none() {
        out.err_line(&format!("  [중단] task {} 기록에 없음 — 멱등성 신호를 기록하지 못했다.", py_repr_str(task)));
        return Ok(Exit::Rejected);
    } else {
        out.line(&format!("  ✓ task 종료 기록: {task} → 닫힘 (재실행=같은 차수·다음 bootstrap=재개/N+1)"));
    }
    out.line("\n[2/7] log/current.md handoff entry append/갱신...");
    let log = if request.dry_run {
        plan.log.clone()
    } else {
        let input = LogPlanInput {
            session_num: number,
            date: &plan.date,
            task,
            dirty_ack_note: plan.dirty_ack_note.as_deref(),
            verify_line: &plan.verify_line,
        };
        commit_handoff_log_change(&ctx.home, &input)?.map_err(stamp_error)?
    };
    log_lines(ctx, request.dry_run, number, plan.dirty_ack_note.as_deref(), &log);
    let entries = log_entry_count(&read_log_text(&ctx.home)?);
    if entries > LOG_ARCHIVE_SUGGEST_THRESHOLD {
        out.line(&format!(
            "  ⚠ log/current.md entry {entries}개 > {LOG_ARCHIVE_SUGGEST_THRESHOLD} — `pm log archive --before <날짜>` 로 오래된 entry 를 옮겨 확정하기를 권장 (부트스트랩 읽기 비용 ↓)."
        ));
    }
    out.line("\n[2b/7] 대시보드 자기 섹션 overwrite (수정형)...");
    if request.dry_run {
        out.line(&format!("  [dry-run] 대시보드 자기 섹션 overwrite 예고: ## {task}"));
    } else {
        let path = write_dashboard_section(&ctx.home, task, &plan.dashboard_section)?;
        out.line(&format!("  ✓ 대시보드 자기 섹션 overwrite: {} (## {task})", display(&path)));
    }
    let checked = window_step(ctx, request.dry_run, plan, log.same_session_rerun)?;
    out.line("\n[4/7] pm_state.md 길이 검증...");
    let line_count = py_splitlines(&checked, false).len();
    if line_count > PM_STATE_LINE_WARNING_THRESHOLD {
        out.line(&format!("  ⚠ pm_state.md 길이 {line_count} 라인 > {PM_STATE_LINE_WARNING_THRESHOLD} 라인 임계값."));
        out.line("  ⚠ 과거 세션 정리 누락 신호 — §세션 식별 sliding window 정리를 점검하라.");
    } else {
        out.line(&format!("  ✓ pm_state.md {line_count} 라인 (임계값 {PM_STATE_LINE_WARNING_THRESHOLD} 이하)."));
    }
    out.line("\n[5/7] 인계 프롬프트 출력...");
    out.line(&plan.prompt);
    git_dump(ctx)?;
    out.line("\n[6b/7] 미마감 raw sweep (비차단·경고)...");
    print_raw_sweep(ctx, &plan.raw);
    manual_steps(ctx);
    if record_snapshots(ctx, task, request.dry_run, &plan.held)? == Exit::Rejected {
        return Ok(Exit::Rejected);
    }
    if request.dry_run {
        out.line("\n[dry-run] 완료 — 실제 파일 편집은 실행하지 않았다.");
    } else {
        out.line(&format!("\n[완료] PM {number}차 핸드오프 자동화 완료."));
    }
    Ok(Exit::Success)
}

/// `[2/7]` 의 결과 줄들.
fn log_lines(ctx: &Ctx, dry_run: bool, number: u64, note: Option<&str>, log: &LogCommit) {
    let out = ctx.out;
    if let Some(warning) = &log.warning {
        out.err_line(&format!("  ⚠ {warning}"));
    }
    let indented = format!("  {}", log.preview.replace('\n', "\n  "));
    if log.same_session_rerun {
        out.line(&format!("[모드] 같은 차수({number}) 재실행 — entry 갱신·윈도 shift 생략"));
        if let Some(note) = note {
            out.line(&format!("  ✓ dirty-tree ack 사유 멱등 upsert: {note}"));
        }
        if dry_run {
            out.line("  [dry-run] 기존 entry 본문 유지·기계 소유 구획 갱신 미리보기:");
            out.line(&indented);
        } else {
            out.line(&format!("  ✓ 기존 handoff entry 유지·entries 목록 갱신 (PM {number}차)"));
        }
    } else if dry_run {
        out.line("  [dry-run] log/current.md 에 append 할 skeleton:");
        out.line(&indented);
    } else {
        out.line(&format!("  ✓ log/current.md handoff entry skeleton append (PM {number}차)"));
    }
}

/// `_write_dashboard_section` — 대시보드 잠금 안에서 최신 파일을 읽어 자기 절만 바꾸고 `dashboard.md.tmp` 로 원자 교체한다.
fn write_dashboard_section(home: &Home, task: &str, section: &str) -> Result<PathBuf, PmError> {
    let path = dashboard_file(home);
    dashboard_lock(home, || {
        let existing = match read_text(&path) {
            Ok(text) => text,
            Err(FsError::Io { error, .. }) if is_absent(&error) => String::new(),
            Err(error) => return Err(EngineError::from(error).into()),
        };
        let updated = upsert_dashboard_section(&existing, task, section);
        let parent = path.parent().expect("대시보드는 log 폴더 아래");
        std::fs::create_dir_all(parent).map_err(|error| EngineError::from(FsError::io(error, parent)))?;
        write_atomic(&path, updated.as_bytes()).map_err(EngineError::from)?;
        Ok(())
    })?;
    Ok(path)
}

/// `[3/7]` — 실제 실행은 pm_state 를 다시 읽어 구간 정리를 다시 계산하고 쓴다. 길이 검증에 쓸 글을 돌려준다(미리보기는 고치기 전 글).
fn window_step(ctx: &Ctx, dry_run: bool, plan: &Plan, same_session_rerun: bool) -> Result<String, PmError> {
    let out = ctx.out;
    let number = plan.session_num;
    out.line("\n[3/7] pm_state.md 세션 식별 sliding window 정리...");
    let (old, new) = if dry_run {
        (plan.state_text.clone(), plan.window_text.clone())
    } else {
        let current = read_text(&plan.state_path).map_err(EngineError::from)?;
        let updated = window_or_error(&current, number, &plan.date, &plan.summary, &plan.state_path)?;
        (current, updated)
    };
    let write_state = |text: &str| -> Result<(), PmError> { Ok(rewrite_keep_mode(&plan.state_path, text.as_bytes()).map_err(EngineError::from)?) };
    if same_session_rerun {
        if new == old {
            out.line(&format!("  ↷ 같은 차수({number}) 재실행 — 세션 window shift 생략(write 0·이미 반영)."));
        } else if dry_run {
            out.line(&format!("  [dry-run] 같은 차수({number}) log 선행 반쪽 상태 — 세션 window 미반영분 복구 예고."));
        } else {
            write_state(&new)?;
            out.line(&format!("  ✓ 같은 차수({number}) log 선행 반쪽 상태 — 세션 window 미반영분 복구."));
        }
    } else if dry_run {
        let old_lines = py_splitlines(&old, false);
        let new_lines = py_splitlines(&new, false);
        out.line("  [dry-run] pm_state.md 세션 식별 절 변경 예고:");
        for line in old_lines.iter().filter(|line| !new_lines.contains(line)).take(WINDOW_PREVIEW_LINES) {
            out.line(&format!("  - {line}"));
        }
        for line in new_lines.iter().filter(|line| !old_lines.contains(line)).take(WINDOW_PREVIEW_LINES) {
            out.line(&format!("  + {line}"));
        }
    } else {
        write_state(&new)?;
        out.line(&format!("  ✓ pm_state.md 세션 식별 sliding window 정리 완료 (PM {number}차 추가·최근 최대 3개 유지)"));
    }
    Ok(if dry_run { old } else { new })
}

/// `[6/7]` — PM 홈 `status -s`(쓴 뒤의 상태)와 미push 커밋 수.
fn git_dump(ctx: &Ctx) -> Result<(), PmError> {
    let out = ctx.out;
    out.line("\n[6/7] git status dump...");
    let lines = status_short_lines(ctx.git, &ctx.home.root)?;
    out.line(&format!("  변경 파일 수: {}", lines.len()));
    if lines.is_empty() {
        out.line("  (변경 없음)");
    } else {
        out.line("  git status -s 출력:");
        for line in &lines {
            out.line(&format!("    {line}"));
        }
    }
    match ahead_commit_count(ctx.git, &ctx.home.root)? {
        None => out.line("  (미push commit 수 미해소 — upstream 미설정·detached·원격 부재)"),
        Some((count, reference)) if count > 0 => out.line(&format!(
            "  ⚠ 미push commit {count}개 (기준 {reference}) — 아래 [7/7] push 단계에서 올려라(미push 기록은 다음 세션에 안 보인다)."
        )),
        Some((_, reference)) => out.line(&format!("  미push commit 없음 (기준 {reference}).")),
    }
    Ok(())
}

/// `_report_unfinished_raw` — 기록 파일 자리, 미마감 건수와 최신 몇 건.
fn print_raw_sweep(ctx: &Ctx, raw: &RawSweep) {
    let out = ctx.out;
    out.line(&format!("  이 기록 파일 기준: {}", display(&raw.record)));
    let Some(rows) = &raw.rows else {
        out.line("  raw 출력 기록 없음 — 미마감 raw 0건.");
        return;
    };
    if rows.is_empty() {
        out.line("  미마감 raw 없음.");
        return;
    }
    out.line(&format!("  ⚠ 미마감 raw {}건 — 비정상 종료 잔존. 전체 조회: `pm delegate raw --unfinished`", rows.len()));
    for row in rows.iter().take(UNFINISHED_RAW_DISPLAY_LIMIT) {
        let field = |key: &str| py_str_value(row.get(key));
        out.line(&format!(
            "    - {} · {} · {} · role={} · id={}",
            field("started_at"),
            field("surface"),
            field("harness"),
            field("role"),
            field("id")
        ));
    }
    if rows.len() > UNFINISHED_RAW_DISPLAY_LIMIT {
        out.line(&format!("    … 외 {}건", rows.len().saturating_sub(UNFINISHED_RAW_DISPLAY_LIMIT)));
    }
}

/// `[7/7]` 손으로 할 일 목록(명령 표기는 `pm …`, 설계 D15).
fn manual_steps(ctx: &Ctx) {
    let out = ctx.out;
    out.line("\n[7/7] PM 이 손으로 할 남은 일:");
    out.line(&format!(
        "  [ ] log/current.md handoff entry 본문 채우기 — lean 3섹션(읽기범위·메타학습·다음intent)+회귀/incident(검증 줄은 엔진이 적었다). \
board/git/log 대량 재열거 금지({} 라이브).",
        runtime_skill_entry(ctx.env, BOOTSTRAP_SKILL)
    ));
    out.line("  [ ] domain capture 검토 — `pm domain capture --tickets \"T-0001,T-0002\"`(이 세션 done ticket ID·콤마분리 또는 공백 나열) 출력 보고 ⚠/gap 페이지 갱신/신설(채록·surface-only).");
    out.line("        갱신 = 현재-진실 *교체* — 세션별 차이를 페이지에 덧붙이지 마라('언제 왜 바뀌었나'는 log/ADR 몫·domain lint `history` 기준).");
    out.line("  [ ] pm_state.md '진행 중인 의사결정' 표 갱신");
    out.line("  [ ] 열린 todo 정리 — 끝낸 것은 `pm config task todo done <task> <ID>`. 남은 것은 그대로 다음 세션이 승계한다(등록일이 묵은 정도를 보인다).");
    out.line("  [ ] git commit — **경로를 명시**하라: `git commit -m \"<메시지>\" -- .project_manager/wiki/log/current.md <이번 세션에 고친 wiki 문서 경로들>` (Co-Authored-By: Claude 트레일러 포함)");
    out.line("  [ ] PM 홈 push(private 자율) — commit 후 `git push`. 보호 브랜치(공개 제품 repo)는 사용자 승인이 필요해 여기서 밀지 마라.");
}

/// `_record_task_slot_snapshots` — 보유 슬롯 전부의 git 상태 다시 기록(미리보기는 예고만). 소유를 잃은 슬롯에서 멈춘다.
fn record_snapshots(ctx: &Ctx, task: &str, dry_run: bool, held: &[HeldSlot]) -> Result<Exit, PmError> {
    let out = ctx.out;
    out.line("\n[상태 다시 기록] task 보유 슬롯 git 상태 다시 기록 (집합 전체 두고 간다)...");
    if held.is_empty() {
        out.line(&format!("  · task {} 보유 슬롯 0개 — 상태 다시 기록 대상 없음(무해 skip).", py_repr_str(task)));
        return Ok(Exit::Success);
    }
    for slot in held {
        if dry_run {
            out.line(&format!("  [dry-run] git 상태 다시 기록 예고: {} (실행 생략).", slot.slot));
            continue;
        }
        match record_owned_snapshot(ctx, &slot.slot, task)? {
            Some(line) => out.line(&line),
            None => {
                out.err_line(&format!(
                    "  [중단·소유권 재검증] task 슬롯 {}은 더 이상 state=leased && session={}가 아닙니다 — git 상태 다시 기록 중단. \
새 소유자의 lease.git을 덮어쓰지 않습니다.",
                    py_repr_str(&slot.slot),
                    py_repr_str(task)
                ));
                return Ok(Exit::Rejected);
            }
        }
    }
    Ok(Exit::Success)
}

/// `_record_slot_snapshot` — 대여 기록 잠금 한 구간에서 소유 재확인(그 슬롯의 첫 행이 이 task 의 leased 행)과 상태 기록 쓰기(D12).
/// 소유를 잃었으면 None, 아니면 낼 줄.
fn record_owned_snapshot(ctx: &Ctx, slot: &str, task: &str) -> Result<Option<String>, PmError> {
    with_lease_lock(&ctx.home, || {
        let mut leases = read_leases(&ctx.home).map_err(EngineError::from)?;
        let Some(index) = leases.iter().position(|lease| lease.slot == slot) else { return Ok(None) };
        if leases[index].state != LEASE_STATE_LEASED || leases[index].session != task {
            return Ok(None);
        }
        let object = |git: &Option<JValue>| git.clone().filter(|git| matches!(git, JValue::Obj(_)));
        let before = object(&leases[index].git);
        apply_git_snapshot(&mut leases[index], snapshot_slot_git(ctx, slot)?, None);
        write_leases(&ctx.home, &leases)?;
        let after = object(&leases[index].git);
        Ok(Some(match after {
            Some(after) if Some(&after) != before.as_ref() => format!(
                "  ✓ git 상태 다시 기록: {slot} → branch=`{}` head=`{}` (실갱신·여기 두고 간다)",
                py_str_value(after.get("branch")),
                py_str_value(after.get("head"))
            ),
            _ => format!(
                "  · git 상태 다시 기록 무변경: {slot} — 슬롯 live 상태 기록 불가·기존 기록 유지(상태 기록 불가·차기 0단계는 기존 상태 기록 기준·무해)."
            ),
        }))
    })
}

#[cfg(test)]
pub(crate) mod testhome {
    //! 핸드오프 시험 홈 — 홈 뿌리가 git 저장소이고(커밋 하나, `.local`·`work` 는 ignore), 코드 원격을 clone 한 슬롯 `work/code_1`
    //! (브랜치 `t1`)을 task `t1` 이 보유한다. 대여 기록의 슬롯 상태는 처음에 live 와 같다. 시계는 2026-12-11T02:30:00Z, 현지 +09:00.
    use super::*;
    use pm_core::worktree_records::{OpenedBy, SessionRow};
    use crate::board_git::testhome::{sh, Memory, PlainDir};
    use crate::clock::UtcInstant;
    use crate::env::Env;
    use crate::git::{GitRunner, RealGit};
    use crate::handoff_git::testgit::quiet_env;
    use crate::out::{Encoding, Out, Sink};
    use crate::paths::{home_at, leases_file};
    use crate::slot_snapshot::record_git_snapshot;
    use crate::worktree_git::slot_fixture::FixedClock;

    pub const TASK: &str = "t1";
    pub const SLOT: &str = "work/code_1";
    /// 2026-12-11T02:30:00Z, 현지 +09:00(측정 c02 의 서울 시각 11:30).
    pub const CLOCK: FixedClock = FixedClock { at: UtcInstant { secs: 1_796_956_200, micros: 0 }, offset: 9 * 3600 };
    pub const DATE: &str = "2026-12-11";
    pub const PLAYBOOK: &str = "# pm_playbook\n\n## 다음 PM 세션 부트스트랩 프롬프트 (템플릿)\n\n```\n/pm-bootstrap\n```\n\n## 다른 절\n";
    pub const LOG: &str = "# Log\n";
    const GITIGNORE: &str = ".project_manager/.local/\nwork/\n";

    /// pm_state 세션 절 항목 한 줄.
    pub fn entry(number: u64) -> String {
        format!("  - **{number}차** (2026-07-0{} · s{number}): s{number}.\n", number % 10)
    }

    /// 세션 절에 항목(과 이전 차 줄)을 둔 pm_state.
    pub fn state(entries: &[u64], pointer: &str) -> String {
        let body: String = entries.iter().map(|number| entry(*number)).collect();
        format!("# PM State\n\n## 세션 식별 (현재까지 사용된 이름)\n\n최근 N 차:\n{body}{pointer}\n## 진행 중인 의사결정\n\n표 내용.\n")
    }

    pub const POINTER_1_3: &str = "  - 이전 차 (PM 1차~3차) = `log/current.md` handoff entry 단일 진실.\n";
    /// task 를 만들 때 심는 빈 표식만 있는 pm_state.
    pub const MARKER_STATE: &str =
        "# PM State\n\n## 세션 식별 (현재까지 사용된 이름)\n\n최근 N 차:\n  - (아직 완료된 task 세션 없음)\n\n## 진행 중인 의사결정\n";

    pub struct HandoffHome {
        _dir: PlainDir,
        pub env: Env,
        pub home: Home,
        pub slot: PathBuf,
    }

    /// 표준 출력·표준 오류를 모두 받는 출력기.
    pub fn both() -> (Out, Memory, Memory) {
        let (stdout, stderr) = (Memory::default(), Memory::default());
        let sink = |memory: &Memory| Sink { writer: Box::new(memory.clone()), terminal: true, encoding: Encoding::Utf8 };
        (Out::new(sink(&stdout), sink(&stderr)), stdout, stderr)
    }

    /// 한 번 돌린 결과.
    pub struct Ran {
        pub result: Result<Exit, PmError>,
        pub out: String,
        pub err: String,
    }

    impl Ran {
        pub fn exit(&self) -> Exit {
            match &self.result {
                Ok(exit) => *exit,
                Err(error) => panic!("엔진 오류가 아니어야 한다: {error:?}\n{}{}", self.out, self.err),
            }
        }

        pub fn engine(&self) -> &EngineError {
            match &self.result {
                Err(PmError::Engine(error)) => error,
                other => panic!("엔진 오류여야 한다: {other:?}\n{}{}", self.out, self.err),
            }
        }
    }

    pub fn request(dry_run: bool) -> HandoffRequest {
        HandoffRequest {
            task: HandoffTask(TASK.into()),
            dry_run,
            user_ack: (!dry_run).then(|| TASK.to_string()),
            ack_dirty: None,
            force_handoff: false,
            auto_trigger: false,
        }
    }

    impl HandoffHome {
        pub fn new() -> HandoffHome {
            let dir = PlainDir::new();
            let env = quiet_env(dir.path());
            let origin = dir.path().join("code-origin");
            std::fs::create_dir_all(&origin).unwrap();
            sh(&env, &origin, &["init", "-q"]);
            sh(&env, &origin, &["symbolic-ref", "HEAD", "refs/heads/main"]);
            std::fs::write(origin.join("top.txt"), "top\n").unwrap();
            sh(&env, &origin, &["add", "-A"]);
            sh(&env, &origin, &["commit", "-q", "-m", "init"]);
            let root = dir.path().join("h 홈");
            for folder in [".project_manager/.local/tasks/t1", ".project_manager/wiki/log", "work"] {
                std::fs::create_dir_all(root.join(folder)).unwrap();
            }
            std::fs::write(root.join(".gitignore"), GITIGNORE).unwrap();
            std::fs::write(root.join(".project_manager/wiki/log/current.md"), LOG).unwrap();
            std::fs::write(root.join(".project_manager/wiki/pm_playbook.md"), PLAYBOOK).unwrap();
            let home = home_at(&root, None, None).unwrap();
            let slot = slot_path(&home, SLOT);
            sh(&env, dir.path(), &["clone", "-q", &display(&origin), &display(&slot)]);
            sh(&env, &slot, &["checkout", "-q", "-b", TASK]);
            sh(&env, &root, &["init", "-q"]);
            sh(&env, &root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
            sh(&env, &root, &["add", "-A"]);
            sh(&env, &root, &["commit", "-q", "-m", "home"]);
            let fixture = HandoffHome { _dir: dir, env, home, slot };
            fixture.write_leases(&[(SLOT, "code", TASK, "leased")], "");
            fixture.write_state(MARKER_STATE);
            fixture.record_slot();
            fixture
        }

        /// 슬롯 저장소의 git(준비용, 실패하면 시험 실패).
        pub fn slot_git(&self, args: &[&str]) -> String {
            sh(&self.env, &self.slot, args)
        }

        pub fn root(&self) -> &std::path::Path {
            &self.home.root
        }

        /// 대여 기록 — 슬롯 행(슬롯, 저장소, session, state)과 task `t1` 행, 그 `pm` 행(session).
        pub fn write_leases(&self, rows: &[(&str, &str, &str, &str)], task_session: &str) {
            let leases: Vec<String> = rows
                .iter()
                .map(|(slot, repo, session, state)| {
                    format!(r#"{{"slot": "{slot}", "repo": "{repo}", "session": "{session}", "started": "t", "state": "{state}"}}"#)
                })
                .collect();
            let mut pm = SessionRow::new(TASK, "pm", "claude", OpenedBy::User, "t".into());
            (pm.id, pm.session) = (1, task_session.to_string());
            let pm = pm_pycompat::pyjson::dumps(&pm.to_row(), pm_pycompat::pyjson::JsonLayout::OneLine);
            let text = format!(
                r#"{{"leases": [{}], "tasks": [{{"name": "{TASK}", "prefix": null, "started": "t"}}], "sessions": [{pm}], "last_session_id": 1}}"#,
                leases.join(", ")
            );
            std::fs::write(leases_file(&self.home), text).unwrap();
        }

        /// 보유 슬롯의 상태 기록을 live 와 같게(고정 시계).
        pub fn record_slot(&self) {
            let (out, _, _) = both();
            let git = RealGit::new(&self.env).unwrap();
            record_git_snapshot(&self.ctx(&git, &out), SLOT, None).unwrap();
        }

        pub fn write_state(&self, text: &str) {
            std::fs::write(self.state_path(), text).unwrap();
        }

        pub fn state_path(&self) -> PathBuf {
            task_pm_state_file(&self.home, TASK)
        }

        pub fn read(&self, relative: &str) -> Option<String> {
            std::fs::read_to_string(self.root().join(relative)).ok()
        }

        pub fn log(&self) -> String {
            std::fs::read_to_string(log_file(&self.home)).unwrap()
        }

        pub fn write_log(&self, text: &str) {
            std::fs::write(log_file(&self.home), text).unwrap();
        }

        pub fn leases(&self) -> String {
            std::fs::read_to_string(leases_file(&self.home)).unwrap()
        }

        fn set_session(&self, session: &str, closed: Option<u64>) {
            crate::pool_store::edit_records(&self.home, |records| {
                records.tasks.iter_mut().find(|task| task.name == TASK).expect("task 행").closed_session = closed;
                records.named_mut(TASK, "pm").expect("pm 행").session = session.to_string();
                Ok(())
            })
            .unwrap();
        }

        /// `pm` 행의 session 칸을 열고 닫은 차수를 지운다(부트스트랩의 `bind_task` 가 세션을 연 상태).
        pub fn open_session(&self, session: &str) {
            self.set_session(session, None);
        }

        /// task 를 닫고 닫은 차수를 적는다(핸드오프 종료 기록 뒤 상태).
        pub fn close_with_session(&self, number: u64) {
            self.set_session("", Some(number));
        }

        /// 홈 저장소 커밋(다음 핸드오프의 커밋 안 한 변경 확인 통과).
        pub fn commit(&self) {
            sh(&self.env, self.root(), &["add", "-A"]);
            sh(&self.env, self.root(), &["commit", "-q", "--allow-empty", "-m", "c"]);
        }

        /// 기록 파일(log·대시보드·pm_state·대여 기록) 바이트와 `.local` 의 잠금 파일 이름.
        pub fn snapshot(&self) -> (Vec<Option<Vec<u8>>>, Vec<String>) {
            let files = [log_file(&self.home), dashboard_file(&self.home), self.state_path(), leases_file(&self.home)];
            let bytes = files.iter().map(|path| std::fs::read(path).ok()).collect();
            let mut locks: Vec<String> = std::fs::read_dir(&self.home.local_dir)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| name.ends_with(".lock"))
                .collect();
            locks.sort();
            (bytes, locks)
        }

        pub fn ctx<'a>(&'a self, git: &'a dyn GitRunner, out: &'a Out) -> Ctx<'a> {
            Ctx { home: self.home.clone(), cwd: &self.home.root, env: &self.env, git, out, clock: &CLOCK }
        }

        /// 실제 git 으로 한 번.
        pub fn run(&self, request: &HandoffRequest) -> Ran {
            let git = RealGit::new(&self.env).unwrap();
            self.run_with(&git, request, &|| false)
        }

        pub fn run_with(&self, git: &dyn GitRunner, request: &HandoffRequest, interrupted: &dyn Fn() -> bool) -> Ran {
            let (out, stdout, stderr) = both();
            let result = run_handoff(&self.ctx(git, &out), request, interrupted);
            Ran { result, out: stdout.text(), err: stderr.text() }
        }
    }
}

#[cfg(test)]
mod tests {
    //! Python 시험 25함수(설계 18.2절: `test_handoff_trigger` 1, `test_pm_handoff` 14, `test_pm_handoff_dirty_check` 2,
    //! `test_pm_handoff_failsoft` 1, `test_pm_handoff_user_ack` 2, `test_slot_dashboard` 5)와 새 시험 여섯(설계 표 19-1).
    use super::testhome::*;
    use super::*;
    use crate::git::scripted::{Intercept, ScriptedGit};
    use crate::git::{GitError, GitOutput, GitRunner, RealGit};
    use crate::paths::leases_file;
    use std::cell::Cell;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    fn real(home: &HandoffHome) -> RealGit<'_> {
        RealGit::new(&home.env).unwrap()
    }

    /// `test_task_handoff_closes_the_record_through_the_pool_primitive` — 열린 task 행이 닫히고 대여는 그대로다.
    #[test]
    fn task_handoff_closes_the_record_through_the_pool_primitive() {
        let home = HandoffHome::new();
        home.open_session("sess-1");
        let ran = home.run(&request(false));
        assert_eq!(ran.exit(), Exit::Success, "{}{}", ran.out, ran.err);
        let leases = home.leases();
        assert!(!crate::pool_store::read_records(&home.home).unwrap().task_open("t1"), "{leases}");
        assert!(leases.contains(r#""state": "leased""#) && leases.contains(r#""session": "t1""#), "{leases}");
        assert!(ran.out.contains("  ✓ task 종료 기록: t1 → 닫힘 (재실행=같은 차수·다음 bootstrap=재개/N+1)"));
    }

    /// `test_run_task_recovers_log_only_interrupt_as_same_session_and_ignores_999` — log 에 3차가 있고 pm_state 는 2차까지(닫은 차수 3 인
    /// 닫힌 task 행, K4)면 같은 차수 3 으로 구간만 복구한다. 다른 task 의 999차는 차수에 끼지 않는다.
    #[test]
    fn run_task_recovers_log_only_interrupt_as_same_session_and_ignores_999() {
        let home = HandoffHome::new();
        home.close_with_session(3);
        home.write_state(&state(&[1, 2], ""));
        let skeleton = pm_core::handoff_text::build_handoff_log_skeleton(3, "2026-07-24", "", TASK, None, "- 검증: 바뀐 슬롯 없음");
        let other = pm_core::handoff_text::build_handoff_log_skeleton(999, "2026-07-24", "", "other", None, "- 검증: x");
        home.write_log(&format!("{LOG}\n{other}\n{skeleton}"));
        home.commit();
        let ran = home.run(&request(false));
        assert_eq!(ran.exit(), Exit::Success, "{}{}", ran.out, ran.err);
        let log = home.log();
        assert_eq!(log.matches("PM 3차 (task:t1)").count(), 1);
        assert!(!log.contains("PM 4차 (task:t1)") && !log.contains("PM 1000차"));
        let state_text = std::fs::read_to_string(home.state_path()).unwrap();
        assert!(state_text.contains("**3차**") && !state_text.contains("999"), "{state_text}");
        assert!(home.read(".project_manager/wiki/log/dashboard.md").unwrap().contains("- 차수: PM 3차"));
        assert!(ran.out.contains("  ✓ 같은 차수(3) log 선행 반쪽 상태 — 세션 window 미반영분 복구."), "{}", ran.out);
    }

    /// `test_run_task_records_precreated_pm_state` — task 를 만들 때 심은 빈 표식이 1차 항목이 된다.
    #[test]
    fn run_task_records_precreated_pm_state() {
        let home = HandoffHome::new();
        let ran = home.run(&request(false));
        assert_eq!(ran.exit(), Exit::Success);
        let state_text = std::fs::read_to_string(home.state_path()).unwrap();
        assert!(state_text.contains("  - **1차** (2026-12-11 · task t1 세션 핸드오프): task t1 세션 핸드오프.\n"), "{state_text}");
        assert!(!state_text.contains("아직 완료된 task 세션 없음"));
    }

    /// 7차 핸드오프를 한 번 하고 커밋한 홈(pm_state 4·5·6차와 이전 차 줄).
    fn after_seventh() -> HandoffHome {
        let home = HandoffHome::new();
        home.write_state(&state(&[4, 5, 6], POINTER_1_3));
        home.commit();
        assert_eq!(home.run(&request(false)).exit(), Exit::Success);
        home.commit();
        home
    }

    /// `test_same_session_rerun_keeps_one_entry_and_shifts_window_once`.
    #[test]
    fn same_session_rerun_keeps_one_entry_and_shifts_window_once() {
        let home = after_seventh();
        let first_state = std::fs::read_to_string(home.state_path()).unwrap();
        let ran = home.run(&request(false));
        assert_eq!(ran.exit(), Exit::Success, "{}{}", ran.out, ran.err);
        assert_eq!(home.log().matches("handoff | PM 7차 (task:t1)").count(), 1);
        let second_state = std::fs::read_to_string(home.state_path()).unwrap();
        assert_eq!(second_state, first_state);
        assert!(!second_state.contains("**4차**") && [5, 6, 7].iter().all(|n| second_state.contains(&format!("**{n}차**"))));
        assert!(second_state.contains("이전 차 (PM 1차~4차)"), "{second_state}");
        assert!(ran.out.contains("[모드] 같은 차수(7) 재실행 — entry 갱신·윈도 shift 생략"));
        assert!(ran.out.contains("  ↷ 같은 차수(7) 재실행 — 세션 window shift 생략(write 0·이미 반영)."));
    }

    /// `test_same_session_rerun_refreshes_entries_added_after_first_handoff`.
    #[test]
    fn same_session_rerun_refreshes_entries_added_after_first_handoff() {
        let home = HandoffHome::new();
        home.write_state(&state(&[4, 5, 6], POINTER_1_3));
        home.write_log(&format!("{LOG}## [2026-08-07] complete | [[T-0587]] — 첫 기록 (task:t1)\n"));
        home.commit();
        assert_eq!(home.run(&request(false)).exit(), Exit::Success);
        assert!(home.log().contains("  - ## [2026-08-07] complete | [[T-0587]] — 첫 기록 (task:t1)"));
        home.write_log(&format!("{}\n## [2026-08-07] complete | [[T-0588]] — 조기 handoff 뒤 완료 (task:t1)\n", home.log()));
        home.commit();
        assert_eq!(home.run(&request(false)).exit(), Exit::Success);
        let refreshed = home.log();
        assert_eq!(refreshed.matches("handoff | PM 7차 (task:t1)").count(), 1);
        assert!(refreshed.contains("  - ## [2026-08-07] complete | [[T-0587]] — 첫 기록"));
        assert!(refreshed.contains("  - ## [2026-08-07] complete | [[T-0588]] — 조기 handoff 뒤 완료"));
        assert_eq!(refreshed.matches("[[T-0588]] — 조기 handoff 뒤 완료").count(), 2);
    }

    /// `test_same_session_rerun_preserves_pm_authored_body`.
    #[test]
    fn same_session_rerun_preserves_pm_authored_body() {
        let home = after_seventh();
        let authored = home.log().replace("- 메타 학습: <PM 손 — ticket 상태에서 도출 불가한 교훈만. 없으면 \"없음\".>", "- 메타 학습: 사람이 채운 서술");
        home.write_log(&authored);
        home.commit();
        assert_eq!(home.run(&request(false)).exit(), Exit::Success);
        assert_eq!(home.log(), authored, "기록 목록과 검증 줄이 같으면 바이트가 같다");
    }

    /// `test_same_session_dry_run_previews_update_without_writes`.
    #[test]
    fn same_session_dry_run_previews_update_without_writes() {
        let home = after_seventh();
        let before = home.snapshot();
        let ran = home.run(&request(true));
        assert_eq!(ran.exit(), Exit::Success);
        assert_eq!(home.snapshot(), before);
        assert!(ran.out.contains("[모드] 같은 차수(7) 재실행") && ran.out.contains("기계 소유 구획 갱신 미리보기"), "{}", ran.out);
    }

    /// `test_malformed_last_handoff_number_falls_back_to_append_with_loud_warning`.
    #[test]
    fn malformed_last_handoff_number_falls_back_to_append_with_loud_warning() {
        let home = HandoffHome::new();
        home.write_state(&state(&[4, 5, 6], POINTER_1_3));
        home.write_log("## [2026-8-7] handoff | PM 7차 (task:t1) → 다음 PM 세션\n\n- 이 세션 기록 entries: (이 세션 기록 entry 없음)\n- 메타 학습: 기존 본문\n");
        home.commit();
        let ran = home.run(&request(false));
        assert_eq!(ran.exit(), Exit::Success);
        let log = home.log();
        assert!(log.contains("[2026-8-7] handoff | PM 7차") && log.contains("[2026-12-11] handoff | PM 7차 (task:t1)"), "{log}");
        assert!(ran.err.contains("마지막 handoff 헤더 차수 파싱 실패") && ran.err.contains("이중 기록 가능"), "{}", ran.err);
    }

    /// `test_different_session_number_keeps_append_and_window_behavior` — 세션을 다시 열면 다음 차수를 덧붙이고 구간을 옮긴다.
    #[test]
    fn different_session_number_keeps_append_and_window_behavior() {
        let home = after_seventh();
        home.open_session("sess-8");
        home.commit();
        assert_eq!(home.run(&request(false)).exit(), Exit::Success);
        let log = home.log();
        assert_eq!((log.matches("handoff | PM 7차 (task:t1)").count(), log.matches("handoff | PM 8차 (task:t1)").count()), (1, 1));
        let state_text = std::fs::read_to_string(home.state_path()).unwrap();
        assert!(!state_text.contains("**5차**") && [6, 7, 8].iter().all(|n| state_text.contains(&format!("**{n}차**"))));
        assert!(state_text.contains("이전 차 (PM 1차~5차)"), "{state_text}");
    }

    /// `test_run_task_mode_dry_run_previews_task_pid_without_call` — 미리보기는 종료 기록 예고만 하고 대여 기록을 쓰지 않는다.
    #[test]
    fn run_task_mode_dry_run_previews_task_pid_without_call() {
        let home = HandoffHome::new();
        home.open_session("sess-1");
        let before = home.leases();
        let ran = home.run(&request(true));
        assert_eq!(ran.exit(), Exit::Success);
        assert!(ran.out.contains("  [dry-run] 종료 기록 예고: t1 (실행 생략)."));
        assert_eq!(home.leases(), before);
    }

    /// `test_run_task_mode_blocks_before_log_when_task_intent_record_absent` — 계획 뒤 task 행이 사라지면 종료 기록에서 멈추고 log 는
    /// 그대로다.
    #[test]
    fn run_task_mode_blocks_before_log_when_task_intent_record_absent() {
        let home = HandoffHome::new();
        let log_before = home.log();
        let leases_path = leases_file(&home.home);
        let drop_task = || {
            let text = std::fs::read_to_string(&leases_path).unwrap();
            let start = text.find(r#""tasks": ["#).unwrap();
            std::fs::write(&leases_path, format!("{}\"tasks\": []\n}}\n", &text[..start])).unwrap();
            false
        };
        let ran = home.run_with(&real(&home), &request(false), &drop_task);
        assert_eq!(ran.exit(), Exit::Rejected);
        assert!(ran.err.contains("  [중단] task 't1' 기록에 없음 — 멱등성 신호를 기록하지 못했다."), "{}", ran.err);
        assert_eq!(home.log(), log_before);
    }

    /// `test_run_task_mode_records_task_close_before_log_bookkeeping` 바꿔 옮김 — log 쓰기가 실패해도 종료 기록은 이미 남았다.
    #[test]
    fn run_task_mode_records_task_close_before_log_bookkeeping() {
        let home = HandoffHome::new();
        home.open_session("sess-1");
        home.commit();
        let log_path = log_file(&home.home);
        let log_before = home.log();
        let freeze_log = || {
            let mut permissions = std::fs::metadata(&log_path).unwrap().permissions();
            permissions.set_readonly(true);
            std::fs::set_permissions(&log_path, permissions).unwrap();
            false
        };
        let ran = home.run_with(&real(&home), &request(false), &freeze_log);
        let error = ran.engine();
        assert_eq!(error.kind, "OS 오류", "{error:?}");
        assert!(ran.out.find("[세션] 종료 기록(닫힘)").unwrap() < ran.out.find("[2/7]").unwrap());
        assert!(!crate::pool_store::read_records(&home.home).unwrap().task_open("t1"), "{}", home.leases());
        assert_eq!(home.log(), log_before);
        let mut permissions = std::fs::metadata(&log_path).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&log_path, permissions).unwrap();
    }

    /// `test_run_task_mode_blocks_before_log_when_intent_write_raises` 바꿔 옮김 — 종료 기록 쓰기 실패는 엔진 오류(앞 줄 없음, D17)이고
    /// log 는 그대로다.
    #[test]
    fn run_task_mode_blocks_before_log_when_intent_write_raises() {
        let home = HandoffHome::new();
        let log_before = home.log();
        let temp = home.home.local_dir.join("worktree-leases.json.tmp");
        let block_temp = || {
            std::fs::create_dir_all(&temp).unwrap();
            false
        };
        let ran = home.run_with(&real(&home), &request(false), &block_temp);
        ran.engine();
        assert!(!ran.err.contains("[중단] task 종료 기록 실패"), "{}", ran.err);
        assert_eq!(home.log(), log_before);
    }

    /// `test_task_regression_slot_compare_failure_propagates` 바꿔 옮김 — 슬롯 대조의 git 실패는 엔진 오류이고 쓰기 0 이다.
    #[test]
    fn task_regression_slot_compare_failure_propagates() {
        let home = HandoffHome::new();
        let inner = real(&home);
        let failing = Intercept::new(&inner).on(&["symbolic-ref"], |_, _, _| Err(GitError::Missing));
        let before = home.snapshot();
        let ran = home.run_with(&failing, &request(false), &|| false);
        assert_eq!(ran.engine().kind, "OS 오류");
        assert_eq!(home.snapshot(), before);
    }

    /// `test_task_resnap_rechecks_owner_before_snapshot` 바꿔 옮김 — 계획 뒤 슬롯이 다른 task 로 넘어가면 다시 기록하지 않는다.
    #[test]
    fn task_resnap_rechecks_owner_before_snapshot() {
        let home = HandoffHome::new();
        let leases_path = leases_file(&home.home);
        let reassign = || {
            let text = std::fs::read_to_string(&leases_path).unwrap();
            std::fs::write(&leases_path, text.replacen(r#""session": "t1""#, r#""session": "other""#, 1)).unwrap();
            false
        };
        let head_before = home.slot_git(&["rev-parse", "HEAD"]).trim().to_string();
        home.slot_git(&["commit", "-q", "--allow-empty", "-m", "slot moves"]);
        let ran = home.run_with(&real(&home), &request(false), &reassign);
        assert_eq!(ran.exit(), Exit::Rejected);
        assert!(ran.err.contains("  [중단·소유권 재검증] task 슬롯 'work/code_1'은 더 이상 state=leased && session='t1'가 아닙니다"), "{}", ran.err);
        let leases = home.leases();
        assert!(leases.contains(r#""session": "other""#), "{leases}");
        assert!(leases.contains(&format!(r#""head": "{}""#, head_before)), "새 소유자의 상태 기록을 덮지 않는다: {leases}");
    }

    /// `test_cli_flattens_multiline_ack_reason` 바꿔 옮김 — `AckReason::new` 이 줄바꿈·탭을 한 칸으로 펴고 공백뿐이면 None.
    #[test]
    fn cli_flattens_multiline_ack_reason() {
        assert_eq!(AckReason::new("사유 하나\n둘째 줄\t셋").unwrap().as_str(), "사유 하나 둘째 줄 셋");
        assert_eq!(AckReason::new(" \n\t "), None);
        assert_eq!(AckReason::new(""), None);
    }

    /// `test_run_failsoft_skips_step3_when_anchor_absent` 바꿔 옮김 — 세션 절이 없는 pm_state(차수는 log 로 추론)는 쓰기 전 엔진 오류다(D5).
    #[test]
    fn run_failsoft_skips_step3_when_anchor_absent() {
        let home = HandoffHome::new();
        home.write_state("# PM State\n\n## 다른 절\n");
        home.write_log(&format!("{LOG}\n{}", pm_core::handoff_text::build_handoff_log_skeleton(2, "2026-12-10", "", TASK, None, "- 검증: x")));
        home.commit();
        home.open_session("sess-3");
        let before = home.snapshot();
        let ran = home.run(&request(false));
        assert_eq!(ran.engine().kind, "값 오류");
        assert_eq!(home.snapshot(), before);
        assert!(!ran.out.contains("[세션]"));
    }

    /// 새 시험(D5): 세션 절에 항목·표식이 모두 없는 변형 — 엔진 오류의 원인 줄에 pm_state 경로가 있다.
    #[test]
    fn window_failure_is_engine_error_before_writes() {
        let home = HandoffHome::new();
        home.write_state("# PM State\n\n## 세션 식별 (현재까지 사용된 이름)\n\n설명만.\n");
        home.write_log(&format!("{LOG}\n{}", pm_core::handoff_text::build_handoff_log_skeleton(4, "2026-12-10", "", TASK, None, "- 검증: x")));
        home.commit();
        home.open_session("sess-5");
        let before = home.snapshot();
        let ran = home.run(&request(false));
        let error = ran.engine();
        assert!(error.detail.contains("절 형식 불일치"), "{error:?}");
        assert_eq!(error.causes, [format!("pm_state 파일: {}", display(&home.state_path()))]);
        assert_eq!(home.snapshot(), before);
    }

    /// `test_direct_run_missing_ack_is_rejected_before_pipeline` — 확인 값 없음은 git 0회·쓰기 0.
    #[test]
    fn direct_run_missing_ack_is_rejected_before_pipeline() {
        let home = HandoffHome::new();
        let mut request = request(false);
        request.user_ack = None;
        let silent = ScriptedGit::new();
        let before = home.snapshot();
        let ran = home.run_with(&silent, &request, &|| false);
        assert_eq!(ran.exit(), Exit::Rejected);
        assert!(silent.calls.borrow().is_empty());
        assert_eq!(home.snapshot(), before);
        assert_eq!(
            ran.err,
            concat!(
                "[중단] pm handoff task 't1': 세션 핸드오프에는 사용자 명시 승인이 필요하다.\n",
                "  1순위: 사용자에게 핸드오프 여부를 확인하라.\n",
                "  부차 수단: 승인한 사용자만 `--user-ack t1`를 대상값 그대로 붙여 실행하라(세션 자동 부착 금지).\n"
            )
        );
    }

    /// `test_direct_run_mismatched_ack_is_value_bound` — 다른 값은 그 값을 밝히고 막는다.
    #[test]
    fn direct_run_mismatched_ack_is_value_bound() {
        let home = HandoffHome::new();
        let mut request = request(false);
        request.user_ack = Some("T1".into());
        let ran = home.run_with(&ScriptedGit::new(), &request, &|| false);
        assert_eq!(ran.exit(), Exit::Rejected);
        assert!(ran.err.starts_with("[중단] pm handoff task 't1': 세션 핸드오프에는 사용자 명시 승인이 필요하다. 제공된 값 'T1'은 대상값 't1'에 연결되지 않았다.\n"), "{}", ran.err);
    }

    // ── 대시보드 (test_slot_dashboard) ──

    fn section(task: &str, number: u64) -> String {
        render_dashboard_section(task, number, "요약", &[] as &[&str], DATE)
    }

    #[test]
    fn write_dashboard_section_creates_file() {
        let home = HandoffHome::new();
        let path = write_dashboard_section(&home.home, TASK, &section(TASK, 1)).unwrap();
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            "# slot 대시보드 (수정형·현재 상태 기록·타 슬롯 byte 불변)\n\n## t1\n\n- 차수: PM 1차 (2026-12-11)\n- 세션 요약: 요약\n"
        );
    }

    #[test]
    fn write_dashboard_section_overwrites_own_keeps_other() {
        let home = HandoffHome::new();
        write_dashboard_section(&home.home, "other", &section("other", 3)).unwrap();
        write_dashboard_section(&home.home, TASK, &section(TASK, 1)).unwrap();
        let path = write_dashboard_section(&home.home, TASK, &section(TASK, 2)).unwrap();
        let text = std::fs::read_to_string(path).unwrap();
        assert!(text.contains("## other\n\n- 차수: PM 3차 (2026-12-11)\n- 세션 요약: 요약\n\n## t1\n\n- 차수: PM 2차"), "{text}");
        assert!(!text.contains("PM 1차"));
    }

    /// `test_write_dashboard_reads_fresh_under_lock_no_lost_update` — 두 task 가 동시에 써도 두 절이 다 남는다.
    #[test]
    fn write_dashboard_reads_fresh_under_lock_no_lost_update() {
        let home = HandoffHome::new();
        let workers: Vec<_> = (0..6)
            .map(|index| {
                let inner = home.home.clone();
                std::thread::spawn(move || {
                    let task = format!("task{index}");
                    write_dashboard_section(&inner, &task, &section(&task, 1)).unwrap();
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap();
        }
        let text = std::fs::read_to_string(dashboard_file(&home.home)).unwrap();
        assert!((0..6).all(|index| text.contains(&format!("## task{index}\n"))), "{text}");
    }

    #[test]
    fn write_dashboard_section_atomic_no_tmp_left() {
        let home = HandoffHome::new();
        let path = write_dashboard_section(&home.home, TASK, &section(TASK, 1)).unwrap();
        assert!(!path.with_file_name("dashboard.md.tmp").exists());
    }

    /// `test_write_dashboard_section_goes_through_lock` 바꿔 옮김 — 다른 스레드가 대시보드 잠금을 쥔 동안 기다리고 그 뒤 최신 파일을 읽는다.
    #[test]
    fn write_dashboard_section_goes_through_lock() {
        let home = HandoffHome::new();
        let entered = Arc::new(std::sync::Barrier::new(2));
        let holder = {
            let (inner, entered) = (home.home.clone(), Arc::clone(&entered));
            std::thread::spawn(move || {
                dashboard_lock(&inner, || {
                    entered.wait();
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    std::fs::write(dashboard_file(&inner), "# 머리\n\n## 잠금 안\n\n- 쓴 절\n").unwrap();
                    Ok(())
                })
                .unwrap();
            })
        };
        entered.wait();
        write_dashboard_section(&home.home, TASK, &section(TASK, 1)).unwrap();
        holder.join().unwrap();
        let text = std::fs::read_to_string(dashboard_file(&home.home)).unwrap();
        assert!(text.contains("## 잠금 안\n") && text.contains("## t1\n"), "{text}");
    }

    // ── 새 시험(설계 표 19-1) ──

    /// I4: `.git` 없는 보유 슬롯 폴더 — git 을 한 번도 부르지 않고 엔진 오류, 쓰기 0.
    #[test]
    fn git_less_slot_stops_before_any_git() {
        let home = HandoffHome::new();
        crate::fs::force_rmtree(&home.slot.join(".git")).unwrap();
        let silent = ScriptedGit::new();
        let before = home.snapshot();
        let ran = home.run_with(&silent, &request(false), &|| false);
        let error = ran.engine();
        assert_eq!(error.kind, "실행 오류");
        assert!(error.detail.contains("work/code_1") && error.detail.contains(".git"), "{error:?}");
        assert!(silent.calls.borrow().is_empty());
        assert_eq!(home.snapshot(), before);
    }

    /// I7(D12): 소유 재확인과 상태 쓰기는 대여 기록 잠금 한 구간이다 — 다시 기록 중 git 을 부르는 동안 다른 스레드의 대여 기록
    /// 잠금은 기다린다.
    #[test]
    fn owner_check_and_write_share_one_lease_lock() {
        let home = HandoffHome::new();
        let inner = real(&home);
        let writing = Arc::new(AtomicBool::new(false));
        let waited = Arc::new(AtomicBool::new(false));
        let lease_home = home.home.clone();
        let (writing_flag, waited_flag) = (Arc::clone(&writing), Arc::clone(&waited));
        let git = Intercept::new(&inner).on(&["submodule", "status"], move |runner, cwd, args| {
            if writing_flag.load(Ordering::SeqCst) && !waited_flag.load(Ordering::SeqCst) {
                let other = lease_home.clone();
                let contender = std::thread::spawn(move || with_lease_lock(&other, || Ok(())).unwrap());
                std::thread::sleep(std::time::Duration::from_millis(300));
                waited_flag.store(!contender.is_finished(), Ordering::SeqCst);
                std::mem::forget(contender);
            }
            runner.run(cwd, args, &[], None)
        });
        let mark = || {
            writing.store(true, Ordering::SeqCst);
            false
        };
        let ran = home.run_with(&git, &request(false), &mark);
        assert_eq!(ran.exit(), Exit::Success, "{}{}", ran.out, ran.err);
        assert!(waited.load(Ordering::SeqCst), "다시 기록의 git 호출 동안 대여 기록 잠금을 쥐고 있다");
    }

    /// I9: 계획 단계 끝에서 깃발이 서 있으면 쓰기 0 과 130.
    #[test]
    fn interrupt_in_plan_writes_nothing() {
        let home = HandoffHome::new();
        let before = home.snapshot();
        let ran = home.run_with(&real(&home), &request(false), &|| true);
        assert_eq!(ran.exit(), Exit::Interrupted);
        assert_eq!(home.snapshot(), before);
        assert!(ran.err.ends_with("[중단] Ctrl+C — 쓰기 전에 멈췄다. log/current.md·pm_state·dashboard·대여 기록 어느 것도 바꾸지 않았다.\n"));
        assert!(!ran.out.contains("[세션]"));
    }

    /// F-001: 계획 단계 도중 깃발이 선 뒤 계획이 막혀도(커밋 안 한 변경) 130 이다. 막힘 글과 쓰기 0 은 그대로다.
    #[test]
    fn interrupt_with_blocked_plan_is_130() {
        let home = HandoffHome::new();
        std::fs::write(home.root().join("notes.txt"), "x\n").unwrap();
        let before = home.snapshot();
        let ran = home.run_with(&real(&home), &request(false), &|| true);
        assert_eq!(ran.exit(), Exit::Interrupted);
        assert_eq!(home.snapshot(), before);
        assert!(ran.err.contains("남은 미커밋 변경 1건"), "{}", ran.err);
        assert!(!ran.err.contains("Ctrl+C"), "막힘 글만 낸다: {}", ran.err);
    }

    /// F-001: 쓰기 단계가 거절로 끝나도(소유를 잃은 슬롯) 깃발이 서 있으면 130 이다.
    #[test]
    fn interrupt_with_rejected_write_is_130() {
        let home = HandoffHome::new();
        let leases_path = leases_file(&home.home);
        let calls = Cell::new(0);
        let reassign_then_flag = || {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                let text = std::fs::read_to_string(&leases_path).unwrap();
                std::fs::write(&leases_path, text.replacen(r#""session": "t1""#, r#""session": "other""#, 1)).unwrap();
                return false;
            }
            true
        };
        let ran = home.run_with(&real(&home), &request(false), &reassign_then_flag);
        assert_eq!(ran.exit(), Exit::Interrupted);
        assert!(ran.err.contains("[중단·소유권 재검증]"), "{}", ran.err);
    }

    /// I9: 쓰기 단계 중에 깃발이 서면 끝까지 쓰고 130.
    #[test]
    fn interrupt_in_write_finishes_then_130() {
        let home = HandoffHome::new();
        let calls = Cell::new(0);
        let later = || {
            calls.set(calls.get() + 1);
            calls.get() > 1
        };
        let ran = home.run_with(&real(&home), &request(false), &later);
        assert_eq!(ran.exit(), Exit::Interrupted);
        assert!(ran.out.contains("[완료] PM 1차 핸드오프 자동화 완료."));
        assert!(home.log().contains("handoff | PM 1차 (task:t1)"));
        assert!(ran.err.ends_with("[중단] Ctrl+C — 핸드오프 기록은 끝까지 썼다. 같은 명령으로 다시 실행하면 같은 차수로 갱신한다.\n"));
    }

    /// K4·e70(다른 동작 D1): 1차 핸드오프 뒤 세션을 다시 열었다가(2차) `task close` 로 닫고 핸드오프하면 2차를 덧붙인다. `task close` 는
    /// 닫은 차수를 쓰지 않으므로 다음 차수다.
    #[test]
    fn task_close_then_handoff_appends_the_next_entry() {
        let home = HandoffHome::new();
        assert_eq!(home.run(&request(false)).exit(), Exit::Success);
        assert!(home.leases().contains(r#""closed_session": 1"#), "{}", home.leases());
        home.commit();
        home.open_session("sess-2");
        let git = real(&home);
        let (out, _, _) = both();
        crate::task_lifecycle::close_task_session(&home.ctx(&git, &out), TASK).unwrap().unwrap();
        home.commit();
        let ran = home.run(&request(false));
        assert_eq!(ran.exit(), Exit::Success, "{}{}", ran.out, ran.err);
        assert!(!ran.out.contains("같은 차수(1)"), "{}", ran.out);
        assert!(home.log().contains("handoff | PM 1차 (task:t1)") && home.log().contains("handoff | PM 2차 (task:t1)"), "{}", home.log());
        assert!(home.leases().contains(r#""closed_session": 2"#));
    }

    /// K4(다른 동작 D2): 종료 기록(닫은 차수 2) 뒤 log 쓰기 전에 멈춘 핸드오프의 다시 실행은 2차를 덧붙이고, 그다음 다시 실행은 2차를 갱신한다.
    #[test]
    fn rerun_after_close_before_log_appends_then_updates_the_closed_session() {
        let home = HandoffHome::new();
        assert_eq!(home.run(&request(false)).exit(), Exit::Success);
        home.commit();
        home.open_session("sess-2");
        let git = real(&home);
        let (out, _, _) = both();
        close_task_session_after_handoff(&home.ctx(&git, &out), TASK, 2).unwrap().unwrap();
        home.commit();
        let ran = home.run(&request(false));
        assert_eq!(ran.exit(), Exit::Success, "{}{}", ran.out, ran.err);
        assert!(ran.out.contains("[완료] PM 2차 핸드오프 자동화 완료."), "{}", ran.out);
        assert!(home.log().contains("handoff | PM 2차 (task:t1)") && home.log().contains("handoff | PM 1차 (task:t1)"));
        home.commit();
        let again = home.run(&request(false));
        assert_eq!(again.exit(), Exit::Success, "{}{}", again.out, again.err);
        assert!(again.out.contains("[모드] 같은 차수(2) 재실행 — entry 갱신·윈도 shift 생략"), "{}", again.out);
        assert_eq!(home.log().matches("handoff | PM 2차 (task:t1)").count(), 1);
    }

    /// 쓰지 않는 도우미가 컴파일러 경고를 내지 않게(시험용 git 답 형).
    #[allow(dead_code)]
    fn unused(_: GitOutput, _: &dyn GitRunner) {}
}
