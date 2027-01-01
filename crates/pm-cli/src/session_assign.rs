//! `pm session assign` — 확인, 세션 고르기, 라운드 열기, 기록, 띄우기나 깨우기의 차례 (ADR-0116).
//!
//! 확인(단계 1)에서 걸린 것은 모두 모아 한 번에 내고 아무것도 쓰지 않는다.

use crate::assign_plan::{ack_problem, busy_reason, launch_unit, plan_assign, plan_launch, slot_error, Plan, PlannedRound, PlannedTicket, Request, CLAIMED, DRAFT};
use crate::board_new::{promote_edit, promote_problems};
use crate::board_ticket::{claim_edit, claim_problems};
use crate::session_cmd::{interrupt_guard, is_target, not_shared, problem_text, reach_note, registered, stop, stop_if_any, tmp_folder_line, wake_or_reason, watch_over, Unreached};
use crate::session_submit::lesson_counts;
use crate::text_arg::read_text_arg;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::harness_ctx_rules::ctx_value;
use pm_core::round_form::lessons;
use pm_core::regression_rules::{last_seconds, Verdict};
use pm_core::session_rules::{commit_pairs_value, first_line, message_text_problem, parse_session_name, submit_records, with_handover_line, read_lesson_checks, MailKind, NoticeReason, SessionRole, PM_NAME, UNSUBMITTED_KEY};
use pm_core::worktree_records::{OpenedBy, SessionRow, Waiting, Work};
use pm_infra::branch_checkout::switch;
use pm_infra::clock::now_local;
use pm_infra::ctx::Ctx;
use pm_infra::doc_affected::pages_for_work;
use pm_infra::doc_page_store::{load_pages, module_docs, page_shown};
use pm_infra::freshness_lint::DocCtx;
use pm_infra::fs::{exclusive_file_lock_interruptible, FsError, DEFAULT_LOCK_MODE};
use pm_infra::git::{called_process_error, BOARD_GIT_TIMEOUT};
use pm_infra::lease_store::read_lease_rows_once;
use pm_infra::paths::{assign_lock_file, domain_dir, slot_path, ticket_tmp_dir};
use pm_infra::pool_store::{edit_records, read_records, Records};
use pm_infra::process::InterruptGuard;
use pm_infra::record_push::{push_record, shared_tickets, Edits, Place, Planned, SharedTickets};
use pm_infra::regression::Subject;
use pm_infra::regression_store::read_rows;
use pm_infra::repo_coordinates::RepoPath;
use pm_infra::session_board::{copy_users, records_of, review_names, round_path, round_shown, TicketFacts};
use pm_infra::session_commit::{content_of, with_slot_lock};
use pm_infra::rename::follow_modules;
use pm_infra::session_harness::{harness_for, session_title, Delivery, Launch, SessionError, SessionState};
use pm_infra::session_store::{lessons_handed, fork_name, give_back, move_work, post, read_seen, Moved, NewMail};
use pm_infra::session_wake::forget_ended_turn;
use pm_infra::stores::local_config;
use pm_infra::test_copy::prepare;
use pm_infra::ticket_store::{load_cluster, read_ticket};
use pm_pycompat::pyjson::JValue;
use std::path::Path;
use std::time::Duration;

pub struct AssignArgs {
    pub name: String,
    pub design: bool,
    /// 티켓이나 묶음들과 끝의 글.
    pub rest: Vec<String>,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub new: bool,
    pub fork: bool,
    pub user_ack: Option<String>,
}

/// 앞의 맡기기가 끝났는지 다시 보는 간격.
const ASSIGN_LOCK_POLL: Duration = Duration::from_millis(100);
const CHECKPOINT_KEY: &str = "ctx.checkpoint_at_pct";

/// 맡을 세션.
enum Chosen {
    Continue(SessionRow),
    /// 새 대화를 시작한다. 행이 있으면 그 행의 대화를 바꾼다.
    Start(Option<SessionRow>),
    /// 이 세션의 대화를 나눈 새 세션이다.
    Fork(SessionRow),
}

pub(crate) fn cmd_assign(ctx: &Ctx, args: &AssignArgs) -> Result<Exit, PmError> {
    let guard = interrupt_guard()?;
    let (text, targets) = match args.rest.split_last() {
        Some((text, targets)) if !targets.is_empty() && !is_target(text) => (text, targets),
        _ => {
            ctx.out.err_line(&format!("사용법: pm session assign {} <티켓… 또는 묶음> '<글>'. 글이 없거나 대상이 없다", args.name));
            return Ok(Exit::UsageError);
        }
    };
    let text = read_text_arg(text)?;
    let request = Request {
        name: args.name.clone(),
        targets: targets.to_vec(),
        text,
        design: args.design,
        harness: args.harness.clone(),
        model: args.model.clone(),
        new: args.new,
        fork: args.fork,
        user_ack: args.user_ack.clone(),
    };
    let pm = registered(ctx)?;
    if !pm.is_pm() {
        return Err(stop(format!("일을 맡기는 것은 PM 의 일이다. `pm session send pm '<부탁>'` 로 부탁한다 (이 세션은 {})", pm.name)));
    }
    if let Some(repo) = &request.user_ack {
        if let Some(exit) = approve_open_work(ctx, &pm, &request, repo)? {
            return Ok(exit);
        }
    }
    Ok(match assign_request(ctx, &pm, &request, None, &guard)? {
        Assigned::Waits | Assigned::Reached(Ok(())) => Exit::Success,
        Assigned::Interrupted | Assigned::Reached(Err(Unreached::Interrupted)) => Exit::Interrupted,
        Assigned::Reached(Err(Unreached::Reason(reason))) => return Err(stop(reason)),
    })
}

/// QA 가 이미 그 일을 하는 중이면 새로 맡기지 않고, 열린 일에 허락을 적고 글을 보낸다. 하는 중이 아니면 None 이다.
fn approve_open_work(ctx: &Ctx, pm: &SessionRow, request: &Request, repo: &str) -> Result<Option<Exit>, PmError> {
    let asked = |work: &Work| work.role == SessionRole::Qa.as_str() && request.targets.iter().any(|target| work.ticket.as_ref() == Some(target) || work.cluster.as_ref() == Some(target));
    let records = records_of(ctx)?;
    let Some(row) = records.named(&pm.task, &request.name).filter(|row| row.work.iter().any(asked)) else { return Ok(None) };
    let id = row.id;
    let mut problems: Vec<String> = message_text_problem(&request.text).into_iter().collect();
    for work in row.work.iter().filter(|work| asked(work)) {
        problems.extend(ack_problem(&records, work.slot.as_deref(), repo));
    }
    problems.dedup();
    stop_if_any(&problems)?;
    let approved = now_local(ctx.clock)?;
    let sent = edit_records(&ctx.home, |records| {
        let row = records.by_id_mut(id).filter(|row| row.work.iter().any(asked)).ok_or_else(|| stop(format!("그 사이에 {} 의 일이 끝났다. 같은 명령을 다시 부르면 새로 맡긴다", request.name)))?;
        row.work.iter_mut().filter(|work| asked(work)).for_each(|work| {
            // 앞서 허락한 시각은 그대로 둔다. 제출은 그 시각이 적힌 시험 결과를 옮긴다.
            work.approved.get_or_insert_with(|| approved.clone());
        });
        post(&ctx.home, ctx.clock, records, NewMail { kind: MailKind::Message, from: Some(pm), to: id, tickets: Vec::new(), rounds: Vec::new(), text: request.text.clone() })
    })?;
    watch_over(ctx, &pm.task)?;
    ctx.out.line(&format!("허락을 적음: {} ← {} 의 실제 환경 시험 (저장소 {repo}, 메시지 {})", request.name, request.targets.join(" "), sent.n));
    match wake_or_reason(ctx, id)? {
        Ok(_) => Ok(Some(Exit::Success)),
        Err(Unreached::Interrupted) => Ok(Some(Exit::Interrupted)),
        Err(Unreached::Reason(reason)) => Err(stop(reason)),
    }
}

