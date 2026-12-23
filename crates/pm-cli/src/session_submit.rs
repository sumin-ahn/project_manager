//! `pm session submit` — 확인, 커밋, 라운드 닫기, 일 끝내기의 차례 (ADR-0116).
//!
//! 커밋은 자기가 고친 파일만 한다. 끊기거나 실패한 뒤 다시 부르면 이미 한 커밋을 건너뛰고 이어 간다.

use crate::session_cmd::{interrupt_guard, is_target, not_shared, registered, stop, stop_if_any, wake_or_reason, Unreached};
use crate::text_arg::read_text_arg;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::review_contract::review_collect_problem;
use pm_core::review_state::review_engine_error;
use pm_core::review_verdict::round_verdict;
use pm_core::round_form::developer_submit_problem;
use pm_core::round_rules::{parse_round_filename, Round};
use pm_core::session_rules::{message_text_problem, with_submit_record, MailKind, SessionRole, SubmitRecord, PM_NAME};
use pm_core::sha256::sha256_hex;
use pm_core::worktree_records::{SessionRow, Work, WorkCommit};
use pm_infra::clock::now_local;
use pm_infra::cluster_store::{cluster_field, BRANCH_KEY};
use pm_infra::ctx::Ctx;
use pm_infra::fs::{is_absent, read_bytes, read_text_keep_newlines, FsError};
use pm_infra::git_scope::nested_git;
use pm_infra::paths::{session_file, slot_path};
use pm_infra::pool_store::{edit_records, Records};
use pm_infra::process::InterruptGuard;
use pm_infra::record_push::{push_record, Place, Planned};
use pm_infra::session_board::{records_of, round_path, shown, TicketFacts};
use pm_infra::session_commit::{commit_files, run_submit_tests, slot_changes, split_changes, tree_problem, with_slot_lock, CommitOutcome};
use pm_infra::session_harness::{harness_for, Delivery};
use pm_infra::session_store::{post, read_seen, NewMail};
use std::path::Path;

pub struct SubmitArgs {
    /// 티켓들과 글.
    pub rest: Vec<String>,
    pub add: Vec<String>,
    pub leave: Vec<String>,
    pub commit_only: bool,
}

const SHORT_SHA_CHARS: usize = 7;

fn short_sha(sha: &str) -> &str {
    sha.get(..SHORT_SHA_CHARS).unwrap_or(sha)
}

/// 제출할 일 하나와 읽은 티켓.
struct Submitting {
    work: Work,
    ticket: TicketFacts,
}

struct Plan {
    row: SessionRow,
    works: Vec<Submitting>,
    slot: String,
    /// 묶음 브랜치.
    branch: String,
    review: bool,
    text: Option<String>,
}

impl Plan {
    fn targets(&self) -> Vec<String> {
        self.works.iter().map(|item| item.ticket.id.clone()).collect()
    }

    fn is_mine(&self, work: &Work) -> bool {
        self.works.iter().any(|item| item.work.message == work.message && item.work.ticket == work.ticket)
    }
}

pub(crate) fn cmd_submit(ctx: &Ctx, args: &SubmitArgs) -> Result<Exit, PmError> {
    let guard = interrupt_guard()?;
    let plan = plan_submit(ctx, args)?;
    if guard.interrupted() {
        return Ok(Exit::Interrupted);
    }
    let Some(summary) = commit_changes(ctx, args, &plan, &guard)? else { return Ok(Exit::Interrupted) };
    if guard.interrupted() {
        return Ok(Exit::Interrupted);
    }
    if args.commit_only {
        return Ok(Exit::Success);
    }
    match close_rounds(ctx, &plan) {
        Ok(()) => {}
        Err(PmError::Reject(_)) if guard.interrupted() => return Ok(Exit::Interrupted),
        Err(error) => return Err(not_shared(error, "맡은 일은 그대로다")),
    }
    finish_work(ctx, &plan, &summary)
}

