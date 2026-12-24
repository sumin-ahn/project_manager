//! `pm session assign` — 확인, 세션 고르기, 라운드 열기, 기록, 띄우기나 깨우기의 차례 (ADR-0116).
//!
//! 확인(단계 1)에서 걸린 것은 모두 모아 한 번에 내고 아무것도 쓰지 않는다.

use crate::session_cmd::{interrupt_guard, is_submitted, is_target, not_shared, problem_text, reach_note, readable_rejections, registered, stop, stop_if_any, wake_or_reason, watch_over, Unreached};
use crate::session_submit::lesson_counts;
use crate::text_arg::read_text_arg;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::conf_schema::developer_unit;
use pm_core::doc_pages::path_matches_covers;
use pm_core::harness_ctx_rules::ctx_value;
use pm_core::module_rules::{only_module, overlaps, DocProblem, ModuleDoc};
use pm_core::review_state::PM_DIRECT_TIER;
use pm_core::round_form::{lessons, render_round_form, RoundFormError};
use pm_core::round_rules::previous_round_of_role;
use pm_core::session_rules::{first_line, message_text_problem, name_for_tickets, parse_session_name, submit_records, with_handover_line, read_lesson_checks, MailKind, SessionName, SessionRole, PM_NAME};
use pm_core::verify_rules::set_commands;
use pm_core::worktree_records::{OpenedBy, SessionRow, Work};
use pm_infra::clock::{now_local, today_local};
use pm_infra::cluster_store::{cluster_live_members, find_code_tree};
use pm_infra::ctx::Ctx;
use pm_infra::delegate_config::{resolve_delegate, tier_key};
use pm_infra::doc_affected::pages_for_work;
use pm_infra::doc_page_store::{load_pages, module_docs, page_shown};
use pm_infra::freshness_lint::DocCtx;
use pm_infra::fs::{exclusive_file_lock_interruptible, DEFAULT_LOCK_MODE};
use pm_infra::git::{called_process_error, BOARD_GIT_TIMEOUT};
use pm_infra::paths::{assign_lock_file, domain_dir, resolve_lenient, slot_path, tickets_dir};
use pm_infra::pool_store::{edit_records, Records};
use pm_infra::record_push::{push_record, Edits, Place, Planned};
use pm_infra::round_store::next_round_path;
use pm_infra::process::InterruptGuard;
use pm_infra::repo_coordinates::RepoPath;
use pm_infra::repo_files::{list_repo_owned_files, RepoFileMode};
use pm_infra::session_board::{open_work, records_of, round_path, round_shown, ticket_files, TicketFacts};
use pm_infra::session_commit::{content_of, slot_changes, with_slot_lock};
use pm_infra::test_copy::prepare;
use pm_infra::session_harness::{harness_for, program_problem, session_title, Delivery, Launch, SessionError, SessionState};
use pm_infra::session_store::{fork_name, give_back, move_work, post, read_seen, Moved, NewMail};
use pm_infra::session_wake::forget_ended_turn;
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
    pub fork: bool,
}

/// 앞의 맡기기가 끝났는지 다시 보는 간격.
const ASSIGN_LOCK_POLL: Duration = Duration::from_millis(100);
/// 알림 한 줄에 이름을 적는 파일 수.
const SHOWN_FILES: usize = 3;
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

/// 다른 이름의 세션에서 넘겨받을 구현 일. 라운드는 이어 쓴다.
struct Handover {
    from: SessionRow,
    ticket: String,
    round: String,
}

/// 새로 띄울 때 쓰는 하네스, 모델, 추론.
struct Values {
    harness: String,
    model: Option<String>,
    reasoning: Option<String>,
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
    handovers: Vec<Handover>,
    /// `--fork` 로 대화를 나눌 원래 세션.
    fork: Option<SessionRow>,
    values: Values,
    /// 맡는 모듈의 이름과 고칠 수 있는 파일의 글롭. 범용 Developer 와 리뷰는 비어 있다.
    module: Option<String>,
    covers: Vec<String>,
    /// PM 이 고를 때 볼 사실.
    notices: Vec<String>,
    /// 티켓이 아니라 PM 홈의 문서들을 맡기는 것이면 그 경로와, 편지에 적을 티켓들.
    docs: Vec<String>,
    doc_tickets: Vec<String>,
    text: String,
}

