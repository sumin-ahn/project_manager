//! 맡기기의 확인. 대상, 앞 조건, 작업 폴더, 세션의 값, 라운드의 빈 양식 (ADR-0116).
//!
//! 걸린 것은 모두 모아 한 번에 내고 아무것도 쓰지 않는다. 초안과 열린 티켓은 맡기는 커밋이 함께 올리고 잡으므로 여기서 그 확인도 한다.

use crate::board_new::promote_problems;
use crate::board_regression::blocked_lines;
use crate::board_ticket::claim_problems;
use crate::session_assign::running_model;
use crate::session_cmd::{change_range, is_submitted, readable_rejections, stop, stop_if_any};
use pm_core::conf_schema::developer_unit;
use pm_core::design_rules::DesignGap;
use pm_core::doc_pages::path_matches_covers;
use pm_core::exit::{EngineError, PmError};
use pm_core::module_rules::{holders, only_module, overlaps, DocProblem, ModuleDoc};
use pm_core::regression_rules::Verdict;
use pm_core::review_state::{has_reviewed, open_reviews_to_confirm, review_engine_error, PM_DIRECT_TIER};
use pm_core::round_form::{render_round_form, RoundForm, RoundFormError};
use pm_core::round_rules::Round;
use pm_core::session_rules::{message_text_problem, name_for_tickets, parse_session_name, submit_records, SessionName, SessionRole};
use pm_core::verify_rules::set_commands;
use pm_core::worktree_records::{Lease, SessionRow, Waiting, Work};
use pm_infra::branch_checkout::plan_switch;
use pm_infra::clock::today_local;
use pm_infra::cluster_store::{cluster_field, cluster_live_members, find_code_tree, BRANCH_KEY};
use pm_infra::ctx::Ctx;
use pm_infra::delegate_config::{resolve_delegate, tier_key};
use pm_infra::doc_page_store::module_docs;
use pm_infra::finish_git::{current_branch, git_in_progress};
use pm_infra::halted::{halted, halted_text};
use pm_infra::worktree_git::SlotGit;
use pm_infra::fs::lock_is_held;
use pm_infra::git::{called_process_error, BOARD_GIT_TIMEOUT};
use pm_infra::lease_store::{identity_tag, read_lease_rows_once, LeaseRows};
use pm_infra::paths::{resolve_lenient, slot_lock_file, slot_path, tickets_dir};
use pm_infra::pool_store::Records;
use pm_infra::record_push::{shared_tickets, SharedTickets};
use pm_infra::regression::{judged, subject, NoSubject, Subject};
use pm_infra::repo_files::{list_repo_owned_files, RepoFileMode};
use pm_infra::round_store::next_round_path;
use pm_infra::session_board::{open_work, records_of, ticket_files, TicketFacts};
use pm_infra::session_commit::slot_changes;
use pm_infra::session_harness::{harness_for, program_problem, Delivery, SessionError, SessionState};
use pm_infra::stores::local_config;
use pm_infra::submitted_commits::{cluster_submitted, loose_commits, LooseCommit};
use pm_infra::ticket_store::{all_clusters_strict, load_cluster, load_error, load_ticket};
use pm_infra::verification::resolve;
use pm_infra::worktree_pool::{slot_in_use, slot_worktree, SlotOpError};
use pm_pycompat::pyyaml::Value;
use std::path::Path;

/// 알림 한 줄에 이름을 적는 파일 수.
const SHOWN_FILES: usize = 3;
pub(crate) const DRAFT: &str = "draft";
pub(crate) const CLAIMED: &str = "claimed";
/// 대여 줄의 상태와 역할.
const LEASED: &str = "leased";
const ROLE_WORK: &str = "work";

/// 맡길 것.
pub(crate) struct Request {
    pub name: String,
    /// 티켓들이나 묶음.
    pub targets: Vec<String>,
    pub text: String,
    /// 이름이 `developer` 면 설계를, `code-reviewer` 면 설계의 리뷰를 맡긴다.
    pub design: bool,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub new: bool,
    pub fork: bool,
    /// 사용자가 실제 환경 시험을 허락한 저장소.
    pub user_ack: Option<String>,
}

/// 맡기는 일의 종류.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Develop,
    Design,
    DesignReview,
    Review,
    Qa,
    Research,
}

impl Kind {
    pub(crate) fn of(name: &SessionName, design: bool) -> Result<Kind, String> {
        Ok(match (name.role, design) {
            (SessionRole::Pm, _) => return Err("PM 에게는 맡기지 않는다. 맡을 이름은 developer, architect, code-reviewer, qa, researcher 다".into()),
            (SessionRole::Developer, false) => Kind::Develop,
            (SessionRole::Developer, true) | (SessionRole::Architect, false) => Kind::Design,
            (SessionRole::CodeReviewer, false) => Kind::Review,
            (SessionRole::CodeReviewer, true) => Kind::DesignReview,
            (SessionRole::Qa, false) => Kind::Qa,
            (SessionRole::Researcher, false) => Kind::Research,
            (_, true) => return Err("`--design` 은 developer 와 code-reviewer 에만 준다. 설계만 하는 세션의 이름은 architect 다".into()),
        })
    }

    /// 라운드와 일에 적는 역할.
    pub(crate) fn role(self) -> SessionRole {
        match self {
            Kind::Develop => SessionRole::Developer,
            Kind::Design => SessionRole::Architect,
            Kind::DesignReview | Kind::Review => SessionRole::CodeReviewer,
            Kind::Qa => SessionRole::Qa,
            Kind::Research => SessionRole::Researcher,
        }
    }

    fn reviews(self) -> bool {
        self.role() == SessionRole::CodeReviewer
    }

    /// 초안을 올리고, 잡고, 작업 폴더를 고르는 일인가.
    fn prepares(self) -> bool {
        matches!(self, Kind::Develop | Kind::Design | Kind::DesignReview)
    }
}

