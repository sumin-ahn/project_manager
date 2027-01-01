//! `pm session submit` — 확인, 커밋, 라운드 닫기, 일 끝내기의 차례 (ADR-0116).
//!
//! 커밋은 자기가 고친 파일만 한다. 끊기거나 실패한 뒤 다시 부르면 이미 한 커밋을 건너뛰고 이어 간다.

use crate::session_assign::{passed_copies, renew_copies};
use crate::session_cmd::{interrupt_guard, is_submitted, is_target, not_shared, registered, show_mail, stop, stop_if_any, wake_or_reason, Content as Shown, Unreached};
use crate::assign_plan::slot_error;
use crate::session_submit_pm::submit_as_pm;
use crate::text_arg::read_text_arg;
use pm_core::ask_rules::{asked_files, parse_ask};
use pm_core::doc_pages::page_slug;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::module_rules::TestPlan;
use pm_core::platform::Os;
use pm_core::regression_rules::{verdict_text, Verdict};
use pm_core::review_contract::review_collect_problem;
use pm_core::review_state::{confirmed_beside, repeated_findings, review_engine_error};
use pm_core::review_verdict::round_verdict;
use pm_core::round_form::{developer_submit_problem, lessons, missing_answers_problem, plain_submit_problem, qa_submit_problem};
use pm_core::round_rules::{parse_round_filename, Round};
use pm_core::session_rules::{
    lesson_check_section, message_text_problem, parse_session_name, pm_of, read_lesson_checks, submit_records, with_committed_records, with_submit_record,
    MailKind, ReviewStage, SessionRole, SubmitRecord, PM_NAME, STAGE_COMPARE, STAGE_VERDICT, LIVE_KEY, REBASED_KEY, UNSUBMITTED_KEY,
};
use pm_core::worktree_records::{Lease, SessionRow, Work, WorkCommit};
use pm_infra::areas_store::repo_ask;
use pm_infra::clock::now_local;
use pm_infra::branch_checkout::after_rebase;
use pm_infra::cluster_store::{cluster_field, BRANCH_KEY};
use pm_infra::ctx::Ctx;
use pm_infra::doc_lint::page_submit_problems;
use pm_infra::fs::{is_absent, read_text, read_text_keep_newlines, FsError};
use pm_infra::halted::{halted, resume, set_solving, solved_commits, solving, Halted, Resumed, Solver, Solving};
use pm_infra::home_docs;
use pm_infra::guard::{grant_text, is_home_doc, take_grant, GrantUse, may_edit_doc, write_refusal, Place as GuardPlace};
use pm_infra::paths::{session_file, slot_path};
use pm_infra::pool_store::{edit_records, Records};
use pm_infra::process::InterruptGuard;
use pm_infra::record_push::{changed_paths, committed_text, push_record, Place as RecordPlace, Planned};
use pm_infra::rename::{share_names, Slots};
use pm_infra::regression::{head_of, judged, record_submit_tests, share_or_say, subject, tree_subject, Subject};
use pm_infra::regression_store::read_rows;
use pm_infra::session_board::{committed_review_stage, copy_users, records_of, round_file, round_path, round_shown, shown, TicketFacts};
use pm_infra::session_commit::{
    commit_content, content_of, inner_branch_problem, is_stray_repo, run_submit_tests, slot_changes, split_changes, test_plan, tree_problem, with_slot_lock, CommitOutcome,
    Content, TestsRun,
};
use pm_infra::session_harness::{harness_for, Delivery};
use pm_infra::session_store::{mail, mails_after, mark_read, post, read_seen, NewMail};
use pm_infra::worktree_git::SlotGit;
use pm_pycompat::pyjson::JValue;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub struct SubmitArgs {
    /// 티켓들과 글.
    pub rest: Vec<String>,
    pub add: Vec<String>,
    pub leave: Vec<String>,
    pub commit_only: bool,
}

const SHORT_SHA_CHARS: usize = 7;

pub(crate) fn short_sha(sha: &str) -> &str {
    sha.get(..SHORT_SHA_CHARS).unwrap_or(sha)
}

/// 티켓의 일 하나와 읽은 티켓.
pub(crate) struct Submitting {
    pub work: Work,
    pub ticket: TicketFacts,
}

/// 코드의 자리 — 슬롯과 묶음 브랜치.
struct Site {
    slot: String,
    branch: String,
}

/// 리뷰를 내는 방법.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Review {
    /// 볼 구현 라운드가 없는 리뷰. 한 번에 끝난다.
    Once,
    /// 판정. 낸 뒤 구현 라운드를 보인다.
    Verdict,
    /// 배운 점의 대조.
    Compare,
}

struct Plan {
    row: SessionRow,
    /// 티켓의 일들. 슬롯이 있는 일이면 `site` 가 있다.
    works: Vec<Submitting>,
    site: Option<Site>,
    /// PM 홈 문서의 일들.
    docs: Vec<Work>,
    review: Option<Review>,
    text: Option<String>,
}

impl Plan {
    fn tickets(&self) -> Vec<String> {
        self.works.iter().map(|item| item.ticket.id.clone()).collect()
    }

    /// 이 제출을 다시 부를 때 적는 대상.
    fn targets(&self) -> String {
        self.works.iter().map(|item| item.work.target()).chain(self.docs.iter().map(Work::target)).fold(Vec::new(), |mut found: Vec<&str>, target| {
            if !found.contains(&target) {
                found.push(target);
            }
            found
        }).join(" ")
    }

    fn is_mine(&self, work: &Work) -> bool {
        self.works.iter().map(|item| &item.work).chain(&self.docs).any(|mine| (mine.message, &mine.ticket, &mine.doc) == (work.message, &work.ticket, &work.doc))
    }

    /// 라운드만 내는 일(설계, 조사)인가.
    fn is_plain(&self) -> bool {
        self.works.first().is_some_and(|item| is_plain(&item.work))
    }

    fn site(&self) -> &Site {
        self.site.as_ref().expect("코드의 일이 있으면 자리가 있다")
    }

    fn tree(&self, ctx: &Ctx) -> PathBuf {
        slot_path(&ctx.home, &self.site().slot)
    }
}

/// 커밋과 시험 없이 라운드만 내는 일.
fn is_plain(work: &Work) -> bool {
    [SessionRole::Architect, SessionRole::Researcher].iter().any(|role| role.as_str() == work.role)
}

pub(crate) fn cmd_submit(ctx: &Ctx, args: &SubmitArgs) -> Result<Exit, PmError> {
    let guard = interrupt_guard()?;
    let row = registered(ctx)?;
    // 이름 바꾸기는 이 제출이 끝난 뒤에 한다. PM 은 이 task 의 어느 슬롯이나 board 의 문서도 낸다.
    let mut slots: Slots = row.work.iter().map(|work| work.slot.clone()).collect();
    if row.is_pm() {
        slots.extend(records_of(ctx)?.leases.iter().filter(|lease| lease.session == row.task).map(|lease| Some(lease.slot.clone())));
        slots.insert(None);
    }
    let Some(_names) = share_names(ctx, &slots, &|| guard.interrupted())? else { return Ok(Exit::Interrupted) };
    // 기다리는 동안 이름이 바뀌었을 수 있다.
    let row = registered(ctx)?;
    if row.is_pm() {
        return submit_as_pm(ctx, args, &row, &guard);
    }
    let plan = plan_submit(ctx, args, row)?;
    if guard.interrupted() {
        return Ok(Exit::Interrupted);
    }
    let mut summary = Vec::new();
    if !plan.works.is_empty() {
        let Some(done) = commit_changes(ctx, args, &plan, &guard)? else { return Ok(Exit::Interrupted) };
        summary.push(done);
        if guard.interrupted() {
            return Ok(Exit::Interrupted);
        }
    }
    let documents = match commit_docs(ctx, &plan) {
        Ok(documents) => documents,
        Err(PmError::Reject(_)) if guard.interrupted() => return Ok(Exit::Interrupted),
        Err(error) => return Err(not_shared(error, "고친 문서와 맡은 일은 그대로다")),
    };
    summary.extend(documents);
    tell_unmarked_docs(ctx, &plan.row)?;
    if args.commit_only || guard.interrupted() {
        return Ok(if guard.interrupted() { Exit::Interrupted } else { Exit::Success });
    }
    if !plan.works.is_empty() {
        let commit = match close_rounds(ctx, &plan) {
            Ok(commit) => commit,
            Err(PmError::Reject(_)) if guard.interrupted() => return Ok(Exit::Interrupted),
            Err(error) => return Err(not_shared(error, "맡은 일은 그대로다")),
        };
        if let Some(site) = plan.site.as_ref().filter(|_| plan.review.is_none() && !plan.is_plain()) {
            set_solving(ctx, &site.slot, None)?;
        }
        if plan.review == Some(Review::Verdict) {
            return show_developer_rounds(ctx, &plan, commit.as_deref());
        }
    }
    finish_work(ctx, &plan, &summary.join("\n"), &guard)
}

// ── 단계 1 ───────────────────────────────────────────────────────────────