impl Plan {
    /// 묶음으로 맡긴 일인가.
    fn by_cluster(&self) -> bool {
        self.target == self.cluster
    }
}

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
    // 고른 세션이 띄우기까지 그대로이게 맡기기를 하나씩 돌린다. 다른 명령과 훅은 이 잠금을 잡지 않는다.
    let done = exclusive_file_lock_interruptible(&assign_lock_file(&ctx.home), DEFAULT_LOCK_MODE, ASSIGN_LOCK_POLL, &|| guard.interrupted(), || {
        let plan = plan_assign(ctx, args, targets, text)?;
        let chosen = choose_session(ctx, args, &plan)?;
        if plan.name.role == SessionRole::CodeReviewer && lay_out_copy(ctx, &plan, &guard)?.is_none() {
            return Ok(None);
        }
        if guard.interrupted() {
            return Ok(None);
        }
        let rounds = match open_rounds(ctx, &plan) {
            Ok(rounds) => rounds,
            Err(PmError::Reject(reason)) if guard.interrupted() => {
                ctx.out.err_line(&format!("{reason}\n{}", stopped_text(&plan)));
                return Ok(None);
            }
            Err(error) => return Err(not_shared(error, "맡기지 않았다")),
        };
        if guard.interrupted() {
            unmark_handover(ctx, &plan);
            ctx.out.err_line(&stopped_text(&plan));
            return Ok(None);
        }
        let recorded = record_work(ctx, &plan, &chosen, &rounds).inspect_err(|_| unmark_handover(ctx, &plan))?;
        let reached = reach_session(ctx, &plan, &chosen, &recorded)?;
        assign_lines(ctx, &plan, &chosen, &rounds, &recorded, reached.is_ok())?;
        Ok(Some(reached))
    })?;
    match done.flatten() {
        None => Ok(Exit::Interrupted),
        Some(reached) => match reached {
            Ok(()) => Ok(Exit::Success),
            Err(Unreached::Interrupted) => Ok(Exit::Interrupted),
            Err(Unreached::Reason(reason)) => Err(stop(reason)),
        },
    }
}

/// 리뷰가 볼 커밋을 시험 사본에 꺼내 둔다. 끊기면 None 이다.
fn lay_out_copy(ctx: &Ctx, plan: &Plan, guard: &InterruptGuard) -> Result<Option<()>, PmError> {
    let tree = slot_path(&ctx.home, &plan.slot);
    with_slot_lock(ctx, &plan.slot, plan.pm.id, &|| guard.interrupted(), || {
        let content = content_of(ctx, &plan.slot, &tree, &[])?;
        prepare(ctx, &plan.slot, &tree, &content).map(drop)
    })
}

/// 적기 전에 Ctrl+C 로 멈췄을 때 일이 어디 있는지.
fn stopped_text(plan: &Plan) -> String {
    let kept: String = plan.handovers.iter().map(|handover| format!(". {} 는 그대로 {} 에게 있다", handover.ticket, handover.from.name)).collect();
    format!("Ctrl+C 로 멈췄다. 맡기지 않았다{kept}. 맡기려면 같은 명령을 다시 부른다")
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
        SessionRole::Developer | SessionRole::CodeReviewer | SessionRole::Qa => {}
        SessionRole::Pm => problems.push("PM 에게는 맡기지 않는다. 맡을 이름은 developer, code-reviewer, qa 다".into()),
        other => problems.push(format!("{} 에게 맡기는 일은 이 판에서 아직 되지 않는다. 지금 맡길 수 있는 것은 developer, code-reviewer, qa 다", other.as_str())),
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
    let handovers = plan_handovers(ctx, &records, &pm.task, &chosen, &tickets, &mut problems)?;
    if args.fork && !handovers.is_empty() {
        problems.push("하던 일을 넘기는 것과 `--fork` 는 함께 하지 않는다. `--fork` 없이 맡긴다".into());
    }
    problems.extend(open_work_problems(&records, &pm.task, name.role, &tickets, &cluster, &handovers));
    let slot = plan_slot(ctx, &records, &pm.task, &cluster, &mut problems)?;
    if let (Some(slot), SessionRole::CodeReviewer) = (&slot, name.role) {
        problems.extend(review_problems(ctx, &records, slot, &tickets)?);
    }
    let place = match &slot {
        Some(slot) if name.role != SessionRole::CodeReviewer => plan_modules(ctx, &records, &pm.task, &chosen, slot, &tickets, &mut problems)?,
        _ => ModulePlan::default(),
    };
    let fork = if args.fork { plan_fork(ctx, args, targets, &records, &pm.task, &name, &chosen, &mut problems)? } else { None };
    let values = if args.fork { fork.as_ref().map(|row| fork_values(ctx, row, &mut problems)).transpose()? } else { plan_launch(ctx, args, &chosen, &mut problems)? };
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
    let developing = name.role == SessionRole::Developer;
    Ok(Plan {
        pm,
        slot: slot.expect("걸린 것이 없으면 슬롯이 있다"),
        target: if name.role == SessionRole::CodeReviewer { cluster.clone() } else { targets.join(" ") },
        scale: if developing { format!("tier: {}", if chosen.hard { "hard" } else { "normal" }) } else { format!("티켓 {}건", planned.len()) },
        cluster_record: load_cluster(&ctx.home, &cluster, ctx.out)?,
        cluster,
        name: chosen,
        tickets: planned,
        handovers,
        fork,
        values: values.expect("걸린 것이 없으면 하네스와 모델이 있다"),
        module: place.module,
        covers: place.covers,
        notices: place.notices,
        docs: Vec::new(),
        doc_tickets: Vec::new(),
        text,
    })
}