/// 맡길 티켓 하나와 쓸 라운드.
pub(crate) struct PlannedTicket {
    pub id: String,
    /// 확인할 때 본 것.
    pub facts: TicketFacts,
    /// 이 티켓에 라운드를 낸 세션들의 이름.
    pub submitted_by: Vec<String>,
    pub round: PlannedRound,
}

pub(crate) enum PlannedRound {
    /// 제출하지 않은 라운드를 이어 쓴다.
    Continue(String),
    /// 확인할 때 만든 빈 양식으로 새 라운드를 연다.
    Open { round: String, form: String },
}

/// 다른 이름의 세션에서 넘겨받을 구현 일. 라운드는 이어 쓴다.
pub(crate) struct Handover {
    pub from: SessionRow,
    pub ticket: String,
    pub round: String,
}

/// 티켓을 잡을 때 적는 것.
pub(crate) struct Claim {
    pub assignee: String,
    /// 묶음 브랜치의 끝.
    pub rev: String,
}

/// 새로 띄울 때 쓰는 하네스, 모델, 추론.
pub(crate) struct Values {
    pub harness: String,
    pub model: Option<String>,
    pub reasoning: Option<String>,
}

/// 확인의 결과.
pub(crate) struct Plan {
    pub pm: SessionRow,
    pub name: SessionName,
    pub role: SessionRole,
    /// 일할 슬롯. 조사와 문서의 일에는 없다.
    pub slot: Option<String>,
    /// 올린 뒤 그 슬롯을 바꿀 브랜치.
    pub switch: Option<String>,
    pub cluster: String,
    /// 확인할 때 본 묶음 기록.
    pub cluster_record: Option<Value>,
    /// 일에 묶음을 적는가.
    pub clustered: bool,
    /// 출력 첫 줄의 대상과 난이도.
    pub target: String,
    pub scale: String,
    pub tickets: Vec<PlannedTicket>,
    /// 초안이나 열린 티켓이 있을 때만 있다.
    pub claim: Option<Claim>,
    pub handovers: Vec<Handover>,
    /// `--fork` 로 대화를 나눌 원래 세션.
    pub fork: Option<SessionRow>,
    pub values: Values,
    /// 맡는 모듈의 이름과 고칠 수 있는 파일의 글롭. 범용 Developer 와 리뷰는 비어 있다.
    pub module: Option<String>,
    pub covers: Vec<String>,
    /// 구현을 보는 리뷰면 시험할 것과 그 판정(통과, 시험 없음, 기록 없음).
    pub full_tests: Option<(Subject, Verdict)>,
    /// 묶음 브랜치에 있는, 제출을 거치지 않은 커밋.
    pub unsubmitted: Vec<LooseCommit>,
    /// 사용자가 실제 환경 시험을 허락했다.
    pub approved: bool,
    /// PM 이 고를 때 볼 사실.
    pub notices: Vec<String>,
    /// 티켓이 아니라 PM 홈의 문서들을 맡기는 것이면 그 경로와, 편지에 적을 티켓들.
    pub docs: Vec<String>,
    pub doc_tickets: Vec<String>,
    pub text: String,
}

