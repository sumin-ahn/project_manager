//! `pm session assign` — 확인, 세션 고르기, 라운드 열기, 기록, 띄우기나 깨우기의 차례 (ADR-0116).
//!
//! 확인(단계 1)에서 걸린 것은 모두 모아 한 번에 내고 아무것도 쓰지 않는다.

use crate::session_cmd::{interrupt_guard, is_submitted, is_target, not_shared, reach_note, registered, stop, stop_if_any, wake_or_reason, watch_over, Unreached};
use crate::text_arg::read_text_arg;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::harness_ctx_rules::ctx_value;
use pm_core::review_state::PM_DIRECT_TIER;
use pm_core::round_form::{render_round_form, RoundFormError};
use pm_core::round_rules::previous_round_of_role;
use pm_core::session_rules::{first_line, message_text_problem, name_for_tickets, parse_session_name, submit_records, MailKind, SessionName, SessionRole};
use pm_core::verify_rules::set_commands;
use pm_core::worktree_records::{OpenedBy, SessionRow, Work};
use pm_infra::clock::{now_local, today_local};
use pm_infra::cluster_store::{cluster_live_members, find_code_tree};
use pm_infra::ctx::Ctx;
use pm_infra::delegate_config::{resolve_delegate, Resolved};
use pm_infra::fs::{exclusive_file_lock_interruptible, DEFAULT_LOCK_MODE};
use pm_infra::paths::{assign_lock_file, resolve_lenient, slot_path, tickets_dir};
use pm_infra::pool_store::{edit_records, Records};
use pm_infra::record_push::{push_record, Place, Planned};
use pm_infra::round_store::next_round_path;
use pm_infra::session_board::{open_work, records_of, round_path, round_shown, TicketFacts};
use pm_infra::session_commit::slot_changes;
use pm_infra::session_harness::{harness_for, session_title, Launch, SessionError, SessionState};
use pm_infra::session_store::{post, read_seen, NewMail};
use pm_infra::stores::local_config;
use pm_infra::ticket_store::load_cluster;
use pm_infra::verification::resolve;
use pm_pycompat::pyyaml::Value;
use std::path::Path;
use std::time::Duration;

pub struct AssignArgs {
    pub name: String,
    /// 티켓이나 묶음들과 끝의 글.
    pub rest: Vec<String>,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub new: bool,
}

/// PM 의 권한 방식을 모르거나 물려줄 수 없을 때 역할 세션의 방식.
const DEFAULT_PERMISSION: &str = "acceptEdits";
/// 계획만 세우는 방식. 물려주면 일을 할 수 없다.
const PLAN_PERMISSION: &str = "plan";
/// 앞의 맡기기가 끝났는지 다시 보는 간격.
const ASSIGN_LOCK_POLL: Duration = Duration::from_millis(100);
const CHECKPOINT_KEY: &str = "ctx.checkpoint_at_pct";

/// 맡길 티켓 하나와 쓸 라운드.
struct PlannedTicket {
    id: String,
    /// 단계 1 이 본 것.
    facts: TicketFacts,
    /// 이 티켓에 라운드를 낸 세션들의 이름.
    submitted_by: Vec<String>,
    round: PlannedRound,
}

enum PlannedRound {
    /// 제출하지 않은 라운드를 이어 쓴다.
    Continue(String),
    /// 단계 1 에서 만든 빈 양식으로 새 라운드를 연다.
    Open { round: String, form: String },
}

/// 단계 1 의 결과.
struct Plan {
    pm: SessionRow,
    name: SessionName,
    slot: String,
    cluster: String,
    /// 단계 1 이 본 묶음 기록.
    cluster_record: Option<Value>,
    /// 출력 첫 줄의 대상과 난이도.
    target: String,
    scale: String,
    tickets: Vec<PlannedTicket>,
    configured: Resolved,
    text: String,
}

