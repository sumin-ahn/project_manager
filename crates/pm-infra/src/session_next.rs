//! 지금 할 수 있는 일 — 명령 출력의 끝과 `pm session` 이 보이는 다음 명령 (ADR-0116).
//!
//! 역할 카드나 스킬을 읽지 않은 세션도 이 줄의 명령만으로 한 주기를 마친다. 엔진이 정할 수 없는 값은 `<…>` 로 비워 둔다. 읽지 못하는 티켓은
//! 그 까닭을 항목으로 내고 나머지를 막지 않는다.

use crate::cluster_store::{cluster_field, cluster_live_members, find_code_tree, BRANCH_KEY};
use crate::ctx::Ctx;
use crate::lease_store::user_name;
use crate::doc_page_store::module_docs;
use crate::paths::{resolve_lenient, slot_path, tickets_dir};
use crate::pool_store::Records;
use crate::session_board::{committed_review_stage, open_work, records_of, ticket_files, TicketFacts};
use crate::session_harness::harness_for;
use crate::stores::areas_rows;
use crate::ticket_access::distinct_ticket_users;
use crate::ticket_store::{load_error, load_ticket, sorted_glob};
use pm_core::cluster_rules::ticket_cluster;
use pm_core::exit::{EngineError, PmError};
use pm_core::review_contract::has_undecided_findings;
use pm_core::review_state::{parse_pm_review_accepted, review_residual, review_resolution_input_problem, PM_DIRECT_TIER};
use pm_core::module_rules::only_module;
use pm_core::session_rules::{NoticeReason, ReviewStage, SessionRole, NOTICE_ASKED};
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

// ── 초안과 열린 티켓 ──────────────────────────────────────────────────────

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

/// 이 task 의 초안 올리기, 열린 티켓 잡기, 잡은 티켓의 다음 일.
fn board_items(ctx: &Ctx, records: &Records, task: &str) -> Result<Vec<NextItem>, PmError> {
    let areas = areas_rows(&ctx.home)?;
    let user = user_name(&ctx.home, ctx.git, None)?;
    let multi_user = distinct_ticket_users(&ctx.home, ctx.out)? > 1 || distinct_area_owners(&areas) > 1;
    let inputs = ViewInputs { areas: &areas, my_user: user.as_deref(), my_slot: Some(task), area_owner_in_use: area_owner_in_use(&areas), multi_user };
    let mut items = Vec::new();
    for draft in viewed(ctx, &inputs, "draft", tickets_dir(&ctx.home).join("draft"))? {
        items.push(match draft {
            Err(problem) => stuck(problem),
            // 올리기는 제품 브랜치에 이어진 묶음을 요구한다.
            Ok(Viewed { id, cluster }) if cluster_field(&ctx.home, &cluster, BRANCH_KEY, ctx.out)?.is_none() => new_cluster_item(&id, task),
            Ok(Viewed { id, .. }) => now("올리기", format!("{id}: `pm board promote {id}`")),
        });
    }
    for open in viewed(ctx, &inputs, "open", tickets_dir(&ctx.home).join("open"))? {
        items.push(open.map_or_else(stuck, |Viewed { id, .. }| now("잡기", format!("{id}: `pm board claim {id} --task {task}`"))));
    }
    let claimed = viewed(ctx, &inputs, "claimed", tickets_dir(&ctx.home).join("claimed"))?;
    items.extend(claimed_items(ctx, records, task, claimed)?);
    Ok(items)
}

// ── 잡은 티켓 ─────────────────────────────────────────────────────────────

/// 잡은 티켓 하나의 자리.
enum Stage {
    /// 구현을 맡길 차례. 까닭이나 난이도다.
    ToDevelop(String),
    /// 제출했고 그 뒤의 리뷰가 없다.
    ToReview,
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
    let Some(developed) = ticket.last_submitted(SessionRole::Developer.as_str()) else {
        return Ok(Stage::ToDevelop(format!("tier: {}", ticket.tier.as_deref().unwrap_or("없음"))));
    };
    let review = match ticket.last_submitted(SessionRole::CodeReviewer.as_str()) {
        Some(review) if review.ordinal > developed.ordinal => review,
        _ => return Ok(Stage::ToReview),
    };
    let problem = review_resolution_input_problem(&ticket.text, &ticket.rounds)?;
    let residual = match review_residual(&ticket.rounds) {
        Ok(residual) => residual,
        Err(error) => return Ok(Stage::Blocked(error.to_string())),
    };
    if problem.is_none() && residual.is_some_and(|residual| residual.must_fix == Some(0)) {
        return Ok(Stage::Ready);
    }
    match has_undecided_findings(&ticket.text, &ticket.rounds, review) {
        Ok(true) => return Ok(Stage::ToDecide),
        Ok(false) => {}
        Err(error) => return Ok(Stage::Blocked(error)),
    }
    Ok(match parse_pm_review_accepted(&ticket.text, &ticket.rounds) {
        Ok(found) if !found.accepted.is_empty() => Stage::ToDevelop(format!("받아들인 지적 {}건", found.accepted.len())),
        Ok(_) => Stage::Blocked(problem.and_then(|problem| problem.lines().next().map(str::to_string)).unwrap_or_default()),
        Err(error) => Stage::Blocked(error.to_string()),
    })
}