// ── 단계 1 ───────────────────────────────────────────────────────────────

fn plan_submit(ctx: &Ctx, args: &SubmitArgs) -> Result<Plan, PmError> {
    let row = registered(ctx)?;
    let (targets, text) = match args.rest.split_last() {
        Some((last, targets)) if !is_target(last) => (targets, Some(read_text_arg(last)?)),
        _ => (args.rest.as_slice(), None),
    };
    let mut problems: Vec<String> = text.as_deref().and_then(message_text_problem).into_iter().collect();
    if row.work.is_empty() {
        return Err(stop(format!("{} 에 맡은 일이 없다. 일은 PM 이 `pm session assign` 으로 맡긴다", row.name)));
    }
    let works = selected_works(&row, targets)?;
    let mut slots: Vec<&str> = works.iter().filter_map(|work| work.slot.as_deref()).collect();
    slots.sort_unstable();
    slots.dedup();
    let slot = match slots.as_slice() {
        [slot] => slot.to_string(),
        [] => return Err(stop("맡은 일에 슬롯이 적혀 있지 않다. PM 에게 알린다: `pm session send pm '<글>'`")),
        several => return Err(stop(format!("맡은 일의 슬롯이 둘 이상이다 ({}). 티켓을 적어 나눠 낸다: `pm session submit <티켓>`", several.join(", ")))),
    };
    let review = works.iter().any(|work| work.role == SessionRole::CodeReviewer.as_str());
    let mut submitting = Vec::new();
    for work in works {
        let id = work.ticket.clone().unwrap_or_default();
        match TicketFacts::load(ctx, &id)? {
            Ok(ticket) => submitting.push(Submitting { work, ticket }),
            Err(problem) => problems.push(problem),
        }
    }
    if !args.commit_only {
        for item in &submitting {
            problems.extend(round_problem(item)?);
        }
    }
    let cluster = submitting.first().map(|item| item.ticket.cluster.clone()).unwrap_or_default();
    let branch = cluster_field(&ctx.home, &cluster, BRANCH_KEY, ctx.out)?;
    if branch.is_none() && !submitting.is_empty() {
        problems.push(format!("묶음 기록 {cluster} 에 브랜치가 없다. PM 에게 알린다: `pm session send pm '<글>'`"));
    }
    stop_if_any(&problems)?;
    Ok(Plan { row, works: submitting, slot, branch: branch.expect("걸린 것이 없으면 브랜치가 있다"), review, text })
}

/// 제출할 일 — 적은 티켓들, 적지 않았으면 맡긴 메시지 하나에 든 일 전부.
fn selected_works(row: &SessionRow, targets: &[String]) -> Result<Vec<Work>, PmError> {
    let named = |work: &Work, target: &String| work.ticket.as_ref() == Some(target) || work.cluster.as_ref() == Some(target);
    let missing: Vec<&str> = targets.iter().filter(|target| !row.work.iter().any(|work| named(work, target))).map(String::as_str).collect();
    let open = || row.work.iter().map(Work::target).collect::<Vec<_>>().join(", ");
    if !missing.is_empty() {
        return Err(stop(format!("{} 는 이 세션이 맡은 일이 아니다. 맡은 일: {}", missing.join(", "), open())));
    }
    let works: Vec<Work> = row.work.iter().filter(|work| targets.is_empty() || targets.iter().any(|target| named(work, target))).cloned().collect();
    if works.iter().any(|work| work.message != works[0].message) && targets.is_empty() {
        return Err(stop(format!("따로 맡은 일이 둘 이상이다 ({}). 낼 티켓을 적는다: `pm session submit <티켓>`", open())));
    }
    Ok(works)
}