fn plan_submit(ctx: &Ctx, args: &SubmitArgs, row: SessionRow) -> Result<Plan, PmError> {
    if row.work.is_empty() {
        return Err(stop(format!("{} 에 맡은 일이 없다. 일은 PM 이 `pm session assign` 으로 맡긴다", row.name)));
    }
    let rest: Vec<String> = args.rest.iter().map(|word| doc_target(&row, word).unwrap_or_else(|| word.clone())).collect();
    let (targets, text) = match rest.split_last() {
        Some((last, targets)) if !is_target(last) && doc_target(&row, last).is_none() => (targets, Some(read_text_arg(last)?)),
        _ => (rest.as_slice(), None),
    };
    let mut problems: Vec<String> = text.as_deref().and_then(message_text_problem).into_iter().collect();
    let (docs, mut code): (Vec<Work>, Vec<Work>) = selected_works(&row, targets)?.into_iter().partition(|work| work.doc.is_some());
    let pm = pm_to_tell(ctx, &row, code.first())?;
    let review = if code.iter().any(|work| work.role == SessionRole::CodeReviewer.as_str()) { Some(plan_review(ctx, &row, &mut code)?) } else { None };
    let mut slots: Vec<&str> = code.iter().filter_map(|work| work.slot.as_deref()).collect();
    slots.sort_unstable();
    slots.dedup();
    let slot = match slots.as_slice() {
        [slot] => Some(slot.to_string()),
        [] if code.iter().all(|work| work.role == SessionRole::Researcher.as_str()) => None,
        [] => return Err(stop("맡은 일에 슬롯이 적혀 있지 않다. PM 에게 알린다: `pm session send pm '<글>'`")),
        several => return Err(stop(format!("맡은 일의 슬롯이 둘 이상이다 ({}). 티켓을 적어 나눠 낸다: `pm session submit <티켓>`", several.join(", ")))),
    };
    if code.windows(2).any(|pair| pair[0].role != pair[1].role) {
        problems.push("하는 일이 다른 티켓을 함께 내지 않는다. 티켓을 적어 나눠 낸다: `pm session submit <티켓>`".into());
    }
    if args.commit_only && code.iter().any(is_plain) {
        problems.push("설계와 조사에는 커밋할 것이 없다. `--commit-only` 없이 낸다".into());
    }
    let mut works = Vec::new();
    for work in code {
        let id = work.ticket.clone().unwrap_or_default();
        match TicketFacts::load(ctx, &id)? {
            Ok(ticket) => works.push(Submitting { work, ticket }),
            Err(problem) => problems.push(problem),
        }
    }
    if !args.commit_only {
        for item in &works {
            problems.extend(round_problem(item, review, &row.name)?);
            problems.extend(unanswered(item));
        }
    }
    let site = match slot {
        None => None,
        Some(slot) => {
            let cluster = works.first().map(|item| item.ticket.cluster.clone()).unwrap_or_default();
            let branch = cluster_field(&ctx.home, &cluster, BRANCH_KEY, ctx.out)?;
            if branch.is_none() && !works.is_empty() {
                problems.push(format!("묶음 기록 {cluster} 에 브랜치가 없다. PM 에게 알린다: `pm session send {pm} '<글>'`"));
            }
            branch.map(|branch| Site { slot, branch })
        }
    };
    let plan = Plan { row, works, site, docs, review, text };
    let changed = my_docs(ctx, &plan)?;
    problems.extend(doc_problems(ctx, &plan.row, &changed)?);
    if let Some(unchanged) = plan.docs.iter().filter_map(|work| work.doc.as_deref()).find(|doc| plan.text.is_none() && !changed.iter().any(|path| shown(ctx, path) == **doc)) {
        problems.push(format!("{unchanged} 에 고친 것이 없다. 고칠 것이 없으면 까닭을 적는다: `pm session submit {unchanged} '<까닭>'`"));
    }
    stop_if_any(&problems)?;
    Ok(plan)
}

/// 이 일의 문제를 알릴 PM 의 이름. 프로젝트의 세션이면 그 리뷰를 맡긴 PM 이다. 기다리는 리뷰를 먼저 낼 때는 지금 리뷰를 맡긴 PM 이 아니다.
fn pm_to_tell(ctx: &Ctx, row: &SessionRow, work: Option<&Work>) -> Result<String, PmError> {
    let Some(work) = work.filter(|_| row.project_wide()) else { return Ok(PM_NAME.to_string()) };
    Ok(records_of(ctx)?.work_task(row, work).map_or(PM_NAME.to_string(), pm_of))
}

/// 맡은 문서를 가리키는 말이면 그 문서의 경로. 경로 전체나 파일 이름을 받는다.
fn doc_target(row: &SessionRow, word: &str) -> Option<String> {
    let word = word.replace('\\', "/");
    row.work.iter().filter_map(|work| work.doc.as_ref()).find(|doc| **doc == word || doc.rsplit('/').next() == Some(&word)).cloned()
}

/// 제출할 일 — 적은 대상들, 적지 않았으면 맡긴 메시지 하나에 든 일 전부나 맡은 문서 전부. 프로젝트의 세션이면 지금 리뷰다.
fn selected_works(row: &SessionRow, targets: &[String]) -> Result<Vec<Work>, PmError> {
    let named = |work: &Work, target: &String| [&work.ticket, &work.cluster, &work.doc].into_iter().any(|name| name.as_ref() == Some(target));
    let missing: Vec<&str> = targets.iter().filter(|target| !row.work.iter().any(|work| named(work, target))).map(String::as_str).collect();
    let open = || row.work.iter().map(Work::target).collect::<Vec<_>>().join(", ");
    if !missing.is_empty() {
        return Err(stop(format!("{} 는 이 세션이 맡은 일이 아니다. 맡은 일: {}", missing.join(", "), open())));
    }
    let asked = if targets.is_empty() { row.now_and_waiting().0 } else { &row.work };
    let works: Vec<Work> = asked.iter().filter(|work| targets.is_empty() || targets.iter().any(|target| named(work, target))).cloned().collect();
    let together = works.iter().all(|work| work.message == works[0].message) || works.iter().all(|work| work.doc.is_some());
    if targets.is_empty() && !together {
        return Err(stop(format!("따로 맡은 일이 둘 이상이다 ({}). 낼 것을 적는다: `pm session submit <티켓이나 문서>`", open())));
    }
    Ok(works)
}

/// 리뷰를 내는 방법. 볼 구현 라운드가 있으면 판정과 대조로 두 번 낸다. 판정을 내지 않은 티켓이 남았으면 그 티켓들만 이번에 낸다.
fn plan_review(ctx: &Ctx, row: &SessionRow, works: &mut Vec<Work>) -> Result<Review, PmError> {
    let messages: Vec<u64> = works.iter().map(|work| work.message).collect();
    let mut together = Vec::new();
    for work in row.work.iter().filter(|work| messages.contains(&work.message)) {
        let (Some(ticket), Some(round)) = (&work.ticket, &work.round) else { continue };
        together.extend(TicketFacts::load(ctx, ticket)?.ok().map(|facts| (facts, round_file(round))));
    }
    review_way(&together, &row.name, works, &|work| committed_review_stage(ctx, work.round.as_deref().unwrap_or_default()))
}

/// 함께 맡은 리뷰들(티켓, 라운드 파일)로 정한다. `stage` 는 올린 글로 본 단계다.
pub(crate) fn review_way(together: &[(TicketFacts, &str)], name: &str, works: &mut Vec<Work>, stage: &dyn Fn(&Work) -> Result<ReviewStage, PmError>) -> Result<Review, PmError> {
    if together.iter().all(|(facts, round)| facts.rounds_to_compare(round, name).is_empty()) {
        return Ok(Review::Once);
    }
    let mut open = Vec::new();
    for work in works.iter() {
        if stage(work)? == ReviewStage::Open {
            open.push(work.clone());
        }
    }
    if open.is_empty() {
        return Ok(Review::Compare);
    }
    *works = open;
    Ok(Review::Verdict)
}

