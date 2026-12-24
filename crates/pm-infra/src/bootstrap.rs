//! `pm bootstrap` 의 계획 단계·쓰기 단계·출력 (Python `cli/bootstrap.py` 의 `PmBootstrap.run`·`_bind_task_or_reject`·
//! `_validate_task_slot_set`·`_render_handover`).
//!
//! 계획 단계는 세션 기록 가져가기(PM 판단 K1) 말고 아무것도 쓰지 않는다: 보유 슬롯 조회, 슬롯 확인(`.git` 없는 폴더는 git 0회로 엔진
//! 오류), PM 홈 git 확인, 정체성(세션 기록·task 행·보관·pm_state), 슬롯 결함, 검증 미리 확인, 다른 창 재료. 쓰기 단계는 task 열기
//! (대여 기록 잠금 한 구간, 잠금 안 다시 판정), PM 홈 훅 다시 쓰기와 보호 훅 맞추기(R7-06), 최신 맞추기, 모으기, 출력이다. 출력은 다 모은 뒤 한 번에 낸다. Ctrl+C 깃발은 계획
//! 단계 끝과 쓰기 단계 끝에서 보고 130 으로 끝난다. 사본 홈 확인과 board 조회(같은 프로세스의 `pm board list`·`lint`)는 pm-cli 가 한다.

use crate::bootstrap_collect::{
    collect_board_git, collect_dashboard_others, collect_freshness, collect_git, collect_user_continuity, collect_verify, error_text,
    handover_delegate_runs, handover_last_log, handover_slots, read_optional_text, slot_op_error, verify_precheck, VerifyStop,
};
use crate::bootstrap_slots::{slot_fault, slot_row};
use crate::clock::kst_minute_text;
use crate::ctx::Ctx;
use crate::git_hooks::{home_hook_needs_rewrite, install_home_hook, reconcile_protected_hooks};
use crate::lease_store::runtime_skill_entry_prefix;
use crate::paths::{display, leases_file, log_file, session_claim_file, task_pm_state_file};
use crate::pool_store::{read_records, slots_for_task_strict};
use crate::hook_sets::wait_hook_problem;
use crate::session_harness::unreachable_problem;
use crate::session_store::{take_claim, SessionClaim};
use crate::stores::areas_rows;
use crate::task_lifecycle::{bind_task, BindRefusal};
use crate::task_store::{read_task_todos, task_archive_candidates, format_todo_line};
use crate::worktree_pool::slot_worktree;
use crate::worktree_status::RepoReads;
use crate::areas_store::require_home_git_top;
use pm_core::areas_rules::registered_repos;
use pm_core::bootstrap_card::os_label;
use pm_core::bootstrap_history::{last_handoff_header_line, task_handoff_entry};
use pm_core::bootstrap_report::{
    archived_refusal, blocking_lint_warning, build_json, build_markdown, elsewhere_refusal, force_handover_notice, lint_result,
    posix_path_text, switched_notice, BoardSummary, GitSummary, HandoffContext, Handover, LogEntryView, Report, TaskInfo,
};
use pm_core::bootstrap_rules::{parse_board_counts, parse_claimed_tickets, parse_open_tickets};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::session_rules::PM_NAME;
use pm_core::git_hook_rules::HOME_HOOK_REWRITTEN_BOOTSTRAP;
use pm_core::session_history::{infer_next_session_num, infer_next_task_session_num};
use pm_core::task_rules::no_task_session_claim_text;
use pm_core::worktree_records::Lease;
use pm_pycompat::pyfmt::py_repr_str;
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use std::path::PathBuf;

/// `pm bootstrap` 인자(이름 검사를 지난 task).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootstrapRequest {
    pub task: String,
    pub json: bool,
    pub force: bool,
}

/// 같은 프로세스 board 조회(5단계 P3) — `pm board list [--status <s>] --task <t>` 와 `pm board lint --blocking`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardRead<'a> {
    List { status: Option<&'a str>, task: &'a str },
    LintBlocking,
}

/// board 조회 결과 — 종료와 표준 출력 뒤 표준 오류(Python 하위 프로세스의 `stdout + stderr` 와 같은 이음).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardOutput {
    pub exit: Exit,
    pub text: String,
}

/// board 조회 함수(pm-cli 가 준다).
pub type BoardFn<'b> = dyn Fn(&Ctx, BoardRead) -> Result<BoardOutput, PmError> + 'b;