/// 걸린 것을 모두 모아 한 번에 거절한다. 아무것도 쓰지 않는다. `waited` 는 이 맡기기를 부른 기다리던 리뷰다.
pub(crate) fn plan_assign(ctx: &Ctx, pm: &SessionRow, request: &Request, waited: Option<&Waiting>) -> Result<Plan, PmError> {
    let mut problems: Vec<String> = message_text_problem(&request.text).into_iter().collect();
    let name = parse_session_name(&request.name).and_then(|name| Ok((Kind::of(&name, request.design)?, name)));
    let (kind, name) = match name {
        Ok(found) if problems.is_empty() => found,
        found => {
            problems.extend(found.err());
            return Err(stop_all(&problems));
        }
    };
    let records = records_of(ctx)?;
    let task = pm.task.as_str();
    let (tickets, cluster) = target_tickets(ctx, task, kind, &name, &request.targets, &mut problems)?;
    let leases = read_lease_rows_once(&ctx.home).map_err(EngineError::from)?;
    if !tickets.is_empty() {
        let shared = shared_tickets(ctx)?;
        for ticket in &tickets {
            problems.extend(ticket_problems(ctx, &shared, &leases, task, kind, ticket)?);
        }
    }
    let mut chosen = name.clone();
    if name.role == SessionRole::Developer {
        let tiers: Vec<(String, Option<String>)> = tickets.iter().map(|ticket| (ticket.id.clone(), ticket.tier.clone())).collect();
        match name_for_tickets(&name, &tiers) {
            Ok(picked) => chosen = picked,
            Err(found) => problems.extend(found),
        }
    }
    let handovers = if kind == Kind::Develop { plan_handovers(ctx, &records, task, &chosen, &tickets, &mut problems)? } else { Vec::new() };
    if request.fork && !handovers.is_empty() {
        problems.push("하던 일을 넘기는 것과 `--fork` 는 함께 하지 않는다. `--fork` 없이 맡긴다".into());
    }
    problems.extend(open_work_problems(&records, task, kind, &chosen.full, &tickets, &cluster, &handovers));
    if kind != Kind::Research && waited.is_none() {
        problems.extend(waiting_problem(&records, task, &cluster, kind.reviews().then_some(&chosen.full)));
    }
    let (slot, switch) = match kind {
        Kind::Research => (None, None),
        _ if cluster.is_empty() => (None, None),
        kind if kind.prepares() => choose_slot(ctx, &records, task, &cluster, &tickets, &mut problems)?.map_or((None, None), |(slot, switch)| (Some(slot), switch)),
        _ => (held_slot(ctx, &records, task, &cluster, &mut problems)?, None),
    };
    let halted = slot.as_deref().map(|slot| halted_problem(ctx, slot, kind)).transpose()?;
    let solves = matches!(halted, Some(SlotState::Solving));
    if let Some(SlotState::Blocked(problem)) = halted {
        problems.push(problem);
    }
    if let Some(repo) = &request.user_ack {
        match kind {
            Kind::Qa => problems.extend(ack_problem(&records, slot.as_deref(), repo)),
            _ => problems.push("`--user-ack` 는 `qa` 에게 실제 환경 시험을 맡길 때만 쓴다".into()),
        }
    }
    if let (Some(slot), Kind::Develop) = (&slot, kind) {
        problems.extend(verify_problem(ctx, &records, slot)?);
    }
    let (mut full_tests, mut unsubmitted) = (None, Vec::new());
    if let (Some(slot), Kind::Review) = (&slot, kind) {
        problems.extend(review_problems(ctx, &records, task, slot, &tickets)?);
        match subject(ctx, &slot_path(&ctx.home, slot), "HEAD")? {
            Ok(subject) => {
                let verdict = judged(ctx, &subject)?;
                if matches!(verdict, Verdict::Failed(_)) {
                    problems.push(blocked_lines(&subject, &verdict).join("\n  "));
                }
                full_tests = Some((subject, verdict));
            }
            Err(NoSubject::NotATarget) => problems.push(format!("{slot} 의 저장소가 등록되어 있지 않다")),
            Err(NoSubject::Refused(reason)) => problems.push(reason),
        }
        match unsubmitted_commits(ctx, &cluster, &slot_path(&ctx.home, slot))? {
            Ok(found) => unsubmitted = found,
            Err(problem) => problems.push(problem),
        }
    }
    let place = match &slot {
        Some(slot) if matches!(name.role, SessionRole::Developer | SessionRole::Qa) => plan_modules(ctx, &records, task, &chosen, kind, slot, &tickets, &mut problems)?,
        _ => ModulePlan::default(),
    };
    let fork = if request.fork { plan_fork(ctx, request, &records, task, &name, &chosen, &mut problems)? } else { None };
    let values = if request.fork { fork.as_ref().map(|row| fork_values(ctx, row, &mut problems)).transpose()? } else { plan_launch(ctx, request.harness.as_deref(), request.model.as_deref(), &chosen, &mut problems)? };
    let mut planned = Vec::new();
    // 다른 세션이 쓰는 중인 라운드.
    let taken: Vec<&str> = records.sessions.iter().filter(|row| row.name != chosen.full).flat_map(|row| &row.work).filter_map(|work| work.round.as_deref()).collect();
    for ticket in &tickets {
        let round = match plan_round(ctx, kind.role().as_str(), &chosen.full, ticket, solves, &taken)? {
            Ok(round) => round,
            Err(problem) => {
                problems.push(problem);
                continue;
            }
        };
        if kind == Kind::Develop && !solves {
            // 리뷰하는 중인 티켓은 `open_work_problems` 가 기다리라고 한다. 리뷰를 또 맡기라고 하지 않는다.
            let reviewing = open_work(&records, task).any(|(_, work)| work.ticket.as_ref() == Some(&ticket.id) && work.role == SessionRole::CodeReviewer.as_str());
            problems.extend(gap_problem(ticket)?.filter(|_| !reviewing));
        }
        let submitted_by = ticket.rounds.iter().flat_map(|round| submit_records(&round.text)).map(|record| record.by).collect();
        planned.push(PlannedTicket { id: ticket.id.clone(), facts: ticket.clone(), submitted_by, round });
    }
    let claim = match &slot {
        Some(slot) if kind.prepares() && tickets.iter().any(|ticket| ticket.status != CLAIMED) => Some(plan_claim(ctx, task, &cluster, slot)?),
        _ => None,
    };
    let mut seen: Vec<String> = Vec::new();
    problems.retain(|problem| !seen.contains(problem) && { seen.push(problem.clone()); true });
    stop_if_any(&problems)?;
    let target = if kind == Kind::Review { cluster.clone() } else { request.targets.join(" ") };
    let count = format!("티켓 {}건", planned.len());
    Ok(Plan {
        pm: pm.clone(),
        role: kind.role(),
        slot,
        switch,
        clustered: target == cluster && kind != Kind::DesignReview,
        target,
        scale: match kind {
            Kind::Develop => format!("tier: {}", if chosen.hard { "hard" } else { "normal" }),
            Kind::Design => format!("설계, {count}"),
            Kind::DesignReview => format!("설계 리뷰, {count}"),
            Kind::Research => format!("조사, {count}"),
            Kind::Review | Kind::Qa => count,
        },
        cluster_record: load_cluster(&ctx.home, &cluster, ctx.out)?,
        cluster,
        name: chosen,
        tickets: planned,
        claim,
        handovers,
        fork,
        values: values.expect("걸린 것이 없으면 하네스와 모델이 있다"),
        module: place.module,
        covers: place.covers,
        full_tests,
        unsubmitted,
        approved: request.user_ack.is_some(),
        notices: place.notices,
        docs: Vec::new(),
        doc_tickets: Vec::new(),
        text: request.text.clone(),
    })
}