/// `name` 의 세션이 맡은 라운드를 낼 수 없는 까닭. 리뷰는 낸 라운드하고만 견준다. 옆 세션이 쓰는 중인 라운드의 틀린 꼴은 상관없다.
pub(crate) fn round_problem(item: &Submitting, review: Option<Review>, name: &str) -> Result<Option<String>, PmError> {
    let (ticket, work) = (&item.ticket, &item.work);
    let file = round_file(work.round.as_deref().unwrap_or_default());
    let Some((round, (ordinal, role))) = ticket.rounds.iter().find(|round| round.file_name == file).zip(parse_round_filename(file)) else {
        return Ok(Some(format!("{} 의 라운드 파일 {file} 이 없다", ticket.id)));
    };
    if role == SessionRole::Developer.as_str() {
        return Ok(developer_submit_problem(&ticket.text, &ticket.rounds, ordinal)?.map(|problem| format!("{}: {problem}", ticket.id)));
    }
    if role == SessionRole::Qa.as_str() {
        return Ok(qa_submit_problem(&round.text).map(|problem| format!("{}: {file} 에 {problem}", ticket.id)));
    }
    if is_plain(work) {
        return Ok(plain_submit_problem(&role, round).map(|problem| format!("{}: {problem}", ticket.id)));
    }
    if round.pending {
        return Ok(Some(format!("{}: {file} 이 빈 양식 그대로다. 판정과 지적을 적는다", ticket.id)));
    }
    let others: Vec<Round> = ticket.rounds.iter().filter(|other| !(other.ordinal == ordinal && other.role == role) && is_submitted(&other.text)).cloned().collect();
    let problem = review_collect_problem(&round.text, &ticket.text, &others, &role)?;
    if let Some(problem) = problem {
        return Ok(Some(format!("{}: {file} 를 받을 수 없다. {problem}", ticket.id)));
    }
    let beside = confirmed_beside(&ticket.rounds, ordinal, name).map_err(review_engine_error)?;
    if !beside.is_empty() {
        let found: Vec<String> = beside.iter().map(|(finding, round)| format!("{finding} ({round})")).collect();
        return Ok(Some(format!("{}: {file} 의 확인에 같은 변경을 본 다른 리뷰의 지적이 있다: {}. 아직 고치지 않은 것이라 확인하지 않는다. 그 행을 지운다", ticket.id, found.join(", "))));
    }
    let verdict = round_verdict(&round.text).map_err(review_engine_error)?;
    if let Some(diagnostic) = verdict.diagnostic {
        return Ok(Some(format!("{}: {file} 의 판정을 읽을 수 없다. {}", ticket.id, diagnostic.message())));
    }
    if review != Some(Review::Compare) {
        return Ok(None);
    }
    Ok(read_lesson_checks(&round.text, &lesson_counts(ticket, file, name)).err().map(|missing| {
        let rounds: Vec<String> = ticket.rounds_to_compare(file, name).iter().map(|round| format!("{}/{}", ticket.id, round.file_name)).collect();
        format!("{}: {file} 의 대조가 끝나지 않았다. 볼 구현 라운드: {}\n    {}", ticket.id, rounds.join(", "), missing.join("\n    "))
    }))
}

/// 구현과 구현을 보는 리뷰의 라운드에 답하지 않은 완료 조건이 있으면 그 글. 빈 양식은 다른 까닭으로 이미 걸린다.
pub(crate) fn unanswered(item: &Submitting) -> Option<String> {
    let (ticket, file) = (&item.ticket, round_file(item.work.round.as_deref().unwrap_or_default()));
    let round = ticket.rounds.iter().find(|round| round.file_name == file && !round.pending)?;
    let answers = round.role == SessionRole::Developer.as_str() || (round.role == SessionRole::CodeReviewer.as_str() && ticket.reviewed_design(file).is_none());
    answers.then(|| missing_answers_problem(&ticket.text, &ticket.rounds, round, &format!("{}/{file}", ticket.id))).flatten()
}

/// `name` 의 세션이 내는 이 리뷰가 볼 구현 라운드마다의 배운 점 수.
pub(crate) fn lesson_counts(ticket: &TicketFacts, review: &str, name: &str) -> Vec<(String, usize)> {
    ticket.rounds_to_compare(review, name).iter().map(|round| (round.file_name.clone(), lessons(&round.text).map_or(0, |found| found.len()))).collect()
}

// ── 단계 2 ───────────────────────────────────────────────────────────────

/// 슬롯의 차례를 잡고 자기 변경을 시험하고 커밋한다. 끊기면 None 이다.
fn commit_changes(ctx: &Ctx, args: &SubmitArgs, plan: &Plan, guard: &InterruptGuard) -> Result<Option<String>, PmError> {
    if plan.is_plain() {
        return round_only(ctx, plan).map(Some);
    }
    if plan.works.iter().all(|item| item.ticket.reviewed_design(round_file(item.work.round.as_deref().unwrap_or_default())).is_some()) && plan.review.is_some() {
        // 설계의 리뷰는 코드를 보지 않아 슬롯에 남의 변경이 있어도 된다.
        return verdict_summary(ctx, plan).map(Some);
    }
    let (tree, Site { slot, branch }) = (plan.tree(ctx), plan.site());
    let done = with_slot_lock(ctx, slot, &format!("{} 의 제출", plan.row.name), &|| guard.interrupted(), || {
        let solved = resume_halted(ctx, args, plan, &tree)?;
        if let Some(problem) = tree_problem(ctx, &tree, branch, &pm_to_tell(ctx, &plan.row, plan.works.first().map(|item| &item.work))?)? {
            return Err(stop(problem));
        }
        if plan.review.is_some() {
            return review_summary(ctx, plan, &tree).map(Some);
        }
        let (files, others) = my_changes(ctx, args, plan, &tree, solved.as_ref())?;
        if let Some(solved) = solved.as_ref().filter(|_| files.is_empty()) {
            return test_solved(ctx, plan, &tree, solved, others, guard);
        }
        if files.is_empty() {
            clear_marks(ctx, &Desk { row: &plan.row, slot, tree: &tree })?;
            ctx.out.line("커밋: 없음 (바뀐 파일 없음)");
            return Ok(Some(earlier_summary(&records_of(ctx)?, plan)));
        }
        if let Some(problem) = inner_branch_problem(ctx.git, &tree, branch, &files)? {
            return Err(stop(format!("{problem}. 커밋하지 않았다. PM 에게 알린다: `pm session send pm '<글>'`")));
        }
        let content = content_of(ctx, slot, &tree, &files)?;
        // 충돌을 푼 파일도 함께 시험한다.
        let seen: Vec<String> = files.iter().chain(solved.iter().flat_map(|solved| &solved.files).filter(|path| !files.contains(path))).cloned().collect();
        let desk = Desk { row: &plan.row, slot, tree: &tree };
        let repo = leased(&records_of(ctx)?, slot)?.repo.clone();
        confirm_asked_files(ctx, &plan.row, &repo, &seen, &plan.targets())?;
        let Some(Tested { ran, notice, now }) = tested(ctx, &desk, &test_plan(ctx, &repo, &seen)?, &seen, &content, others, guard)? else { return Ok(None) };
        let title = plan.text.as_deref().map(str::to_string).unwrap_or_else(|| plan.works[0].ticket.title.clone());
        let message = format!("{} {}", plan.tickets().join(", "), title);
        let record = |commit: WorkCommit| {
            edit_records(&ctx.home, |records| {
                if let Some(row) = records.by_id_mut(plan.row.id) {
                    for work in row.work.iter_mut().filter(|work| work.ticket.is_some() && plan.is_mine(work)) {
                        work.commits.push(commit.clone());
                    }
                }
                Ok(())
            })?;
            clear_marks(ctx, &desk)
        };
        let now = now.filter(|_| seen == files);
        if commit_tested(ctx, &desk, branch, &files, &content, now, &message, &ran, &record, guard)?.is_none() {
            return Ok(None);
        }
        let mut summary = earlier_summary(&records_of(ctx)?, plan);
        if let Some(notice) = notice {
            ctx.out.line(notice);
            summary.push_str(&format!("\n{notice}"));
        }
        Ok(Some(summary))
    })?;
    Ok(done.flatten())
}

/// 제출하는 세션과 그 슬롯.
pub(crate) struct Desk<'a> {
    pub row: &'a SessionRow,
    pub slot: &'a str,
    pub tree: &'a Path,
}

/// 시험한 내용을 커밋하고 `record` 로 적은 뒤 한 줄을 낸다. `now` 는 같은 `files` 로 시험이 끝난 뒤에 만든 내용이다(`commit_content`). 커밋의 번호이고, 끊기면 None 이다.
#[allow(clippy::too_many_arguments)]
pub(crate) fn commit_tested(
    ctx: &Ctx, desk: &Desk, branch: &str, files: &[String], content: &Content, now: Option<Content>, message: &str, ran: &TestsRun,
    record: &dyn Fn(WorkCommit) -> Result<(), PmError>, guard: &InterruptGuard,
) -> Result<Option<String>, PmError> {
    let made = |sha: &str, patch: String, tests: &[(String, i64)]| WorkCommit { sha: sha.to_string(), patch, tests: tests.to_vec(), no_tests: ran.no_tests.clone() };
    let sha = match commit_content(ctx, desk.slot, desk.tree, branch, files, content, now, message)? {
        CommitOutcome::Made { sha, patch } => {
            record(made(&sha, patch, &ran.tests))?;
            sha
        }
        CommitOutcome::Refused(_) if guard.interrupted() => return Ok(None),
        CommitOutcome::Refused(text) => return Err(stop(format!("git 이 커밋을 받지 않았다. 고치고 다시 부른다.\n{text}"))),
        CommitOutcome::Changed(paths) => return Err(stop(format!("시험하는 동안 파일이 바뀌었다. 커밋하지 않았다. 같은 명령을 다시 부른다.\n  {}", paths.join("\n  ")))),
        CommitOutcome::Differs { sha, patch, paths } => {
            record(made(&sha, patch, &[]))?;
            return Err(stop(format!("커밋 {} 의 내용이 시험한 것과 다르다(커밋 훅이 바꾼 파일: {}). 커밋은 남아 있다. 확인한 뒤 다시 부른다", short_sha(&sha), paths.join(", "))));
        }
    };
    forget_asked(ctx, desk.row.id)?;
    ctx.out.line(&format!("커밋: {} {} (파일 {}개)", short_sha(&sha), message.lines().next().unwrap_or_default(), files.len()));
    Ok(Some(sha))
}