fn stop_all(problems: &[String]) -> PmError {
    stop_if_any(problems).expect_err("걸린 것이 있다")
}

/// 모듈로 정해지는 것.
#[derive(Default)]
struct ModulePlan {
    module: Option<String>,
    covers: Vec<String>,
    notices: Vec<String>,
}

/// 슬롯의 저장소의 모듈 문서로 맡을 범위와 알릴 것을 정한다. 문서에 문제나 겹침이 있거나 맡을 수 없는 이름이면 `problems` 에 더한다.
fn plan_modules(ctx: &Ctx, records: &Records, task: &str, name: &SessionName, slot: &str, tickets: &[TicketFacts], problems: &mut Vec<String>) -> Result<ModulePlan, PmError> {
    let mut plan = ModulePlan::default();
    let Some(repo) = records.lease(slot).map(|lease| lease.repo.as_str()) else { return Ok(plan) };
    let tree = slot_path(&ctx.home, slot);
    let found = module_docs(&ctx.home)?;
    problems.extend(found.problems_of(repo).map(DocProblem::to_string));
    if found.docs.iter().filter(|doc| doc.repo == repo).count() > 1 {
        let files = list_repo_owned_files(ctx.git, &tree, "", RepoFileMode::Owned, ctx.out)?;
        problems.extend(overlaps(&found.docs, repo, &files).iter().map(DocProblem::to_string));
    }
    if name.role == SessionRole::Qa {
        match found.qa(repo) {
            Some(doc) => (plan.module, plan.covers) = (Some(doc.name.clone()), doc.covers.clone()),
            None => plan.notices.push(format!("알림: 저장소 {repo} 에 role: qa 인 모듈 문서가 없어 시험 파일을 고치지 못한다")),
        }
        return Ok(plan);
    }
    if let Some(module) = &name.module {
        match found.named(repo, module) {
            Some(doc) if doc.qa => problems.push(format!("{} 는 QA 의 몫을 적은 문서다. QA 에게 맡긴다: `pm session assign qa <티켓이나 묶음> '<글>'`", doc.path)),
            Some(doc) => (plan.module, plan.covers) = (Some(module.clone()), doc.covers.clone()),
            None => {
                let names: Vec<&str> = found.docs.iter().filter(|doc| doc.repo == repo && !doc.qa).map(|doc| doc.name.as_str()).collect();
                let names = if names.is_empty() { "없음".to_string() } else { names.join(", ") };
                problems.push(format!("저장소 {repo} 에 모듈 {module} 의 문서가 없다. 있는 모듈: {names}. 모듈 없이 맡기려면 이름을 developer 로 적는다"));
            }
        }
    }
    let mut files = Vec::new();
    for ticket in tickets {
        let (own, unresolved) = ticket_files(ctx, ticket, repo, &tree)?;
        files.extend(own);
        plan.notices.extend(unresolved.into_iter().map(|(touch, reason)| format!("알림: {} 의 touches 를 파일로 풀지 못했다: {touch} ({reason})", ticket.id)));
    }
    if name.module.is_none() {
        if let Some(doc) = only_module(&found.docs, repo, &files) {
            plan.notices.push(format!("알림: 고칠 파일이 모두 {} 모듈에 든다. `developer-{}` 에게 맡길 수 있다", doc.name, doc.name));
        }
    }
    let modules_of = |module: Option<&String>, files: &[String]| -> Vec<&ModuleDoc> {
        found.docs.iter().filter(|doc| doc.repo == repo && !doc.qa && (module == Some(&doc.name) || files.iter().any(|file| path_matches_covers(file, &doc.covers)))).collect()
    };
    let mine = modules_of(name.module.as_ref(), &files);
    for (row, work) in open_work(records, task).filter(|(row, work)| row.name != name.full && work.slot.as_deref() == Some(slot)) {
        // 넘겨받을 일은 함께 고치는 일이 아니다.
        let Some(ticket) = work.ticket.as_ref().filter(|id| !tickets.iter().any(|ticket| ticket.id == **id)) else { continue };
        let theirs = TicketFacts::load(ctx, ticket)?.map_or(Ok(Vec::new()), |facts| ticket_files(ctx, &facts, repo, &tree).map(|(files, _)| files))?;
        let both: Vec<&str> = files.iter().filter(|file| theirs.contains(file)).map(String::as_str).collect();
        if !both.is_empty() {
            let more = if both.len() > SHOWN_FILES { format!(" 등 {}개", both.len()) } else { String::new() };
            plan.notices.push(format!("알림: 같은 슬롯의 {}({ticket})도 {}{more} 를 고친다", row.name, both[..both.len().min(SHOWN_FILES)].join(", ")));
        }
        for (my, their) in modules_of(work.module.as_ref(), &theirs).into_iter().flat_map(|their| mine.iter().map(move |my| (*my, their))) {
            let linked = match (my.needs.contains(&their.name), their.needs.contains(&my.name)) {
                (true, _) => format!("{} 가 기대는 {}", my.name, their.name),
                (_, true) => format!("{} 에 기대는 {}", my.name, their.name),
                _ => continue,
            };
            plan.notices.push(format!("알림: {linked} 의 일이 같은 슬롯에 열려 있다({}, {ticket})", row.name));
        }
    }
    Ok(plan)
}

