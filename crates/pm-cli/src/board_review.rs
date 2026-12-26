//! `pm board review`: PM 의 판정 양식, 받은 지적의 목록, 확인 양식을 내고(읽기만), 남은 지적의 확인을 적는다(`resolve`).

use crate::cli::{group, required, text, value, SLOT_VALUE_NAME, TASK_VALUE_NAME, TICKET_VALUE_NAME};
use crate::session_cmd::{interruptible, stop};
use clap::{Arg, ArgMatches, Command};
use pm_core::cluster_rules::is_valid_cluster_id;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::review::{pm_review_prescription, ReviewError, ReviewErrorCode, PM_REVIEW_VERIFY_GAP_REASON};
use pm_core::review_contract::{
    render_pm_review_accepted, render_pm_review_disposition_template, render_pm_review_verify_template, ContractError,
};
use pm_core::review_state::{parse_pm_review_accepted, pm_review_verify_template, review_engine_error, VerifyTemplate};
use pm_core::round_rules::{Round, PROBLEM_DUPLICATE, PROBLEM_GAP};
use pm_infra::cluster_store::{cluster_live_members, resolve_code_tree};
use pm_infra::ctx::Ctx;
use pm_infra::finish_git::FinishGitError;
use pm_infra::fs::{board_lock, read_text_keep_newlines};
use pm_infra::git::{cluster_current_branch, git_head_at};
use pm_infra::paths::{display, tickets_dir};
use pm_infra::session_store::caller;
use pm_infra::stores::{load_rounds, verify_rounds, RoundsLoadError};
use pm_core::ticket_rules::is_valid_ticket_id;
use pm_infra::ticket_store::{find_ticket_exact, load_cluster};
use pm_infra::worktree_pool::{slot_worktree_at, SlotOpError};
use pm_pycompat::pyfmt::{py_str, py_strip};
use std::path::{Path, PathBuf};

/// `pm board review …`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewCommand {
    DispositionTemplate { ticket: String, ordinal: Option<u64> },
    Accepted { ticket: String },
    VerifyTemplate { ticket: String, round: Option<u64> },
    Resolve { cluster: String, task: Option<String> },
}

impl ReviewCommand {
    fn name(&self) -> &'static str {
        match self {
            ReviewCommand::DispositionTemplate { .. } => "disposition-template",
            ReviewCommand::Accepted { .. } => "accepted",
            ReviewCommand::VerifyTemplate { .. } => "verify-template",
            ReviewCommand::Resolve { .. } => "resolve",
        }
    }
}

/// 라운드 파일의 순번.
fn ordinal(text: &str) -> Result<u64, String> {
    text.parse().ok().filter(|ordinal| *ordinal > 0).ok_or_else(|| "1 이상의 라운드 순번이다. 예: 03-code-reviewer.md 는 3".to_string())
}

fn ticket_arg() -> Arg {
    let parse = |text: &str| is_valid_ticket_id(text).then(|| text.to_string()).ok_or("티켓 번호가 아니다. 예: T-0012");
    value("ticket").long("ticket").value_name(TICKET_VALUE_NAME).required(true).value_parser(parse).help("티켓 번호")
}

/// `pm board review` 의 하위 명령.
pub(crate) fn review_command() -> Command {
    let cluster = |text: &str| is_valid_cluster_id(text).then(|| text.to_string()).ok_or("묶음 이름이 아니다. 예: C-coupon");
    let round = |id: &'static str| value(id).long(id).value_name(SLOT_VALUE_NAME).value_parser(ordinal);
    group(
        "review",
        vec![
            Command::new("disposition-template")
                .about("리뷰의 지적을 정할 빈 양식을 낸다. 채워서 티켓에 붙인다.")
                .arg(ticket_arg())
                .arg(round("ordinal").help("리뷰 라운드의 순번. 없으면 마지막 리뷰")),
            Command::new("accepted").about("받아들인 지적과 고칠 범위를 보인다.").arg(ticket_arg()),
            Command::new("verify-template")
                .about("고친 지적의 확인을 적을 빈 양식을 낸다.")
                .arg(ticket_arg())
                .arg(round("round").help("이 순번의 구현 라운드까지만 본다. 없으면 모두")),
            Command::new("resolve")
                .about("고친 지적마다 구현 라운드에 적힌 확인 명령을 돌려 결과를 티켓에 적는다. `pm finish` 도 부른다.")
                .arg(value("cluster").long("cluster").value_name("C-<ticket-group>").required(true).value_parser(cluster).help("묶음 이름"))
                .arg(value("task").long("task").value_name(TASK_VALUE_NAME).help("명령을 부르는 task. 없으면 이 세션의 task")),
        ],
    )
    .about("리뷰의 지적을 정하고, 고친 것의 확인을 적는다.")
}