/// 하다 만 재배치를 이 세션이 푼 파일로 이어 끝내고, 새로 생긴 커밋을 맡은 일에 적는다. 돌려주는 것은 이어 끝낸(이번이나 앞에) 재배치다. 다음 커밋도
/// 충돌하거나 이을 수 없으면 거절이다.
fn resume_halted(ctx: &Ctx, args: &SubmitArgs, plan: &Plan, tree: &Path) -> Result<Option<Solving>, PmError> {
    let (git, slot) = (SlotGit::new(ctx.git, ctx.env, tree)?, &plan.site().slot);
    let to_pm = |text: &str| format!("PM 에게 알린다: `pm session send pm '{text}'`");
    if plan.works.iter().any(|item| item.work.role != SessionRole::Developer.as_str()) {
        return match halted(&git)? {
            Some(found) => Err(stop(format!("{slot} 에 하다 만 {}이 있다. 끝난 뒤에 낸다. {}", found.what(), to_pm(&format!("{slot} 의 {} 때문에 낼 수 없다", found.what()))))),
            None => Ok(None),
        };
    }
    let alone = working_together(&records_of(ctx)?, plan).is_empty();
    match resume(ctx, &git, &Solver { slot, row: &plan.row, alone, add: &args.add, leave: &args.leave })? {
        Resumed::Nothing => {}
        Resumed::Done => ctx.out.line("재배치를 이어 끝냈다"),
        Resumed::Stuck(text) if halted(&git)?.is_some_and(|found| found.broken()) => {
            let ask = format!("{slot} 의 재배치를 되돌려 달라: pm worktree rebase {slot} --abort");
            return Err(stop(format!("{text}\n{}", to_pm(&ask))));
        }
        Resumed::Stuck(text) => return Err(stop(text)),
        Resumed::Next(files, next) => return Err(PmError::Reject(format!("재배치를 이어 갔다. 다음 커밋도 충돌한다.{files}\n{}", next_step(ctx, plan, &next)?))),
    }
    let Some(state) = solving(&records_of(ctx)?, slot) else { return Ok(None) };
    after_rebase(ctx, slot, &git, &state.onto).map_err(slot_error)?;
    let made = solved_commits(ctx, &git, slot, &state)?;
    edit_records(&ctx.home, |records| {
        let works = records.by_id_mut(plan.row.id).into_iter().flat_map(|row| &mut row.work);
        for work in works.filter(|work| work.ticket.is_some() && plan.is_mine(work)) {
            work.commits.extend(made.iter().map(|commit| WorkCommit { sha: commit.sha.clone(), patch: commit.patch.clone(), tests: Vec::new(), no_tests: Vec::new() }));
        }
        Ok(())
    })?;
    Ok(Some(state))
}

/// 다음 충돌을 이 세션이 풀 수 있으면 할 일, 아니면 PM 에게 부탁하는 줄.
fn next_step(ctx: &Ctx, plan: &Plan, next: &Halted) -> Result<String, PmError> {
    let (records, slot) = (records_of(ctx)?, &plan.site().slot);
    for path in &next.unmerged {
        if write_refusal(&ctx.home, &records, &plan.row, &GuardPlace::Slot { slot: slot.clone(), key: path.clone() })?.is_some() {
            return Ok(format!("이 세션이 고칠 수 없는 파일이다. PM 에게 부탁한다: `pm session send pm '{slot} 의 재배치 충돌을 맡겨 달라: {}'`", next.unmerged.join(", ")));
        }
    }
    Ok(format!("충돌 표시를 고친 뒤 다시: `pm session submit {}`", plan.targets()))
}

/// 재배치를 이어 끝냈고 더 고친 파일이 없을 때. 푼 파일을 시험하고 그 결과를 새 커밋에 적는다.
fn test_solved(ctx: &Ctx, plan: &Plan, tree: &Path, solved: &Solving, others: usize, guard: &InterruptGuard) -> Result<Option<String>, PmError> {
    let desk = Desk { row: &plan.row, slot: &plan.site().slot, tree };
    let repo = leased(&records_of(ctx)?, desk.slot)?.repo.clone();
    let content = content_of(ctx, desk.slot, tree, &[])?;
    let Some(Tested { ran, notice, .. }) = tested(ctx, &desk, &test_plan(ctx, &repo, &solved.files)?, &solved.files, &content, others, guard)? else { return Ok(None) };
    edit_records(&ctx.home, |records| {
        let works = records.by_id_mut(plan.row.id).into_iter().flat_map(|row| &mut row.work);
        for commit in works.filter(|work| work.ticket.is_some() && plan.is_mine(work)).filter_map(|work| work.commits.last_mut()) {
            (commit.tests, commit.no_tests) = (ran.tests.clone(), ran.no_tests.clone());
        }
        Ok(())
    })?;
    clear_marks(ctx, &desk)?;
    let mut summary = format!("{}. 재배치 충돌을 풂: {}", earlier_summary(&records_of(ctx)?, plan), solved.files.join(", "));
    if let Some(notice) = notice {
        ctx.out.line(notice);
        summary.push_str(&format!("\n{notice}"));
    }
    Ok(Some(summary))
}

/// 이 세션이 고친 변경의 경로들과 슬롯에 남는 다른 변경의 수. 가를 수 없거나 이 세션이 고칠 수 없는 파일이 있으면 거절이다. 재배치에 든 파일을 적은
/// `--add`, `--leave` 는 이미 쓰였다.
fn my_changes(ctx: &Ctx, args: &SubmitArgs, plan: &Plan, tree: &Path, solved: Option<&Solving>) -> Result<(Vec<String>, usize), PmError> {
    let records = records_of(ctx)?;
    let slot = &plan.site().slot;
    let changes = slot_changes(ctx.git, tree)?;
    let editing = &leased(&records, slot)?.editing;
    let together = working_together(&records, plan);
    let used = |path: &&String| solved.is_some_and(|solved| solved.files.contains(path)) && !changes.iter().any(|change| change.path == **path);
    let given = |paths: &[String]| paths.iter().filter(|path| !used(path)).cloned().collect::<Vec<_>>();
    let split = split_changes(&changes, editing, plan.row.id, together.is_empty(), &given(&args.add), &given(&args.leave)).map_err(|problems| stop_if_any(&problems).expect_err("걸린 것이 있다"))?;
    let command = format!("pm session submit {}", plan.targets());
    let options = |option: &str, paths: &[String]| paths.iter().map(|path| format!(" {option} {}", shell_word(path))).collect::<String>();
    if !split.unmarked.is_empty() {
        return Err(stop(format!(
            "아무도 표시하지 않은 변경이 있다.\n  {}\n자기가 바꿨으면 `{command}{}`, 아니면 `{command}{}`.\n이 슬롯에서 함께 일하는 세션: {}. 누구 것인지 모르면 `pm session send {} '<글>'` 로 묻는다.",
            split.unmarked.join("\n  "),
            options("--add", &split.unmarked),
            options("--leave", &split.unmarked),
            together.join(", "),
            together[0]
        )));
    }
    if let Some(path) = split.mine.iter().find(|path| is_stray_repo(path)) {
        return Err(stop(format!("{path} 는 submodule 로 등록하지 않은 git 저장소라 커밋에 넣지 못한다. 안의 `.git` 을 없애거나 PM 에게 부탁한다: `pm session send pm '<부탁>'`")));
    }
    let mut refused: Vec<(String, String)> = Vec::new();
    for path in split.mine.iter().filter(|_| !plan.row.is_pm()) {
        let place = GuardPlace::Slot { slot: slot.clone(), key: path.clone() };
        refused.extend(write_refusal(&ctx.home, &records, &plan.row, &place)?.map(|text| (path.clone(), text)));
    }
    if !refused.is_empty() {
        let lines: String = refused.iter().map(|(path, text)| format!("  {path}: {text}\n")).collect();
        let paths: Vec<String> = refused.into_iter().map(|(path, _)| path).collect();
        return Err(stop(format!("이 세션이 고칠 수 없는 파일의 변경이 있다.\n{lines}되돌리거나 남긴다: `{command}{}`", options("--leave", &paths))));
    }
    let others = changes.len() - split.mine.len();
    Ok((split.mine, others))
}

/// 슬롯의 대여 줄. 없으면 어느 저장소인지 모르므로 멈춘다.
pub(crate) fn leased<'r>(records: &'r Records, slot: &str) -> Result<&'r Lease, PmError> {
    records.lease(slot).ok_or_else(|| stop(format!("{slot} 이 대여 기록에 없다. PM 에게 알린다: `pm session send pm '<글>'`")))
}