/// 맡을 세션.
enum Chosen {
    Continue(SessionRow),
    /// 새 대화를 시작한다. 행이 있으면 그 행의 대화를 바꾼다.
    Start(Option<SessionRow>),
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
    // 고른 세션이 띄우기까지 그대로이게 맡기기를 하나씩 돌린다. 다른 명령과 훅은 이 잠금을 잡지 않는다.
    let done = exclusive_file_lock_interruptible(&assign_lock_file(&ctx.home), DEFAULT_LOCK_MODE, ASSIGN_LOCK_POLL, &|| guard.interrupted(), || {
        let plan = plan_assign(ctx, args, targets, text)?;
        let chosen = choose_session(ctx, args, &plan)?;
        if guard.interrupted() {
            return Ok(None);
        }
        let rounds = match open_rounds(ctx, &plan) {
            Ok(rounds) => rounds,
            Err(PmError::Reject(_)) if guard.interrupted() => return Ok(None),
            Err(error) => return Err(not_shared(error, "맡기지 않았다")),
        };
        if guard.interrupted() {
            return Ok(None);
        }
        let recorded = record_work(ctx, &plan, &chosen, &rounds)?;
        let reached = reach_session(ctx, &plan, &chosen, &recorded)?;
        assign_lines(ctx, &plan, &chosen, &rounds, &recorded, reached.is_ok())?;
        Ok(Some((plan.pm.task, reached)))
    })?;
    let Some((task, reached)) = done.flatten() else { return Ok(Exit::Interrupted) };
    watch_over(ctx, &task)?;
    match reached {
        Ok(()) => Ok(Exit::Success),
        Err(Unreached::Interrupted) => Ok(Exit::Interrupted),
        Err(Unreached::Reason(reason)) => Err(stop(reason)),
    }
}

// ── 단계 1 ───────────────────────────────────────────────────────────────

fn plan_assign(ctx: &Ctx, args: &AssignArgs, targets: &[String], text: String) -> Result<Plan, PmError> {
    let pm = registered(ctx)?;
    if !pm.is_pm() {
        return Err(stop(format!("일을 맡기는 것은 PM 의 일이다. `pm session send pm '<부탁>'` 로 부탁한다 (이 세션은 {})", pm.name)));
    }
    let mut problems: Vec<String> = message_text_problem(&text).into_iter().collect();
    let name = match parse_session_name(&args.name) {
        Ok(name) => name,
        Err(problem) => {
            problems.push(problem);
            return Err(stop_all(&problems));
        }
    };
    match name.role {
        SessionRole::Developer | SessionRole::CodeReviewer => {}
        SessionRole::Pm => problems.push("PM 에게는 맡기지 않는다. 맡을 이름은 developer 나 code-reviewer 다".into()),
        other => problems.push(format!("{} 에게 맡기는 일은 이 판에서 아직 되지 않는다. 지금 맡길 수 있는 것은 developer 와 code-reviewer 다", other.as_str())),
    }
    if !problems.is_empty() {
        return Err(stop_all(&problems));
    }
    let records = records_of(ctx)?;
    let (tickets, cluster) = target_tickets(ctx, &pm.task, &name, targets, &mut problems)?;
    for ticket in &tickets {
        problems.extend(ticket.claim_problem(ctx, &pm.task)?);
    }
    let role = name.role.as_str();
    let mut chosen = name.clone();
    if name.role == SessionRole::Developer {
        let tiers: Vec<(String, Option<String>)> = tickets.iter().map(|ticket| (ticket.id.clone(), ticket.tier.clone())).collect();
        match name_for_tickets(&name, &tiers) {
            Ok(picked) => chosen = picked,
            Err(found) => problems.extend(found),
        }
    }
    problems.extend(open_work_problems(&records, &pm.task, name.role, &tickets, &cluster));
    let slot = plan_slot(ctx, &records, &pm.task, &cluster, &mut problems)?;
    if let (Some(slot), SessionRole::CodeReviewer) = (&slot, name.role) {
        problems.extend(review_problems(ctx, &records, slot, &tickets)?);
    }
    let configured = plan_launch(ctx, args, &chosen, &mut problems)?;
    let mut planned = Vec::new();
    for ticket in &tickets {
        match plan_round(ctx, role, ticket)? {
            Ok(round) => {
                let submitted_by = ticket.rounds.iter().flat_map(|round| submit_records(&round.text)).map(|record| record.by).collect();
                planned.push(PlannedTicket { id: ticket.id.clone(), facts: ticket.clone(), submitted_by, round });
            }
            Err(problem) => problems.push(problem),
        }
    }
    stop_if_any(&problems)?;
    let review = name.role == SessionRole::CodeReviewer;
    Ok(Plan {
        pm,
        slot: slot.expect("걸린 것이 없으면 슬롯이 있다"),
        target: if review { cluster.clone() } else { targets.join(" ") },
        scale: if review { format!("티켓 {}건", planned.len()) } else { format!("tier: {}", if chosen.hard { "hard" } else { "normal" }) },
        cluster_record: load_cluster(&ctx.home, &cluster, ctx.out)?,
        cluster,
        name: chosen,
        tickets: planned,
        configured: configured.expect("걸린 것이 없으면 하네스와 모델이 있다"),
        text,
    })
}