/// 안 읽은 메시지를 내는 함수(task 이름을 받는다).
pub type UnreadFn<'u> = dyn Fn(&Ctx, &str) -> Result<(), PmError> + 'u;

/// 계획 단계 끝 깃발의 글.
const INTERRUPTED_BEFORE_WRITES: &str = "[중단] Ctrl+C — 쓰기 전에 멈췄다. 대여 기록·pm_state·작업 폴더는 바꾸지 않았다.";
/// 쓰기 단계 뒤 깃발의 글.
const INTERRUPTED_AFTER_WRITES: &str = "[중단] Ctrl+C — task 열기와 최신 맞추기를 끝까지 했다.";
/// board 조회의 task 꼬리표 앞부분.
const COUNTS_SCOPE_PREFIX: &str = "task ";
/// board list 조회의 상태 값.
const STATUS_DONE: &str = "done";
const STATUS_CLAIMED: &str = "claimed";
/// 대여 기록 읽기 오류 글의 앞머리(`LeaseReadError::Format` 의 표시).
const LEASE_FORMAT_PREFIX: &str = "대여 기록 형식 오류: ";

/// 계획 단계의 끝 — 쓰기 단계로 가거나 거절 글로 끝난다.
enum Plan {
    Refused(String),
    Ready(Box<Planned>),
}

/// 계획 단계가 모은 값.
struct Planned {
    claim: SessionClaim,
    /// 보유 슬롯(이름 순)과 그 폴더(없으면 None — 결함 확인을 지났으면 언제나 Some).
    slots: Vec<(Lease, Option<PathBuf>)>,
    /// 재개면 계획 단계에서 읽은 pm_state 와 할 일(새 task 는 열고 나서 읽는다).
    resumed_state: Option<(String, Vec<JValue>)>,
    /// `--force` 로 다른 세션의 열린 행을 이어받을 때의 재료.
    handover: Option<Handover>,
}

fn refused(ctx: &Ctx, text: &str) -> Exit {
    ctx.out.err_line(text);
    Exit::Rejected
}

/// `pm bootstrap --task <t> [--json] [--force]` — 0 성공, 1 거절·엔진 오류·lint 막힘, 130 Ctrl+C.
/// `unread` 는 이 task 의 PM 에게 온 안 읽은 메시지를 내는 함수다(pm-cli 가 준다). 사람이 읽는 출력의 맨 앞에서 부른다.
pub fn run_bootstrap(ctx: &Ctx, request: &BootstrapRequest, board: &BoardFn, unread: &UnreadFn, interrupted: &dyn Fn() -> bool) -> Result<Exit, PmError> {
    let timestamp = kst_minute_text(ctx.clock);
    // 계획 단계의 git 이 Ctrl+C 로 끊기면 거절이나 오류로 끝난다. 깃발이 서 있으면 그 글을 쓰고 130(I10).
    let planned = match plan(ctx, request, board) {
        Ok(Plan::Ready(planned)) => planned,
        Ok(Plan::Refused(text)) if interrupted() => {
            ctx.out.err_line(&text);
            return Ok(Exit::Interrupted);
        }
        Ok(Plan::Refused(text)) => return Ok(refused(ctx, &text)),
        Err(error) if interrupted() => return Ok(interrupted_error(ctx, &error)),
        Err(error) => return Err(error),
    };
    if interrupted() {
        ctx.out.err_line(INTERRUPTED_BEFORE_WRITES);
        return Ok(Exit::Interrupted);
    }
    match write_stage(ctx, request, board, unread, *planned, timestamp) {
        Ok(_) if interrupted() => {
            ctx.out.err_line(INTERRUPTED_AFTER_WRITES);
            Ok(Exit::Interrupted)
        }
        Ok(exit) => Ok(exit),
        Err(error) if interrupted() => Ok(interrupted_error(ctx, &error)),
        Err(error) => Err(error),
    }
}

/// 깃발이 선 뒤의 오류 — 그 글(거절은 글, 엔진 오류는 줄마다)을 표준 오류에 쓰고 130.
fn interrupted_error(ctx: &Ctx, error: &PmError) -> Exit {
    match error {
        PmError::Reject(text) => ctx.out.err_line(text),
        PmError::Engine(engine) => engine.lines().iter().for_each(|line| ctx.out.err_line(line)),
    }
    Exit::Interrupted
}