/// 맡은 라운드를 낼 수 없는 까닭.
fn round_problem(item: &Submitting) -> Result<Option<String>, PmError> {
    let (ticket, work) = (&item.ticket, &item.work);
    let file = work.round.as_deref().and_then(|round| round.rsplit('/').next()).unwrap_or_default();
    let Some((round, (ordinal, role))) = ticket.rounds.iter().find(|round| round.file_name == file).zip(parse_round_filename(file)) else {
        return Ok(Some(format!("{} 의 라운드 파일 {file} 이 없다", ticket.id)));
    };
    if role == SessionRole::Developer.as_str() {
        return Ok(developer_submit_problem(&ticket.text, &ticket.rounds, ordinal)?.map(|problem| format!("{}: {problem}", ticket.id)));
    }
    if round.pending {
        return Ok(Some(format!("{}: {file} 이 빈 양식 그대로다. 판정과 지적을 적는다", ticket.id)));
    }
    let others: Vec<Round> = ticket.rounds.iter().filter(|other| !(other.ordinal == ordinal && other.role == role)).cloned().collect();
    let problem = review_collect_problem(&round.text, &ticket.text, &others, &role)?;
    if let Some(problem) = problem {
        return Ok(Some(format!("{}: {file} 를 받을 수 없다. {problem}", ticket.id)));
    }
    let verdict = round_verdict(&round.text).map_err(review_engine_error)?;
    Ok(verdict.diagnostic.map(|diagnostic| format!("{}: {file} 의 판정을 읽을 수 없다. {}", ticket.id, diagnostic.message())))
}

// ── 단계 2 ───────────────────────────────────────────────────────────────

/// 슬롯의 차례를 잡고 자기 변경을 시험하고 커밋한다. 끊기면 None 이다.
fn commit_changes(ctx: &Ctx, args: &SubmitArgs, plan: &Plan, guard: &InterruptGuard) -> Result<Option<String>, PmError> {
    let tree = slot_path(&ctx.home, &plan.slot);
    let done = with_slot_lock(ctx, &plan.slot, plan.row.id, &|| guard.interrupted(), || {
        if let Some(problem) = tree_problem(ctx, &tree, &plan.branch)? {
            return Err(stop(problem));
        }
        if plan.review {
            return review_summary(ctx, plan, &tree).map(Some);
        }
        let files = my_changes(ctx, args, plan, &tree)?;
        if files.is_empty() {
            clear_marks(ctx, plan)?;
            ctx.out.line("커밋: 없음 (바뀐 파일 없음)");
            return Ok(Some(earlier_summary(&records_of(ctx)?, plan)));
        }
        let Some(tests) = tested(ctx, plan, &tree, &files, guard)? else { return Ok(None) };
        let title = plan.text.as_deref().map(str::to_string).unwrap_or_else(|| plan.works[0].ticket.title.clone());
        let message = format!("{} {}", plan.targets().join(", "), title);
        let (sha, patch) = match commit_files(ctx, &tree, &files, &message, &session_file(&ctx.home, plan.row.id, "paths"))? {
            CommitOutcome::Made { sha, patch } => (sha, patch),
            CommitOutcome::Refused(_) if guard.interrupted() => return Ok(None),
            CommitOutcome::Refused(text) => return Err(stop(format!("git 이 커밋을 받지 않았다. 고치고 다시 부른다.\n{text}"))),
        };
        edit_records(&ctx.home, |records| {
            if let Some(row) = records.by_id_mut(plan.row.id) {
                for work in row.work.iter_mut().filter(|work| plan.is_mine(work)) {
                    work.commits.push(WorkCommit { sha: sha.clone(), patch: patch.clone(), tests: tests.clone() });
                }
            }
            Ok(())
        })?;
        clear_marks(ctx, plan)?;
        ctx.out.line(&format!("커밋: {} {} (파일 {}개)", short_sha(&sha), message.lines().next().unwrap_or_default(), files.len()));
        Ok(Some(earlier_summary(&records_of(ctx)?, plan)))
    })?;
    Ok(done.flatten())
}