fn stop_all(problems: &[String]) -> PmError {
    stop_if_any(problems).expect_err("걸린 것이 있다")
}

/// 대상의 티켓들과 그 묶음. 구현은 티켓으로, 리뷰는 묶음으로(티켓이 하나인 묶음이면 티켓 번호로도) 맡긴다.
fn target_tickets(ctx: &Ctx, task: &str, name: &SessionName, targets: &[String], problems: &mut Vec<String>) -> Result<(Vec<TicketFacts>, String), PmError> {
    let mut found: Vec<TicketFacts> = Vec::new();
    let mut load = |id: &str, problems: &mut Vec<String>| -> Result<(), PmError> {
        match TicketFacts::load(ctx, id)? {
            Ok(_) if found.iter().any(|ticket| ticket.id == id) => problems.push(format!("{id} 를 두 번 적었다")),
            Ok(ticket) => found.push(ticket),
            Err(problem) => problems.push(problem),
        }
        Ok(())
    };
    if name.role == SessionRole::Developer {
        for target in targets {
            if target.starts_with("T-") {
                load(target, problems)?;
            } else {
                problems.push(format!("{target}: 구현은 티켓 번호로 맡긴다"));
            }
        }
        let clusters: Vec<&str> = found.iter().map(|ticket| ticket.cluster.as_str()).collect();
        if clusters.windows(2).any(|pair| pair[0] != pair[1]) {
            problems.push(format!("한 번에 맡긴 티켓의 묶음이 다르다 ({}). 묶음마다 나눠 맡긴다", clusters.join(", ")));
        }
        let cluster = clusters.first().map(|cluster| cluster.to_string()).unwrap_or_default();
        return Ok((found, cluster));
    }
    let [target] = targets else {
        problems.push("리뷰는 묶음 하나씩 맡긴다".into());
        return Ok((found, String::new()));
    };
    let cluster = if target.starts_with("T-") {
        match TicketFacts::load(ctx, target)? {
            Ok(ticket) => ticket.cluster,
            Err(problem) => {
                problems.push(problem);
                return Ok((found, String::new()));
            }
        }
    } else {
        target.clone()
    };
    let members = cluster_live_members(&ctx.home, &cluster, ctx.out)?;
    if members.is_empty() {
        problems.push(format!("묶음 {cluster} 이 없거나 티켓이 없다. `pm board cluster show {cluster}` 로 본다"));
    } else if target.starts_with("T-") && members != [target.clone()] {
        problems.push(format!("{target} 의 묶음에는 티켓이 더 있다 ({}). 묶음으로 맡긴다: `pm session assign {} {cluster} '<글>'`", members.join(", "), name.full));
    }
    for member in &members {
        load(member, problems)?;
    }
    // PM 이 직접 고치는 티켓에는 라운드를 열지 않는다. 그 변경은 범위의 diff 에 함께 보인다.
    let loaded = found.len();
    found.retain(|ticket| ticket.tier.as_deref() != Some(PM_DIRECT_TIER));
    if loaded > 0 && found.is_empty() {
        problems.push(format!("묶음 {cluster} 에 리뷰를 맡길 티켓이 없다. 모두 PM 이 직접 고치는 티켓(pm-direct)이다. 고친 것을 커밋한 뒤 `pm finish --cluster {cluster} --task {task}` 로 종결한다"));
    }
    Ok((found, cluster))
}