/// 계획 단계(설계 11.1절 2~8걸음).
fn plan(ctx: &Ctx, request: &BootstrapRequest, board: &BoardFn) -> Result<Plan, PmError> {
    let task = request.task.as_str();
    let mut leases = match slots_for_task_strict(&ctx.home, task) {
        Ok(leases) => leases,
        Err(error) => {
            // Python 은 예외 글(`str(exc)`)만 싣는다. 대여 기록 읽기 오류의 Rust 글 앞머리(`대여 기록 형식 오류: <경로>: `)는 뗀다.
            let text = error_text(&error);
            let format_prefix = format!("{LEASE_FORMAT_PREFIX}{}: ", display(&leases_file(&ctx.home)));
            return Ok(Plan::Refused(format!(
                "[중단·진입검증] task {} 보유 슬롯 대여 기록 조회 실패 — {}. 실제 0슬롯으로 간주하지 않고 부분 dump 없이 중단합니다.",
                py_repr_str(task),
                text.strip_prefix(&format_prefix).unwrap_or(&text)
            )));
        }
    };
    leases.sort_by(|a, b| a.slot.cmp(&b.slot));
    let mut slots = Vec::new();
    for lease in leases {
        let path = slot_worktree(ctx, &lease.slot).map_err(slot_op_error)?;
        slots.push((lease, path));
    }
    require_home_git_top(ctx.git, &ctx.home)?;
    let Some(claim) = take_claim(&ctx.home, task, PM_NAME)? else {
        let path = display(&session_claim_file(&ctx.home, task, PM_NAME));
        return Ok(Plan::Refused(format!("[중단] {}", no_task_session_claim_text(task, &path))));
    };
    if let Some(problem) = unreachable_problem(ctx, &claim)? {
        return Ok(Plan::Refused(format!("[중단] {problem}")));
    }
    if let Some(problem) = wait_hook_problem(&ctx.home.root, &claim.harness)? {
        return Ok(Plan::Refused(format!("[중단] {problem}")));
    }
    let records = read_records(&ctx.home).map_err(EngineError::from)?;
    let row = records.tasks.iter().find(|row| row.name == task);
    let mut handover = None;
    let mut resumed_state = None;
    match row {
        None => {
            let archives = task_archive_candidates(&ctx.home, task)?;
            if !archives.is_empty() {
                let names: Vec<String> =
                    archives.iter().map(|path| path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()).collect();
                return Ok(Plan::Refused(archived_refusal(task, &names, runtime_skill_entry_prefix(ctx.env))));
            }
        }
        Some(row) => {
            let elsewhere = records.named(task, PM_NAME).is_some_and(|pm| !pm.session.is_empty() && pm.session != claim.session);
            if elsewhere {
                let materials = handover_materials(ctx, task, &slots, board)?;
                if !request.force {
                    return Ok(Plan::Refused(elsewhere_refusal(task, &row.started, &materials)));
                }
                handover = Some(materials);
            }
            let pm_state = task_pm_state_file(&ctx.home, task);
            let Some(state) = read_optional_text(&pm_state)? else {
                return Ok(Plan::Refused(format!(
                    "[중단] task pm_state가 없다: {} — 차수를 임의 지정하지 않고 task state를 먼저 복구하라.",
                    display(&pm_state)
                )));
            };
            resumed_state = Some((state, read_task_todos(&ctx.home, task)?));
        }
    }
    if let Some(text) = slot_faults(ctx, task, &slots)? {
        return Ok(Plan::Refused(text));
    }
    let held: Vec<Lease> = slots.iter().map(|(lease, _)| lease.clone()).collect();
    match verify_precheck(ctx, &held) {
        Ok(()) => {}
        Err(VerifyStop::Refused(text)) => return Ok(Plan::Refused(format!("[중단] {text}"))),
        Err(VerifyStop::Pm(error)) => return Err(error),
    }
    Ok(Plan::Ready(Box::new(Planned { claim, slots, resumed_state, handover })))
}