/// 슬롯에서 바로 돌린 시험이 그동안 다른 세션이 고친 파일에 기댔을 수 있으면 그 까닭. 고치는 세션의 표시가 없는 변경은 시험이 남긴 산출물로 본다.
fn leaned_on_others(ctx: &Ctx, desk: &Desk) -> Result<Option<String>, PmError> {
    let records = records_of(ctx)?;
    let editing = &leased(&records, desk.slot)?.editing;
    let split = split_changes(&slot_changes(ctx.git, desk.tree)?, editing, desk.row.id, true, &[], &[]).map_err(|problems| stop(problems.join("\n")))?;
    if split.others.is_empty() {
        return Ok(None);
    }
    let files: Vec<String> = split.others.iter().map(|(path, id)| format!("  {path} ({})", session_name(&records, *id))).collect();
    Ok(Some(format!("시험하는 동안 다른 세션이 파일을 고쳤다. 커밋하지 않았다. 같은 명령을 다시 부르면 그 변경이 없는 사본에서 시험한다.\n{}", files.join("\n"))))
}

fn session_name(records: &Records, id: u64) -> &str {
    records.by_id(id).map_or("끝난 세션", |row| row.name.as_str())
}

/// 셸에 그대로 붙여 넣을 낱말.
pub(crate) fn shell_word(text: &str) -> String {
    let plain = text.chars().all(|character| character.is_alphanumeric() || matches!(character, '/' | '.' | '_' | '-' | '+' | '@'));
    if plain { text.to_string() } else { format!("'{}'", text.replace('\'', "'\\''")) }
}

/// 같은 슬롯에 맡은 일이 있는 다른 세션의 이름.
fn working_together(records: &Records, plan: &Plan) -> Vec<String> {
    records
        .sessions
        .iter()
        .filter(|row| row.id != plan.row.id && row.work.iter().any(|work| work.slot.as_deref() == Some(plan.site().slot.as_str())))
        .map(|row| row.name.clone())
        .collect()
}

// ── 확인이 필요한 파일 ───────────────────────────────────────────────────

const ASKED_KEY: &str = "asked";

/// 세션 행의 `asked` 를 바꾼다. None 이면 지운다.
fn set_asked(ctx: &Ctx, id: u64, asked: Option<JValue>) -> Result<(), PmError> {
    edit_records(&ctx.home, |records| {
        if let Some(row) = records.by_id_mut(id) {
            row.extra.retain(|(key, _)| key != ASKED_KEY);
            row.extra.extend(asked.map(|asked| (ASKED_KEY.to_string(), asked)));
        }
        Ok(())
    })
}

/// 확인은 커밋 한 번에만 쓰인다.
fn forget_asked(ctx: &Ctx, id: u64) -> Result<(), PmError> {
    if records_of(ctx)?.by_id(id).is_some_and(|row| row.extra.iter().any(|(key, _)| key == ASKED_KEY)) { set_asked(ctx, id, None) } else { Ok(()) }
}

/// `areas.md` 의 `ask` 칸에 적은 파일이 바뀌었으면 사용자의 확인이 있어야 지난다. 확인은 보인 파일에만 쓰인다. 역할 세션이면 PM 에게 한 번 알린다.
pub(crate) fn confirm_asked_files(ctx: &Ctx, row: &SessionRow, repo: &str, files: &[String], targets: &str) -> Result<(), PmError> {
    let cell = repo_ask(&ctx.home, repo)?.unwrap_or_default();
    let rules = parse_ask(&cell).map_err(|problem| stop(format!("저장소 {repo} 의 확인할 명령을 읽을 수 없다. {problem}. 고친다: `pm config verify {repo} --ask '<명령>'`")))?;
    let asked = asked_files(&rules, files, Os::CURRENT);
    if asked.is_empty() {
        return Ok(());
    }
    let words: Vec<String> = ["pm", "session", "submit"].into_iter().chain(targets.split_whitespace()).map(str::to_string).collect();
    let command = words.join(" ");
    let records = records_of(ctx)?;
    let shown = records.by_id(row.id).and_then(|row| row.extra.iter().find(|(key, _)| key == ASKED_KEY)).map(|(_, shown)| shown.clone()).filter(|shown| {
        let known: Vec<&str> = shown.get("files").into_iter().flat_map(|files| if let JValue::Arr(files) = files { files.as_slice() } else { &[] }).filter_map(JValue::as_str).collect();
        shown.get("command").and_then(JValue::as_str) == Some(&command) && asked.iter().all(|file| known.contains(&file.as_str()))
    });
    if shown.as_ref().is_some_and(|shown| shown.get("granted") == Some(&JValue::Bool(true))) {
        return Ok(());
    }
    let noted = |granted: bool| {
        let files = asked.iter().cloned().map(JValue::Str).collect();
        JValue::Obj(vec![("command".into(), JValue::Str(command.clone())), ("files".into(), JValue::Arr(files)), ("granted".into(), JValue::Bool(granted))])
    };
    let pm = records.named(&row.task, PM_NAME);
    let sessions: Vec<String> = [Some(row), pm].into_iter().flatten().map(|row| row.session.clone()).filter(|session| !session.is_empty()).collect();
    let why = match take_grant(&ctx.home, &sessions, &words)? {
        GrantUse::Used if shown.is_some() => return set_asked(ctx, row.id, Some(noted(true))),
        GrantUse::Used => "받은 확인을 쓰지 않았다. 앞에 보인 파일과 다르다\n".to_string(),
        GrantUse::Forged => "받은 확인을 쓰지 않았다. 확인의 기록이 입력 훅이 쓴 꼴이 아니다\n".to_string(),
        GrantUse::Unproven(reason) => format!("받은 확인을 쓰지 않았다. {reason}\n"),
        GrantUse::Absent => String::new(),
    };
    let line = grant_text(&words).map_err(stop)?;
    if shown.is_none() {
        set_asked(ctx, row.id, Some(noted(false)))?;
        if let Some(pm) = pm.map(|pm| pm.id).filter(|_| !row.is_pm()) {
            let text = format!("사용자의 확인이 필요한 파일이 바뀌었다: {}. 확인하면 사용자가 이 입력창에 줄 하나를 적는다. 그 줄은 {} 의 제출 출력에 있다", asked.join(", "), row.name);
            edit_records(&ctx.home, |records| {
                post(&ctx.home, ctx.clock, records, NewMail { kind: MailKind::Notice, from: Some(row), to: pm, tickets: Vec::new(), rounds: Vec::new(), text: text.clone() }).map(drop)
            })?;
            if let Err(Unreached::Reason(reason)) = wake_or_reason(ctx, pm)? {
                ctx.out.line(&format!("깨우지 못함: {reason}"));
            }
        }
    }
    Err(stop(format!(
        "사용자의 확인이 필요한 파일이 바뀌었다: {}\n{why}확인하면 사용자가 PM 세션의 입력창에 아래 줄을 그대로 적는다. 커밋 한 번에만 쓰인다.\n  {line}\n적은 뒤 다시: `{command}`",
        asked.join(", ")
    )))
}

/// 앞에서 실패한 내용이 이번에 통과했을 때의 알림.
const FAILED_BEFORE: &str = "알림: 같은 내용의 전체 시험이 앞에서 실패했다. 커밋은 했으나, QA 가 까닭을 가리기 전에는 리뷰를 맡길 수 없다";

/// 커밋할 내용의 전체 시험 기록. 전체 시험을 돌리는 제출이 아니거나 검증하지 않기로 한 저장소면 None 이다.
fn whole_subject(ctx: &Ctx, tree: &Path, tests: &TestPlan, content: &Content) -> Result<Option<Subject>, PmError> {
    if *tests != TestPlan::Whole {
        return Ok(None);
    }
    // 검증 방법을 정하지 않은 저장소는 `run_submit_tests` 가 거절한다.
    Ok(tree_subject(ctx, tree, &content.tree)?.ok().filter(|subject| subject.command.is_some()))
}

/// 통과한 시험.
pub(crate) struct Tested {
    pub ran: TestsRun,
    /// 커밋한 뒤 낼 알림.
    pub notice: Option<&'static str>,
    /// 시험이 끝난 뒤 다시 만든 내용. 만들지 않았거나 그 뒤에 원격을 오갔으면 None 이다.
    pub now: Option<Content>,
}