/// 겹치는 열린 일 — 같은 티켓, 구현이면 그 묶음의 리뷰, 리뷰면 그 묶음의 구현.
fn open_work_problems(records: &Records, task: &str, role: SessionRole, tickets: &[TicketFacts], cluster: &str) -> Vec<String> {
    let mut problems = Vec::new();
    for (row, work) in open_work(records, task) {
        let same = work.ticket.as_deref().is_some_and(|id| tickets.iter().any(|ticket| ticket.id == id));
        let reviewing = role == SessionRole::Developer && work.role == SessionRole::CodeReviewer.as_str() && work.cluster.as_deref() == Some(cluster);
        let label = SessionRole::work_label(&work.role);
        if same && !reviewing {
            problems.push(format!("{} 는 {} 가 {label} 하는 중이다. 더 알릴 것은 `pm session send {} '<글>'`{}", work.target(), row.name, row.name, dead_hint(row)));
        } else if reviewing {
            problems.push(format!("묶음 {cluster} 의 리뷰를 {} 가 하는 중이다. 리뷰가 끝난 뒤 맡긴다", row.name));
        }
    }
    problems.dedup();
    problems
}

/// 아직 등록하지 않은 세션에 붙이는 말. 뜨지 못하고 끝났으면 메시지로는 이어지지 않는다.
fn dead_hint(row: &SessionRow) -> String {
    if !row.session.is_empty() {
        return String::new();
    }
    format!(". 아직 등록하지 않았다. 뜨지 않았으면 `pm session end {} --force` 로 거둔 뒤 다시 맡긴다", row.name)
}

/// 묶음 브랜치를 든 슬롯. 이 task 의 것이고 검증 방법이 정해져 있어야 한다.
fn plan_slot(ctx: &Ctx, records: &Records, task: &str, cluster: &str, problems: &mut Vec<String>) -> Result<Option<String>, PmError> {
    if cluster.is_empty() {
        return Ok(None);
    }
    let tree = match find_code_tree(&ctx.home, ctx.git, cluster, ctx.out).map_err(EngineError::from)? {
        Ok((tree, _)) => resolve_lenient(&tree)?,
        Err(problem) => {
            problems.push(problem);
            return Ok(None);
        }
    };
    for lease in &records.leases {
        if resolve_lenient(&slot_path(&ctx.home, &lease.slot))? != tree {
            continue;
        }
        if lease.session != task {
            problems.push(format!("묶음 브랜치를 든 {} 은 task {task} 의 슬롯이 아니다 ({})", lease.slot, if lease.session.is_empty() { "쉬는 슬롯" } else { &lease.session }));
        }
        match resolve(ctx, &lease.repo, Some(&lease.slot)) {
            Ok(found) if found.value.is_none() => problems.push(format!("저장소 {} 의 검증 방법을 정하지 않았다. {}", lease.repo, set_commands(&lease.repo))),
            Ok(_) => {}
            Err(pm_infra::worktree_pool::SlotOpError::Pm(error)) => return Err(error),
            Err(pm_infra::worktree_pool::SlotOpError::Refused(refusal)) => problems.push(refusal.to_string()),
        }
        return Ok(Some(lease.slot.clone()));
    }
    problems.push(format!("묶음 {cluster} 의 브랜치를 든 폴더 {} 가 대여한 슬롯이 아니다. `pm config alloc <저장소> --task {task}` 로 슬롯을 잡는다", tree.display()));
    Ok(None)
}

/// 리뷰를 맡기기 전의 조건 — 티켓마다 제출한 구현 라운드가 있고 슬롯에 남은 변경이 없다.
fn review_problems(ctx: &Ctx, records: &Records, slot: &str, tickets: &[TicketFacts]) -> Result<Vec<String>, PmError> {
    let mut problems = Vec::new();
    let developer = SessionRole::Developer.as_str();
    for ticket in tickets {
        if !ticket.last_round(developer).is_some_and(|round| is_submitted(&round.text)) {
            problems.push(format!("{} 에 제출한 구현 라운드가 없다. `pm session assign developer {} '<글>'` 로 맡기고 제출을 기다린다", ticket.id, ticket.id));
        }
    }
    let changes = slot_changes(ctx.git, &slot_path(&ctx.home, slot))?;
    if !changes.is_empty() {
        let editing = records.leases.iter().find(|lease| lease.slot == slot).map(|lease| lease.editing.as_slice()).unwrap_or_default();
        let shown: Vec<String> = changes
            .iter()
            .map(|change| {
                let holder = editing.iter().find(|(path, _)| *path == change.path).and_then(|(_, id)| records.by_id(*id));
                format!("{} ({})", change.path, holder.map_or("표시 없음", |row| row.name.as_str()))
            })
            .collect();
        problems.push(format!("{slot} 에 커밋하지 않은 변경이 있다: {}. 고친 세션이 제출하거나 되돌린 뒤 맡긴다", shown.join(", ")));
    }
    Ok(problems)
}