/// 보유 슬롯 전수의 0단계 결함 — 하나라도 있으면 전부를 적은 거절 글(머리와 슬롯마다 세 줄).
fn slot_faults(ctx: &Ctx, task: &str, slots: &[(Lease, Option<PathBuf>)]) -> Result<Option<String>, PmError> {
    let mut faults = Vec::new();
    for (lease, path) in slots {
        if let Some(fault) = slot_fault(ctx, lease, task, path.as_deref())? {
            faults.push((lease.slot.clone(), fault));
        }
    }
    if faults.is_empty() {
        return Ok(None);
    }
    let mut lines = vec![format!(
        "[중단·진입검증] task {} 보유 슬롯 {}개가 0단계 검증에 실패했습니다 — 진입 차단(부분 dump 금지). **아래 전부를** 해소한 뒤 다시 부트스트랩하세요 (해소 전 진행 없음·순차 발견 금지):",
        py_repr_str(task),
        faults.len()
    )];
    for (slot, fault) in faults {
        lines.push(format!("  - {slot}: {}", fault.label));
        lines.push(format!("      근거: {}", fault.reason));
        lines.push(format!("      해소: {}", fault.resolve));
    }
    Ok(Some(lines.join("\n")))
}

/// 다른 창·강제 인계 글의 재료(읽기만 한다).
fn handover_materials(ctx: &Ctx, task: &str, slots: &[(Lease, Option<PathBuf>)], board: &BoardFn) -> Result<Handover, PmError> {
    let listed = checked_list(&board(ctx, BoardRead::List { status: Some(STATUS_CLAIMED), task })?)?;
    let claimed = parse_claimed_tickets(&listed).into_iter().map(str::to_string).collect();
    let slot_names: Vec<&str> = slots.iter().map(|(lease, _)| lease.slot.as_str()).collect();
    Ok(Handover {
        claimed,
        delegate_runs: handover_delegate_runs(ctx, &slot_names)?,
        pm_state: posix_path_text(&task_pm_state_file(&ctx.home, task)),
        last_log: handover_last_log(ctx)?,
        slots: handover_slots(ctx, slots)?,
    })
}

/// board list 의 종료가 성공이 아니면 `[중단] pm board list 실패 (rc=<n>):` 와 받은 글.
fn checked_list(output: &BoardOutput) -> Result<String, PmError> {
    if output.exit != Exit::Success {
        return Err(PmError::Reject(format!("[중단] pm board list 실패 (rc={}):\n{}", output.exit.code(), output.text)));
    }
    Ok(output.text.clone())
}

