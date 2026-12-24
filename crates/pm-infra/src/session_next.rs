//! 지금 할 수 있는 일 — 명령 출력의 끝과 `pm session` 이 보이는 다음 명령 (ADR-0116).
//!
//! 역할 카드나 스킬을 읽지 않은 세션도 이 줄의 명령만으로 한 주기를 마친다. 엔진이 정할 수 없는 값은 `<…>` 로 비워 둔다. 읽지 못하는 티켓은
//! 그 까닭을 항목으로 내고 나머지를 막지 않는다.

use crate::cluster_store::{cluster_field, cluster_live_members, find_code_tree, BRANCH_KEY};
use crate::ctx::Ctx;
use crate::lease_store::user_name;
use crate::doc_page_store::module_docs;
use crate::paths::{slot_path, tickets_dir};
use crate::pool_store::Records;
use crate::regression::{applied_command, tree_verification, TreeVerificationError};
use crate::regression_store::read_rows;
use crate::session_board::{committed_review_stage, open_work, records_of, ticket_files, TicketFacts};
use crate::session_harness::harness_for;
use crate::stores::areas_rows;
use crate::ticket_access::distinct_ticket_users;
use crate::ticket_store::{load_error, load_ticket, sorted_glob};
use pm_core::cluster_rules::ticket_cluster;
use pm_core::design_rules::DesignGap;
use pm_core::exit::{EngineError, PmError};
use pm_core::review_contract::has_undecided_findings;
use pm_core::review_state::{parse_pm_review_accepted, review_residual, review_resolution_input_problem, PM_DIRECT_TIER};
use pm_core::module_rules::only_module;
use pm_core::regression_rules::last_seconds;
use pm_core::session_rules::{quoted_command, NoticeReason, ReviewStage, SessionRole, NOTICE_ASKED};
use pm_core::ticket_access::{area_owner_in_use, distinct_area_owners, in_default_view, ViewInputs};
use pm_core::worktree_records::{OpenedBy, SessionRow};
use pm_pycompat::pyyaml::Value;
use pm_pycompat::width::pad_display;
use std::path::{Path, PathBuf};

/// 항목이 보이는 자리.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NextGroup {
    /// 지금 할 수 있는 일.
    Now,
    /// 멈춘 일.
    Stuck,
}

impl NextGroup {
    fn title(self) -> &'static str {
        match self {
            NextGroup::Now => "지금 할 수 있는 일",
            NextGroup::Stuck => "멈춘 일",
        }
    }
}

/// 항목 하나. `label` 이 비면 글만 보인다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NextItem {
    pub group: NextGroup,
    pub label: String,
    pub text: String,
}

fn now(label: &str, text: String) -> NextItem {
    NextItem { group: NextGroup::Now, label: label.to_string(), text }
}

fn stuck(text: String) -> NextItem {
    NextItem { group: NextGroup::Stuck, label: String::new(), text }
}

const LABEL_WIDTH: usize = 13;

/// 부른 세션이 지금 할 수 있는 일. `caller` 가 없으면 등록하지 않은 세션이다.
pub fn next_items(ctx: &Ctx, caller: Option<&SessionRow>) -> Result<Vec<NextItem>, PmError> {
    let Some(row) = caller else {
        return Ok(vec![
            now("PM 으로 열기", "`pm bootstrap --task <task>`".into()),
            now("역할 등록", "`pm session join <이름> --task <task>`".into()),
        ]);
    };
    let mut items = Vec::new();
    if row.mail_to > row.read_to {
        items.push(now("메시지 읽기", "`pm session inbox`".into()));
    }
    if row.is_pm() {
        let records = records_of(ctx)?;
        items.extend(board_items(ctx, &records, &row.task)?);
        items.extend(stuck_items(ctx, &records, &row.task));
    } else {
        items.extend(role_items(ctx, row)?);
    }
    Ok(items)
}