/// 이 역할과 난이도의 하네스, 모델, 추론. 그 하네스에 방법이 있어야 한다.
fn plan_launch(ctx: &Ctx, args: &AssignArgs, name: &SessionName, problems: &mut Vec<String>) -> Result<Option<Resolved>, PmError> {
    let conf = local_config(&ctx.home).map_err(EngineError::from)?;
    let tier = if name.hard { "hard" } else { "normal" };
    let resolved = match resolve_delegate(&conf, name.role.as_str(), tier, args.harness.as_deref(), args.model.as_deref(), None) {
        Ok(resolved) => resolved,
        Err(error) => {
            problems.push(error.message().to_string());
            return Ok(None);
        }
    };
    match harness_for(ctx, &resolved.harness) {
        Ok(_) => {}
        Err(SessionError::Engine(error)) => return Err(error.into()),
        Err(error) => problems.push(error.to_string()),
    }
    Ok(Some(resolved))
}

/// 이 티켓의 라운드 — 제출하지 않은 것이 있으면 이어 쓰고, 없으면 새 빈 양식을 만든다(아직 쓰지 않는다).
fn plan_round(ctx: &Ctx, role: &str, ticket: &TicketFacts) -> Result<Result<PlannedRound, String>, PmError> {
    if let Some(open) = ticket.open_round(role) {
        return Ok(Ok(PlannedRound::Continue(format!("{}/{}", ticket.id, open.file_name))));
    }
    let today = today_local(ctx.clock)?;
    match render_round_form(role, &ticket.text, &today, previous_round_of_role(&ticket.rounds, role), &ticket.rounds, None) {
        Ok(form) => {
            for warning in &form.warnings {
                ctx.out.err_line(warning);
            }
            let path = match next_round_path(&tickets_dir(&ctx.home), &ticket.id, role)? {
                Ok(path) => path,
                Err(error) => return Ok(Err(format!("{}: {error}", ticket.id))),
            };
            Ok(Ok(PlannedRound::Open { round: format!("{}/{}", ticket.id, file_name(&path)), form: form.text }))
        }
        Err(RoundFormError::Rounds(error)) => Ok(Err(format!("{}: {}", ticket.id, error.to_string().replace("<T-NNNN>", &ticket.id)))),
        Err(RoundFormError::Engine(error)) => Err(error.into()),
    }
}

// ── 단계 2 ───────────────────────────────────────────────────────────────