/// 쓰기 단계(설계 11.2절).
fn write_stage(ctx: &Ctx, request: &BootstrapRequest, board: &BoardFn, unread: &UnreadFn, planned: Planned, timestamp: String) -> Result<Exit, PmError> {
    let task = request.task.as_str();
    let Planned { claim, slots, resumed_state, handover } = planned;
    let registered: Vec<String> = registered_repos(&areas_rows(&ctx.home)?).into_iter().collect();
    let outcome = match bind_task(ctx, task, &claim, &registered, request.force).map_err(slot_op_error)? {
        Ok(outcome) => outcome,
        Err(BindRefusal::Elsewhere(elsewhere)) => {
            let materials = handover_materials(ctx, task, &slots, board)?;
            return Ok(refused(ctx, &elsewhere_refusal(task, &elsewhere.started, &materials)));
        }
        Err(BindRefusal::Archived(archived)) => {
            let names: Vec<String> = archived
                .archives
                .iter()
                .map(|path| path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default())
                .collect();
            return Ok(refused(ctx, &archived_refusal(task, &names, runtime_skill_entry_prefix(ctx.env))));
        }
        Err(BindRefusal::RoleSession(owner, name)) => {
            return Ok(refused(ctx, &format!("[중단] 이 세션은 {owner} 의 {name} 로 등록돼 있어 PM 이 될 수 없다. 새 세션을 열어 `pm bootstrap --task {task}` 를 실행한다.")));
        }
        Err(BindRefusal::PmStateMissing(path)) => {
            return Ok(refused(
                ctx,
                &format!("[중단] task pm_state가 없다: {} — 차수를 임의 지정하지 않고 task state를 먼저 복구하라.", display(&path)),
            ));
        }
    };
    if outcome.forced {
        let materials = match handover {
            Some(materials) => materials,
            None => handover_materials(ctx, task, &slots, board)?,
        };
        ctx.out.err_line(&force_handover_notice(task, &outcome.task.started, &materials));
    }
    if !outcome.switched.is_empty() {
        ctx.out.err_line(&switched_notice(&outcome.switched));
    }
    // 4번 자리(R7-06): pull 로 판이 오른 clone 도 lint 앞에서 서명 있는 PM 홈 훅을 지금 내용으로 다시 쓴다.
    if home_hook_needs_rewrite(ctx)? && install_home_hook(ctx)? {
        ctx.out.err_line(HOME_HOOK_REWRITTEN_BOOTSTRAP);
    }
    // 6번 자리(R7-06): 보유 슬롯 저장소마다(처음 나온 차례) 보호 훅 파일·bare 연결을 맞춘다. 설치 실패는 엔진 오류다.
    let mut reconciled: Vec<&str> = Vec::new();
    for (lease, _) in &slots {
        let repo = lease.repo.as_str();
        if !repo.is_empty() && !reconciled.contains(&repo) {
            reconciled.push(repo);
            reconcile_protected_hooks(ctx, repo)?;
        }
    }
    let held: Vec<(Lease, PathBuf)> =
        slots.iter().filter_map(|(lease, path)| path.clone().map(|path| (lease.clone(), path))).collect();
    let freshness = collect_freshness(ctx, task, &held)?;
    let board_summary = collect_board(ctx, task, board)?;
    let (board_summary, lint_output, lint_blocking) = board_summary;
    let leases: Vec<Lease> = held.iter().map(|(lease, _)| lease.clone()).collect();
    let verify = match collect_verify(ctx, task, &leases) {
        Ok(verify) => verify,
        Err(VerifyStop::Refused(text)) => return Ok(refused(ctx, &format!("[중단] {text}"))),
        Err(VerifyStop::Pm(error)) => return Err(error),
    };
    let git_cwd = held.first().map_or_else(|| ctx.home.root.clone(), |(_, path)| path.clone());
    let (branch, commits, no_commits, working_tree) = collect_git(ctx, &git_cwd)?;
    let board_git = collect_board_git(ctx)?;
    let log = read_optional_text(&log_file(&ctx.home))?;
    let log_entry = log.as_deref().and_then(|log| task_handoff_entry(log, task)).map(|entry| LogEntryView {
        date: entry.date.to_string(),
        kind: entry.kind.to_string(),
        title: entry.title.to_string(),
        body: entry.body.unwrap_or_default().to_string(),
    });
    let user_continuity = collect_user_continuity(ctx, log.as_deref().and_then(|log| last_handoff_header_line(log, task)))?;
    let pm_state_path = task_pm_state_file(&ctx.home, task);
    let (state, todos) = match resumed_state {
        Some(read) => read,
        None => {
            let state = read_optional_text(&pm_state_path)?
                .ok_or_else(|| EngineError::new("OS 오류", format!("task pm_state 가 없다: {}", display(&pm_state_path))))?;
            (state, read_task_todos(&ctx.home, task)?)
        }
    };
    let state_session_num = infer_next_session_num(&state)?;
    let session_num = infer_next_task_session_num(Some(&state), log.as_deref(), task, None)?;
    let now = ctx.clock.now();
    let state_path = posix_path_text(&pm_state_path);
    let handoff = HandoffContext {
        session_num,
        session_stale: matches!((state_session_num, session_num), (Some(state), Some(session)) if session > state),
        state_session_num,
        todo_lines: todos.iter().map(|todo| format_todo_line(todo, now)).collect(),
        todos,
        state_path: state_path.clone(),
    };
    let dashboard_others = collect_dashboard_others(ctx, task)?;
    let mut repo_reads = RepoReads::default();
    let mut slot_set = Vec::new();
    for lease in &leases {
        slot_set.push(slot_row(ctx, lease, &mut repo_reads)?);
    }
    let skill_prefix = runtime_skill_entry_prefix(ctx.env);
    let report = Report {
        timestamp,
        os_label: os_label().to_string(),
        board: board_summary,
        verify,
        git: GitSummary {
            branch,
            commits,
            no_commits,
            working_tree,
            task_cwd_slot: leases.first().map(|lease| lease.slot.clone()),
            task_workspace_count: leases.len(),
            board_git,
            freshness,
            user_continuity,
        },
        log_entry,
        handoff,
        dashboard_others,
        task: TaskInfo {
            name: outcome.task.name.clone(),
            prefix: outcome.task.prefix.clone(),
            action: outcome.action,
            started: outcome.task.started.clone(),
            pm_state_path: state_path,
            slot_set,
        },
        skill_prefix: skill_prefix.to_string(),
        codex: skill_prefix == "$",
    };
    if request.json {
        ctx.out.machine_line(&dumps(&build_json(&report), JsonLayout::Indent2));
    } else {
        unread(ctx, task)?;
        ctx.out.line(&build_markdown(&report));
    }
    if lint_blocking {
        ctx.out.err_line(&blocking_lint_warning(&lint_output)?);
        return Ok(Exit::Rejected);
    }
    Ok(Exit::Success)
}