/// `next_items` 를 5.2절의 꼴로. 항목이 없으면 비어 있다.
pub fn next_lines(ctx: &Ctx, caller: Option<&SessionRow>) -> Result<Vec<String>, PmError> {
    let items = next_items(ctx, caller)?;
    let mut lines = Vec::new();
    for group in [NextGroup::Now, NextGroup::Stuck] {
        let mut titled = false;
        for item in items.iter().filter(|item| item.group == group) {
            if !titled {
                lines.push(group.title().to_string());
                titled = true;
            }
            let label = if item.label.is_empty() { String::new() } else { format!("{} ", pad_display(&item.label, LABEL_WIDTH)) };
            lines.push(format!("  {label}{}", item.text));
        }
    }
    Ok(lines)
}

/// 제출이 시험을 도는 역할의 줄에 붙이는 말. 하네스가 오래 도는 명령을 끊는다.
const TEST_TIME: &str = "(시험이 끝날 때까지 기다린다. 시험이 길면 이 명령의 시간 한도를 늘린다)";

/// 맡은 일을 내거나 막혔을 때의 명령.
fn role_items(ctx: &Ctx, row: &SessionRow) -> Result<Vec<NextItem>, PmError> {
    let of = |docs: bool| {
        let mut targets: Vec<&str> = Vec::new();
        for work in row.work.iter().filter(|work| work.doc.is_some() == docs) {
            if !targets.contains(&work.target()) {
                targets.push(work.target());
            }
        }
        targets.join(" ")
    };
    let mut items = Vec::new();
    let (code, docs) = (of(false), of(true));
    if !code.is_empty() {
        let submit = format!("pm session submit {code}");
        if row.work.iter().any(|work| work.role == SessionRole::CodeReviewer.as_str()) {
            let mut judged = true;
            for round in row.work.iter().filter_map(|work| work.round.as_deref()) {
                judged &= committed_review_stage(ctx, round)? != ReviewStage::Open;
            }
            items.push(if judged {
                now("대조 제출", format!("배운 점마다 맞음이나 틀림을 적고 `{submit}`"))
            } else {
                now("판정 제출", format!("`{submit}`"))
            });
        } else {
            items.push(now("제출", format!("`{submit}` {TEST_TIME}")));
            items.push(now("먼저 커밋", format!("`{submit} --commit-only`")));
        }
    }
    if !docs.is_empty() {
        items.push(now("반영 제출", format!("`pm session submit {docs}`. 고칠 것이 없으면 `pm session submit {docs} '<까닭>'`")));
    }
    if !items.is_empty() {
        let place = if code.is_empty() { "" } else { "까닭을 라운드에 적고 " };
        items.push(now("막혔을 때", format!("{place}`pm session send pm '<까닭>'`")));
    }
    Ok(items)
}

// ── 티켓의 다음 일 ──────────────────────────────────────────────────────

/// 목록에 보이는 티켓과 그 묶음.
struct Viewed {
    id: String,
    cluster: String,
}

/// 상태 폴더 하나에서 이 task 의 것으로 보이는 티켓들. 읽지 못한 파일은 까닭이다.
fn viewed(ctx: &Ctx, inputs: &ViewInputs, status: &str, folder: PathBuf) -> Result<Vec<Result<Viewed, String>>, PmError> {
    let mut found = Vec::new();
    for path in sorted_glob(&folder, "T-*.md")? {
        let shown = crate::session_board::shown(ctx, &path);
        let front = match load_ticket(&path) {
            Ok((front, _)) => front,
            Err(error) => {
                found.push(Err(format!("{shown} 를 읽을 수 없다. {}", load_error(error).detail)));
                continue;
            }
        };
        match in_default_view(inputs, status, &front, inputs.my_user, inputs.multi_user) {
            Ok(true) => match front.get("id") {
                Some(Value::Str(id)) => found.push(Ok(Viewed { id: id.clone(), cluster: ticket_cluster(id, Some(&front))? })),
                _ => found.push(Err(format!("{shown} 의 머리말에 번호가 없다. `pm board lint` 로 본다"))),
            },
            Ok(false) => {}
            Err(error) => found.push(Err(format!("{shown} 의 머리말을 읽을 수 없다. {}", error.0))),
        }
    }
    Ok(found)
}