/// 이 세션이 고친 변경의 경로들. 가를 수 없으면 거절이다.
fn my_changes(ctx: &Ctx, args: &SubmitArgs, plan: &Plan, tree: &Path) -> Result<Vec<String>, PmError> {
    let records = records_of(ctx)?;
    let changes = slot_changes(ctx.git, tree)?;
    let editing = records.leases.iter().find(|lease| lease.slot == plan.slot).map(|lease| lease.editing.clone()).unwrap_or_default();
    for (path, _) in editing.iter().filter(|(path, id)| *id == plan.row.id && !changes.iter().any(|change| change.path == *path)) {
        if nested_git(tree, path)? {
            return Err(stop(format!("{path} 는 안쪽 저장소(submodule)의 파일이다. 이 판의 제출은 안쪽 저장소를 커밋하지 못한다. PM 에게 알린다: `pm session send pm '<글>'`")));
        }
    }
    let together = working_together(&records, plan);
    let split = split_changes(&changes, &editing, plan.row.id, together.is_empty(), &args.add, &args.leave).map_err(|problems| stop_if_any(&problems).expect_err("걸린 것이 있다"))?;
    if split.unmarked.is_empty() {
        return Ok(split.mine);
    }
    let command = format!("pm session submit {}", plan.targets().join(" "));
    let options = |option: &str| split.unmarked.iter().map(|path| format!(" {option} {}", shell_word(path))).collect::<String>();
    Err(stop(format!(
        "아무도 표시하지 않은 변경이 있다.\n  {}\n자기가 바꿨으면 `{command}{}`, 아니면 `{command}{}`.\n이 슬롯에서 함께 일하는 세션: {}. 누구 것인지 모르면 `pm session send {} '<글>'` 로 묻는다.",
        split.unmarked.join("\n  "),
        options("--add"),
        options("--leave"),
        together.join(", "),
        together[0]
    )))
}

/// 셸에 그대로 붙여 넣을 낱말.
fn shell_word(text: &str) -> String {
    let plain = text.chars().all(|character| character.is_alphanumeric() || matches!(character, '/' | '.' | '_' | '-' | '+' | '@'));
    if plain { text.to_string() } else { format!("'{}'", text.replace('\'', "'\\''")) }
}

/// 같은 슬롯에 맡은 일이 있는 다른 세션의 이름.
fn working_together(records: &Records, plan: &Plan) -> Vec<String> {
    records
        .sessions
        .iter()
        .filter(|row| row.id != plan.row.id && row.work.iter().any(|work| work.slot.as_deref() == Some(plan.slot.as_str())))
        .map(|row| row.name.clone())
        .collect()
}

/// 파일 하나의 지금 값. 없으면 None, 링크는 가리키는 글이다.
fn file_value(path: &Path) -> Result<Option<String>, EngineError> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if is_absent(&error) => return Ok(None),
        Err(error) => return Err(FsError::io(error, path).into()),
    };
    if metadata.is_symlink() {
        let target = std::fs::read_link(path).map_err(|error| FsError::io(error, path))?;
        return Ok(Some(format!("→ {}", target.to_string_lossy())));
    }
    if metadata.is_dir() {
        return Ok(Some("폴더".into()));
    }
    Ok(Some(sha256_hex(&read_bytes(path)?)))
}

fn file_values(tree: &Path, files: &[String]) -> Result<Vec<Option<String>>, EngineError> {
    files.iter().map(|file| file_value(&tree.join(file))).collect()
}