/// `_collect_board` — 이 task 렌즈의 목록(수·열린 티켓), done 따로 조회, `lint --blocking`. 막힘이면 출력 뒤 1.
fn collect_board(ctx: &Ctx, task: &str, board: &BoardFn) -> Result<(BoardSummary, String, bool), PmError> {
    let listed = checked_list(&board(ctx, BoardRead::List { status: None, task })?)?;
    let mut counts = parse_board_counts(&listed);
    let open_tickets = parse_open_tickets(&listed).into_iter().map(str::to_string).collect();
    let done = checked_list(&board(ctx, BoardRead::List { status: Some(STATUS_DONE), task })?)?;
    let done_count = parse_board_counts(&done).into_iter().find(|(status, _)| *status == STATUS_DONE).map_or(0, |(_, count)| count);
    for (status, count) in counts.iter_mut() {
        if *status == STATUS_DONE {
            *count = done_count;
        }
    }
    let lint = board(ctx, BoardRead::LintBlocking)?;
    let summary = BoardSummary {
        counts,
        counts_scope: format!("{COUNTS_SCOPE_PREFIX}{task}"),
        open_tickets,
        lint: lint_result(&lint.text)?,
    };
    Ok((summary, lint.text, lint.exit != Exit::Success))
}

#[cfg(test)]
mod tests {
    //! 새 시험 N07(설계 19장, 11.5절) — Ctrl+C 깃발의 자리와 종료 코드 130, 계획 단계 거절이 세션 기록 말고 쓰지 않음. 실제 홈 바이트는
    //! `pm-cli/tests/bootstrap_cli.rs` 가 본다.
    use super::*;
    use crate::git::{GitError, GitOutput, GitRunner};
    use crate::paths::{leases_file, task_pm_state_template_file};
    use crate::session_store::{record_claim, testclaim::pm_claim};
    use crate::worktree_pool::fake::PoolHome;
    use std::cell::Cell;
    use std::path::Path;
    use std::time::Duration;

    /// 슬롯 없는 새 task 의 부트스트랩이 부르는 git 만 답한다. `fail_log` 면 `log --oneline` 이 128 이다.
    struct HomeGit {
        root: PathBuf,
        fail_log: bool,
    }

    /// PM 홈 `rev-parse --show-toplevel` 이 128 로 끝나는 git(Ctrl+C 로 끊긴 계획 단계 git 의 꼴).
    struct BrokenTopGit;

    impl GitRunner for BrokenTopGit {
        fn run(&self, _cwd: &Path, args: &[&str], _env: &[(&str, &str)], _timeout: Option<Duration>) -> Result<GitOutput, GitError> {
            assert_eq!(args, ["rev-parse", "--show-toplevel"], "계획 단계 첫 git 뒤에 더 부르지 않는다");
            Ok(GitOutput { code: 128, stdout: String::new(), stderr: String::new() })
        }
    }

    impl GitRunner for HomeGit {
        fn run(&self, _cwd: &Path, args: &[&str], _env: &[(&str, &str)], _timeout: Option<Duration>) -> Result<GitOutput, GitError> {
            let (code, stdout) = match args {
                ["rev-parse", "--show-toplevel"] => (0, format!("{}\n", display(&self.root))),
                ["fetch", "origin"] => (128, String::new()),
                ["symbolic-ref", "-q", "HEAD"] => (0, "refs/heads/main\n".into()),
                ["status", "-s"] | ["status", "--short"] => (0, String::new()),
                ["rev-parse", "--abbrev-ref", "@{upstream}"] => (128, String::new()),
                ["rev-parse", "-q", "--verify", "HEAD"] => (0, "abc\n".into()),
                ["rev-parse", "--abbrev-ref", "HEAD"] => (0, "main\n".into()),
                ["log", "--oneline", "-5"] => (if self.fail_log { 128 } else { 0 }, "abc1234 init\n".into()),
                other => panic!("답이 없는 git 호출: {other:?}"),
            };
            Ok(GitOutput { code, stdout, stderr: String::new() })
        }
    }