/// 시험을 돌린다. 실패하면 거절이고 끊기면 None 이다.
pub(crate) fn tested(ctx: &Ctx, desk: &Desk, tests: &TestPlan, files: &[String], content: &Content, others: usize, guard: &InterruptGuard) -> Result<Option<Tested>, PmError> {
    let Desk { row, slot, tree } = *desk;
    let log = session_file(&ctx.home, row.id, "log");
    let turns_end_commands = harness_for(ctx, &row.harness).is_ok_and(|harness| harness.can(row).delivery == Delivery::ByWatcher);
    if turns_end_commands {
        ctx.out.err_line("시험이 도는 동안 턴을 끝내지 않는다. 턴이 끝나면 이 명령도 끊긴다");
    }
    let whole = whole_subject(ctx, tree, tests, content)?;
    if let verdict @ Verdict::Passed(row) = &whole.as_ref().map_or(Ok(Verdict::Missing), |whole| judged(ctx, whole))? {
        // 커밋 훅이 거절한 내용을 그대로 다시 내는 때다.
        ctx.out.line(&format!("시험: 전체 {}", verdict_text(verdict, &row.command)));
        let ran = TestsRun { tests: vec![(row.command.clone(), row.rc)], log, names: Vec::new(), no_tests: Vec::new(), whole: true };
        return Ok(Some(Tested { ran, notice: None, now: None }));
    }
    let started = Instant::now();
    let ran = run_submit_tests(ctx, slot, tree, tests, content, others, &log)?;
    if guard.interrupted() {
        return Ok(None);
    }
    let leaned = if others == 0 && !ran.tests.is_empty() { leaned_on_others(ctx, desk)? } else { None };
    let (mut verdict, mut now) = (Verdict::Missing, None);
    if let (Some(whole), Some((_, code)), None) = (&whole, ran.tests.first(), &leaned) {
        // 시험하는 동안 바뀐 내용이면 이 트리의 결과가 아니다.
        if now.insert(content_of(ctx, slot, tree, files)?).tree == content.tree {
            verdict = record_submit_tests(ctx, whole, *code, started.elapsed().as_secs())?;
        }
    }
    if let Some((command, code)) = ran.tests.iter().find(|(_, code)| *code != 0) {
        let records = records_of(ctx)?;
        let editing: Vec<String> = records
            .leases
            .iter()
            .filter(|lease| lease.slot == slot)
            .flat_map(|lease| &lease.editing)
            .filter(|(_, id)| *id != row.id)
            .map(|(path, id)| format!("{path} ({})", session_name(&records, *id)))
            .collect();
        let others = if editing.is_empty() { String::new() } else { format!("\n  다른 세션이 고치는 파일: {}", editing.join(", ")) };
        return Err(stop(format!("시험이 실패해 커밋하지 않았다.\n시험: {} 실패 (종료 {code}). 출력 {}{others}", tested_names(tests, command), shown(ctx, &ran.log))));
    }
    let mut results: Vec<String> = Vec::new();
    if ran.whole {
        results.push(if ran.tests.is_empty() { "없음 (검증 방법이 none)".into() } else { "전체 통과".into() });
    }
    results.extend(ran.names.iter().map(|name| format!("{name} 통과")));
    results.extend(ran.no_tests.iter().map(|name| format!("{name} 시험 없음")));
    ctx.out.line(&format!("시험: {}", results.join(", ")));
    if let Some(problem) = leaned {
        return Err(stop(problem));
    }
    // 앞에서 실패한 내용이라 이번 통과로는 판정이 바뀌지 않는다.
    let failed_before = whole.filter(|_| matches!(verdict, Verdict::Failed(_)));
    if let Some(whole) = &failed_before {
        share_or_say(ctx, whole)?;
        now = None;
    }
    Ok(Some(Tested { ran, notice: failed_before.map(|_| FAILED_BEFORE), now }))
}

/// 그 명령을 시험으로 적은 모듈들. 저장소의 검증 명령이면 `전체` 다.
fn tested_names(plan: &TestPlan, command: &str) -> String {
    match plan {
        TestPlan::Whole => "전체".to_string(),
        TestPlan::Modules(modules) => modules.iter().filter(|(_, test)| test.as_deref() == Some(command)).map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(", "),
    }
}

/// 이 슬롯에서 이 세션의 표시를 모두 지운다.
pub(crate) fn clear_marks(ctx: &Ctx, desk: &Desk) -> Result<(), PmError> {
    edit_records(&ctx.home, |records| {
        for lease in records.leases.iter_mut().filter(|lease| lease.slot == desk.slot) {
            lease.editing.retain(|(_, id)| *id != desk.row.id);
        }
        Ok(())
    })
}

/// 이 일로 지금까지 한 커밋들.
fn commits_of(records: &Records, plan: &Plan) -> Vec<WorkCommit> {
    let mut commits: Vec<WorkCommit> = Vec::new();
    for work in records.by_id(plan.row.id).map(|row| row.work.as_slice()).unwrap_or_default().iter().filter(|work| plan.is_mine(work)) {
        for commit in &work.commits {
            if !commits.iter().any(|known| known.sha == commit.sha) {
                commits.push(commit.clone());
            }
        }
    }
    commits
}

fn earlier_summary(records: &Records, plan: &Plan) -> String {
    let commits = commits_of(records, plan);
    let label = SessionRole::work_label(&plan.works[0].work.role);
    if commits.is_empty() {
        format!("{label} 제출. 커밋 없음")
    } else {
        let shas: Vec<&str> = commits.iter().map(|commit| short_sha(&commit.sha)).collect();
        let tested = if commits.iter().all(|commit| commit.tests.is_empty()) { "시험 없음" } else { "시험 통과" };
        format!("{label} 제출. 커밋 {}. {tested}", shas.join(", "))
    }
}

/// 리뷰는 커밋하지 않는다. 슬롯에 변경이 있으면 거절이다.
fn review_summary(ctx: &Ctx, plan: &Plan, tree: &Path) -> Result<String, PmError> {
    let changes: Vec<String> = slot_changes(ctx.git, tree)?.into_iter().map(|change| change.path).collect();
    if !changes.is_empty() {
        return Err(stop(format!("리뷰를 내려는데 {} 에 변경이 있다: {}. 되돌린 뒤 다시 부른다", plan.site().slot, changes.join(", "))));
    }
    verdict_summary(ctx, plan)
}

fn verdict_summary(ctx: &Ctx, plan: &Plan) -> Result<String, PmError> {
    let (mut now, mut first, mut repeated) = (RoundVerdicts::default(), RoundVerdicts::default(), String::new());
    for item in &plan.works {
        let path = round_path(ctx, item.work.round.as_deref().unwrap_or_default());
        repeated.push_str(&repeated_line(item));
        now.add(&read_text_keep_newlines(&path).map_err(EngineError::from)?)?;
        if plan.review == Some(Review::Compare) {
            first.add(&committed_text(ctx, RecordPlace::Board, &path)?.unwrap_or_default())?;
        }
    }
    ctx.out.line(&format!("판정: {now}"));
    let changed = if plan.review == Some(Review::Compare) && first != now { format!(". 구현 라운드를 보기 전의 판정은 {first}") } else { String::new() };
    Ok(format!("리뷰 제출. 판정 {now}{changed}{repeated}"))
}

/// 이 리뷰에서 두 번 이어 풀리지 않은 것이 된 지적을 PM 에게 알리는 줄. 티켓의 판정 블록을 읽을 수 없어도 리뷰는 내고, 그 까닭을 알린다.
fn repeated_line(item: &Submitting) -> String {
    let id = &item.ticket.id;
    let review = parse_round_filename(round_file(item.work.round.as_deref().unwrap_or_default())).map(|(ordinal, _)| ordinal);
    let found = match repeated_findings(&item.ticket.text, &item.ticket.rounds, review) {
        Ok(found) => found,
        Err(error) => return format!("\n{id} 의 판정을 읽을 수 없어 앞 지적이 되풀이됐는지 보지 못했다. {}", error.message),
    };
    let findings: Vec<String> = found.into_iter().filter(|(_, ordinal)| Some(*ordinal) == review).map(|(finding, _)| finding).collect();
    if findings.is_empty() {
        return String::new();
    }
    format!("\n같은 지적이 두 번 이어 풀리지 않았다: {id} {}. 다시 설계하거나 티켓을 나눈다: `pm session assign architect {id} '<글>'`", findings.join(", "))
}

/// 설계와 조사는 커밋하지 않는다. 이 세션이 그 슬롯에서 고친 파일이 있으면 거절이다.
fn round_only(ctx: &Ctx, plan: &Plan) -> Result<String, PmError> {
    let label = SessionRole::work_label(&plan.works[0].work.role);
    let marked: Vec<String> = match &plan.site {
        Some(site) => {
            let changes = slot_changes(ctx.git, &plan.tree(ctx))?;
            // 되돌린 파일의 표시는 변경이 아니다.
            leased(&records_of(ctx)?, &site.slot)?.editing.iter().filter(|(path, id)| *id == plan.row.id && changes.iter().any(|change| change.path == *path)).map(|(path, _)| path.clone()).collect()
        }
        None => Vec::new(),
    };
    if !marked.is_empty() {
        return Err(stop(format!("{label}만 맡았는데 고친 파일이 있다: {}. 되돌린 뒤 다시 부른다. 고쳐야 하면 PM 에게 부탁한다: `pm session send pm '<부탁>'`", marked.join(", "))));
    }
    Ok(format!("{label} 제출"))
}

/// 라운드들의 판정과 필수 지적 수.
#[derive(Default, PartialEq)]
struct RoundVerdicts {
    rejected: bool,
    findings: usize,
}

impl RoundVerdicts {
    fn add(&mut self, text: &str) -> Result<(), PmError> {
        let verdict = round_verdict(text).map_err(review_engine_error)?;
        self.rejected |= verdict.outcome.verdict != Some(0);
        self.findings += verdict.outcome.must_fix_items.map_or(0, |items| items.len());
        Ok(())
    }
}