/// 시험을 돌린다. 실패했거나 그동안 파일이 바뀌었으면 거절이다. 끊기면 None 이다.
fn tested(ctx: &Ctx, plan: &Plan, tree: &Path, files: &[String], guard: &InterruptGuard) -> Result<Option<Vec<(String, i64)>>, PmError> {
    let before = file_values(tree, files)?;
    let log = session_file(&ctx.home, plan.row.id, "log");
    let turns_end_commands = harness_for(ctx, &plan.row.harness).is_ok_and(|harness| harness.can(&plan.row).delivery == Delivery::ByWatcher);
    if turns_end_commands {
        ctx.out.err_line("시험이 도는 동안 턴을 끝내지 않는다. 턴이 끝나면 이 명령도 끊긴다");
    }
    ctx.out.flush();
    let ran = run_submit_tests(ctx, &plan.slot, tree, files, &log)?;
    if guard.interrupted() {
        return Ok(None);
    }
    let failed: Vec<String> = ran.tests.iter().filter(|(_, code)| *code != 0).map(|(command, code)| format!("`{command}` 종료 {code}")).collect();
    if !failed.is_empty() {
        let records = records_of(ctx)?;
        let editing: Vec<String> = records
            .leases
            .iter()
            .filter(|lease| lease.slot == plan.slot)
            .flat_map(|lease| &lease.editing)
            .filter(|(_, id)| *id != plan.row.id)
            .map(|(path, id)| format!("{path} ({})", records.by_id(*id).map_or("끝난 세션", |row| row.name.as_str())))
            .collect();
        let others = if editing.is_empty() { String::new() } else { format!("\n다른 세션이 고치는 중인 파일: {}", editing.join(", ")) };
        return Err(stop(format!("시험이 실패해 커밋하지 않았다. {}. 출력은 {}{others}", failed.join(", "), shown(ctx, &ran.log))));
    }
    if ran.tests.is_empty() {
        ctx.out.line("시험: 없음 (검증하지 않기로 한 저장소)");
    }
    for (command, _) in &ran.tests {
        ctx.out.line(&format!("시험: `{command}` 통과"));
    }
    let after = file_values(tree, files)?;
    let moved: Vec<&str> = files.iter().zip(before.iter().zip(&after)).filter(|(_, (before, after))| before != after).map(|(file, _)| file.as_str()).collect();
    if !moved.is_empty() {
        return Err(stop(format!("시험하는 동안 파일이 바뀌어 커밋하지 않았다: {}. 같은 명령을 다시 부른다", moved.join(", "))));
    }
    Ok(Some(ran.tests))
}