/// 맡긴 결과.
pub(crate) enum Assigned {
    Reached(Result<(), Unreached>),
    /// 전체 시험의 기록이 없다. 명령 줄에서 불렀으면 기다리는 리뷰로 적고 시험을 띄웠다.
    Waits,
    Interrupted,
}

/// `pm` 의 이름으로 맡긴다. 고른 세션이 띄우기까지 그대로이게 맡기기를 하나씩 돌린다. 다른 명령과 훅은 이 잠금을 잡지 않는다.
/// `waited` 는 전체 시험을 마치고 이것을 부른, 기다리던 리뷰다. 그 줄은 일을 적을 때 함께 지운다.
pub(crate) fn assign_request(ctx: &Ctx, pm: &SessionRow, request: &Request, waited: Option<&Waiting>, guard: &InterruptGuard) -> Result<Assigned, PmError> {
    let interrupted = || guard.interrupted();
    let done = exclusive_file_lock_interruptible(&assign_lock_file(&ctx.home), DEFAULT_LOCK_MODE, ASSIGN_LOCK_POLL, &interrupted, || {
        // 이 잠금을 기다리는 사이 task 의 이름이 바뀌었을 수 있다.
        let pm = &records_of(ctx)?.by_id(pm.id).cloned().ok_or_else(|| stop("이 세션의 등록이 없어졌다. 다시 등록한 뒤 부른다"))?;
        for told in follow_modules(ctx)? {
            ctx.out.err_line(&told);
        }
        let plan = plan_assign(ctx, pm, request, waited)?;
        let chosen = choose_session(ctx, request, &plan)?;
        if let (Some((subject, Verdict::Missing)), None) = (&plan.full_tests, waited) {
            wait_for_tests(ctx, request, &plan, subject)?;
            return Ok(Assigned::Waits);
        }
        if matches!(plan.full_tests, Some((_, Verdict::Missing))) {
            return Ok(Assigned::Waits);
        }
        // 구현을 보는 리뷰는 묶음의 일이다.
        if let (SessionRole::CodeReviewer, true, Some(slot)) = (plan.role, plan.clustered, &plan.slot) {
            // 먼저 맡은 리뷰가 쓰는 중이면 그대로 둔다. 같은 커밋을 본다.
            let used = copy_users(&records_of(ctx)?).iter().any(|(used, _)| used == slot);
            if !used && lay_out_copy(ctx, slot, &interrupted)?.is_none() {
                return Ok(Assigned::Interrupted);
            }
        }
        if guard.interrupted() {
            return Ok(Assigned::Interrupted);
        }
        let rounds = match share_plan(ctx, &plan) {
            Ok(rounds) => rounds,
            Err(PmError::Reject(reason)) if guard.interrupted() => {
                ctx.out.err_line(&format!("{reason}\n{}", stopped_text(&plan)));
                return Ok(Assigned::Interrupted);
            }
            Err(error) => return Err(not_shared(error, "맡기지 않았다")),
        };
        if guard.interrupted() || switch_slot(ctx, &plan, &interrupted)?.is_none() {
            unmark_handover(ctx, &plan);
            ctx.out.err_line(&stopped_text(&plan));
            return Ok(Assigned::Interrupted);
        }
        let recorded = record_work(ctx, &plan, &chosen, &rounds, waited).inspect_err(|_| unmark_handover(ctx, &plan))?;
        let reached = reach_session(ctx, &plan, &chosen, &recorded)?;
        assign_lines(ctx, &plan, &chosen, &rounds, &recorded, reached.is_ok())?;
        Ok(Assigned::Reached(reached))
    })?;
    Ok(done.unwrap_or(Assigned::Interrupted))
}

/// 리뷰를 기다리게 하고 전체 시험을 띄운다. 띄우지 못하면 아무것도 남기지 않는다.
fn wait_for_tests(ctx: &Ctx, request: &Request, plan: &Plan, subject: &Subject) -> Result<(), PmError> {
    let command = subject.command.as_deref().expect("명령이 있어야 기록이 없을 수 있다");
    let waiting = Waiting {
        cluster: plan.cluster.clone(),
        name: plan.name.full.clone(),
        text: request.text.clone(),
        harness: request.harness.clone(),
        model: request.model.clone(),
        new: request.new,
        since: now_local(ctx.clock)?,
    };
    let edit = |change: &dyn Fn(&mut Vec<Waiting>)| {
        edit_records(&ctx.home, |records| {
            still_leased(records, plan)?;
            records.leases.iter_mut().filter(|lease| Some(&lease.slot) == plan.slot.as_ref()).for_each(|lease| change(&mut lease.waiting));
            Ok(())
        })
    };
    edit(&|list| list.push(waiting.clone()))?;
    if let Err(error) = watch_over(ctx, &plan.pm.task) {
        edit(&|list| list.retain(|other| *other != waiting))?;
        return Err(error);
    }
    ctx.out.line(&format!("맡김: {} ← {} (전체 시험을 먼저 돌린다)", plan.name.full, plan.target));
    let last = last_seconds(&read_rows(&ctx.home)?, command).map(|seconds| format!(", 지난번 {seconds}초")).unwrap_or_default();
    ctx.out.line(&format!("  시험 `{command}` ({}{last})", subject.place));
    unsubmitted_lines(ctx, plan);
    ctx.out.line("통과하면 리뷰를 열고, 실패하면 메시지로 알린다.");
    Ok(())
}

/// 일할 슬롯을 아직 이 task 가 빌리고 있는가. 확인한 뒤에 반납되었으면, 거기에 적은 일은 다음에 빌린 task 의 것이 된다.
fn still_leased(records: &Records, plan: &Plan) -> Result<(), PmError> {
    let Some(slot) = plan.slot.as_ref().filter(|slot| records.lease(slot).is_none_or(|lease| lease.session != plan.pm.task)) else { return Ok(()) };
    Err(stop(format!("그 사이에 {slot} 을 반납했다. 다시 빌린 뒤 맡긴다: `pm config alloc <저장소> --task {}`", plan.pm.task)))
}

fn unsubmitted_lines(ctx: &Ctx, plan: &Plan) {
    for commit in &plan.unsubmitted {
        ctx.out.line(&format!("  제출을 거치지 않은 커밋: {}", commit.shown()));
    }
}

/// 리뷰가 볼 커밋을 시험 사본에 꺼내 둔다. 끊기면 None 이다.
fn lay_out_copy(ctx: &Ctx, slot: &str, interrupted: &dyn Fn() -> bool) -> Result<Option<()>, PmError> {
    let tree = slot_path(&ctx.home, slot);
    with_slot_lock(ctx, slot, "리뷰의 시험 사본 만들기", interrupted, || {
        let content = content_of(ctx, slot, &tree, &[])?;
        prepare(ctx, slot, &tree, &content).map(drop)
    })
}