/// 이 티켓을 맡길 수 없는 까닭들. 초안은 승격의, 초안과 열린 티켓은 잡기의 확인을 함께 본다.
fn ticket_problems(ctx: &Ctx, tickets: &SharedTickets, leases: &LeaseRows, task: &str, kind: Kind, ticket: &TicketFacts) -> Result<Vec<String>, PmError> {
    let named = |problem: &str| {
        let problem = problem.strip_prefix("멈춤: ").unwrap_or(problem);
        if problem.contains(&ticket.id) { problem.to_string() } else { format!("{}: {problem}", ticket.id) }
    };
    let shared = tickets.require(ctx, &ticket.id)?.err().map(|problem| named(&problem));
    if kind == Kind::Research {
        return Ok(shared.into_iter().collect());
    }
    if let Some(problem) = ticket.assign_problem(ctx, task)? {
        return Ok(vec![problem]);
    }
    if ticket.status == CLAIMED {
        return Ok(shared.into_iter().collect());
    }
    if !kind.prepares() {
        if let Some(gap) = gap_problem(ticket)? {
            return Ok(vec![gap]);
        }
        if ticket.last_submitted(SessionRole::Developer.as_str()).is_some() {
            return Ok(vec![format!("{} 를 잡지 않았다 ({}). `pm board claim {} --task {task}` 뒤에 맡긴다", ticket.id, ticket.status, ticket.id)]);
        }
        return Ok(vec![format!("{} 를 아직 맡기지 않았다 ({}). 구현을 먼저 맡긴다: `pm session assign developer {} '<글>'`", ticket.id, ticket.status, ticket.id)]);
    }
    let mut problems = Vec::new();
    if ticket.status == DRAFT {
        let (_, body) = load_ticket(&ticket.path).map_err(load_error)?;
        let found = promote_problems(ctx, leases, &ticket.id, ticket.front(), &body)?;
        for issue in &found.advisories {
            ctx.out.err_line(&format!("알림: {}: {}", ticket.id, issue.detail));
        }
        let unfilled: Vec<&str> = found.unfilled.iter().map(|issue| issue.detail.as_str()).collect();
        if !unfilled.is_empty() {
            problems.push(format!("{} 의 본문을 채운다: {}", ticket.id, unfilled.join("; ")));
        }
        problems.extend(found.binding.as_deref().map(named));
    }
    problems.extend(claim_problems(ctx, tickets, &ticket.id, ticket.front())?.iter().map(|problem| named(problem)));
    Ok(problems)
}

/// 구현 앞에 남은 설계나 설계 리뷰.
pub(crate) fn gap_problem(ticket: &TicketFacts) -> Result<Option<String>, PmError> {
    let id = &ticket.id;
    let gap = match ticket.design_gap()? {
        Ok(Some(gap)) => gap,
        Ok(None) => return Ok(None),
        Err(problem) => return Ok(Some(problem)),
    };
    let file = |ordinal: u64| ticket.rounds.iter().find(|round| round.ordinal == ordinal).map_or("", |round| round.file_name.as_str());
    Ok(Some(match gap {
        DesignGap::NoDesign => format!("{id} 에 설계 라운드가 없다 (design: required). 먼저 맡긴다: `pm session assign architect {id} '<글>'`"),
        DesignGap::NotReviewed { design } => {
            let (left, name) = ticket.unsent_design_review().map_or((String::new(), SessionRole::CodeReviewer.as_str().to_string()), |(round, name)| (format!(" ({} 를 내지 않음)", round.file_name), name));
            format!("{id} 의 설계({})를 아직 리뷰하지 않았다{left}: `pm session assign {name} {id} --design '<글>'`", file(design))
        }
        DesignGap::Reopened { review } if !ticket.repeated_at(review)?.is_empty() => format!(
            "{id} 의 지적 {} 이 두 번 이어 풀리지 않았다({}). 설계를 다시 맡긴다: `pm session assign architect {id} '<글>'`",
            ticket.repeated_at(review)?.join(", "),
            file(review)
        ),
        DesignGap::Reopened { review } => format!("{id} 의 리뷰({})에서 받아들인 설계 지적이 남아 있다. 설계를 다시 맡긴다: `pm session assign architect {id} '<글>'`", file(review)),
    }))
}