/// 대상의 티켓들과 그 묶음. 구현은 티켓으로, 리뷰는 묶음으로(티켓이 하나인 묶음이면 티켓 번호로도), 시험은 어느 쪽으로나 맡긴다.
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
    if name.role == SessionRole::Developer || (name.role == SessionRole::Qa && targets.iter().all(|target| target.starts_with("T-"))) {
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
        problems.push(format!("{}. 대상은 묶음 하나다", if name.role == SessionRole::Qa { "시험은 티켓들이나 묶음으로 맡긴다" } else { "리뷰는 묶음 하나씩 맡긴다" }));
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
        problems.push(format!("묶음 {cluster} 에 {}를 맡길 티켓이 없다. 모두 PM 이 직접 고치는 티켓(pm-direct)이다. 고친 것을 커밋한 뒤 `pm finish --cluster {cluster} --task {task}` 로 종결한다", if name.role == SessionRole::Qa { "QA" } else { "리뷰" }));
    }
    Ok((found, cluster))
}

/// 다른 이름의 세션이 하던 이 티켓들의 구현 일. 앞 세션이 쉬고 있고 그 슬롯에서 맡은 일이 그 하나일 때만 넘긴다.
fn plan_handovers(ctx: &Ctx, records: &Records, task: &str, name: &SessionName, tickets: &[TicketFacts], problems: &mut Vec<String>) -> Result<Vec<Handover>, PmError> {
    let mut found = Vec::new();
    if name.role != SessionRole::Developer {
        return Ok(found);
    }
    for (row, work) in open_work(records, task).filter(|(row, work)| row.name != name.full && work.role == SessionRole::Developer.as_str()) {
        let (Some(ticket), Some(round)) = (&work.ticket, &work.round) else { continue };
        if !tickets.iter().any(|asked| asked.id == *ticket) {
            continue;
        }
        problems.extend(busy_reason(ctx, row)?.map(|reason| {
            format!("{ticket} 는 {} 가 구현 하는 중이고 {reason}. 턴이 끝난 뒤 다시 맡기면 넘어간다. 바로 거두려면 `pm session end {} --force`", row.name, row.name)
        }));
        if row.work.iter().filter(|other| other.slot == work.slot).count() > 1 {
            let others: Vec<&str> = row.work.iter().filter(|other| other.slot == work.slot).map(Work::target).collect();
            problems.push(format!(
                "{} 가 같은 슬롯에서 맡은 일이 여럿이라 ({}) 고친 파일을 티켓별로 나눌 수 없다. 하나만 남기고 제출하게 하거나 `pm session end {} --force` 뒤에 맡긴다",
                row.name,
                others.join(", "),
                row.name
            ));
        }
        found.push(Handover { from: row.clone(), ticket: ticket.clone(), round: round.clone() });
    }
    Ok(found)
}