/// 시험 사본을 쓰는 세션이 `before` 와 달라진 슬롯들.
pub(crate) fn passed_copies(records: &Records, before: &[(String, u64)]) -> Vec<String> {
    copy_users(records).into_iter().filter(|(slot, id)| before.iter().any(|(used, by)| used == slot && by != id)).map(|(slot, _)| slot).collect()
}

/// 앞의 리뷰가 끝나 다음 리뷰가 쓸 시험 사본을 다시 맞춘다. 앞의 일은 이미 끝났으므로 실패는 줄로 알린다.
pub(crate) fn renew_copies(ctx: &Ctx, slots: &[String], interrupted: &dyn Fn() -> bool) {
    for slot in slots {
        if let Err(error) = lay_out_copy(ctx, slot, interrupted) {
            ctx.out.line(&format!("{slot} 의 시험 사본을 남은 리뷰를 위해 다시 맞추지 못함: {}", problem_text(&error)));
        }
    }
}

/// 일할 슬롯을 묶음 브랜치로 바꾼다. 바꿀 것이 없으면 그대로다. 끊기면 None 이다.
fn switch_slot(ctx: &Ctx, plan: &Plan, interrupted: &dyn Fn() -> bool) -> Result<Option<()>, PmError> {
    let (Some(slot), Some(branch)) = (&plan.slot, &plan.switch) else { return Ok(Some(())) };
    with_slot_lock(ctx, slot, "브랜치 바꾸기", interrupted, || {
        switch(ctx, slot, branch).map(drop).map_err(slot_error).map_err(|error| match error {
            PmError::Reject(reason) => PmError::Reject(format!("{reason}\n티켓과 라운드는 올렸고 세션에는 맡기지 않았다. 까닭을 풀고 같은 명령을 다시 부르면 이어 간다")),
            error => error,
        })
    })
}

/// 적기 전에 Ctrl+C 로 멈췄을 때 일이 어디 있는지.
fn stopped_text(plan: &Plan) -> String {
    let kept: String = plan.handovers.iter().map(|handover| format!(". {} 는 그대로 {} 에게 있다", handover.ticket, handover.from.name)).collect();
    format!("Ctrl+C 로 멈췄다. 맡기지 않았다{kept}. 맡기려면 같은 명령을 다시 부른다")
}

// ── 단계 2 ───────────────────────────────────────────────────────────────

/// 대화를 이어 쓸지 새로 시작할지(5.6절). 프로젝트의 세션은 `--new` 를 줄 때만 새 대화로 바꾼다.
fn choose_session(ctx: &Ctx, request: &Request, plan: &Plan) -> Result<Chosen, PmError> {
    if let Some(row) = &plan.fork {
        return Ok(Chosen::Fork(row.clone()));
    }
    let name = &plan.name.full;
    let records = records_of(ctx)?;
    let Some(row) = records.named(&plan.pm.task, name).cloned() else { return Ok(Chosen::Start(None)) };
    let running = (row.harness.as_str(), row.model.as_deref());
    if request.harness.is_some() && !request.new && running != (plan.values.harness.as_str(), plan.values.model.as_deref()) {
        return Err(stop(format!(
            "{name} 는 {} 로 도는 중이다. 다른 하네스나 모델로 바꾸려면 `--new` 를 함께 준다",
            running_text(ctx, &row)?
        )));
    }
    if row.opened_by == OpenedBy::User {
        if request.new {
            return Err(stop(format!("{name} 는 사용자가 띄운 세션이라 새 대화로 바꾸지 않는다. `--new` 없이 맡기거나, `pm session end {name}` 뒤에 맡긴다")));
        }
        return Ok(Chosen::Continue(row));
    }
    if row.session.is_empty() {
        // 띄웠으나 아직 등록하지 않았다. 도는 것이 있으면 그 세션이 등록할 때 읽는다.
        return match harness_for(ctx, &row.harness).and_then(|harness| harness.state(&row)) {
            // 턴이 실패해 끝난 것도 등록할 세션이 없다.
            Ok(SessionState::Closed | SessionState::Failed(_)) => Ok(Chosen::Start(Some(row))),
            Ok(_) => Ok(Chosen::Continue(row)),
            Err(SessionError::Engine(error)) => Err(error.into()),
            Err(error) => Err(stop(format!("{name} 의 상태를 알 수 없다. {error}"))),
        };
    }
    if !row.work.is_empty() {
        if request.new && row.project_wide() {
            // 다른 task 의 리뷰가 열려 있어도 쉬거나 실패했거나 닫힌 대화는 바꾼다. 새 대화가 등록하며 맡은 일을 모두 이어받는다.
            return match busy_reason(ctx, &row)? {
                Some(reason) => Err(stop(format!("{name} 를 새 대화로 바꿀 수 없다. {reason}. `--new` 없이 맡기면 같은 대화가 차례로 본다"))),
                None => Ok(Chosen::Start(Some(row))),
            };
        }
        if request.new {
            let open: Vec<&str> = row.work.iter().map(Work::target).collect();
            return Err(stop(format!("{name} 에 열린 일이 있다 ({}). 제출한 뒤 `--new` 로 바꾼다", open.join(", "))));
        }
        return Ok(Chosen::Continue(row));
    }
    if request.new {
        return Ok(Chosen::Start(Some(row)));
    }
    // 여러 task 의 리뷰를 이어서 보는 대화다. 차면 하네스가 압축해 이어 간다.
    if row.project_wide() {
        return Ok(Chosen::Continue(row));
    }
    // 제출 기록에는 낸 때의 이름이 있다.
    if plan.tickets.iter().any(|ticket| ticket.submitted_by.iter().any(|by| by == name || row.formerly.contains(by))) {
        return Ok(Chosen::Continue(row));
    }
    let limit = checkpoint_at(ctx)?;
    let pct = read_seen(&ctx.home, &row.session)?.and_then(|seen| seen.pct);
    Ok(if pct.is_some_and(|pct| pct >= limit) { Chosen::Start(Some(row)) } else { Chosen::Continue(row) })
}

/// 새 대화로 바꾸는 기준(찬 정도 %).
fn checkpoint_at(ctx: &Ctx) -> Result<i64, PmError> {
    let conf = local_config(&ctx.home).map_err(EngineError::from)?;
    let value = ctx_value(&conf, CHECKPOINT_KEY);
    value.parse().map_err(|_| stop(format!("설정 {CHECKPOINT_KEY} 의 값 {value:?} 가 정수가 아니다. local.conf 에서 고친 뒤 다시 부른다")))
}

// ── 단계 3 ───────────────────────────────────────────────────────────────