/// 이 슬롯에서 이 세션의 표시를 모두 지운다.
fn clear_marks(ctx: &Ctx, plan: &Plan) -> Result<(), PmError> {
    edit_records(&ctx.home, |records| {
        for lease in records.leases.iter_mut().filter(|lease| lease.slot == plan.slot) {
            lease.editing.retain(|(_, id)| *id != plan.row.id);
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
    if commits.is_empty() {
        "구현 제출. 커밋 없음".to_string()
    } else {
        let shas: Vec<&str> = commits.iter().map(|commit| short_sha(&commit.sha)).collect();
        let tested = if commits.iter().all(|commit| commit.tests.is_empty()) { "시험 없음" } else { "시험 통과" };
        format!("구현 제출. 커밋 {}. {tested}", shas.join(", "))
    }
}

/// 리뷰는 커밋하지 않는다. 슬롯에 변경이 있으면 거절이다.
fn review_summary(ctx: &Ctx, plan: &Plan, tree: &Path) -> Result<String, PmError> {
    let changes: Vec<String> = slot_changes(ctx.git, tree)?.into_iter().map(|change| change.path).collect();
    if !changes.is_empty() {
        return Err(stop(format!("리뷰를 내려는데 {} 에 변경이 있다: {}. 되돌린 뒤 다시 부른다", plan.slot, changes.join(", "))));
    }
    let (mut rejected, mut findings) = (false, 0);
    for item in &plan.works {
        let path = round_path(ctx, item.work.round.as_deref().unwrap_or_default());
        let verdict = round_verdict(&read_text_keep_newlines(&path).map_err(EngineError::from)?).map_err(review_engine_error)?;
        rejected |= verdict.outcome.verdict != Some(0);
        findings += verdict.outcome.must_fix_items.map_or(0, |items| items.len());
    }
    let verdict = if rejected { "반려" } else { "통과" };
    ctx.out.line(&format!("판정: {verdict}, 필수 지적 {findings}건"));
    Ok(format!("리뷰 제출. 판정 {verdict}, 필수 지적 {findings}건"))
}

// ── 단계 3, 4 ────────────────────────────────────────────────────────────

/// 라운드 끝에 제출 기록을 적고 올린다. 올리지 못하면 라운드는 그대로다.
fn close_rounds(ctx: &Ctx, plan: &Plan) -> Result<(), PmError> {
    let records = records_of(ctx)?;
    let commits = commits_of(&records, plan);
    let mut tests: Vec<(String, i64)> = Vec::new();
    for test in commits.iter().flat_map(|commit| &commit.tests) {
        if !tests.contains(test) {
            tests.push(test.clone());
        }
    }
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
    let recorded = push_record(ctx, Place::Board, &mut |edits| {
        for item in &plan.works {
            // 원격을 받아 다시 불렸으면 라운드나 티켓이 달라졌을 수 있다.
            let ticket = TicketFacts::load(ctx, &item.ticket.id)?.map_err(stop)?;
            if let Some(problem) = round_problem(&Submitting { work: item.work.clone(), ticket })? {
                return Err(stop(problem));
            }
            let path = round_path(ctx, item.work.round.as_deref().unwrap_or_default());
            let text = edits.read_text(&path)?.ok_or_else(|| stop(format!("라운드 파일 {} 이 없다", shown(ctx, &path))))?;
            edits.write_text(&path, &with_submit_record(&text, &record))?;
            edits.include(&path)?;
        }
        // 원격에도 같은 라운드의 글이 있으면 겹친 곳을 표시해 이 세션이 고치게 한다.
        edits.mark_conflicts();
        Ok(Planned::Go { message: format!("session submit {} {}", plan.row.name, plan.targets().join(" ")), done: () })
    })?;
    recorded.map(|_| ()).map_err(|_| unreachable!("멈추지 않는 plan 이다"))
}

/// 맡은 일을 지우고 PM 에게 알린다. PM 을 깨우지 못해도 제출은 끝난 것이다.
fn finish_work(ctx: &Ctx, plan: &Plan, summary: &str) -> Result<Exit, PmError> {
    let rounds: Vec<String> = plan.works.iter().filter_map(|item| item.work.round.clone()).collect();
    let text = match &plan.text {
        Some(text) => format!("{summary}\n{text}"),
        None => summary.to_string(),
    };
    let sent = edit_records(&ctx.home, |records| {
        if let Some(row) = records.by_id_mut(plan.row.id) {
            row.work.retain(|work| !plan.is_mine(work));
        }
        let Some(pm) = records.named(&plan.row.task, PM_NAME).map(|row| row.id) else { return Ok(None) };
        let mail = NewMail { kind: MailKind::Submit, from: Some(&plan.row), to: pm, tickets: plan.targets(), rounds: rounds.clone(), text: text.clone() };
        Ok(Some((pm, post(&ctx.home, ctx.clock, records, mail)?.n)))
    })?;
    let targets = plan.targets().join(", ");
    let Some((pm, number)) = sent else {
        ctx.out.line(&format!("제출: {targets}. 이 task 에 PM 세션이 없어 알리지 않았다"));
        return Ok(Exit::Success);
    };
    ctx.out.line(&format!("제출: {targets} → pm (메시지 {number})"));
    match wake_or_reason(ctx, pm)? {
        Ok(_) => {}
        Err(Unreached::Interrupted) => return Ok(Exit::Interrupted),
        Err(Unreached::Reason(reason)) => ctx.out.line(&format!("깨우지 못함: {reason}")),
    }
    ctx.out.line("다음 할 일: 이 턴을 끝낸다. 다음 일은 메시지로 온다.");
    Ok(Exit::Success)
}