/// 이 세션이 쉬고 있지 않은 까닭. 닫혔거나 턴이 실패해 끝난 것은 쉬는 것이다.
fn busy_reason(ctx: &Ctx, row: &SessionRow) -> Result<Option<String>, PmError> {
    let asked = harness_for(ctx, &row.harness).and_then(|harness| Ok((harness.state(row)?, harness.can(row).delivery)));
    Ok(match asked {
        // 넘긴 편지로 지켜보는 프로세스가 곧 턴을 띄운다.
        Ok((SessionState::Idle | SessionState::Failed(_), Delivery::ByWatcher)) if row.mail_to > row.woke_to.max(row.read_to) => Some("곧 턴이 시작된다".into()),
        Ok((SessionState::Idle | SessionState::Failed(_) | SessionState::Closed, _)) => None,
        Ok((SessionState::Working, _)) => Some("지금 일하고 있다".into()),
        Ok((SessionState::WaitingForUser(reason), _)) => Some(format!("사용자를 기다린다({reason})")),
        Ok((SessionState::Unknown(reason), _)) => Some(format!("상태를 모른다({reason})")),
        Err(SessionError::Engine(error)) => return Err(error.into()),
        Err(error) => Some(format!("상태를 모른다({error})")),
    })
}

/// `--fork` 로 나눌 원래 세션. 티켓의 난이도로 정한 이름(`chosen`)의 세션이다.
fn plan_fork(ctx: &Ctx, args: &AssignArgs, targets: &[String], records: &Records, task: &str, name: &SessionName, chosen: &SessionName, problems: &mut Vec<String>) -> Result<Option<SessionRow>, PmError> {
    let plain = format!("`pm session assign {} {} '<글>'`", name.full, targets.join(" "));
    if args.new || args.harness.is_some() || args.model.is_some() {
        problems.push("`--fork` 는 원래 세션의 하네스와 모델로 대화를 나눈다. `--new`, `--harness`, `--model` 과 함께 쓰지 않는다".into());
    }
    if name.role != SessionRole::Developer || name.fork.is_some() {
        problems.push(format!("나눌 수 있는 것은 번호가 없는 developer 세션이다. {} 에게는 나누지 않고 맡긴다: {plain}", name.full));
        return Ok(None);
    }
    let Some(row) = records.named(task, &chosen.full) else {
        problems.push(format!("{task} 에 나눌 {} 세션이 없다. 새로 띄우려면 {plain}", chosen.full));
        return Ok(None);
    };
    let can_fork = match harness_for(ctx, &row.harness) {
        Ok(harness) => harness.can(row).fork,
        // 까닭은 아래의 상태 묻기가 낸다.
        Err(_) => true,
    };
    if !can_fork {
        problems.push(format!("{} 세션의 대화는 나눌 수 없다. 이어서 맡기려면 {plain}. 끝에 `--new` 를 붙이면 새 대화가 모듈 문서를 읽고 시작한다", row.harness));
    } else if row.session.is_empty() {
        problems.push(format!("{} 가 아직 등록하지 않아 나눌 대화가 없다. 그 세션에 맡기려면 {plain}", row.name));
    } else if let Some(reason) = busy_reason(ctx, row)? {
        problems.push(format!("{} 의 대화를 나눌 수 없다. {reason}. 턴이 끝난 뒤 다시 맡기거나, 나누지 않고 그 세션에 맡긴다: {plain}", row.name));
    }
    Ok(Some(row.clone()))
}

/// 나눈 세션은 설정이 아니라 원래 세션의 값으로 띄운다.
fn fork_values(ctx: &Ctx, row: &SessionRow, problems: &mut Vec<String>) -> Result<Values, PmError> {
    match program_problem(ctx, &row.harness) {
        Ok(problem) => problems.extend(problem),
        Err(SessionError::Engine(error)) => return Err(error.into()),
        Err(error) => problems.push(error.to_string()),
    }
    Ok(Values { harness: row.harness.clone(), model: running_model(ctx, row)?, reasoning: row.reasoning.clone() })
}