/// 티켓을 올리고 잡고, 라운드를 열고, 넘기는 일의 라운드에 넘긴 줄을 적어(앞 세션이 쓴 글과 함께) 커밋 하나로 올린다. 이미 잡은 티켓은 PM 이 고친 글을 함께
/// 올린다. 티켓 차례의 `<티켓>/<파일>` 이다. 올리지 못하면 아무것도 바뀌지 않는다.
fn share_plan(ctx: &Ctx, plan: &Plan) -> Result<Vec<String>, PmError> {
    let at = now_local(ctx.clock)?;
    let recorded = push_record(ctx, Place::Board, &mut |edits| {
        // 원격을 받아 다시 불렸으면 확인과 양식이 낡았을 수 있다.
        if load_cluster(&ctx.home, &plan.cluster, ctx.out)? != plan.cluster_record {
            return Err(stop(format!("그 사이 묶음 기록 {} 이 바뀌었다", plan.cluster)));
        }
        let mut shared = None;
        for ticket in &plan.tickets {
            if !TicketFacts::load(ctx, &ticket.id)?.is_ok_and(|now| now.same(&ticket.facts)) {
                return Err(stop(format!("그 사이 {} 이 바뀌었다", ticket.id)));
            }
            take_ticket(ctx, plan, ticket, &mut shared, edits)?;
            if let PlannedRound::Open { round, form } = &ticket.round {
                edits.write(&round_path(ctx, round), form.clone().into_bytes())?;
            }
        }
        add_handover_lines(ctx, plan, edits, &at, true)?;
        Ok(Planned::Go { message: format!("session assign {} {}", plan.name.full, plan.target), done: () })
    })?;
    recorded.unwrap_or_else(|_| unreachable!("멈추지 않는 plan 이다"));
    Ok(plan.tickets.iter().map(|ticket| match &ticket.round { PlannedRound::Continue(round) | PlannedRound::Open { round, .. } => round.clone() }).collect())
}

/// 초안은 올려서 잡고, 열린 티켓은 잡고, 이미 잡은 티켓은 고친 글을 함께 올린다. 선행 티켓과 묶음은 원격을 받은 뒤의 것으로 다시 본다. 조사는 티켓을
/// 건드리지 않는다. `shared` 는 처음 잡는 티켓에서 읽는다.
fn take_ticket(ctx: &Ctx, plan: &Plan, ticket: &PlannedTicket, shared: &mut Option<SharedTickets>, edits: &mut Edits) -> Result<(), PmError> {
    let (facts, id) = (&ticket.facts, ticket.id.as_str());
    let Some(claim) = plan.claim.as_ref().filter(|_| facts.status != CLAIMED) else {
        if facts.status == CLAIMED && plan.slot.is_some() {
            edits.include(&facts.path)?;
        }
        return Ok(());
    };
    let mut path = facts.path.clone();
    let shared = match shared {
        Some(shared) => shared,
        None => shared.insert(shared_tickets(ctx)?),
    };
    let mut problems = claim_problems(ctx, shared, id, facts.front())?;
    if facts.status == DRAFT {
        let leases = read_lease_rows_once(&ctx.home).map_err(EngineError::from)?;
        let (fm, body) = read_ticket(edits, &ctx.home, &path)?;
        let found = promote_problems(ctx, &leases, id, &fm, &body)?;
        problems.extend(found.unfilled.into_iter().map(|issue| issue.detail).chain(found.binding));
    }
    stop_if_any(&problems.into_iter().map(|problem| format!("{id}: {}", problem.trim_start_matches("멈춤: "))).collect::<Vec<_>>())?;
    if facts.status == DRAFT {
        path = promote_edit(ctx, edits, id, &path)?;
    }
    claim_edit(ctx, edits, &path, &claim.assignee, &claim.rev).map(drop)
}

/// 넘기는 일마다 라운드 끝에 넘긴 줄을 더한다. `forward` 가 거짓이면 되돌린 줄이다.
fn add_handover_lines(ctx: &Ctx, plan: &Plan, edits: &mut Edits, at: &str, forward: bool) -> Result<(), PmError> {
    for handover in &plan.handovers {
        let path = round_path(ctx, &handover.round);
        let text = edits.read_text(&path)?.ok_or_else(|| stop(format!("라운드 파일 {} 이 없다", round_shown(ctx, &handover.round))))?;
        let (from, to) = if forward { (&handover.from.name, &plan.name.full) } else { (&plan.name.full, &handover.from.name) };
        edits.write_text(&path, &with_handover_line(&text, at, from, to))?;
    }
    Ok(())
}

/// 넘긴 줄은 이미 원격에 있으므로, 그 뒤 등록 기록을 쓰지 못하거나 새 세션을 띄우지 못하면 거꾸로 넘긴 줄을 더 올린다. 명령은 이미
/// 실패했으므로 이것의 실패는 줄로 알린다.
fn unmark_handover(ctx: &Ctx, plan: &Plan) {
    if plan.handovers.is_empty() {
        return;
    }
    let undone = now_local(ctx.clock).map_err(PmError::from).and_then(|at| {
        push_record(ctx, Place::Board, &mut |edits| {
            add_handover_lines(ctx, plan, edits, &at, false)?;
            Ok(Planned::Go { message: format!("session assign {} {} (되돌림)", plan.name.full, plan.target), done: () })
        })
    });
    if let Err(error) = undone {
        ctx.out.err_line(&format!("라운드에 넘긴 줄이 남았다. 일은 앞 세션에 있다. {}", problem_text(&error)));
    }
}

// ── 단계 4 ───────────────────────────────────────────────────────────────

/// 적은 일. 띄우지 못하면 이 값으로 되돌린다.
struct Recorded {
    /// 적은 뒤의 행.
    row: SessionRow,
    message: u64,
    created: bool,
    launch: Option<Launch>,
    /// 바꾼 앞 대화가 찬 정도.
    replaced: Option<Option<i64>>,
    /// 다른 세션에서 옮긴 일.
    moved: Vec<Moved>,
}