    fn board(_ctx: &Ctx, read: BoardRead) -> Result<BoardOutput, PmError> {
        let text = match read {
            BoardRead::List { .. } => "보드 목록\n".to_string(),
            BoardRead::LintBlocking => "✓ no lint issues\n".to_string(),
        };
        Ok(BoardOutput { exit: Exit::Success, text })
    }

    fn home_with_claim() -> PoolHome {
        let mut home = PoolHome::new();
        // 실제 프로세스에 늘 있는 변수. 하네스의 방법을 만들 때 쓴다.
        let folder = home.root().as_os_str().to_os_string();
        home.env = crate::env::Env::from_pairs(["PATH", "SystemRoot", "ComSpec", "TEMP"].map(|name| (std::ffi::OsString::from(name), folder.clone())));
        std::fs::write(task_pm_state_template_file(&home.home), "{{DATE}}\n## 세션 식별 (현재까지 사용된 이름)\n최근 N 차 (sliding window, 기본 3 차):\n")
            .unwrap();
        record_claim(&home.home, &pm_claim("t9", "sess-A")).unwrap();
        std::fs::create_dir_all(home.root().join(".claude")).unwrap();
        std::fs::write(home.root().join(".claude/settings.json"), crate::shipped::file("templates/claude_code/.claude/settings.json").unwrap().bytes).unwrap();
        home
    }

    fn request() -> BootstrapRequest {
        BootstrapRequest { task: "t9".into(), json: false, force: false }
    }

    /// 계획 단계 끝 깃발은 쓰기 0(세션 기록만 가져감)과 130.
    #[test]
    fn interrupt_before_writes_changes_nothing_but_the_claim() {
        let home = home_with_claim();
        let git = HomeGit { root: home.root().to_path_buf(), fail_log: false };
        let exit = run_bootstrap(&home.ctx(&git), &request(), &board, &|_, _| Ok(()), &|| true).unwrap();
        assert_eq!(exit, Exit::Interrupted);
        assert_eq!(home.stderr(), format!("{INTERRUPTED_BEFORE_WRITES}\n"));
        assert!(!leases_file(&home.home).exists() && !task_pm_state_file(&home.home, "t9").exists());
        assert!(!session_claim_file(&home.home, "t9", PM_NAME).exists());
    }

    /// 쓰기 단계 뒤 깃발은 끝까지 한 뒤(task 를 열고 출력) 알림과 130.
    #[test]
    fn interrupt_after_writes_finishes_then_130() {
        let home = home_with_claim();
        let git = HomeGit { root: home.root().to_path_buf(), fail_log: false };
        let calls = Cell::new(0);
        let flag = || {
            calls.set(calls.get() + 1);
            calls.get() > 1
        };
        let exit = run_bootstrap(&home.ctx(&git), &request(), &board, &|_, _| Ok(()), &flag).unwrap();
        assert_eq!(exit, Exit::Interrupted);
        assert_eq!(home.stderr(), format!("{INTERRUPTED_AFTER_WRITES}\n"));
        assert!(task_pm_state_file(&home.home, "t9").exists());
        assert!(std::fs::read_to_string(leases_file(&home.home)).unwrap().contains("\"sess-A\""));
    }

    /// 깃발 뒤 오류로 끝나면(단말 Ctrl+C 가 git 자식도 끊는다) 오류 글을 쓰고 130.
    #[test]
    fn error_after_interrupt_is_130() {
        let home = home_with_claim();
        let git = HomeGit { root: home.root().to_path_buf(), fail_log: true };
        let calls = Cell::new(0);
        let flag = || {
            calls.set(calls.get() + 1);
            calls.get() > 1
        };
        let exit = run_bootstrap(&home.ctx(&git), &request(), &board, &|_, _| Ok(()), &flag).unwrap();
        assert_eq!(exit, Exit::Interrupted);
        assert!(home.stderr().starts_with("[엔진 오류] 명령 실패: "), "{}", home.stderr());
        // 깃발이 없으면 같은 실패는 엔진 오류로 올라간다.
        let home = home_with_claim();
        let git = HomeGit { root: home.root().to_path_buf(), fail_log: true };
        assert!(matches!(run_bootstrap(&home.ctx(&git), &request(), &board, &|_, _| Ok(()), &|| false), Err(PmError::Engine(_))));
    }