/// 겹치는 열린 일 — 같은 티켓, 구현이면 그 묶음의 리뷰, 리뷰면 그 묶음의 구현. 넘겨받을 일은 겹치는 것이 아니다.
fn open_work_problems(records: &Records, task: &str, role: SessionRole, tickets: &[TicketFacts], cluster: &str, handovers: &[Handover]) -> Vec<String> {
    let mut problems = Vec::new();
    for (row, work) in open_work(records, task) {
        if handovers.iter().any(|handover| handover.from.id == row.id && work.ticket.as_ref() == Some(&handover.ticket)) {
            continue;
        }
        let same = work.ticket.as_deref().is_some_and(|id| tickets.iter().any(|ticket| ticket.id == id));
        let reviewing = matches!(role, SessionRole::Developer | SessionRole::Qa) && work.role == SessionRole::CodeReviewer.as_str() && work.cluster.as_deref() == Some(cluster);
        let label = SessionRole::work_label(&work.role);
        if same && !reviewing {
            let hint = dead_hint(row).map(|hint| format!(". {hint}")).unwrap_or_default();
            problems.push(format!("{} 는 {} 가 {label} 하는 중이다. 더 알릴 것은 `pm session send {} '<글>'`{hint}", work.target(), row.name, row.name));
        } else if reviewing {
            problems.push(format!("묶음 {cluster} 의 리뷰를 {} 가 하는 중이다. 리뷰가 끝난 뒤 맡긴다", row.name));
        }
    }
    problems.dedup();
    problems
}

/// 아직 등록하지 않은 세션에 붙이는 말. 뜨지 못하고 끝났으면 메시지로는 이어지지 않는다.
pub(crate) fn dead_hint(row: &SessionRow) -> Option<String> {
    row.session.is_empty().then(|| format!("아직 등록하지 않았다. 뜨지 않았으면 `pm session end {} --force` 로 거둔 뒤 다시 맡긴다", row.name))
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
    let Some(lease) = records.lease_at(&ctx.home, &tree)? else {
        problems.push(format!("묶음 {cluster} 의 브랜치를 든 폴더 {} 가 대여한 슬롯이 아니다. `pm config alloc <저장소> --task {task}` 로 슬롯을 잡는다", tree.display()));
        return Ok(None);
    };
    if lease.session != task {
        problems.push(format!("묶음 브랜치를 든 {} 은 task {task} 의 슬롯이 아니다 ({})", lease.slot, if lease.session.is_empty() { "쉬는 슬롯" } else { &lease.session }));
    }
    match resolve(ctx, &lease.repo, Some(&lease.slot)) {
        Ok(found) if found.value.is_none() => problems.push(format!("저장소 {} 의 검증 방법을 정하지 않았다. {}", lease.repo, set_commands(&lease.repo))),
        Ok(_) => {}
        Err(pm_infra::worktree_pool::SlotOpError::Pm(error)) => return Err(error),
        Err(pm_infra::worktree_pool::SlotOpError::Refused(refusal)) => problems.push(refusal.to_string()),
    }
    Ok(Some(lease.slot.clone()))
}