/// 행, 맡은 일, 편지를 한 번에 적는다. 새 대화로 바꿀 때는 앞 대화를 먼저 끈다.
fn record_work(ctx: &Ctx, plan: &Plan, chosen: &Chosen, rounds: &[String], waited: Option<&Waiting>) -> Result<Recorded, PmError> {
    let task = &plan.pm.task;
    let mut replaced = None;
    if let Chosen::Start(Some(row)) = chosen {
        if !row.session.is_empty() {
            harness_for(ctx, &row.harness)
                .and_then(|harness| harness.stop(row))
                .map_err(|error| stop(format!("새 대화로 바꾸려고 {} 의 앞 대화를 끄려 했으나 되지 않았다. {error}", row.name)))?;
            replaced = Some(read_seen(&ctx.home, &row.session)?.and_then(|seen| seen.pct));
        }
    }
    let permission = match chosen {
        Chosen::Continue(_) => None,
        Chosen::Start(_) => inherited_permission(ctx, plan)?,
        Chosen::Fork(row) => launch_permission(ctx, plan, row.permission.as_deref())?,
    };
    let since = now_local(ctx.clock)?;
    let commits: Vec<(String, String)> = plan.unsubmitted.iter().map(|commit| (commit.sha.clone(), commit.patch.clone())).collect();
    let unsubmitted: Vec<(String, JValue)> = if commits.is_empty() { Vec::new() } else { vec![(UNSUBMITTED_KEY.to_string(), commit_pairs_value(&commits))] };
    edit_records(&ctx.home, |records| {
        still_leased(records, plan)?;
        // 이름의 번호는 이 안에서 정해 함께 나눈 둘이 겹치지 않는다.
        let name = &match chosen {
            Chosen::Fork(row) => fork_name(records, task, &row.name),
            _ => plan.name.full.clone(),
        };
        if let Some(waited) = waited {
            let lease = records.leases.iter_mut().find(|lease| lease.waiting.contains(waited));
            lease.ok_or_else(|| stop(format!("그 사이에 {} 의 리뷰를 거두었다", plan.cluster)))?.waiting.retain(|other| other != waited);
        }
        // `end` 는 맡기기의 잠금을 잡지 않는다. 이어 쓰려던 등록이 없으면 띄우지 않은 행을 만들지 않고 멈춘다.
        if matches!(chosen, Chosen::Continue(row) if records.by_id(row.id).is_none()) {
            return Err(stop(format!("그 사이에 {name} 를 끝냈다. 같은 명령을 다시 부르면 새로 띄운다")));
        }
        let known = records.named(task, name).map(|row| row.id);
        let created = known.is_none();
        let id = known.unwrap_or_else(|| records.add_session(SessionRow::new(task, name, &plan.values.harness, OpenedBy::Pm, since.clone())));
        let launch = (!matches!(chosen, Chosen::Continue(_))).then(|| Launch {
            title: session_title(task, name),
            model: plan.values.model.clone(),
            reasoning: plan.values.reasoning.clone(),
            permission: permission.clone(),
        });
        if let Some(launch) = &launch {
            let row = records.by_id_mut(id).expect("방금 찾거나 만든 행");
            row.session.clear();
            row.harness = plan.values.harness.clone();
            row.forked_from = plan.fork.as_ref().map(|from| from.id);
            (row.model, row.reasoning, row.permission) = (launch.model.clone(), launch.reasoning.clone(), launch.permission.clone());
            row.joined = since.clone();
            row.set_title(&launch.title);
        }
        let moving = plan.handovers.iter().map(|handover| move_work(records, handover.from.id, id, &handover.ticket));
        let moved = moving.collect::<Result<Vec<Moved>, String>>().map_err(|reason| stop(format!("그 사이에 바뀌어 넘기지 않았다. {reason}. 같은 명령을 다시 부른다")))?;
        let mail = post(&ctx.home, ctx.clock, records, NewMail {
            kind: MailKind::Assign,
            from: Some(&plan.pm),
            to: id,
            tickets: plan.tickets.iter().map(|ticket| ticket.id.clone()).chain(plan.doc_tickets.iter().cloned()).collect(),
            rounds: rounds.to_vec(),
            text: plan.text.clone(),
        })?;
        let row = records.by_id_mut(id).expect("방금 찾거나 만든 행");
        // 세션 하나의 멈춤은 맡은 일 모두의 것이다. 뒤에 맡긴 일에 표시가 없으면 앞의 일을 끝낸 뒤 같은 멈춤을 다르게 본다.
        let notice = row.work.first().filter(|_| row.project_wide()).and_then(|work| work.notice.clone());
        for (ticket, round) in plan.tickets.iter().zip(rounds) {
            if let Some(work) = row.work.iter_mut().find(|work| moved.iter().any(|moved| moved.work.ticket.as_ref() == Some(&ticket.id)) && work.ticket.as_ref() == Some(&ticket.id)) {
                (work.message, work.since, work.notice) = (mail.n, since.clone(), None);
                (work.module, work.covers) = (plan.module.clone(), plan.covers.clone());
                continue;
            }
            row.work.push(Work {
                ticket: Some(ticket.id.clone()),
                cluster: plan.clustered.then(|| plan.cluster.clone()),
                slot: plan.slot.clone(),
                round: Some(round.clone()),
                extra: unsubmitted.clone(),
                notice: notice.clone(),
                ..new_work(plan, mail.n, &since)
            });
        }
        for doc in &plan.docs {
            row.work.push(Work { doc: Some(doc.clone()), ..new_work(plan, mail.n, &since) });
        }
        Ok(Recorded { row: records.by_id(id).cloned().expect("방금 찾거나 만든 행"), message: mail.n, created, launch, replaced, moved })
    })
}

/// 대상을 채우지 않은 새 일.
fn new_work(plan: &Plan, message: u64, since: &str) -> Work {
    Work {
        message,
        ticket: None,
        cluster: None,
        doc: None,
        role: plan.role.as_str().to_string(),
        module: plan.module.clone(),
        covers: plan.covers.clone(),
        slot: None,
        round: None,
        approved: plan.approved.then(|| since.to_string()),
        commits: Vec::new(),
        since: since.to_string(),
        notice: None,
        extra: Vec::new(),
    }
}

/// 새 세션의 권한 방식. PM 이 같은 하네스에 있으면 그 지금 방식을 하네스에 물려준다.
fn inherited_permission(ctx: &Ctx, plan: &Plan) -> Result<Option<String>, PmError> {
    let of_pm = if plan.pm.harness == plan.values.harness {
        read_seen(&ctx.home, &plan.pm.session)?.and_then(|seen| seen.permission).or_else(|| plan.pm.permission.clone())
    } else {
        None
    };
    launch_permission(ctx, plan, of_pm.as_deref())
}

fn launch_permission(ctx: &Ctx, plan: &Plan, given: Option<&str>) -> Result<Option<String>, PmError> {
    let harness = harness_for(ctx, &plan.values.harness).map_err(|error| EngineError::new("실행 오류", error.to_string()))?;
    Ok(harness.permission(given))
}

// ── 단계 5 ───────────────────────────────────────────────────────────────

/// 새 세션은 띄우고 있는 세션은 깨운다. 띄우지 못하면 맡은 일을 지운다. 깨우지 못하면 일과 편지는 남는다.
fn reach_session(ctx: &Ctx, plan: &Plan, chosen: &Chosen, recorded: &Recorded) -> Result<Result<(), Unreached>, PmError> {
    let watching = watch_over(ctx, &plan.pm.task);
    let Some(launch) = &recorded.launch else {
        watching?;
        tell_former(ctx, plan, recorded)?;
        return Ok(match wake_or_reason(ctx, recorded.row.id)? {
            Ok(reached) => {
                if !reach_note(reached).is_empty() {
                    ctx.out.err_line(&format!("{}{}", recorded.row.name, reach_note(reached)));
                }
                Ok(())
            }
            Err(Unreached::Interrupted) => Err(Unreached::Interrupted),
            Err(Unreached::Reason(reason)) => Err(Unreached::Reason(format!("일은 맡겼으나 깨우지 못했다. {reason}"))),
        });
    };
    let started = match watching {
        Ok(()) => launch_session(ctx, chosen, recorded, launch)?,
        Err(PmError::Engine(error)) => Err(SessionError::Engine(error)),
        Err(PmError::Reject(text)) => Err(SessionError::Launch(text)),
    };
    let error = match started {
        Ok(()) => {
            // 앞 대화가 등록하지 못한 채 남긴 일이 있으면 그 표시는 새 대화의 것이 아니다.
            forget_ended_turn(&ctx.home, recorded.row.id)?;
            tell_former(ctx, plan, recorded)?;
            return Ok(Ok(()));
        }
        Err(error) => error,
    };
    drop_work(ctx, plan, recorded, &error)?;
    unmark_handover(ctx, plan);
    let kept = matches!(chosen, Chosen::Start(Some(_)));
    let work = if recorded.moved.is_empty() { "맡은 일은 지웠다" } else { "넘기려던 일은 앞 세션에 되돌렸다" };
    Ok(Err(match error {
        SessionError::Engine(error) => return Err(error.into()),
        SessionError::Interrupted => {
            ctx.out.err_line(&format!("Ctrl+C 로 멈췄다. {} 를 띄우지 않았다. {work}", recorded.row.name));
            Unreached::Interrupted
        }
        error if matches!(chosen, Chosen::Fork(_)) => {
            Unreached::Reason(format!("{} 를 띄우지 못했다. {error}\n맡은 일은 지웠다. 원래 세션은 그대로다. `--fork` 없이 맡기면 그 세션이나 새 세션이 맡는다", recorded.row.name))
        }
        error => Unreached::Reason(format!(
            "{} 를 띄우지 못했다. {error}\n{work}{}. 하네스와 모델의 설정은 delegate.{}{}.harness, .model 이다. 고친 뒤 같은 명령을 다시 부른다",
            plan.name.full,
            if kept { "(등록은 남음)" } else { "" },
            launch_unit(&local_config(&ctx.home).map_err(EngineError::from)?, &plan.name),
            if plan.name.hard { ".hard" } else { "" },
        )),
    }))
}