/// 이 task 의 초안, 열린, 잡은 티켓들의 다음 일을 묶음마다. 올리기와 잡기는 맡길 때 함께 한다.
fn board_items(ctx: &Ctx, records: &Records, task: &str) -> Result<Vec<NextItem>, PmError> {
    let areas = areas_rows(&ctx.home)?;
    let user = user_name(&ctx.home, ctx.git, None)?;
    let multi_user = distinct_ticket_users(&ctx.home, ctx.out)? > 1 || distinct_area_owners(&areas) > 1;
    let inputs = ViewInputs { areas: &areas, my_user: user.as_deref(), my_slot: Some(task), area_owner_in_use: area_owner_in_use(&areas), multi_user };
    let (mut items, mut clusters) = (Vec::new(), Vec::new());
    for status in ["claimed", "open", "draft"] {
        for ticket in viewed(ctx, &inputs, status, tickets_dir(&ctx.home).join(status))? {
            match ticket {
                Ok(Viewed { cluster, .. }) if clusters.contains(&cluster) => {}
                Ok(Viewed { id, cluster }) => {
                    items.extend(cluster_items(ctx, records, task, &id, &cluster)?);
                    clusters.push(cluster);
                }
                Err(problem) => items.push(stuck(problem)),
            }
        }
    }
    Ok(items)
}

/// 티켓 하나의 자리.
enum Stage {
    /// 설계를 맡길 차례. 까닭이다.
    ToDesign(String),
    /// 낸 설계의 리뷰를 맡길 차례.
    ToReviewDesign,
    /// 구현을 맡길 차례. 까닭이나 난이도다.
    ToDevelop(String),
    /// 제출했고 그 뒤의 리뷰가 없다. `closable` 은 앞의 리뷰를 고친 것이라 종결해도 되는가다.
    ToReview { closable: bool },
    /// 판정하지 않은 지적이 있다.
    ToDecide,
    /// 리뷰가 끝났고 남은 지적이 없다.
    Ready,
    Blocked(String),
}

/// PM 이 직접 고치는 티켓인가.
fn is_pm_direct(ticket: &TicketFacts) -> bool {
    ticket.tier.as_deref() == Some(PM_DIRECT_TIER)
}

fn stage(ticket: &TicketFacts) -> Result<Stage, EngineError> {
    // 맡길 일이 없는 티켓이다. 앞서 맡겼을 때의 리뷰가 있으면 종결이 그 처분을 보므로 여기서도 본다.
    if is_pm_direct(ticket) {
        return Ok(match review_resolution_input_problem(&ticket.text, &ticket.rounds)? {
            None => Stage::Ready,
            Some(problem) => Stage::Blocked(format!("pm-direct 인데 앞서 맡긴 라운드가 끝나지 않았다. 이어 맡기려면 `pm board tier {} normal`. {}", ticket.id, problem.lines().next().unwrap_or_default())),
        });
    }
    let developer = SessionRole::Developer.as_str();
    let review = ticket.last_submitted(SessionRole::CodeReviewer.as_str());
    let of_code = review.is_some_and(|review| !ticket.reviews_design(review.ordinal));
    let problem = if of_code { review_resolution_input_problem(&ticket.text, &ticket.rounds)? } else { None };
    let residual = match review_residual(&ticket.rounds) {
        Ok(residual) => residual,
        Err(error) => return Ok(Stage::Blocked(error.to_string())),
    };
    let settled = of_code && problem.is_none() && residual.is_some_and(|residual| residual.must_fix == Some(0));
    if let Some(review) = review.filter(|_| !settled) {
        match has_undecided_findings(&ticket.text, &ticket.rounds, review) {
            Ok(true) => return Ok(Stage::ToDecide),
            Ok(false) => {}
            Err(error) => return Ok(Stage::Blocked(error)),
        }
    }
    match ticket.design_gap()? {
        Ok(None) => {}
        Ok(Some(DesignGap::NotReviewed { .. })) => return Ok(Stage::ToReviewDesign),
        Ok(Some(DesignGap::NoDesign)) => return Ok(Stage::ToDesign("design: required".into())),
        Ok(Some(DesignGap::Reopened { .. })) => return Ok(Stage::ToDesign("받아들인 설계 지적이 있음".into())),
        Err(_) if settled => {}
        Err(problem) => return Ok(Stage::Blocked(problem)),
    }
    // 설계를 다시 냈으면 그 앞의 구현은 새 설계의 것이 아니다.
    let Some(developed) = ticket.last_submitted(developer).filter(|_| !ticket.reviews_design(u64::MAX)) else {
        return Ok(Stage::ToDevelop(format!("tier: {}", ticket.tier.as_deref().unwrap_or("없음"))));
    };
    if review.is_none_or(|review| review.ordinal < developed.ordinal) {
        return Ok(Stage::ToReview { closable: of_code && problem.is_none() });
    }
    if settled {
        return Ok(Stage::Ready);
    }
    Ok(match parse_pm_review_accepted(&ticket.text, &ticket.rounds) {
        Ok(found) if !found.accepted.is_empty() => Stage::ToDevelop(format!("받아들인 지적 {}건", found.accepted.len())),
        Ok(_) => Stage::Blocked(problem.and_then(|problem| problem.lines().next().map(str::to_string)).unwrap_or_default()),
        Err(error) => Stage::Blocked(error.to_string()),
    })
}