    /// 세션 기록이 없으면 `[중단]` 과 1, 아무것도 쓰지 않는다(git 은 홈 확인 한 번).
    #[test]
    fn missing_claim_refuses_without_writes() {
        let home = PoolHome::new();
        let git = HomeGit { root: home.root().to_path_buf(), fail_log: false };
        let exit = run_bootstrap(&home.ctx(&git), &request(), &board, &|_, _| Ok(()), &|| false).unwrap();
        assert_eq!(exit, Exit::Rejected);
        assert!(home.stderr().starts_with("[중단] task 't9' 의 하네스 세션 기록이 없다."), "{}", home.stderr());
        assert!(!leases_file(&home.home).exists());
    }

    /// `test_machine_output_encoding.py::test_pm_bootstrap_json_payload_is_utf8`·`test_human_markdown_path_still_goes_through_the_console_codec`
    /// — 표준 출력이 코드 페이지일 때 markdown 은 콘솔 변환을 타고 JSON 은 UTF-8 바이트 그대로다.
    #[test]
    fn markdown_uses_the_console_codec_and_json_stays_utf8() {
        use crate::out::{Encoding, Sink};
        /// 한글을 못 바꾸는 코드 페이지(ASCII 만).
        fn ascii_only(_cp: u32, text: &str) -> std::io::Result<Option<Vec<u8>>> {
            Ok(text.is_ascii().then(|| text.as_bytes().to_vec()))
        }
        for json in [false, true] {
            let home = home_with_claim();
            let git = HomeGit { root: home.root().to_path_buf(), fail_log: false };
            let memory = crate::board_git::testhome::Memory::default();
            let stdout = Sink { writer: Box::new(memory.clone()), terminal: true, encoding: Encoding::CodePage { cp: 437, exact: ascii_only } };
            let stderr = Sink { writer: Box::new(std::io::sink()), terminal: true, encoding: Encoding::Utf8 };
            let out = crate::out::Out::new(stdout, stderr);
            let ctx = Ctx { out: &out, ..home.ctx(&git) };
            crate::task_lifecycle::create_task(&ctx, "t9", &[]).unwrap();
            crate::task_lifecycle::add_task_todo(&ctx, "t9", "한글 할 일").unwrap();
            let request = BootstrapRequest { json, ..request() };
            assert_eq!(run_bootstrap(&ctx, &request, &board, &|_, _| Ok(()), &|| false).unwrap(), Exit::Success);
            out.finish().unwrap();
            let written = memory.text();
            if json {
                pm_pycompat::pyjson::loads(&written).unwrap();
                assert!(written.contains("한글 할 일"), "UTF-8 그대로: {written}");
            } else {
                assert!(written.starts_with("## PM 1") && !written.contains("부트스트랩") && !written.contains("한글 할 일"), "콘솔 변환을 탔다: {written}");
            }
        }
    }

    /// F-001 — 계획 단계 git 이 끊겨 거절·오류로 끝나도 깃발이 서 있으면 그 글과 130. 대여 기록은 생기지 않는다.
    #[test]
    fn plan_error_after_interrupt_is_130() {
        let home = home_with_claim();
        let exit = run_bootstrap(&home.ctx(&BrokenTopGit), &request(), &board, &|_, _| Ok(()), &|| true).unwrap();
        assert_eq!(exit, Exit::Interrupted);
        assert!(home.stderr().starts_with("[중단] PM 홈이 git 저장소가 아닙니다"), "{}", home.stderr());
        assert!(!leases_file(&home.home).exists());
        // 깃발이 없으면 지금 동작 그대로(거절 글과 오류 꼴).
        let home = home_with_claim();
        assert!(matches!(run_bootstrap(&home.ctx(&BrokenTopGit), &request(), &board, &|_, _| Ok(()), &|| false), Err(PmError::Reject(_))));
        // 거절(세션 기록 없음)도 깃발이면 130.
        let home = PoolHome::new();
        let git = HomeGit { root: home.root().to_path_buf(), fail_log: false };
        assert_eq!(run_bootstrap(&home.ctx(&git), &request(), &board, &|_, _| Ok(()), &|| true).unwrap(), Exit::Interrupted);
        assert!(home.stderr().starts_with("[중단] task 't9' 의 하네스 세션 기록이 없다."), "{}", home.stderr());
    }
}