/// 첫 턴을 시작한다. 턴을 지켜보는 프로세스가 돌리는 하네스면 그 프로세스가 떠 있는지만 본다.
fn launch_session(ctx: &Ctx, chosen: &Chosen, recorded: &Recorded, launch: &Launch) -> Result<Result<(), SessionError>, PmError> {
    let row = &recorded.row;
    let harness = match harness_for(ctx, &row.harness) {
        Ok(harness) => harness,
        Err(error) => return Ok(Err(error)),
    };
    let from = if let Chosen::Fork(from) = chosen { Some(from) } else { None };
    if harness.can(row).delivery != Delivery::ByWatcher {
        return Ok(harness.start(launch, from, &first_line(&row.name, &row.task)).map(drop));
    }
    Ok(match wake_or_reason(ctx, row.id)? {
        Ok(_) => Ok(()),
        Err(Unreached::Interrupted) => Err(SessionError::Interrupted),
        Err(Unreached::Reason(reason)) => Err(SessionError::Launch(reason)),
    })
}

/// 앞 세션의 편지함에 넘겼다고 남긴다. 이 편지로는 깨우지 않는다.
fn tell_former(ctx: &Ctx, plan: &Plan, recorded: &Recorded) -> Result<(), PmError> {
    if recorded.moved.is_empty() {
        return Ok(());
    }
    edit_records(&ctx.home, |records| {
        for handover in &plan.handovers {
            // 그 사이 끝낸 세션에는 남길 곳이 없다.
            if records.by_id(handover.from.id).is_none() {
                continue;
            }
            post_known(ctx, records, handover.from.id, NewMail {
                kind: MailKind::Drop,
                from: Some(&plan.pm),
                to: handover.from.id,
                tickets: vec![handover.ticket.clone()],
                rounds: Vec::new(),
                text: format!("{} 의 일을 {} 에게 넘겼다. 이 티켓에 더 할 일은 없다", handover.ticket, recorded.row.name),
            })?;
        }
        Ok(())
    })
}

/// 띄우지 못한 일을 지우고 PM 의 편지함에 남긴다. PM 은 이 명령의 출력으로 이미 알므로 읽은 것으로 적는다.
fn drop_work(ctx: &Ctx, plan: &Plan, recorded: &Recorded, error: &SessionError) -> Result<(), PmError> {
    edit_records(&ctx.home, |records| {
        for moved in &recorded.moved {
            give_back(records, recorded.row.id, moved.clone());
        }
        if recorded.created {
            records.sessions.retain(|row| row.id != recorded.row.id);
        } else if let Some(row) = records.by_id_mut(recorded.row.id) {
            row.work.retain(|work| work.message != recorded.message);
            // 지운 일의 편지로 나중에 턴을 띄우지 않는다.
            row.woke_to = row.woke_to.max(recorded.message);
        }
        post_known(ctx, records, plan.pm.id, NewMail {
            kind: MailKind::Drop,
            from: None,
            to: plan.pm.id,
            tickets: plan.tickets.iter().map(|ticket| ticket.id.clone()).collect(),
            rounds: Vec::new(),
            text: format!("{} 를 띄우지 못해 맡은 일을 지웠다. {error}", recorded.row.name),
        })
    })
}

/// 받는 쪽(`reader`)이 따로 읽거나 깨어날 까닭이 없는 편지. 앞의 것을 다 읽었으면 이것도 읽은 것으로, 깨울 편지가 남아 있지 않았으면
/// 깨운 것으로 적는다.
pub(crate) fn post_known(ctx: &Ctx, records: &mut Records, reader: u64, mail: NewMail) -> Result<(), PmError> {
    let to = mail.to;
    let (had_read, had_woken) = records.by_id(to).map_or((false, false), |row| (row.read_to >= row.mail_to, row.read_to.max(row.woke_to) >= row.mail_to));
    let sent = post(&ctx.home, ctx.clock, records, mail)?;
    if let Some(row) = records.by_id_mut(to).filter(|row| row.id == reader) {
        if had_read {
            row.read_to = sent.n;
        }
        if had_woken {
            row.woke_to = sent.n;
        }
    }
    Ok(())
}

// ── 단계 6 ───────────────────────────────────────────────────────────────

pub(crate) fn values_text(harness: &str, model: Option<&str>, reasoning: Option<&str>) -> String {
    [Some(harness), model, reasoning].into_iter().flatten().collect::<Vec<_>>().join(" ")
}

/// 도는 세션의 하네스와 모델. 사용자가 띄운 세션은 하네스가 알려 준 모델이다.
pub(crate) fn running_text(ctx: &Ctx, row: &SessionRow) -> Result<String, PmError> {
    Ok(values_text(&row.harness, running_model(ctx, row)?.as_deref(), row.reasoning.as_deref()))
}

pub(crate) fn running_model(ctx: &Ctx, row: &SessionRow) -> Result<Option<String>, PmError> {
    Ok(match &row.model {
        Some(model) => Some(model.clone()),
        None => read_seen(&ctx.home, &row.session)?.and_then(|seen| seen.model),
    })
}

fn pct_text(pct: Option<i64>) -> String {
    pct.map_or("모름".to_string(), |pct| format!("{pct}%"))
}

fn assign_lines(ctx: &Ctx, plan: &Plan, chosen: &Chosen, rounds: &[String], recorded: &Recorded, reached: bool) -> Result<(), PmError> {
    let configured = values_text(&plan.values.harness, plan.values.model.as_deref(), plan.values.reasoning.as_deref());
    for ticket in &plan.tickets {
        let folder = ticket_tmp_dir(&ctx.home, &ticket.id);
        std::fs::create_dir_all(&folder).map_err(|error| EngineError::from(FsError::io(error, &folder)))?;
    }
    if !reached && recorded.launch.is_some() {
        return Ok(());
    }
    ctx.out.line(&format!("맡김: {} ← {} ({}, 메시지 {})", recorded.row.name, plan.target, plan.scale, recorded.message));
    for (handover, moved) in plan.handovers.iter().zip(&recorded.moved) {
        ctx.out.line(&format!("넘김: {} {} → {} (이어받은 파일 {}개)", handover.ticket, handover.from.name, recorded.row.name, moved.files.len()));
    }
    for ticket in plan.tickets.iter().filter(|ticket| plan.claim.is_some() && ticket.facts.status != CLAIMED) {
        ctx.out.line(&format!("  티켓 {} {}", ticket.id, if ticket.facts.status == DRAFT { "올리고 잡음" } else { "잡음" }));
    }
    for round in rounds {
        ctx.out.line(&format!("  라운드 {}", round_shown(ctx, round)));
    }
    if let Some(slot) = &plan.slot {
        let switched = plan.switch.as_ref().map(|branch| format!(", 브랜치를 {branch} 로 바꿈")).unwrap_or_default();
        ctx.out.line(&format!("  슬롯 {slot} (묶음 {}{switched})", plan.cluster));
    }
    if let Some(line) = tmp_folder_line(ctx, plan.tickets.iter().map(|ticket| ticket.id.as_str())) {
        ctx.out.line(&line);
    }
    unsubmitted_lines(ctx, plan);
    match chosen {
        Chosen::Start(_) => match recorded.replaced {
            Some(pct) => ctx.out.line(&format!("  세션 새 대화로 바꿈 ({configured}, 앞 대화 {})", pct_text(pct))),
            None => ctx.out.line(&format!("  세션 새로 띄움 ({configured})")),
        },
        Chosen::Fork(from) => ctx.out.line(&format!("  세션 {} 의 대화를 나눠 띄움 ({configured})", from.name)),
        Chosen::Continue(row) => {
            let running = running_text(ctx, row)?;
            let pct = read_seen(&ctx.home, &row.session)?.and_then(|seen| seen.pct);
            ctx.out.line(&format!("  세션 이어 씀 ({running}, 대화 {})", pct_text(pct)));
            if row.opened_by == OpenedBy::Pm && running != configured {
                ctx.out.line(&format!("  설정은 {configured}. 새로 띄울 때부터 쓴다"));
            }
        }
    }
    if let Some(line) = queue_line(ctx, &recorded.row, recorded.message)? {
        ctx.out.line(&line);
    }
    for notice in &plan.notices {
        ctx.out.line(notice);
    }
    if reached {
        ctx.out.line("결과나 문제는 메시지로 온다.");
    }
    Ok(())
}