impl std::fmt::Display for RoundVerdicts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}, 필수 지적 {}건", if self.rejected { "반려" } else { "통과" }, self.findings)
    }
}

// ── PM 홈 문서 ───────────────────────────────────────────────────────────

/// 이번에 낼 PM 홈 문서 — 이 세션의 표시가 있는 문서와, 다른 세션의 표시가 없는 맡은 문서 가운데 변경이 있는 것.
fn my_docs(ctx: &Ctx, plan: &Plan) -> Result<Vec<PathBuf>, PmError> {
    let records = records_of(ctx)?;
    let holder = |doc: &str| records.home_editing.iter().find(|(path, _)| path == doc).map(|(_, id)| *id);
    let marked = records.home_editing.iter().filter(|(_, id)| *id == plan.row.id).map(|(path, _)| path.as_str());
    let asked = plan.docs.iter().filter_map(|work| work.doc.as_deref()).filter(|doc| holder(doc).is_none());
    let mut found: Vec<PathBuf> = marked.chain(asked).map(|doc| ctx.home.root.join(doc)).collect();
    found.sort_unstable();
    found.dedup();
    if found.is_empty() {
        return Ok(found);
    }
    changed_paths(ctx, RecordPlace::Home, Some(&found))
}

/// 낼 문서를 받을 수 없는 까닭 — PM 홈 문서의 규칙과 모듈 문서의 규칙.
pub(crate) fn doc_problems(ctx: &Ctx, row: &SessionRow, docs: &[PathBuf]) -> Result<Vec<String>, PmError> {
    let names: Vec<String> = docs.iter().map(|path| shown(ctx, path)).collect();
    let mut problems = home_docs::doc_problems(ctx, &names)?;
    for path in docs {
        problems.extend(module_doc_problems(ctx, row, path)?);
    }
    Ok(problems)
}

fn module_doc_problems(ctx: &Ctx, row: &SessionRow, path: &Path) -> Result<Vec<String>, PmError> {
    let after = match read_text(path) {
        Ok(text) => Some(text),
        Err(FsError::Io { error, .. }) if is_absent(&error) => None,
        Err(error) => return Err(EngineError::from(error).into()),
    };
    let fixed = matches!(parse_session_name(&row.name).map(|name| name.role), Ok(SessionRole::Developer | SessionRole::Qa));
    Ok(page_submit_problems(&shown(ctx, path), committed_text(ctx, RecordPlace::Home, path)?.as_deref(), after.as_deref(), fixed))
}

/// 고친 PM 홈 문서만 커밋해 올리고 표시를 지운다. 돌려주는 것은 PM 에게 알릴 줄이다. 낼 문서도 맡은 문서도 없으면 None 이다.
fn commit_docs(ctx: &Ctx, plan: &Plan) -> Result<Option<String>, PmError> {
    let docs = my_docs(ctx, plan)?;
    if docs.is_empty() {
        edit_records(&ctx.home, |records| {
            records.clear_home_marks(plan.row.id);
            Ok(())
        })?;
        let assigned: Vec<&str> = plan.docs.iter().map(Work::target).collect();
        return Ok((!assigned.is_empty()).then(|| format!("문서를 고치지 않음: {}", assigned.join(", "))));
    }
    let names: Vec<String> = docs.iter().map(|path| shown(ctx, path)).collect();
    let message = match &plan.text {
        Some(text) => text.clone(),
        None => {
            let mut tickets = plan.tickets();
            for work in &plan.docs {
                tickets.extend(mail(&ctx.home, work.message)?.into_iter().flat_map(|mail| mail.tickets));
            }
            tickets.sort_unstable();
            tickets.dedup();
            let slugs: Vec<String> = docs.iter().map(|path| page_slug(path)).collect();
            // 맡은 일에 티켓이 없어도(QA 문서나 PM 의 부탁) 어느 문서인지는 남는다.
            let from = if tickets.is_empty() { String::new() } else { format!(" ({})", tickets.join(", ")) };
            format!("배운 점 반영: {}{from}", slugs.join(", "))
        }
    };
    let recorded = push_record(ctx, RecordPlace::Home, &mut |edits| {
        for path in &docs {
            edits.include(path)?;
        }
        stop_if_any(&doc_problems(ctx, &plan.row, &docs)?)?;
        // 원격에도 같은 문서의 글이 있으면 겹친 곳을 표시해 이 세션이 고치게 한다.
        edits.mark_conflicts();
        Ok(Planned::Go { message: message.clone(), done: () })
    })?
    .unwrap_or_else(|_| unreachable!("멈추지 않는 plan 이다"));
    edit_records(&ctx.home, |records| {
        records.clear_home_marks(plan.row.id);
        Ok(())
    })?;
    let commit = recorded.commit.as_deref().map(|sha| format!(" (홈 커밋 {})", short_sha(sha))).unwrap_or_default();
    ctx.out.line(&format!("문서: {}{commit}{}", names.join(", "), recorded.note));
    Ok(Some(format!("문서 반영: {}{commit}", names.join(", "))))
}

/// 이 역할이 고칠 수 있는 문서 가운데 표시 없이 바뀐 것을 알린다. 셸로 고친 문서는 제출에 들지 않는다.
pub(crate) fn tell_unmarked_docs(ctx: &Ctx, row: &SessionRow) -> Result<(), PmError> {
    let records = records_of(ctx)?;
    let mut left = Vec::new();
    for path in changed_paths(ctx, RecordPlace::Home, None)? {
        let name = shown(ctx, &path);
        if is_home_doc(&ctx.home, &name) && !records.home_editing.iter().any(|(marked, _)| *marked == name) && may_edit_doc(&ctx.home, row, &name)? {
            left.push(name);
        }
    }
    if !left.is_empty() {
        ctx.out.line(&format!("커밋하지 않은 PM 홈 문서(표시 없음): {}", left.join(", ")));
    }
    Ok(())
}

/// 이 QA 의 일이 허락받아 돌린 실제 환경 시험의 결과. 다른 PC 는 이 PC 의 시험 기록을 보지 못한다. 돌린 것이 없으면 None 이다.
fn live_tests(ctx: &Ctx, plan: &Plan) -> Result<Option<JValue>, PmError> {
    let approved: Vec<&String> = plan.works.iter().filter_map(|item| item.work.approved.as_ref()).collect();
    if approved.is_empty() {
        return Ok(None);
    }
    let text = |value: &str| JValue::Str(value.to_string());
    let rows = read_rows(&ctx.home)?.into_iter().filter(|row| matches!(&row.approved, Some(Some(at)) if approved.contains(&at)));
    let rows: Vec<JValue> = rows
        .map(|row| {
            let pairs = [("head", text(&row.head)), ("command", text(&row.command)), ("status", text(if row.passed { "pass" } else { "fail" })), ("seconds", JValue::Int(row.seconds.into())), ("at", text(&row.at))];
            JValue::Obj(pairs.map(|(key, value)| (key.to_string(), value)).to_vec())
        })
        .collect();
    Ok((!rows.is_empty()).then_some(JValue::Arr(rows)))
}

// ── 단계 3, 4 ────────────────────────────────────────────────────────────

/// 제출 기록에 적을 것. 리뷰면 단계와 본 끝 커밋이, 아니면 커밋과 시험이 든다.
fn submit_record(ctx: &Ctx, plan: &Plan) -> Result<SubmitRecord, PmError> {
    let records = records_of(ctx)?;
    let commits = commits_of(&records, plan);
    let (mut tests, mut no_tests): (Vec<(String, i64)>, Vec<String>) = (Vec::new(), Vec::new());
    for commit in &commits {
        tests.extend(commit.tests.iter().cloned());
        no_tests.extend(commit.no_tests.iter().cloned());
    }
    let mut seen = Vec::new();
    tests.retain(|test| !seen.contains(test) && { seen.push(test.clone()); true });
    no_tests.sort_unstable();
    no_tests.dedup();
    let model = match &plan.row.model {
        Some(model) => Some(model.clone()),
        None => read_seen(&ctx.home, &plan.row.session)?.and_then(|seen| seen.model),
    };
    let record = SubmitRecord {
        submitted: now_local(ctx.clock)?,
        by: plan.row.name.clone(),
        harness: plan.row.harness.clone(),
        model,
        commits: commits.iter().map(|commit| (commit.sha.clone(), commit.patch.clone())).collect(),
        tests,
        pm: pm_core::ENGINE_REV.to_string(),
        extra: Vec::new(),
    };
    let stage = match plan.review {
        None => {
            let solved = plan.site.as_ref().and_then(|site| solving(&records, &site.slot)).map(|solved| JValue::Arr(solved.files.into_iter().map(JValue::Str).collect()));
            return Ok(record.with_no_tests(&no_tests).with_extra(LIVE_KEY, live_tests(ctx, plan)?.as_ref()).with_extra(REBASED_KEY, solved.as_ref()));
        }
        Some(Review::Once) => None,
        Some(Review::Verdict) => Some(STAGE_VERDICT),
        Some(Review::Compare) => Some(STAGE_COMPARE),
    };
    let tree = plan.tree(ctx);
    let code = !plan.works.iter().any(|item| item.ticket.reviewed_design(round_file(item.work.round.as_deref().unwrap_or_default())).is_some());
    let (mut record, mut head) = (record, None);
    if let (true, Ok(subject)) = (code, subject(ctx, &tree, "HEAD")?) {
        if let Verdict::Passed(row) = judged(ctx, &subject)? {
            record.tests.push((row.command, row.rc));
        }
        head = Some(subject.head);
    }
    let record = record.with_extra(UNSUBMITTED_KEY, plan.works[0].work.extra(UNSUBMITTED_KEY));
    let head = head.map_or_else(|| head_of(ctx, &tree), Ok)?;
    Ok(record.with_review(stage, &head))
}