fn new_cluster_item(id: &str, task: &str) -> NextItem {
    now("묶음 만들기", format!("{id} 의 묶음에 브랜치가 없다: `pm board cluster new <묶음 이름> --tickets {id} --task {task}`"))
}

/// 묶음 하나의 항목들. `first` 는 그 묶음의 티켓이다.
fn cluster_items(ctx: &Ctx, records: &Records, task: &str, first: &str, cluster: &str) -> Result<Vec<NextItem>, PmError> {
    if cluster_field(&ctx.home, cluster, BRANCH_KEY, ctx.out)?.is_none() {
        return Ok(vec![new_cluster_item(first, task)]);
    }
    if records.leases.iter().any(|lease| lease.session == task && lease.waiting.as_ref().is_some_and(|waiting| waiting.cluster == cluster)) {
        return Ok(vec![now("기다림", format!("{cluster}. 리뷰 앞의 전체 시험이 도는 중"))]);
    }
    // 묶음 브랜치를 든 폴더가 없으면 맡길 때 고른다. 모듈은 이 task 의 다른 슬롯에서 본다.
    let tree = match find_code_tree(&ctx.home, ctx.git, cluster, ctx.out).map_err(EngineError::from)? {
        Ok((tree, _)) => Some(tree),
        Err(_) => records.leases.iter().find(|lease| lease.session == task).map(|lease| slot_path(&ctx.home, &lease.slot)),
    };
    let researcher = SessionRole::Researcher.as_str();
    let working = |ticket: &str| open_work(records, task).any(|(_, work)| work.ticket.as_deref() == Some(ticket) && work.role != researcher);
    let (mut items, mut stages, mut assigned) = (Vec::new(), Vec::new(), 0);
    for member in cluster_live_members(&ctx.home, cluster, ctx.out)? {
        let ticket = match TicketFacts::load(ctx, &member)? {
            Ok(ticket) => ticket,
            Err(problem) => {
                items.push(stuck(problem));
                return Ok(items);
            }
        };
        assigned += usize::from(!is_pm_direct(&ticket));
        if working(&member) || !matches!(ticket.status.as_str(), "draft" | "open" | "claimed" | "done") {
            stages.push(None);
            continue;
        }
        let stage = stage(&ticket)?;
        match &stage {
            Stage::ToDevelop(_) | Stage::ToDesign(_) if ticket.tier.is_none() => items.push(now("난이도 정하기", format!("{member}: `pm board tier {member} <normal|hard>`"))),
            Stage::ToDevelop(why) => {
                let name = developer_for(ctx, records, &ticket, tree.as_deref())?;
                items.push(now("구현 맡기기", format!("{member} ({why}): `pm session assign {name} {member} '<글>'`")));
            }
            Stage::ToDesign(why) => {
                // 파일이 한 모듈에 들면 그 모듈을 아는 세션이 설계한다.
                let name = developer_for(ctx, records, &ticket, tree.as_deref())?;
                let command = if name == SessionRole::Developer.as_str() { format!("{} {member}", SessionRole::Architect.as_str()) } else { format!("{name} {member} --design") };
                items.push(now("설계 맡기기", format!("{member} ({why}): `pm session assign {command} '<글>'`")));
            }
            Stage::ToReviewDesign => items.push(now("설계 리뷰 맡기기", format!("{member}: `pm session assign code-reviewer {member} --design '<글>'`"))),
            Stage::ToDecide => items.push(now("지적 정하기", format!("{member}: `pm delegate review disposition-template --ticket {member}`"))),
            Stage::Blocked(problem) => items.push(stuck(format!("{member}. {problem}"))),
            Stage::ToReview { .. } | Stage::Ready => {}
        }
        stages.push(Some(stage));
    }
    let all = |wanted: &dyn Fn(&Stage) -> bool| !stages.is_empty() && stages.iter().all(|stage| stage.as_ref().is_some_and(wanted));
    if all(&|stage| matches!(stage, Stage::Ready | Stage::ToReview { closable: true })) {
        let why = match (assigned, all(&|stage| matches!(stage, Stage::Ready))) {
            (0, _) => "PM 이 직접 고치는 티켓뿐이다. 고친 것을 묶음 브랜치에 커밋한 뒤",
            (_, true) => "리뷰가 끝났고 남은 지적이 없음:",
            (_, false) => "리뷰의 지적을 모두 고쳐 냄:",
        };
        items.push(now("종결", format!("{cluster}. {why} `pm finish --cluster {cluster} --task {task}`{}", finish_time(ctx, tree.as_deref())?)));
    }
    if all(&|stage| matches!(stage, Stage::Ready | Stage::ToReview { .. })) && !all(&|stage| matches!(stage, Stage::Ready)) {
        items.push(now("리뷰 맡기기", format!("{cluster}. 구현 {assigned}건이 모두 제출됨: `pm session assign code-reviewer {cluster} '<글>'`")));
    }
    Ok(items)
}