/// 방금 맡긴 리뷰(`message`)가 차례를 기다리면 앞의 리뷰들과, 이미 알린 멈춤. 멈춤은 다시 알리지 않으므로 여기서 말한다.
fn queue_line(ctx: &Ctx, row: &SessionRow, message: u64) -> Result<Option<String>, PmError> {
    if row.now_and_waiting().1.iter().all(|work| work.message != message) {
        return Ok(None);
    }
    let earlier: Vec<Work> = row.work.iter().take_while(|work| work.message != message).cloned().collect();
    let stalled = row.work[0].notice.as_deref().and_then(NoticeReason::from_notice).filter(|reason| *reason == NoticeReason::Stalled);
    let stalled = stalled.map(|reason| format!(". {}", reason.describe())).unwrap_or_default();
    Ok(Some(format!("  차례를 기다린다. 앞에 맡은 리뷰: {}{stalled}", review_names(&records_of(ctx)?, row, &earlier))))
}

// ── 배운 점 맡기기 (5.7절) ────────────────────────────────────────────────

/// 라운드 하나에 적힌 배운 점 가운데 문서에 반영할 것.
struct Learned {
    ticket: String,
    file: String,
    /// (라운드 안의 번호, 글).
    lessons: Vec<(usize, String)>,
    /// 그 라운드에서 커밋한 파일들.
    files: Vec<String>,
}

impl Learned {
    fn round(&self) -> String {
        format!("{}/{}", self.ticket, self.file)
    }
}

/// 한 세션에 맡길 문서와 그 배운 점들.
struct DocLessons {
    doc: String,
    /// (어느 라운드의 몇째인가, 글).
    lessons: Vec<(String, String)>,
    tickets: Vec<String>,
}

const LESSONS_HEAD: &str = "배운 점을 맡은 문서에 반영한다. 지금의 사실로 고쳐 쓰고, 이미 있거나 틀린 것은 뺀다.";

/// 닫은 묶음의 티켓 `live` 에 적힌 배운 점을, 커밋한 파일을 담은 문서를 고칠 세션에 맡긴다. 앞서 맡긴 것은 편지로 알아보고 다시 맡기지 않는다. 돌려주는 것은 낼 줄이다. 맡기지 못한 것은 라운드에 남아 있고
/// 그 자리를 줄로 알린다.
pub(crate) fn assign_lessons(ctx: &Ctx, task: &str, live: &[String], repo: &str, tree: &Path, interrupted: &dyn Fn() -> bool) -> Result<Vec<String>, PmError> {
    let handed = lessons_handed(&ctx.home, live)?;
    let first_time = |ticket: &str| !handed.iter().any(|(of, _)| of == ticket);
    let (learned, mut wrong) = learned_in(ctx, live, tree)?;
    wrong.retain(|(review, _)| first_time(review.split('/').next().unwrap_or(review)));
    let (mut lines, mut receivers) = (Vec::new(), Vec::<(String, Vec<DocLessons>)>::new());
    if !wrong.is_empty() {
        let count: usize = wrong.iter().map(|(_, count)| count).sum();
        let reviews: Vec<&str> = wrong.iter().map(|(review, _)| review.as_str()).collect();
        lines.push(format!("리뷰가 틀렸다고 적어 맡기지 않은 배운 점 {count}건: {}", reviews.join(", ")));
    }
    let pages = load_pages(&domain_dir(&ctx.home), ctx.out)?;
    let modules = module_docs(&ctx.home)?;
    let records = read_records(&ctx.home).map_err(EngineError::from)?;
    let docs = DocCtx::new(&ctx.home, ctx.env, ctx.out, ctx.git);
    for round in &learned {
        let files: Vec<RepoPath> = round.files.iter().cloned().map(RepoPath::Plain).collect();
        let found = pages_for_work(&docs, &files, repo, tree, &pages)?;
        let (count, at) = (round.lessons.len(), round.round());
        let first = first_time(&round.ticket);
        if first && round.files.is_empty() {
            lines.push(format!("배운 점 {count}건은 커밋한 파일이 없어 맡길 문서를 정하지 못했다. {at} 에 남아 있다"));
        } else if first && found.is_empty() {
            lines.push(format!("담은 문서가 없는 파일: {} (배운 점 {count}건은 {at} 에 남아 있다)", round.files.join(", ")));
        }
        for page in found {
            let doc = page_shown(&ctx.home, page);
            let developer = |module: &str| format!("{}-{module}", SessionRole::Developer.as_str());
            // 지금 이름과, 이름을 바꾸기 전에 맡긴 편지에 적힌 지난 이름.
            let mut names = match modules.docs.iter().find(|module| module.path == doc) {
                Some(module) if module.qa => vec![SessionRole::Qa.as_str().to_string()],
                Some(module) => std::iter::once(&module.name).chain(&module.formerly).map(|name| developer(name)).collect(),
                None => vec![SessionRole::Developer.as_str().to_string()],
            };
            // 그 이름이던 세션의 `#` 뒤가 바뀌었으면 그 세션이 맡는다.
            if records.named(task, &names[0]).is_none() {
                if let Some(row) = records.sessions.iter().find(|row| row.task == task && row.formerly.contains(&names[0])) {
                    names.insert(0, row.name.clone());
                    names.extend(row.formerly.iter().cloned());
                }
            }
            let name = names[0].clone();
            if handed.iter().any(|(ticket, to)| *ticket == round.ticket && names.contains(to)) {
                continue;
            }
            if !receivers.iter().any(|(known, _)| *known == name) {
                receivers.push((name.clone(), Vec::new()));
            }
            let (_, items) = receivers.iter_mut().find(|(known, _)| *known == name).expect("방금 넣은 것");
            if !items.iter().any(|item| item.doc == doc) {
                items.push(DocLessons { doc: doc.clone(), lessons: Vec::new(), tickets: Vec::new() });
            }
            let item = items.iter_mut().find(|item| item.doc == doc).expect("방금 넣은 것");
            item.lessons.extend(round.lessons.iter().map(|(n, text)| (format!("{at} {n}"), text.clone())));
            if !item.tickets.contains(&round.ticket) {
                item.tickets.push(round.ticket.clone());
            }
        }
    }
    for (name, items) in receivers {
        let result = exclusive_file_lock_interruptible(&assign_lock_file(&ctx.home), DEFAULT_LOCK_MODE, ASSIGN_LOCK_POLL, interrupted, || assign_docs(ctx, task, &name, &items));
        let reason = match result {
            Ok(Some(Ok(message))) => {
                lines.extend(items.iter().map(|item| format!("배운 점 반영을 맡김: {name} ← {} ({}건, 메시지 {message})", item.doc, item.lessons.len())));
                continue;
            }
            Ok(Some(Err(reason))) => reason,
            Ok(None) => "Ctrl+C 로 멈췄다".to_string(),
            Err(error) => problem_text(&error).to_string(),
        };
        lines.extend(items.iter().map(|item| {
            let mut rounds: Vec<&str> = item.lessons.iter().map(|(at, _)| at.split(' ').next().unwrap_or(at)).collect();
            rounds.dedup();
            format!("배운 점을 맡기지 못함: {name} ← {} ({reason}). {} 에 남아 있다", item.doc, rounds.join(", "))
        }));
    }
    Ok(lines)
}