/// 라운드 끝에 제출 기록을 적고 올린다. 판정이면 대조할 칸도 더한다. 올리지 못하면 라운드는 그대로다. 돌려주는 것은 올린 커밋이다.
fn close_rounds(ctx: &Ctx, plan: &Plan) -> Result<Option<String>, PmError> {
    let record = submit_record(ctx, plan)?;
    let recorded = push_record(ctx, RecordPlace::Board, &mut |edits| {
        for item in &plan.works {
            // 원격을 받아 다시 불렸으면 라운드나 티켓이 달라졌을 수 있다.
            let ticket = TicketFacts::load(ctx, &item.ticket.id)?.map_err(stop)?;
            let now = Submitting { work: item.work.clone(), ticket };
            if let Some(problem) = round_problem(&now, plan.review, &plan.row.name)?.or_else(|| unanswered(&now)) {
                return Err(stop(problem));
            }
            let round = item.work.round.as_deref().unwrap_or_default();
            let path = round_path(ctx, round);
            let mut text = edits.read_text(&path)?.ok_or_else(|| stop(format!("라운드 파일 {} 이 없다", shown(ctx, &path))))?;
            if plan.review == Some(Review::Compare) {
                let committed = committed_text(ctx, RecordPlace::Board, &path)?.unwrap_or_default();
                text = with_committed_records(&text, &submit_records(&committed));
            }
            edits.write_text(&path, &closed_text(&now, plan.review, &plan.row.name, &text, &record))?;
            edits.include(&path)?;
        }
        // 원격에도 같은 라운드의 글이 있으면 겹친 곳을 표시해 이 세션이 고치게 한다.
        edits.mark_conflicts();
        Ok(Planned::Go { message: format!("session submit {} {}", plan.row.name, plan.tickets().join(" ")), done: () })
    })?;
    recorded.map(|recorded| recorded.commit).map_err(|_| unreachable!("멈추지 않는 plan 이다"))
}

/// 이 제출이 남기는 라운드의 글. 판정이면 대조할 자리를 더한다.
pub(crate) fn closed_text(item: &Submitting, review: Option<Review>, name: &str, text: &str, record: &SubmitRecord) -> String {
    if review != Some(Review::Verdict) {
        return with_submit_record(text, record);
    }
    let file = round_file(item.work.round.as_deref().unwrap_or_default());
    with_submit_record(&format!("{}\n\n{}", text.trim_end(), lesson_check_section(&lesson_counts(&item.ticket, file, name))), record)
}

/// 판정을 남긴 뒤 구현 라운드를 보인다. 맡은 일은 대조를 낼 때까지 그대로다.
fn show_developer_rounds(ctx: &Ctx, plan: &Plan, commit: Option<&str>) -> Result<Exit, PmError> {
    let commit = commit.map(|sha| format!(" (board 커밋 {})", short_sha(sha))).unwrap_or_default();
    ctx.out.line(&format!("판정을 남겼다{commit}"));
    ctx.out.line("이제 구현자의 설명을 본다. 맡은 라운드의 `## 배운 점 대조` 절에 배운 점마다 맞음이나 틀림을 적고, 판정을 바꿀 것이 있으면 까닭과 함께 고친다.");
    let mut content = Shown::new(ctx, &plan.row);
    for item in &plan.works {
        for round in item.ticket.rounds_to_compare(round_file(item.work.round.as_deref().unwrap_or_default()), &plan.row.name) {
            let round = format!("{}/{}", item.ticket.id, round.file_name);
            content.file(&round_path(ctx, &round), &round_shown(ctx, &round))?.iter().for_each(|line| ctx.out.line(line));
        }
    }
    ctx.out.line(&format!("다음 할 일: 대조를 적고 `pm session submit {}` 로 끝낸다.", plan.targets()));
    Ok(Exit::Success)
}

/// 맡은 일을 지우고 맡긴 PM 에게 알린다. PM 을 깨우지 못해도 제출은 끝난 것이다. 프로젝트의 세션에 다음 리뷰가 있으면 이어서 보인다.
fn finish_work(ctx: &Ctx, plan: &Plan, summary: &str, guard: &InterruptGuard) -> Result<Exit, PmError> {
    let rounds: Vec<String> = plan.works.iter().filter_map(|item| item.work.round.clone()).collect();
    let text = match &plan.text {
        Some(text) => format!("{summary}\n{text}"),
        None => summary.to_string(),
    };
    // 한 제출은 한 슬롯의 일이라 맡긴 task 도 하나다.
    let submitted = plan.works.iter().map(|item| &item.work).chain(&plan.docs).next().expect("낼 일이 있다");
    let mut passed = Vec::new();
    let (sent, next) = edit_records(&ctx.home, |records| {
        let mut next = None;
        let before = copy_users(records);
        if let Some(row) = records.by_id_mut(plan.row.id) {
            let current = |row: &SessionRow| row.work.first().map(|work| work.message);
            let before = current(row);
            row.work.retain(|work| !plan.is_mine(work));
            next = current(row).filter(|now| row.project_wide() && before != Some(*now));
            if next.is_some() {
                // 앞 리뷰의 멈춤을 알린 표시다.
                row.work.iter_mut().for_each(|work| work.notice = None);
            }
        }
        passed = passed_copies(records, &before);
        let task = records.work_task(&plan.row, submitted).map(str::to_string);
        let Some((task, pm)) = task.and_then(|task| records.named(&task, PM_NAME).map(|row| row.id).map(|pm| (task, pm))) else { return Ok((None, next)) };
        let mail = NewMail { kind: MailKind::Submit, from: Some(&plan.row), to: pm, tickets: plan.tickets(), rounds: rounds.clone(), text: text.clone() };
        let number = post(&ctx.home, ctx.clock, records, mail)?.n;
        Ok((Some((task, pm, number)), next))
    })?;
    renew_copies(ctx, &passed, &|| guard.interrupted());
    let targets = plan.tickets().into_iter().chain(plan.docs.iter().map(|work| work.target().to_string())).collect::<Vec<_>>().join(", ");
    let project_wide = plan.row.project_wide();
    match &sent {
        None => {
            let place = if project_wide { "맡긴 task" } else { "이 task" };
            ctx.out.line(&format!("제출: {targets}. {place} 에 PM 세션이 없어 알리지 않았다"));
        }
        Some((task, pm, number)) => {
            ctx.out.line(&format!("제출: {targets} → {} (메시지 {number})", if project_wide { pm_of(task) } else { PM_NAME.to_string() }));
            match wake_or_reason(ctx, *pm)? {
                Ok(_) => {}
                Err(Unreached::Interrupted) => return Ok(Exit::Interrupted),
                Err(Unreached::Reason(reason)) => ctx.out.line(&format!("깨우지 못함: {reason}")),
            }
        }
    }
    let records = records_of(ctx)?;
    match records.by_id(plan.row.id).filter(|row| row.project_wide() && !row.work.is_empty()) {
        Some(row) if next.is_some() => show_next_review(ctx, &records, row)?,
        // 앞의 리뷰가 아직 남아 있다.
        Some(_) => {}
        None if sent.is_some() => ctx.out.line("다음 할 일: 이 턴을 끝낸다. 다음 일은 메시지로 온다."),
        None => {}
    }
    Ok(Exit::Success)
}

/// 기다리던 리뷰 가운데 첫 리뷰의 편지와 볼 것. 그 편지까지 다 읽은 것이 되면 읽었다고 적는다.
fn show_next_review(ctx: &Ctx, records: &Records, row: &SessionRow) -> Result<(), PmError> {
    let number = row.work[0].message;
    let mail = mail(&ctx.home, number)?.ok_or_else(|| EngineError::new("형식 오류", format!("편지함에 메시지 {number} 이 없다. {} 에 리뷰를 맡긴 번호다", row.name)))?;
    ctx.out.line("다음 리뷰");
    show_mail(ctx, records, row, &mail, &mut Shown::new(ctx, row))?;
    // 앞에 읽지 않은 다른 메시지가 있으면 그대로 두어 `inbox` 가 모두 보인다.
    if mails_after(&ctx.home, row.id, row.read_to)?.first().is_some_and(|first| first.n == number) {
        mark_read(&ctx.home, row.id, number)?;
    }
    Ok(())
}