pub(crate) fn parse_review(m: &ArgMatches) -> ReviewCommand {
    let (leaf, m) = m.subcommand().expect("review 의 하위 명령은 필수");
    let round = |id: &str| m.get_one::<u64>(id).copied();
    match leaf {
        "disposition-template" => ReviewCommand::DispositionTemplate { ticket: required(m, "ticket"), ordinal: round("ordinal") },
        "accepted" => ReviewCommand::Accepted { ticket: required(m, "ticket") },
        "verify-template" => ReviewCommand::VerifyTemplate { ticket: required(m, "ticket"), round: round("round") },
        "resolve" => ReviewCommand::Resolve { cluster: required(m, "cluster"), task: text(m, "task") },
        other => unreachable!("정의하지 않은 review 하위 명령: {other}"),
    }
}

/// 읽기 셋이 받는 티켓 상태.
const REVIEWABLE_STATUSES: [&str; 2] = ["open", "claimed"];

/// 티켓 하나 렌더의 실패.
enum ReviewFailure {
    Review(ReviewError),
    Refused(String),
}

/// 렌더 실패 또는 엔진 오류.
enum ReviewFailureOrEngine {
    Failure(ReviewFailure),
    Engine(PmError),
}

impl From<ReviewError> for ReviewFailureOrEngine {
    fn from(error: ReviewError) -> Self {
        if error.json_too_deep {
            ReviewFailureOrEngine::Engine(review_engine_error(error).into())
        } else {
            ReviewFailureOrEngine::Failure(ReviewFailure::Review(error))
        }
    }
}

impl From<PmError> for ReviewFailureOrEngine {
    fn from(error: PmError) -> Self {
        ReviewFailureOrEngine::Engine(error)
    }
}

impl From<EngineError> for ReviewFailureOrEngine {
    fn from(error: EngineError) -> Self {
        ReviewFailureOrEngine::Engine(error.into())
    }
}

impl From<ContractError> for ReviewFailureOrEngine {
    fn from(error: ContractError) -> Self {
        match error {
            ContractError::Review(error) => error.into(),
            ContractError::Delegate(error) => ReviewFailureOrEngine::Failure(ReviewFailure::Refused(error.message().to_string())),
            ContractError::Engine(error) => error.into(),
        }
    }
}

fn refused(text: String) -> ReviewFailureOrEngine {
    ReviewFailureOrEngine::Failure(ReviewFailure::Refused(text))
}

fn rounds_error(error: RoundsLoadError) -> ReviewFailureOrEngine {
    match error {
        RoundsLoadError::Rounds(error) => EngineError::new("RoundsError", error.0).into(),
        RoundsLoadError::Engine(error) => error.into(),
    }
}

fn no_members(cluster: &str) -> String {
    format!("오류: 클러스터 멤버가 없습니다: {cluster} — `pm board cluster show {cluster}` 로 묶음 기록을 확인하세요")
}