/// 제출한 구현 라운드의 배운 점에서 리뷰가 `틀림` 이라고 적은 것을 뺀다. 둘째 값은 틀림이 있는 리뷰 라운드마다의 건수다.
fn learned_in(ctx: &Ctx, live: &[String], tree: &Path) -> Result<(Vec<Learned>, Vec<(String, usize)>), PmError> {
    let (mut found, mut refused) = (Vec::new(), Vec::new());
    for id in live {
        let ticket = TicketFacts::load(ctx, id)?.map_err(stop)?;
        let mut wrong: Vec<(String, usize)> = Vec::new();
        for review in ticket.rounds.iter().filter(|round| round.role == SessionRole::CodeReviewer.as_str()) {
            let by = submit_records(&review.text).pop().map(|record| record.by).unwrap_or_default();
            // 한 번으로 끝난 리뷰에는 대조가 없다.
            let checks = read_lesson_checks(&review.text, &lesson_counts(&ticket, &review.file_name, &by)).unwrap_or_default();
            let before = wrong.len();
            wrong.extend(checks.into_iter().filter(|check| !check.right).map(|check| (check.round, check.n)));
            if wrong.len() > before {
                refused.push((format!("{id}/{}", review.file_name), wrong.len() - before));
            }
        }
        for round in ticket.rounds.iter().filter(|round| round.role == SessionRole::Developer.as_str()) {
            let records = submit_records(&round.text);
            let kept: Vec<(usize, String)> =
                (1..).zip(lessons(&round.text).unwrap_or_default()).filter(|(n, _)| !wrong.contains(&(round.file_name.clone(), *n))).collect();
            if records.is_empty() || kept.is_empty() {
                continue;
            }
            let mut files = Vec::new();
            for (sha, _) in records.iter().flat_map(|record| &record.commits) {
                let args = ["show", "--format=", "--name-only", "--no-renames", "-z", sha];
                let output = ctx.git.run(tree, &args, &[], Some(BOARD_GIT_TIMEOUT)).map_err(EngineError::from)?;
                if output.code != 0 {
                    return Err(called_process_error(tree, &args, &output).into());
                }
                for file in output.stdout.split('\0').map(str::trim).filter(|file| !file.is_empty()) {
                    if !files.iter().any(|known| known == file) {
                        files.push(file.to_string());
                    }
                }
            }
            found.push(Learned { ticket: id.clone(), file: round.file_name.clone(), lessons: kept, files });
        }
    }
    Ok((found, refused))
}

/// 문서들을 한 세션에 맡긴다. 편지 번호나 맡기지 못한 까닭이다. 일을 적은 뒤 깨우지 못한 것은 맡긴 것이고, 까닭은 줄로 알린다.
fn assign_docs(ctx: &Ctx, task: &str, name: &str, items: &[DocLessons]) -> Result<Result<u64, String>, PmError> {
    let records = records_of(ctx)?;
    let Some(pm) = records.named(task, PM_NAME).cloned() else { return Ok(Err(format!("task {task} 에 PM 세션이 없다"))) };
    let name = parse_session_name(name).map_err(stop)?;
    let request = Request { name: name.full.clone(), targets: Vec::new(), text: lessons_text(items), design: false, harness: None, model: None, new: false, fork: false, user_ack: None };
    let mut problems = Vec::new();
    let values = plan_launch(ctx, None, None, &name, &mut problems)?;
    let Some(values) = values.filter(|_| problems.is_empty()) else { return Ok(Err(problems.join(". "))) };
    let mut doc_tickets: Vec<String> = Vec::new();
    for ticket in items.iter().flat_map(|item| &item.tickets) {
        if !doc_tickets.contains(ticket) {
            doc_tickets.push(ticket.clone());
        }
    }
    let covers = module_docs(&ctx.home)?.docs.into_iter().find(|doc| items.iter().any(|item| item.doc == doc.path)).map(|doc| doc.covers).unwrap_or_default();
    let plan = Plan {
        pm,
        module: name.module.clone(),
        role: name.role,
        name,
        slot: None,
        switch: None,
        cluster: String::new(),
        clustered: false,
        cluster_record: None,
        target: items.iter().map(|item| item.doc.as_str()).collect::<Vec<_>>().join(" "),
        scale: String::new(),
        tickets: Vec::new(),
        claim: None,
        handovers: Vec::new(),
        fork: None,
        values,
        covers,
        full_tests: None,
        unsubmitted: Vec::new(),
        approved: false,
        notices: Vec::new(),
        docs: items.iter().map(|item| item.doc.clone()).collect(),
        doc_tickets,
        text: request.text.clone(),
    };
    let chosen = choose_session(ctx, &request, &plan)?;
    let recorded = record_work(ctx, &plan, &chosen, &[], None)?;
    Ok(match reach_session(ctx, &plan, &chosen, &recorded)? {
        Ok(()) => Ok(recorded.message),
        Err(Unreached::Interrupted) => Err("Ctrl+C 로 멈췄다".into()),
        // 있는 세션이면 일과 편지가 남아 있어 다음에 이어진다.
        Err(Unreached::Reason(reason)) if recorded.launch.is_none() => {
            ctx.out.err_line(&reason);
            Ok(recorded.message)
        }
        Err(Unreached::Reason(reason)) => Err(reason),
    })
}

/// 편지의 글. 배운 점의 글을 모두 담으면 받을 수 없는 편지가 될 때는 어느 라운드의 몇째인지만 적는다.
fn lessons_text(items: &[DocLessons]) -> String {
    let with = |line: &dyn Fn(&(String, String)) -> String| {
        let parts: Vec<String> = items.iter().map(|item| format!("{}\n{}", item.doc, item.lessons.iter().map(line).collect::<Vec<_>>().join("\n"))).collect();
        format!("{LESSONS_HEAD}\n{}", parts.join("\n"))
    };
    let full = with(&|(at, text)| format!("- {at}: {text}"));
    if message_text_problem(&full).is_none() { full } else { with(&|(at, _)| format!("- {at}")) }
}