/// 리뷰를 맡기기 전의 조건 — 티켓마다 제출한 구현 라운드가 있고 PM 의 판정을 읽을 수 있으며 슬롯에 남은 변경이 없다.
fn review_problems(ctx: &Ctx, records: &Records, slot: &str, tickets: &[TicketFacts]) -> Result<Vec<String>, PmError> {
    let mut problems = Vec::new();
    let developer = SessionRole::Developer.as_str();
    for ticket in tickets {
        if !ticket.last_round(developer).is_some_and(|round| is_submitted(&round.text)) {
            problems.push(format!("{} 에 제출한 구현 라운드가 없다. `pm session assign developer {} '<글>'` 로 맡기고 제출을 기다린다", ticket.id, ticket.id));
        }
    }
    for ticket in tickets {
        if let Err(reason) = readable_rejections(ticket)? {
            problems.push(format!("{} 의 판정을 읽을 수 없다({reason}). 티켓의 `pm-review-disposition-v1` 블록을 고친 뒤 맡긴다", ticket.id));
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

/// 이 이름의 설정 묶음(`delegate.<묶음>.model` 의 가운데).
pub(crate) fn launch_unit(conf: &[(String, String)], name: &SessionName) -> String {
    match name.role {
        SessionRole::Developer => developer_unit(conf, name.module.as_deref(), name.hard),
        role => role.as_str().to_string(),
    }
}

/// 이 역할과 모듈과 난이도의 하네스, 모델, 추론. 그 하네스에 방법이 있어야 한다.
fn plan_launch(ctx: &Ctx, args: &AssignArgs, name: &SessionName, problems: &mut Vec<String>) -> Result<Option<Values>, PmError> {
    let conf = local_config(&ctx.home).map_err(EngineError::from)?;
    let tier = if name.hard { "hard" } else { "normal" };
    let unit = launch_unit(&conf, name);
    let resolved = match resolve_delegate(&conf, &unit, tier, args.harness.as_deref(), args.model.as_deref(), None) {
        Ok(resolved) => resolved,
        Err(error) => {
            problems.push(error.message().to_string());
            return Ok(None);
        }
    };
    match harness_for(ctx, &resolved.harness).and_then(|harness| Ok((program_problem(ctx, &resolved.harness)?, harness.values_problem(&tier_key(&unit, tier), &resolved.model, resolved.reasoning.as_deref())))) {
        Ok((program, values)) => problems.extend(program.into_iter().chain(values)),
        Err(SessionError::Engine(error)) => return Err(error.into()),
        Err(error) => problems.push(error.to_string()),
    }
    Ok(Some(Values { harness: resolved.harness, model: Some(resolved.model), reasoning: resolved.reasoning }))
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
    if let Some(row) = &plan.fork {
        return Ok(Chosen::Fork(row.clone()));
    }
    let name = &plan.name.full;
    let records = records_of(ctx)?;
    let Some(row) = records.named(&plan.pm.task, name).cloned() else { return Ok(Chosen::Start(None)) };
    let running = (row.harness.as_str(), row.model.as_deref());
    if args.harness.is_some() && !args.new && running != (plan.values.harness.as_str(), plan.values.model.as_deref()) {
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
            // 턴이 실패해 끝난 것도 등록할 세션이 없다.
            Ok(SessionState::Closed | SessionState::Failed(_)) => Ok(Chosen::Start(Some(row))),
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

/// 라운드를 열고, 넘기는 일의 라운드에는 넘긴 줄을 적어(앞 세션이 쓴 글과 함께) 한 번에 올린다. 티켓 차례의 `<티켓>/<파일>` 이다. 올리지
/// 못하면 연 라운드도 넘긴 줄도 없다.
fn open_rounds(ctx: &Ctx, plan: &Plan) -> Result<Vec<String>, PmError> {
    let opened = plan.tickets.iter().any(|ticket| matches!(ticket.round, PlannedRound::Open { .. }));
    if opened || !plan.handovers.is_empty() {
        let at = now_local(ctx.clock)?;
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
            add_handover_lines(ctx, plan, edits, &at, true)?;
            Ok(Planned::Go { message: format!("session assign {} {}", plan.name.full, plan.target), done: () })
        })?;
        recorded.unwrap_or_else(|_| unreachable!("멈추지 않는 plan 이다"));
    }
    Ok(plan.tickets.iter().map(|ticket| match &ticket.round { PlannedRound::Continue(round) | PlannedRound::Open { round, .. } => round.clone() }).collect())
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

fn file_name(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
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
fn record_work(ctx: &Ctx, plan: &Plan, chosen: &Chosen, rounds: &[String]) -> Result<Recorded, PmError> {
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
    let clustered = plan.name.role == SessionRole::CodeReviewer || plan.by_cluster();
    edit_records(&ctx.home, |records| {
        // 이름의 번호는 이 안에서 정해 함께 나눈 둘이 겹치지 않는다.
        let name = &match chosen {
            Chosen::Fork(row) => fork_name(records, task, &row.name),
            _ => plan.name.full.clone(),
        };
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
        for (ticket, round) in plan.tickets.iter().zip(rounds) {
            if let Some(work) = row.work.iter_mut().find(|work| moved.iter().any(|moved| moved.work.ticket.as_ref() == Some(&ticket.id)) && work.ticket.as_ref() == Some(&ticket.id)) {
                (work.message, work.since, work.notice) = (mail.n, since.clone(), None);
                (work.module, work.covers) = (plan.module.clone(), plan.covers.clone());
                continue;
            }
            row.work.push(Work {
                ticket: Some(ticket.id.clone()),
                cluster: clustered.then(|| plan.cluster.clone()),
                slot: Some(plan.slot.clone()),
                round: Some(round.clone()),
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
        role: plan.name.role.as_str().to_string(),
        module: plan.module.clone(),
        covers: plan.covers.clone(),
        slot: None,
        round: None,
        approved: None,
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
        Ok(()) => launch_session(ctx, plan, chosen, recorded, launch)?,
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
fn launch_session(ctx: &Ctx, plan: &Plan, chosen: &Chosen, recorded: &Recorded, launch: &Launch) -> Result<Result<(), SessionError>, PmError> {
    let row = &recorded.row;
    let harness = match harness_for(ctx, &row.harness) {
        Ok(harness) => harness,
        Err(error) => return Ok(Err(error)),
    };
    let from = if let Chosen::Fork(from) = chosen { Some(from) } else { None };
    if harness.can(row).delivery != Delivery::ByWatcher {
        return Ok(harness.start(launch, from, &first_line(&row.name, &plan.pm.task)).map(drop));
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

fn running_model(ctx: &Ctx, row: &SessionRow) -> Result<Option<String>, PmError> {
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
    if !reached && recorded.launch.is_some() {
        return Ok(());
    }
    ctx.out.line(&format!("맡김: {} ← {} ({}, 메시지 {})", recorded.row.name, plan.target, plan.scale, recorded.message));
    for (handover, moved) in plan.handovers.iter().zip(&recorded.moved) {
        ctx.out.line(&format!("넘김: {} {} → {} (이어받은 파일 {}개)", handover.ticket, handover.from.name, recorded.row.name, moved.files.len()));
    }
    for round in rounds {
        ctx.out.line(&format!("  라운드 {}", round_shown(ctx, round)));
    }
    ctx.out.line(&format!("  슬롯 {} (묶음 {})", plan.slot, plan.cluster));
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
    for notice in &plan.notices {
        ctx.out.line(notice);
    }
    if reached {
        ctx.out.line("결과나 문제는 메시지로 온다.");
    }
    Ok(())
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

/// 닫은 묶음의 티켓 `live` 에 적힌 배운 점을, 커밋한 파일을 담은 문서를 고칠 세션에 맡긴다. 돌려주는 것은 낼 줄이다. 맡기지 못한 것은 라운드에 남아 있고
/// 그 자리를 줄로 알린다.
pub(crate) fn assign_lessons(ctx: &Ctx, task: &str, live: &[String], repo: Option<&str>, tree: &Path, interrupted: &dyn Fn() -> bool) -> Result<Vec<String>, PmError> {
    let (learned, wrong) = learned_in(ctx, live, tree)?;
    let (mut lines, mut receivers) = (Vec::new(), Vec::<(String, Vec<DocLessons>)>::new());
    if !wrong.is_empty() {
        let count: usize = wrong.iter().map(|(_, count)| count).sum();
        let reviews: Vec<&str> = wrong.iter().map(|(review, _)| review.as_str()).collect();
        lines.push(format!("리뷰가 틀렸다고 적어 맡기지 않은 배운 점 {count}건: {}", reviews.join(", ")));
    }
    let Some(repo) = repo else {
        lines.extend(learned.iter().map(|round| {
            format!("배운 점 {}건은 작업 트리가 대여한 슬롯이 아니라 맡길 문서를 정하지 못했다. {} 에 남아 있다", round.lessons.len(), round.round())
        }));
        return Ok(lines);
    };
    let pages = load_pages(&domain_dir(&ctx.home), ctx.out)?;
    let modules = module_docs(&ctx.home)?;
    let docs = DocCtx::new(&ctx.home, ctx.env, ctx.out, ctx.git);
    for round in &learned {
        let files: Vec<RepoPath> = round.files.iter().cloned().map(RepoPath::Plain).collect();
        let found = pages_for_work(&docs, &files, repo, tree, &pages)?;
        let (count, at) = (round.lessons.len(), round.round());
        if round.files.is_empty() {
            lines.push(format!("배운 점 {count}건은 커밋한 파일이 없어 맡길 문서를 정하지 못했다. {at} 에 남아 있다"));
        } else if found.is_empty() {
            lines.push(format!("담은 문서가 없는 파일: {} (배운 점 {count}건은 {at} 에 남아 있다)", round.files.join(", ")));
        }
        for page in found {
            let doc = page_shown(&ctx.home, page);
            let name = match modules.docs.iter().find(|module| module.path == doc) {
                Some(module) if module.qa => SessionRole::Qa.as_str().to_string(),
                Some(module) => format!("{}-{}", SessionRole::Developer.as_str(), module.name),
                None => SessionRole::Developer.as_str().to_string(),
            };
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
            // 한 번으로 끝난 리뷰에는 대조가 없다.
            let checks = read_lesson_checks(&review.text, &lesson_counts(&ticket, &review.file_name)).unwrap_or_default();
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
    let args = AssignArgs { name: name.full.clone(), rest: Vec::new(), harness: None, model: None, new: false, fork: false };
    let mut problems = Vec::new();
    let values = plan_launch(ctx, &args, &name, &mut problems)?;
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
        name,
        slot: String::new(),
        cluster: String::new(),
        cluster_record: None,
        target: items.iter().map(|item| item.doc.as_str()).collect::<Vec<_>>().join(" "),
        scale: String::new(),
        tickets: Vec::new(),
        handovers: Vec::new(),
        fork: None,
        values,
        covers,
        notices: Vec::new(),
        docs: items.iter().map(|item| item.doc.clone()).collect(),
        doc_tickets,
        text: lessons_text(items),
    };
    let chosen = choose_session(ctx, &args, &plan)?;
    let recorded = record_work(ctx, &plan, &chosen, &[])?;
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