/// 종결의 전체 시험이 도는 동안 하네스가 명령을 끊지 않게 하는 글. 시험이 없는 저장소면 비어 있다.
fn finish_time(ctx: &Ctx, tree: Option<&Path>) -> Result<String, PmError> {
    let resolved = match tree.map(|tree| tree_verification(ctx, tree)).transpose() {
        Ok(judged) => judged.and_then(|judged| judged.resolved),
        Err(TreeVerificationError::Pm(error)) => return Err(error),
        // 틀린 폴더나 값은 종결이 까닭을 낸다.
        Err(_) => None,
    };
    let Some(command) = applied_command(resolved.as_ref()) else { return Ok(String::new()) };
    let last = last_seconds(&read_rows(&ctx.home)?, command).map(|seconds| format!(" 지난번 {seconds}초.")).unwrap_or_default();
    Ok(format!(" (전체 시험이 돌면 끝날 때까지 기다린다.{last} 시험이 길면 이 명령의 시간 한도를 늘린다)"))
}

/// 고칠 파일이 모두 한 모듈의 것이면 그 모듈의 Developer, 아니면 범용이다.
fn developer_for(ctx: &Ctx, records: &Records, ticket: &TicketFacts, tree: Option<&Path>) -> Result<String, PmError> {
    let general = SessionRole::Developer.as_str();
    let Some(tree) = tree else { return Ok(general.to_string()) };
    let Some(lease) = records.lease_at(&ctx.home, tree)? else { return Ok(general.to_string()) };
    let docs = module_docs(&ctx.home)?.docs;
    let (files, _) = ticket_files(ctx, ticket, &lease.repo, tree)?;
    Ok(only_module(&docs, &lease.repo, &files).map_or(general.to_string(), |doc| format!("{general}-{}", doc.name)))
}

/// PM 에게 알린 까닭이 남아 있는 일. 되묻기만 한 것은 아직 멈춘 일이 아니다.
fn stuck_items(ctx: &Ctx, records: &Records, task: &str) -> Vec<NextItem> {
    open_work(records, task)
        .filter_map(|(row, work)| {
            let reason = work.notice.as_deref().filter(|notice| *notice != NOTICE_ASKED).and_then(NoticeReason::from_notice)?;
            let open = harness_for(ctx, &row.harness).ok().filter(|_| row.opened_by == OpenedBy::Pm).and_then(|harness| harness.open_command(row));
            let open = open.map(|command| format!(". 사용자가 {} 로 열어 본다", quoted_command(&command))).unwrap_or_default();
            Some(stuck(format!("{} {}. {}{open}", work.target(), row.name, reason.describe())))
        })
        .collect()
}