/// 잡은 티켓들을 묶음마다 — 작업 폴더, 구현, 지적, 리뷰, 종결.
fn claimed_items(ctx: &Ctx, records: &Records, task: &str, claimed: Vec<Result<Viewed, String>>) -> Result<Vec<NextItem>, PmError> {
    let mut items = Vec::new();
    let mut clusters: Vec<String> = Vec::new();
    for ticket in claimed {
        let facts = match ticket {
            Ok(ticket) => TicketFacts::load(ctx, &ticket.id)?,
            Err(problem) => Err(problem),
        };
        match facts {
            Ok(facts) if clusters.contains(&facts.cluster) => {}
            Ok(facts) => {
                items.extend(cluster_items(ctx, records, task, &facts)?);
                clusters.push(facts.cluster);
            }
            Err(problem) => items.push(stuck(problem)),
        }
    }
    Ok(items)
}

fn new_cluster_item(id: &str, task: &str) -> NextItem {
    now("묶음 만들기", format!("{id} 의 묶음에 브랜치가 없다: `pm board cluster new <묶음 이름> --tickets {id} --task {task}`"))
}

/// `first` 가 든 묶음의 항목들.
fn cluster_items(ctx: &Ctx, records: &Records, task: &str, first: &TicketFacts) -> Result<Vec<NextItem>, PmError> {
    let cluster = first.cluster.as_str();
    let Some(branch) = cluster_field(&ctx.home, cluster, BRANCH_KEY, ctx.out)? else {
        return Ok(vec![new_cluster_item(&first.id, task)]);
    };
    let Ok((tree, _)) = find_code_tree(&ctx.home, ctx.git, cluster, ctx.out).map_err(EngineError::from)? else {
        let slots: Vec<&str> = records.leases.iter().filter(|lease| lease.session == task).map(|lease| lease.slot.as_str()).collect();
        let slots = if slots.is_empty() { format!("이 task 의 슬롯이 없다. `pm config alloc <저장소> --task {task}`") } else { format!("이 task 의 슬롯: {}", slots.join(", ")) };
        return Ok(vec![now("작업 폴더", format!("{cluster}: `pm worktree switch <슬롯> {branch}` ({slots})"))]);
    };
    let working = |ticket: &str| open_work(records, task).any(|(_, work)| work.ticket.as_deref() == Some(ticket));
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
        if working(&member) || !matches!(ticket.status.as_str(), "claimed" | "done") {
            stages.push(None);
            continue;
        }
        let stage = stage(&ticket)?;
        match &stage {
            Stage::ToDevelop(_) if ticket.tier.is_none() => items.push(now("난이도 정하기", format!("{member}: `pm board tier {member} <normal|hard>`"))),
            Stage::ToDevelop(why) => {
                let name = developer_for(ctx, records, &ticket, &tree)?;
                items.push(now("구현 맡기기", format!("{member} ({why}): `pm session assign {name} {member} '<글>'`")));
            }
            Stage::ToDecide => items.push(now("지적 정하기", format!("{member}: `pm delegate review disposition-template --ticket {member}`"))),
            Stage::Blocked(problem) => items.push(stuck(format!("{member}. {problem}"))),
            Stage::ToReview | Stage::Ready => {}
        }
        stages.push(Some(stage));
    }
    if !stages.is_empty() && stages.iter().all(|stage| matches!(stage, Some(Stage::ToReview | Stage::Ready))) {
        items.push(if stages.iter().all(|stage| matches!(stage, Some(Stage::Ready))) {
            let why = if assigned == 0 { "PM 이 직접 고치는 티켓뿐이다. 고친 것을 묶음 브랜치에 커밋한 뒤" } else { "리뷰가 끝났고 남은 지적이 없음:" };
            now("종결", format!("{cluster}. {why} `pm finish --cluster {cluster} --task {task}`"))
        } else {
            now("리뷰 맡기기", format!("{cluster}. 구현 {assigned}건이 모두 제출됨: `pm session assign code-reviewer {cluster} '<글>'`"))
        });
    }
    Ok(items)
}

/// 고칠 파일이 모두 한 모듈의 것이면 그 모듈의 Developer, 아니면 범용이다.
fn developer_for(ctx: &Ctx, records: &Records, ticket: &TicketFacts, tree: &Path) -> Result<String, PmError> {
    let tree = resolve_lenient(tree)?;
    let general = SessionRole::Developer.as_str();
    for lease in &records.leases {
        if resolve_lenient(&slot_path(&ctx.home, &lease.slot))? == tree {
            let docs = module_docs(&ctx.home)?.docs;
            let (files, _) = ticket_files(ctx, ticket, &lease.repo, &tree)?;
            return Ok(only_module(&docs, &lease.repo, &files).map_or(general.to_string(), |doc| format!("{general}-{}", doc.name)));
        }
    }
    Ok(general.to_string())
}

/// PM 에게 알린 까닭이 남아 있는 일. 되묻기만 한 것은 아직 멈춘 일이 아니다.
fn stuck_items(ctx: &Ctx, records: &Records, task: &str) -> Vec<NextItem> {
    open_work(records, task)
        .filter_map(|(row, work)| {
            let reason = work.notice.as_deref().filter(|notice| *notice != NOTICE_ASKED).and_then(NoticeReason::from_notice)?;
            let open = harness_for(ctx, &row.harness).ok().filter(|_| row.opened_by == OpenedBy::Pm).and_then(|harness| harness.open_command(row));
            let open = open.map(|command| format!(". 사용자가 `{command}` 로 열어 본다")).unwrap_or_default();
            Some(stuck(format!("{} {}. {}{open}", work.target(), row.name, reason.describe())))
        })
        .collect()
}