/// `pm board review` 하나. `resolve` 는 확인 명령을 돌리므로 Ctrl+C 를 받는다.
pub(crate) fn run(ctx: &Ctx, command: &ReviewCommand) -> Result<Exit, PmError> {
    match command {
        ReviewCommand::DispositionTemplate { ticket, .. } | ReviewCommand::Accepted { ticket } | ReviewCommand::VerifyTemplate { ticket, .. } => {
            review_ticket(ctx, command, ticket)
        }
        ReviewCommand::Resolve { cluster, task } => {
            let task = match task {
                Some(task) => task.clone(),
                None => caller(&ctx.home, ctx.env)?
                    .map(|row| row.task)
                    .filter(|task| !task.is_empty())
                    .ok_or_else(|| stop(format!("task 를 적는다: `pm board review resolve --cluster {cluster} --task <task>`")))?,
            };
            interruptible(ctx, |guard| resolve(ctx, cluster, &task, &|| guard.interrupted()))
        }
    }
}

/// 티켓 하나의 렌더와 그 실패 줄.
fn review_ticket(ctx: &Ctx, command: &ReviewCommand, ticket: &str) -> Result<Exit, PmError> {
    match review_ticket_steps(ctx, command, ticket) {
        Ok(exit) => Ok(exit),
        Err(ReviewFailureOrEngine::Engine(error)) => Err(error),
        Err(ReviewFailureOrEngine::Failure(ReviewFailure::Review(error))) => {
            ctx.out.err_line(&format!(
                "오류: review {} 거부[{}]: {}\n  · {}",
                command.name(),
                error.code.as_str(),
                error.message,
                pm_review_prescription(error.code, ticket, &error.channels)
            ));
            Ok(Exit::Rejected)
        }
        Err(ReviewFailureOrEngine::Failure(ReviewFailure::Refused(text))) => {
            ctx.out.err_line(&format!("오류: review {} 실패: {text}", command.name()));
            Ok(Exit::Rejected)
        }
    }
}

/// board 잠금 안에서 명세·라운드·라운드 문제를 읽는다.
fn read_review_input(ctx: &Ctx, ticket: &str) -> Result<(String, Vec<Round>, Vec<pm_core::round_rules::RoundProblem>), ReviewFailureOrEngine> {
    let locked = board_lock(&ctx.home, || -> Result<Result<_, ReviewFailureOrEngine>, PmError> {
        let Some((status, path)) = find_ticket_exact(&ctx.home, ticket)? else {
            return Ok(Err(refused(format!("ticket not found: {ticket}"))));
        };
        if !REVIEWABLE_STATUSES.contains(&status.as_str()) {
            return Ok(Err(refused(format!("review accepted는 open/claimed 티켓만 허용: {ticket} in {status}/"))));
        }
        let text = match read_text_keep_newlines(&path) {
            Ok(text) => text,
            Err(error) => return Ok(Err(refused(format!("티켓 읽기 실패: {}: {error}", display(&path))))),
        };
        let tickets = tickets_dir(&ctx.home);
        let rounds = match load_rounds(&tickets, ticket) {
            Ok(rounds) => rounds,
            Err(error) => return Ok(Err(rounds_error(error))),
        };
        let problems = match verify_rounds(&tickets, ticket) {
            Ok(problems) => problems,
            Err(error) => return Ok(Err(rounds_error(error))),
        };
        Ok(Ok((text, rounds, problems)))
    })?;
    locked
}

fn review_ticket_steps(ctx: &Ctx, command: &ReviewCommand, ticket: &str) -> Result<Exit, ReviewFailureOrEngine> {
    let (text, rounds, problems) = read_review_input(ctx, ticket)?;
    let blocking: Vec<String> = problems
        .iter()
        .filter(|problem| problem.code == PROBLEM_GAP || problem.code == PROBLEM_DUPLICATE)
        .map(|problem| format!("[{}] {}", problem.code, problem.detail))
        .collect();
    if !blocking.is_empty() {
        return Err(ReviewError { code: ReviewErrorCode::Unsealed, message: blocking.join("; "), channels: Vec::new(), json_too_deep: false }.into());
    }
    let rendered = match command {
        ReviewCommand::DispositionTemplate { ordinal, .. } => {
            // 순번이 라운드를 정한다. 1.x 의 티켓에는 추가 리뷰의 라운드도 있다.
            let role = ordinal.and_then(|ordinal| rounds.iter().find(|round| round.ordinal == ordinal)).map(|round| round.role.as_str());
            render_pm_review_disposition_template(&text, &rounds, *ordinal, role)?
        }
        ReviewCommand::VerifyTemplate { round, .. } => {
            let template = pm_review_verify_template(&text, &rounds, *round)?;
            return Ok(emit_verify_template(ctx, &template));
        }
        ReviewCommand::Accepted { .. } => render_pm_review_accepted(ticket, &parse_pm_review_accepted(&text, &rounds)?),
        ReviewCommand::Resolve { .. } => unreachable!("`run` 이 따로 부른다"),
    };
    if !rendered.is_empty() {
        ctx.out.text(&rendered);
    }
    Ok(Exit::Success)
}