/// 대화를 이어 쓸지 새로 시작할지(5.6절).
fn choose_session(ctx: &Ctx, args: &AssignArgs, plan: &Plan) -> Result<Chosen, PmError> {
    let name = &plan.name.full;
    let records = records_of(ctx)?;
    let Some(row) = records.named(&plan.pm.task, name).cloned() else { return Ok(Chosen::Start(None)) };
    let running = (row.harness.as_str(), row.model.as_deref());
    if args.harness.is_some() && !args.new && running != (plan.configured.harness.as_str(), Some(plan.configured.model.as_str())) {
        return Err(stop(format!(
            "{name} 는 {} 로 도는 중이다. 다른 하네스나 모델로 바꾸려면 `--new` 를 함께 준다",
            running_text(ctx, &row)?
        )));
    }
    if row.opened_by == OpenedBy::User {
        if args.new {
            return Err(stop(format!("{name} 는 사용자가 띄운 세션이라 새 대화로 바꾸지 않는다. `--new` 없이 맡기거나, `pm session end {name}` 뒤에 맡긴다")));
        }
        return Ok(Chosen::Continue(row));
    }
    if row.session.is_empty() {
        // 띄웠으나 아직 등록하지 않았다. 도는 것이 있으면 그 세션이 등록할 때 읽는다.
        return match harness_for(ctx, &row.harness).and_then(|harness| harness.state(&row)) {
            Ok(SessionState::Closed) => Ok(Chosen::Start(Some(row))),
            Ok(_) => Ok(Chosen::Continue(row)),
            Err(SessionError::Engine(error)) => Err(error.into()),
            Err(error) => Err(stop(format!("{name} 의 상태를 알 수 없다. {error}"))),
        };
    }
    if !row.work.is_empty() {
        if args.new {
            let open: Vec<&str> = row.work.iter().map(Work::target).collect();
            return Err(stop(format!("{name} 에 열린 일이 있다 ({}). 제출한 뒤 `--new` 로 바꾼다", open.join(", "))));
        }
        return Ok(Chosen::Continue(row));
    }
    if args.new {
        return Ok(Chosen::Start(Some(row)));
    }
    if plan.tickets.iter().any(|ticket| ticket.submitted_by.contains(name)) {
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

/// 라운드를 열고 올린다. 티켓 차례의 `<티켓>/<파일>` 이다. 올리지 못하면 연 라운드가 없다.
fn open_rounds(ctx: &Ctx, plan: &Plan) -> Result<Vec<String>, PmError> {
    let opened = plan.tickets.iter().any(|ticket| matches!(ticket.round, PlannedRound::Open { .. }));
    if opened {
        let recorded = push_record(ctx, Place::Board, &mut |edits| {
            // 원격을 받아 다시 불렸으면 단계 1 의 확인과 양식이 낡았을 수 있다.
            if load_cluster(&ctx.home, &plan.cluster, ctx.out)? != plan.cluster_record {
                return Err(stop(format!("그 사이 묶음 기록 {} 이 바뀌었다", plan.cluster)));
            }
            for ticket in &plan.tickets {
                if !TicketFacts::load(ctx, &ticket.id)?.is_ok_and(|now| now.same(&ticket.facts)) {
                    return Err(stop(format!("그 사이 {} 이 바뀌었다", ticket.id)));
                }
                if let PlannedRound::Open { round, form } = &ticket.round {
                    edits.write(&round_path(ctx, round), form.clone().into_bytes())?;
                }
            }
            Ok(Planned::Go { message: format!("session assign {} {}", plan.name.full, plan.target), done: () })
        })?;
        recorded.unwrap_or_else(|_| unreachable!("멈추지 않는 plan 이다"));
    }
    Ok(plan.tickets.iter().map(|ticket| match &ticket.round { PlannedRound::Continue(round) | PlannedRound::Open { round, .. } => round.clone() }).collect())
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

// ── 단계 4 ───────────────────────────────────────────────────────────────

/// 적은 일. 띄우지 못하면 이 값으로 되돌린다.
struct Recorded {
    id: u64,
    message: u64,
    created: bool,
    launch: Option<Launch>,
    /// 바꾼 앞 대화가 찬 정도.
    replaced: Option<Option<i64>>,
}

/// 행, 맡은 일, 편지를 한 번에 적는다. 새 대화로 바꿀 때는 앞 대화를 먼저 끈다.
fn record_work(ctx: &Ctx, plan: &Plan, chosen: &Chosen, rounds: &[String]) -> Result<Recorded, PmError> {
    let (task, name) = (&plan.pm.task, &plan.name.full);
    let mut replaced = None;
    if let Chosen::Start(Some(row)) = chosen {
        if !row.session.is_empty() {
            harness_for(ctx, &row.harness)
                .and_then(|harness| harness.stop(row))
                .map_err(|error| stop(format!("새 대화로 바꾸려고 {name} 의 앞 대화를 끄려 했으나 되지 않았다. {error}")))?;
            replaced = Some(read_seen(&ctx.home, &row.session)?.and_then(|seen| seen.pct));
        }
    }
    let launch = match chosen {
        Chosen::Continue(_) => None,
        Chosen::Start(_) => Some(Launch {
            title: session_title(task, name),
            model: Some(plan.configured.model.clone()),
            reasoning: plan.configured.reasoning.clone(),
            permission: Some(inherited_permission(ctx, plan)?),
        }),
    };
    let since = now_local(ctx.clock)?;
    let review = plan.name.role == SessionRole::CodeReviewer;
    edit_records(&ctx.home, |records| {
        // `end` 는 맡기기의 잠금을 잡지 않는다. 이어 쓰려던 등록이 없으면 띄우지 않은 행을 만들지 않고 멈춘다.
        if matches!(chosen, Chosen::Continue(row) if records.by_id(row.id).is_none()) {
            return Err(stop(format!("그 사이에 {name} 를 끝냈다. 같은 명령을 다시 부르면 새로 띄운다")));
        }
        let known = records.named(task, name).map(|row| row.id);
        let created = known.is_none();
        let id = known.unwrap_or_else(|| records.add_session(SessionRow::new(task, name, &plan.configured.harness, OpenedBy::Pm, since.clone())));
        if let Some(launch) = &launch {
            let row = records.by_id_mut(id).expect("방금 찾거나 만든 행");
            row.session.clear();
            row.harness = plan.configured.harness.clone();
            (row.model, row.reasoning, row.permission) = (launch.model.clone(), launch.reasoning.clone(), launch.permission.clone());
            row.joined = since.clone();
        }
        let mail = post(&ctx.home, ctx.clock, records, NewMail {
            kind: MailKind::Assign,
            from: Some(&plan.pm),
            to: id,
            tickets: plan.tickets.iter().map(|ticket| ticket.id.clone()).collect(),
            rounds: rounds.to_vec(),
            text: plan.text.clone(),
        })?;
        let row = records.by_id_mut(id).expect("방금 찾거나 만든 행");
        for (ticket, round) in plan.tickets.iter().zip(rounds) {
            row.work.push(Work {
                message: mail.n,
                ticket: Some(ticket.id.clone()),
                cluster: review.then(|| plan.cluster.clone()),
                doc: None,
                role: plan.name.role.as_str().to_string(),
                module: None,
                covers: Vec::new(),
                slot: Some(plan.slot.clone()),
                round: Some(round.clone()),
                approved: None,
                commits: Vec::new(),
                since: since.clone(),
                notice: None,
                extra: Vec::new(),
            });
        }
        Ok(Recorded { id, message: mail.n, created, launch: launch.clone(), replaced })
    })
}

/// PM 의 지금 권한 방식. PM 이 다른 하네스에 있거나 계획만 세우는 중이면 기본값이다.
fn inherited_permission(ctx: &Ctx, plan: &Plan) -> Result<String, PmError> {
    if plan.pm.harness != plan.configured.harness {
        return Ok(DEFAULT_PERMISSION.into());
    }
    let seen = read_seen(&ctx.home, &plan.pm.session)?.and_then(|seen| seen.permission);
    Ok(seen.or_else(|| plan.pm.permission.clone()).filter(|mode| mode != PLAN_PERMISSION).unwrap_or_else(|| DEFAULT_PERMISSION.into()))
}

// ── 단계 5 ───────────────────────────────────────────────────────────────

/// 새 세션은 띄우고 있는 세션은 깨운다. 띄우지 못하면 맡은 일을 지운다. 깨우지 못하면 일과 편지는 남는다.
fn reach_session(ctx: &Ctx, plan: &Plan, chosen: &Chosen, recorded: &Recorded) -> Result<Result<(), Unreached>, PmError> {
    let Some(launch) = &recorded.launch else {
        return Ok(match wake_or_reason(ctx, recorded.id)? {
            Ok(reached) => {
                if !reach_note(reached).is_empty() {
                    ctx.out.err_line(&format!("{}{}", plan.name.full, reach_note(reached)));
                }
                Ok(())
            }
            Err(Unreached::Interrupted) => Err(Unreached::Interrupted),
            Err(Unreached::Reason(reason)) => Err(Unreached::Reason(format!("일은 맡겼으나 깨우지 못했다. {reason}"))),
        });
    };
    let line = first_line(&plan.name.full, &plan.pm.task);
    let error = match harness_for(ctx, &plan.configured.harness).and_then(|harness| harness.start(launch, None, &line)) {
        Ok(_) => return Ok(Ok(())),
        Err(error) => error,
    };
    drop_work(ctx, plan, recorded, &error)?;
    let kept = matches!(chosen, Chosen::Start(Some(_)));
    Ok(Err(match error {
        SessionError::Engine(error) => return Err(error.into()),
        SessionError::Interrupted => Unreached::Interrupted,
        error => Unreached::Reason(format!(
            "{} 를 띄우지 못했다. {error}\n맡은 일은 지웠다{}. 하네스와 모델의 설정은 delegate.{}{}.harness, .model 이다. 고친 뒤 같은 명령을 다시 부른다",
            plan.name.full,
            if kept { "(등록은 남음)" } else { "" },
            plan.name.role.as_str(),
            if plan.name.hard { ".hard" } else { "" },
        )),
    }))
}

/// 띄우지 못한 일을 지우고 PM 의 편지함에 남긴다. PM 은 이 명령의 출력으로 이미 알므로 읽은 것으로 적는다.
fn drop_work(ctx: &Ctx, plan: &Plan, recorded: &Recorded, error: &SessionError) -> Result<(), PmError> {
    edit_records(&ctx.home, |records| {
        if recorded.created {
            records.sessions.retain(|row| row.id != recorded.id);
        } else if let Some(row) = records.by_id_mut(recorded.id) {
            row.work.retain(|work| work.message != recorded.message);
        }
        post_known(ctx, records, plan.pm.id, NewMail {
            kind: MailKind::Drop,
            from: None,
            to: plan.pm.id,
            tickets: plan.tickets.iter().map(|ticket| ticket.id.clone()).collect(),
            rounds: Vec::new(),
            text: format!("{} 를 띄우지 못해 맡은 일을 지웠다. {error}", plan.name.full),
        })
    })
}

/// 받는 쪽이 이 명령의 출력으로 이미 아는 편지. 앞의 것을 다 읽었으면 이것도 읽은 것으로 적는다.
pub(crate) fn post_known(ctx: &Ctx, records: &mut Records, reader: u64, mail: NewMail) -> Result<(), PmError> {
    let to = mail.to;
    let had_read = records.by_id(to).is_some_and(|row| row.read_to >= row.mail_to);
    let sent = post(&ctx.home, ctx.clock, records, mail)?;
    if let Some(row) = records.by_id_mut(to).filter(|row| had_read && row.id == reader) {
        row.read_to = sent.n;
    }
    Ok(())
}

// ── 단계 6 ───────────────────────────────────────────────────────────────

pub(crate) fn values_text(harness: &str, model: Option<&str>, reasoning: Option<&str>) -> String {
    [Some(harness), model, reasoning].into_iter().flatten().collect::<Vec<_>>().join(" ")
}

/// 도는 세션의 하네스와 모델. 사용자가 띄운 세션은 하네스가 알려 준 모델이다.
pub(crate) fn running_text(ctx: &Ctx, row: &SessionRow) -> Result<String, PmError> {
    let seen = if row.model.is_none() { read_seen(&ctx.home, &row.session)?.and_then(|seen| seen.model) } else { None };
    Ok(values_text(&row.harness, row.model.as_deref().or(seen.as_deref()), row.reasoning.as_deref()))
}

fn pct_text(pct: Option<i64>) -> String {
    pct.map_or("모름".to_string(), |pct| format!("{pct}%"))
}

fn assign_lines(ctx: &Ctx, plan: &Plan, chosen: &Chosen, rounds: &[String], recorded: &Recorded, reached: bool) -> Result<(), PmError> {
    let configured = values_text(&plan.configured.harness, Some(&plan.configured.model), plan.configured.reasoning.as_deref());
    if !reached && recorded.launch.is_some() {
        return Ok(());
    }
    ctx.out.line(&format!("맡김: {} ← {} ({}, 메시지 {})", plan.name.full, plan.target, plan.scale, recorded.message));
    for round in rounds {
        ctx.out.line(&format!("  라운드 {}", round_shown(ctx, round)));
    }
    ctx.out.line(&format!("  슬롯 {} (묶음 {})", plan.slot, plan.cluster));
    match chosen {
        Chosen::Start(_) => match recorded.replaced {
            Some(pct) => ctx.out.line(&format!("  세션 새 대화로 바꿈 ({configured}, 앞 대화 {})", pct_text(pct))),
            None => ctx.out.line(&format!("  세션 새로 띄움 ({configured})")),
        },
        Chosen::Continue(row) => {
            let running = running_text(ctx, row)?;
            let pct = read_seen(&ctx.home, &row.session)?.and_then(|seen| seen.pct);
            ctx.out.line(&format!("  세션 이어 씀 ({running}, 대화 {})", pct_text(pct)));
            if row.opened_by == OpenedBy::Pm && running != configured {
                ctx.out.line(&format!("  설정은 {configured}. 새로 띄울 때부터 쓴다"));
            }
        }
    }
    if reached {
        ctx.out.line("결과나 문제는 메시지로 온다.");
    }
    Ok(())
}