fn plan_claim(ctx: &Ctx, task: &str, cluster: &str, slot: &str) -> Result<Claim, PmError> {
    let branch = cluster_field(&ctx.home, cluster, BRANCH_KEY, ctx.out)?.unwrap_or_default();
    let tree = slot_path(&ctx.home, slot);
    let args = ["rev-parse", "--verify", &format!("refs/heads/{branch}^{{commit}}")];
    let found = ctx.git.run(&tree, &args, &[], Some(BOARD_GIT_TIMEOUT)).map_err(EngineError::from)?;
    if found.code != 0 {
        return Err(called_process_error(&tree, &args, &found).into());
    }
    let assignee = identity_tag(&ctx.home, ctx.env, ctx.git, Some(task), None)?.expect("task 가 있으면 소유 표기가 있다");
    Ok(Claim { assignee, rev: found.stdout.trim().to_string() })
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
#[allow(clippy::too_many_arguments)]
fn plan_modules(ctx: &Ctx, records: &Records, task: &str, name: &SessionName, kind: Kind, slot: &str, tickets: &[TicketFacts], problems: &mut Vec<String>) -> Result<ModulePlan, PmError> {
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
        let mut modules: Vec<&str> = files.iter().flat_map(|file| holders(&found.docs, repo, file)).filter(|doc| !doc.qa).map(|doc| doc.name.as_str()).collect();
        modules.sort_unstable();
        modules.dedup();
        if kind == Kind::Design && modules.len() > 1 {
            plan.notices.push(format!("알림: 고칠 파일이 모듈 여럿에 든다 ({}). 설계는 architect 에게 맡길 수 있다", modules.join(", ")));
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

/// 대상의 티켓들과 그 묶음. 구현, 구현하는 세션의 설계, 조사는 티켓으로, 구현의 리뷰는 묶음으로(티켓이 하나인 묶음이면 티켓 번호로도), 나머지는 어느 쪽으로나
/// 맡긴다.
fn target_tickets(ctx: &Ctx, task: &str, kind: Kind, name: &SessionName, targets: &[String], problems: &mut Vec<String>) -> Result<(Vec<TicketFacts>, String), PmError> {
    let only_tickets = name.role == SessionRole::Developer || kind == Kind::Research;
    if only_tickets || (kind != Kind::Review && targets.iter().all(|target| target.starts_with("T-"))) {
        return named_tickets(ctx, kind, targets, problems);
    }
    let what = match kind {
        Kind::Review => "리뷰",
        Kind::DesignReview => "설계 리뷰",
        Kind::Design => "설계",
        _ => "QA",
    };
    let [target] = targets else {
        problems.push(format!("{what}는 {}", if kind == Kind::Review { "묶음 하나씩 맡긴다" } else { "티켓들이나 묶음 하나로 맡긴다" }));
        return Ok((Vec::new(), String::new()));
    };
    let mut found: Vec<TicketFacts> = Vec::new();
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
        match TicketFacts::load(ctx, member)? {
            Ok(ticket) => found.push(ticket),
            Err(problem) => problems.push(problem),
        }
    }
    Ok((members_to_assign(kind, what, task, &cluster, found, problems)?, cluster))
}

/// 묶음의 티켓들 가운데 이 일을 맡길 것.
pub(crate) fn members_to_assign(kind: Kind, what: &str, task: &str, cluster: &str, mut found: Vec<TicketFacts>, problems: &mut Vec<String>) -> Result<Vec<TicketFacts>, PmError> {
    // PM 이 직접 고치는 티켓이 맡긴 티켓과 섞였으면, 앞서 한 리뷰가 끝나지 않은 것에만 라운드를 연다. 나머지의 변경은 범위의 diff 에 함께 보인다. 모두 PM 이 직접 고쳤으면 리뷰는 맡길 수 있다.
    let loaded = found.len();
    let direct = |ticket: &TicketFacts| ticket.tier.as_deref() == Some(PM_DIRECT_TIER);
    if kind != Kind::Review || !found.iter().all(direct) {
        let mut kept = Vec::new();
        for ticket in found {
            if !direct(&ticket) || (kind == Kind::Review && ticket.review_left()?) {
                kept.push(ticket);
            }
        }
        found = kept;
    }
    if loaded > 0 && found.is_empty() {
        problems.push(format!("묶음 {cluster} 에 {what}를 맡길 티켓이 없다. 모두 PM 이 직접 고치는 티켓(pm-direct)이다. 고친 것을 `pm session submit <티켓> '<글>'` 로 낸 뒤 `pm finish --cluster {cluster} --task {task} --why '<까닭>'` 로 종결한다"));
        return Ok(found);
    }
    let wanted = |ticket: &TicketFacts| -> Result<bool, PmError> {
        Ok(match kind {
            Kind::Design => matches!(ticket.design_gap()?, Err(_) | Ok(Some(DesignGap::NoDesign | DesignGap::Reopened { .. }))),
            Kind::DesignReview => ticket.design_to_review().is_some(),
            _ => true,
        })
    };
    let loaded = found.len();
    let mut kept = Vec::new();
    for ticket in found {
        if wanted(&ticket)? {
            kept.push(ticket);
        }
    }
    if loaded > 0 && kept.is_empty() {
        problems.push(match kind {
            Kind::Design => format!("묶음 {cluster} 에 설계를 맡길 티켓이 없다. 설계가 필요한 티켓은 머리말의 design 이 required 다. 그래도 맡기려면 티켓 번호를 적는다"),
            _ => format!("묶음 {cluster} 에 리뷰를 기다리는 설계가 없다"),
        });
    }
    Ok(kept)
}

/// 설계의 리뷰를 맡겼는데 볼 설계가 없는 까닭.
pub(crate) fn no_design_problem(kind: Kind, ticket: &TicketFacts) -> Option<String> {
    let id = &ticket.id;
    (kind == Kind::DesignReview && ticket.design_to_review().is_none()).then(|| format!("{id} 에 리뷰를 기다리는 설계가 없다. 설계를 먼저 맡긴다: `pm session assign architect {id} '<글>'`"))
}

/// 번호로 적은 티켓들. 한 묶음의 것이어야 한다.
fn named_tickets(ctx: &Ctx, kind: Kind, targets: &[String], problems: &mut Vec<String>) -> Result<(Vec<TicketFacts>, String), PmError> {
    let mut found: Vec<TicketFacts> = Vec::new();
    for target in targets {
        if !target.starts_with("T-") {
            problems.push(format!("{target}: {} 티켓 번호로 맡긴다", if kind == Kind::Research { "조사는" } else { "이 세션의 일은" }));
            continue;
        }
        match TicketFacts::load(ctx, target)? {
            Ok(_) if found.iter().any(|ticket| ticket.id == *target) => problems.push(format!("{target} 를 두 번 적었다")),
            Ok(ticket) => {
                problems.extend(no_design_problem(kind, &ticket));
                found.push(ticket);
            }
            Err(problem) => problems.push(problem),
        }
    }
    if kind == Kind::Research && targets.len() != 1 {
        problems.push("조사는 티켓 하나씩 맡긴다".into());
    }
    let clusters: Vec<&str> = found.iter().map(|ticket| ticket.cluster.as_str()).collect();
    if clusters.windows(2).any(|pair| pair[0] != pair[1]) {
        problems.push(format!("한 번에 맡긴 티켓의 묶음이 다르다 ({}). 묶음마다 나눠 맡긴다", clusters.join(", ")));
    }
    let cluster = clusters.first().map(|cluster| cluster.to_string()).unwrap_or_default();
    Ok((found, cluster))
}

/// 다른 이름의 세션이 하던 이 티켓들의 구현 일. 앞 세션이 쉬고 있고 그 슬롯에서 맡은 일이 그 하나일 때만 넘긴다.
fn plan_handovers(ctx: &Ctx, records: &Records, task: &str, name: &SessionName, tickets: &[TicketFacts], problems: &mut Vec<String>) -> Result<Vec<Handover>, PmError> {
    let mut found = Vec::new();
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
pub(crate) fn busy_reason(ctx: &Ctx, row: &SessionRow) -> Result<Option<String>, PmError> {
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
fn plan_fork(ctx: &Ctx, request: &Request, records: &Records, task: &str, name: &SessionName, chosen: &SessionName, problems: &mut Vec<String>) -> Result<Option<SessionRow>, PmError> {
    let plain = format!("`pm session assign {} {} '<글>'`", name.full, request.targets.join(" "));
    if request.new || request.harness.is_some() || request.model.is_some() {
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

/// 허락한 저장소가 시험할 슬롯의 저장소와 다르면 그 까닭.
pub(crate) fn ack_problem(records: &Records, slot: Option<&str>, repo: &str) -> Option<String> {
    let lease = records.lease(slot?)?;
    (lease.repo != repo).then(|| format!("`--user-ack` 의 값 {repo} 가 시험할 저장소 {} 와 다르다. 사용자가 허락한 저장소의 이름을 그대로 적는다", lease.repo))
}

/// 겹치는 열린 일. 같은 티켓의 일과, 이 묶음의 구현을 보는 리뷰. 조사는 다른 일과 겹치지 않는다. 넘겨받을 일과, 이름이 다른 두 Reviewer 의 리뷰도 겹치는
/// 것이 아니다.
fn open_work_problems(records: &Records, task: &str, kind: Kind, name: &str, tickets: &[TicketFacts], cluster: &str, handovers: &[Handover]) -> Vec<String> {
    let researcher = SessionRole::Researcher.as_str();
    let mut problems = Vec::new();
    for (row, work) in open_work(records, task).filter(|(_, work)| (work.role == researcher) == (kind == Kind::Research)) {
        if handovers.iter().any(|handover| handover.from.id == row.id && work.ticket.as_ref() == Some(&handover.ticket)) {
            continue;
        }
        if kind.reviews() && work.role == SessionRole::CodeReviewer.as_str() && row.name != name {
            continue;
        }
        let same = work.ticket.as_deref().is_some_and(|id| tickets.iter().any(|ticket| ticket.id == id));
        let reviewing = matches!(kind, Kind::Develop | Kind::Qa) && work.role == SessionRole::CodeReviewer.as_str() && work.cluster.as_deref() == Some(cluster);
        let label = SessionRole::work_label(&work.role);
        if reviewing {
            problems.push(format!("묶음 {cluster} 의 리뷰를 {} 가 하는 중이다. 리뷰가 끝난 뒤 맡긴다", row.name));
        } else if same {
            let hint = dead_hint(row).map(|hint| format!(". {hint}")).unwrap_or_default();
            problems.push(format!("{} 는 {} 가 {label} 하는 중이다. 더 알릴 것은 `pm session send {} '<글>'`{hint}", work.target(), row.name, row.name));
        }
    }
    problems
}

/// 이 묶음의 리뷰가 전체 시험을 기다리면 그 까닭과 거두는 명령. `reviewer` 를 주면 그 이름의 것만 본다.
fn waiting_problem(records: &Records, task: &str, cluster: &str, reviewer: Option<&String>) -> Option<String> {
    let mut waiting = records.leases.iter().filter(|lease| lease.session == task).flat_map(|lease| &lease.waiting);
    let waiting = waiting.find(|waiting| waiting.cluster == cluster && reviewer.is_none_or(|name| waiting.name == *name))?;
    Some(format!("{cluster} 의 리뷰를 맡겨 전체 시험이 도는 중이다. 거두려면 `pm session end {} --force`", waiting.name))
}

/// 묶음 브랜치에 있는, 제출을 거치지 않은 커밋. 범위나 티켓을 읽을 수 없으면 안쪽 `Err` 의 까닭이다.
pub(crate) fn unsubmitted_commits(ctx: &Ctx, cluster: &str, tree: &Path) -> Result<Result<Vec<LooseCommit>, String>, PmError> {
    let range = match change_range(ctx, cluster, tree)? {
        Ok(range) => range,
        Err(problem) => return Ok(Err(problem)),
    };
    let submitted = match cluster_submitted(ctx, cluster)? {
        Ok(submitted) => submitted,
        Err(problem) => return Ok(Err(problem)),
    };
    let (base, branch) = range.split_once("..").expect("범위는 두 끝이다");
    loose_commits(ctx, tree, base, branch, &submitted).map(Ok)
}

/// 아직 등록하지 않은 세션에 붙이는 말. 뜨지 못하고 끝났으면 메시지로는 이어지지 않는다.
pub(crate) fn dead_hint(row: &SessionRow) -> Option<String> {
    row.session.is_empty().then(|| format!("아직 등록하지 않았다. 뜨지 않았으면 `pm session end {} --force` 로 거둔 뒤 다시 맡긴다", row.name))
}

/// 묶음 브랜치를 든 슬롯. 이 task 의 것이어야 한다.
fn held_slot(ctx: &Ctx, records: &Records, task: &str, cluster: &str, problems: &mut Vec<String>) -> Result<Option<String>, PmError> {
    match find_code_tree(&ctx.home, ctx.git, cluster, ctx.out).map_err(EngineError::from)? {
        Ok((tree, _)) => leased_slot(ctx, records, task, cluster, &tree, problems),
        Err(problem) => {
            problems.push(problem);
            Ok(None)
        }
    }
}

fn leased_slot(ctx: &Ctx, records: &Records, task: &str, cluster: &str, tree: &Path, problems: &mut Vec<String>) -> Result<Option<String>, PmError> {
    let tree = resolve_lenient(tree)?;
    let Some(lease) = records.lease_at(&ctx.home, &tree)? else {
        problems.push(format!("묶음 {cluster} 의 브랜치를 든 폴더 {} 가 대여한 슬롯이 아니다. `pm config alloc <저장소> --task {task}` 로 슬롯을 잡는다", tree.display()));
        return Ok(None);
    };
    if lease.session != task {
        problems.push(format!("묶음 브랜치를 든 {} 은 task {task} 의 슬롯이 아니다 ({})", lease.slot, if lease.session.is_empty() { "쉬는 슬롯" } else { &lease.session }));
    }
    Ok(Some(lease.slot.clone()))
}

/// 묶음 브랜치를 든 이 task 의 슬롯. 없으면 그 브랜치로 바꿔 쓸 슬롯이고, 둘째 값이 바꿀 브랜치다.
fn choose_slot(ctx: &Ctx, records: &Records, task: &str, cluster: &str, tickets: &[TicketFacts], problems: &mut Vec<String>) -> Result<Option<(String, Option<String>)>, PmError> {
    let Some(branch) = cluster_field(&ctx.home, cluster, BRANCH_KEY, ctx.out)? else {
        let ids: Vec<&str> = tickets.iter().map(|ticket| ticket.id.as_str()).collect();
        problems.push(format!("묶음 {cluster} 에 브랜치가 없다: `pm board cluster new <묶음 이름> --tickets {} --task {task}`", ids.join(",")));
        return Ok(None);
    };
    if let Ok((tree, _)) = find_code_tree(&ctx.home, ctx.git, cluster, ctx.out).map_err(EngineError::from)? {
        return Ok(leased_slot(ctx, records, task, cluster, &tree, problems)?.map(|slot| (slot, None)));
    }
    let clusters: Vec<Value> = all_clusters_strict(&ctx.home, ctx.out)?.map_err(stop)?.into_iter().filter(|record| record.get("status").and_then(Value::as_str) != Some("closed")).collect();
    let of_open = |key: &str, branch: &str| clusters.iter().any(|record| record.get(key).and_then(Value::as_str) == Some(branch));
    let mut leases: Vec<&Lease> = records.leases.iter().filter(|lease| lease.session == task && lease.state == LEASED && lease.role == ROLE_WORK).collect();
    leases.sort_by_key(|lease| (lease.slot.rsplit_once('_').and_then(|(_, number)| number.parse::<u64>().ok()), lease.slot.clone()));
    let (mut free, mut reasons) = (Vec::new(), Vec::new());
    for lease in &leases {
        let current = match slot_worktree(ctx, &lease.slot).map_err(slot_error)? {
            Some(tree) => current_branch(ctx.git, &tree).map_err(EngineError::from)?,
            None => None,
        };
        let holds_base = current.as_deref().filter(|current| of_open("base_branch", current)).map(|current| format!("열린 묶음의 통합 브랜치 {current} 를 들고 있다"));
        match holds_base.map_or_else(|| busy_slot(ctx, records, lease, &branch), |reason| Ok(Some(reason)))? {
            Some(reason) => reasons.push(format!("\n    {}: {reason}", lease.slot)),
            None => free.push((current.is_some_and(|current| of_open(BRANCH_KEY, &current)), lease.slot.clone())),
        }
    }
    // 번호 차례는 그대로 두고 다른 묶음의 브랜치를 들지 않은 것을 앞에 둔다.
    free.sort_by_key(|(of_other, _)| *of_other);
    if let Some((_, slot)) = free.into_iter().next() {
        return Ok(Some((slot, Some(branch))));
    }
    let repo = leases.first().filter(|first| leases.iter().all(|lease| lease.repo == first.repo)).map_or("<저장소>", |lease| lease.repo.as_str());
    problems.push(format!("묶음 {cluster} 의 브랜치 {branch} 로 바꿔 쓸 작업 폴더가 없다. 새로 빌린다: `pm config alloc {repo} --task {task}`{}", reasons.concat()));
    Ok(None)
}

/// 재배치가 멈춘 슬롯에는 구현만 맡긴다. 강제로 끊긴 것이면 되돌린 뒤에 맡긴다.
fn halted_problem(ctx: &Ctx, slot: &str, kind: Kind) -> Result<SlotState, PmError> {
    let Some(tree) = slot_worktree(ctx, slot).map_err(slot_error)? else { return Ok(SlotState::Quiet) };
    let git = SlotGit::new(ctx.git, ctx.env, &tree)?;
    Ok(match halted(&git)? {
        None => SlotState::Quiet,
        Some(found) if found.broken() || kind != Kind::Develop => SlotState::Blocked(halted_text(ctx, &git, slot, &found)?),
        Some(_) => SlotState::Solving,
    })
}

/// 슬롯에 하다 만 재배치나 합침이 있는가.
enum SlotState {
    Quiet,
    /// 구현을 맡겨 충돌을 풀 수 있다.
    Solving,
    /// 맡길 수 없는 까닭이다.
    Blocked(String),
}

/// 이 슬롯을 다른 브랜치로 바꿀 수 없는 까닭.
fn busy_slot(ctx: &Ctx, records: &Records, lease: &Lease, branch: &str) -> Result<Option<String>, PmError> {
    if let Some(reason) = slot_in_use(records, lease, None, lock_is_held(&slot_lock_file(&ctx.home, &lease.slot)).map_err(EngineError::from)?) {
        return Ok(Some(reason));
    }
    let Some(tree) = slot_worktree(ctx, &lease.slot).map_err(slot_error)? else { return Ok(Some("폴더가 없다".into())) };
    let running = git_in_progress(ctx.git, &tree).map_err(EngineError::from)?;
    if !running.is_empty() {
        return Ok(Some(format!("git 이 도중에 멈춘 작업이 있다 ({})", running.join(", "))));
    }
    let changes = slot_changes(ctx.git, &tree)?;
    if !changes.is_empty() {
        return Ok(Some(format!("커밋하지 않은 변경이 있다 ({})", changes.iter().map(|change| change.path.as_str()).collect::<Vec<_>>().join(", "))));
    }
    match plan_switch(ctx, &lease.slot, branch) {
        Ok(()) => Ok(None),
        Err(SlotOpError::Refused(refusal)) => Ok(Some(refusal.to_string())),
        Err(SlotOpError::Pm(error)) => Err(error),
    }
}

/// 슬롯 작업의 오류. 거절이면 그 글이다.
pub(crate) fn slot_error(error: SlotOpError) -> PmError {
    match error {
        SlotOpError::Pm(error) => error,
        SlotOpError::Refused(refusal) => stop(refusal),
    }
}

/// 슬롯의 저장소의 검증 방법이 정해져 있지 않은 까닭.
fn verify_problem(ctx: &Ctx, records: &Records, slot: &str) -> Result<Option<String>, PmError> {
    let Some(lease) = records.lease(slot) else { return Ok(None) };
    match resolve(ctx, &lease.repo, Some(&lease.slot)) {
        Ok(found) if found.value.is_none() => Ok(Some(format!("저장소 {} 의 검증 방법을 정하지 않았다. {}", lease.repo, set_commands(&lease.repo)))),
        Ok(_) => Ok(None),
        Err(SlotOpError::Pm(error)) => Err(error),
        Err(SlotOpError::Refused(refusal)) => Ok(Some(refusal.to_string())),
    }
}

/// 리뷰를 맡기기 전의 조건 — 티켓마다 제출한 구현 라운드가 있고 PM 의 판정을 읽을 수 있으며 슬롯에 남은 변경이 없다.
fn review_problems(ctx: &Ctx, records: &Records, task: &str, slot: &str, tickets: &[TicketFacts]) -> Result<Vec<String>, PmError> {
    // 설계나 구현을 하는 중인 티켓은 `open_work_problems` 가 말한다.
    let works = [SessionRole::Developer.as_str(), SessionRole::Architect.as_str()];
    let doing = |ticket: &TicketFacts| open_work(records, task).any(|(_, work)| work.ticket.as_ref() == Some(&ticket.id) && works.contains(&work.role.as_str()));
    let mut problems = unreviewable(tickets, &doing)?;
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

/// 구현의 리뷰를 맡길 수 없는 티켓의 까닭들. `doing` 은 설계나 구현을 하는 중인 티켓인가다.
pub(crate) fn unreviewable(tickets: &[TicketFacts], doing: &dyn Fn(&TicketFacts) -> bool) -> Result<Vec<String>, PmError> {
    let mut problems = Vec::new();
    let developer = SessionRole::Developer.as_str();
    for ticket in tickets {
        if ticket.tier.as_deref() == Some(PM_DIRECT_TIER) {
            if !is_submitted(&ticket.text) {
                problems.push(format!("{} 에 낸 것이 없다. 고친 것을 낸다: `pm session submit {} '<글>'`", ticket.id, ticket.id));
            }
            continue;
        }
        if doing(ticket) {
            continue;
        }
        let missing = ticket.last_submitted(developer).is_none() || ticket.unsent_development().is_some();
        if !missing && !ticket.reviews_design(u64::MAX) {
            continue;
        }
        problems.push(match gap_problem(ticket)? {
            Some(gap) => gap,
            None if missing => format!("{} 에 제출한 구현 라운드가 없다. `pm session assign developer {} '<글>'` 로 맡기고 제출을 기다린다", ticket.id, ticket.id),
            None => format!("{} 는 설계를 다시 낸 뒤 구현을 내지 않았다. `pm session assign developer {} '<글>'` 로 맡기고 제출을 기다린다", ticket.id, ticket.id),
        });
    }
    for ticket in tickets {
        if let Err(reason) = readable_rejections(ticket)? {
            problems.push(format!("{} 의 판정을 읽을 수 없다({reason}). 티켓의 `pm-review-disposition-v1` 블록을 고친 뒤 맡긴다", ticket.id));
        }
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
pub(crate) fn plan_launch(ctx: &Ctx, harness: Option<&str>, model: Option<&str>, name: &SessionName, problems: &mut Vec<String>) -> Result<Option<Values>, PmError> {
    let conf = local_config(&ctx.home).map_err(EngineError::from)?;
    let tier = if name.hard { "hard" } else { "normal" };
    let unit = launch_unit(&conf, name);
    let resolved = match resolve_delegate(&conf, &unit, tier, harness, model, None) {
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

/// 이 티켓의 라운드 — 제출하지 않은 것이 있으면 이어 쓰고, 없으면 새 빈 양식을 만든다(아직 쓰지 않는다). `solves` 면 충돌을 푸는 구현이라 받아들인
/// 지적이 없어도 되고, 그때는 지적의 확인 행이 없는 양식이다.
fn plan_round(ctx: &Ctx, role: &str, name: &str, ticket: &TicketFacts, solves: bool, taken: &[&str]) -> Result<Result<PlannedRound, String>, PmError> {
    let form = match draw_round(&today_local(ctx.clock)?, role, name, ticket, solves, taken)? {
        Ok(DrawnRound::Continue(file)) => return Ok(Ok(PlannedRound::Continue(format!("{}/{file}", ticket.id)))),
        Ok(DrawnRound::Open(form)) => form,
        Err(problem) => return Ok(Err(problem)),
    };
    for warning in &form.warnings {
        ctx.out.err_line(warning);
    }
    let path = match next_round_path(&tickets_dir(&ctx.home), &ticket.id, role)? {
        Ok(path) => path,
        Err(error) => return Ok(Err(format!("{}: {error}", ticket.id))),
    };
    Ok(Ok(PlannedRound::Open { round: format!("{}/{}", ticket.id, path.file_name().unwrap_or_default().to_string_lossy()), form: form.text }))
}

/// 이어 쓸 라운드의 파일 이름이나 새로 그린 양식.
pub(crate) enum DrawnRound {
    Continue(String),
    Open(RoundForm),
}

pub(crate) fn draw_round(today: &str, role: &str, name: &str, ticket: &TicketFacts, solves: bool, taken: &[&str]) -> Result<Result<DrawnRound, String>, PmError> {
    if let Some(open) = ticket.open_round(role, name, taken) {
        return Ok(Ok(DrawnRound::Continue(open.file_name.clone())));
    }
    let mut settled = ticket.settled_rounds();
    settled.retain(|round| !taken.contains(&format!("{}/{}", ticket.id, round.file_name).as_str()));
    let confirms = open_reviews_to_confirm(&ticket.text, &settled, name).map_err(review_engine_error)?;
    let form = |rounds: &[Round]| render_round_form(role, &ticket.text, today, confirms.clone(), rounds);
    // 다 내지 않은 리뷰의 지적은 아직 정할 것이 아니라 구현의 확인 행에 싣지 않는다.
    let rounds = if role == SessionRole::Developer.as_str() { ticket.settled_rounds() } else { ticket.rounds.clone() };
    let made = match form(&rounds) {
        Err(RoundFormError::Rounds(_)) if solves => form(&[]),
        made => made,
    };
    match made {
        Ok(form) => Ok(Ok(DrawnRound::Open(if has_reviewed(&settled, name) { form } else { form.for_first_look() }))),
        Err(RoundFormError::Rounds(error)) => Ok(Err(format!("{}: {}", ticket.id, error.to_string().replace("<T-NNNN>", &ticket.id)))),
        Err(RoundFormError::Engine(error)) => Err(error.into()),
    }
}