/// `_emit_pm_review_verify_template` — 렌더를 먼저 쓰고 안내·오류 줄, stale·missing 이 있으면 종료 1.
fn emit_verify_template(ctx: &Ctx, template: &VerifyTemplate) -> Exit {
    let rendered = render_pm_review_verify_template(template);
    if !rendered.is_empty() {
        ctx.out.text(&rendered);
    }
    for (finding, source_round, reason) in &template.reviewer_required {
        ctx.out.err_line(&format!("안내: {finding} 는 기계 확인 대상이 아닙니다 — {reason} (선언 round={source_round})"));
    }
    for (finding, source_round, summary) in &template.gap {
        ctx.out.err_line(&format!(
            "안내: {finding} 는 빈틈 보고(reason={PM_REVIEW_VERIFY_GAP_REASON}) 상태입니다 — 선언 round={source_round} · 요지: {summary} · 수정 방법을 \
             보강한 뒤 다음 fix 라운드로 보내세요(이번 라운드 무활동은 정상 산출입니다)"
        ));
    }
    if !template.stale.is_empty() {
        let detail: Vec<String> =
            template.stale.iter().map(|(finding, source_round, cursor)| format!("{finding}(선언 round={source_round} ≤ 확인 커서={cursor})")).collect();
        ctx.out.err_line(&format!(
            "오류: 확인 창을 지난 verify 행: {} — 그 ID 는 다음 developer 라운드에서 verify 행을 다시 선언해야 기계 확인이 가능합니다. 관측이 기대와 달라 \
             이 상태가 됐다면 기대값이 낡은 것과 회귀 두 가설이 있습니다 — 같은 커맨드를 손으로 1회 재현해 가른 뒤, 어느 쪽이든 그 ID 의 행을 다음 \
             developer 라운드에서 다시 선언하세요(확인 블록의 round 는 티켓 전역 고유 키라 같은 순번으로 다시 적을 수 없습니다)",
            detail.join(", ")
        ));
    }
    if !template.missing.is_empty() {
        ctx.out.err_line(&format!(
            "오류: verify 행이 없는 accepted finding(자리표시자 그대로 포함): {} — developer 라운드의 검증 빈 양식을 accepted ID 전수로 채우세요(수정 \
             방법의 빈틈으로 구현하지 않았다면 reason={PM_REVIEW_VERIFY_GAP_REASON} 행으로 선언하게 하세요)",
            template.missing.join(", ")
        ));
    }
    if template.stale.is_empty() && template.missing.is_empty() { Exit::Success } else { Exit::Rejected }
}

// ── resolve ─────────────────────────────────────────────────────────────

/// 확인 트리를 정하지 못한 거절(`오류: <글>`).
struct TreeRefusal(String);

/// 묶음 멤버마다 남은 지적의 확인을 적고 완료 판정을 다시 본다. 종결과 `pm board review resolve` 가 부른다. 멤버가 없으면 거절이다. 종료
/// 코드는 멤버 결과의 최댓값이고 앞 멤버의 기입은 되돌리지 않는다. 멤버 사이에 `interrupted()` 가 참이면 더 돌지 않고 130 이다(처리기는
/// 부르는 쪽이 건다).
pub(crate) fn resolve(ctx: &Ctx, cluster: &str, task: &str, interrupted: &dyn Fn() -> bool) -> Result<Exit, PmError> {
    let members = cluster_live_members(&ctx.home, cluster, ctx.out)?;
    if members.is_empty() {
        ctx.out.err_line(&no_members(cluster));
        return Ok(Exit::Rejected);
    }
    let tree = match confirmation_tree(ctx, cluster, task)? {
        Ok(tree) => tree,
        Err(TreeRefusal(text)) => {
            ctx.out.err_line(&format!("오류: {text}"));
            return Ok(Exit::Rejected);
        }
    };
    let mut worst = Exit::Success;
    for ticket in members {
        if interrupted() {
            return Ok(Exit::Interrupted);
        }
        let done = pm_infra::review_resolve::resolve_ticket(ctx, &ticket, &tree)?;
        if !done {
            worst = Exit::Rejected;
        }
    }
    if interrupted() {
        return Ok(Exit::Interrupted);
    }
    Ok(worst)
}

/// 슬롯 확인 실패 — 거절은 그 글, 그 밖은 엔진 오류.
fn slot_check(tree: &Path) -> Result<Result<(), TreeRefusal>, PmError> {
    match slot_worktree_at(tree) {
        Ok(()) => Ok(Ok(())),
        Err(SlotOpError::Refused(refusal)) => Ok(Err(TreeRefusal(refusal.to_string()))),
        Err(SlotOpError::Pm(error)) => Err(error),
    }
}

/// 묶음 통합 브랜치를 체크아웃한 코드 트리. 대여 슬롯인 것을 확인한 뒤에만 git 을 부른다.
fn confirmation_tree(ctx: &Ctx, cluster: &str, task: &str) -> Result<Result<PathBuf, TreeRefusal>, PmError> {
    pm_infra::ticket_access::validate_actor_task(&ctx.home, task)?;
    let tree = match resolve_code_tree(&ctx.home, ctx.git, cluster, ctx.out) {
        Ok(Ok(tree)) => tree,
        Ok(Err(problem)) => return Ok(Err(TreeRefusal(problem))),
        Err(FinishGitError::Close(failure)) => return Ok(Err(TreeRefusal(failure.0))),
        Err(other) => return Err(EngineError::from(other).into()),
    };
    if let Err(refusal) = slot_check(&tree)? {
        return Ok(Err(refusal));
    }
    let leases = pm_infra::lease_store::read_lease_rows_once(&ctx.home).map_err(|error| EngineError::new(error.type_name(), error.to_string()))?;
    if let Some(problem) = pm_infra::cluster_binding::cluster_binding_problem(ctx.git, &ctx.home, ctx.out, &leases, cluster, Some(&tree))? {
        return Ok(Err(TreeRefusal(problem)));
    }
    if git_head_at(ctx.git, &tree).map_err(EngineError::from)?.is_empty() {
        return Ok(Err(TreeRefusal(format!("확인 실행 코드 트리의 HEAD를 읽지 못했습니다: {}", display(&tree)))));
    }
    let branch = match load_cluster(&ctx.home, cluster, ctx.out)?.as_ref().and_then(|record| record.get("branch")) {
        Some(value) if value.truthy() => py_strip(&py_str(value)).to_string(),
        _ => String::new(),
    };
    if !branch.is_empty() {
        let current = cluster_current_branch(ctx.git, &tree).map_err(EngineError::from)?;
        if current.as_deref() != Some(branch.as_str()) {
            return Ok(Err(TreeRefusal(format!(
                "확인 커맨드 실행 트리가 묶음 통합 브랜치가 아닙니다: {} (현재 {} · 필요 {branch}) — 다른 브랜치에서 잰 관측을 기계 확인으로 적지 않습니다",
                display(&tree),
                current.as_deref().filter(|name| !name.is_empty()).unwrap_or("미상")
            ))));
        }
    }
    Ok(Ok(tree))
}
