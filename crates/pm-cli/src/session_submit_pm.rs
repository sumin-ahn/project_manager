//! PM 의 `pm session submit` — PM 이 직접 고친 코드와 PM 홈의 파일을 낸다 (ADR-0117).
//!
//! 이 세션이 표시한 파일과 `--add` 로 적은 파일만 낸다. 코드는 언제나 저장소의 전체 시험을 거치고, 통합 브랜치를 든 슬롯의 것이면 이어서 올린다. 티켓을 적었으면
//! 커밋한 것이 그 티켓에 남아 종결과 리뷰가 제출한 것으로 본다. 끊기거나 실패한 뒤 다시 부르면 남은 데서 잇는다.

use crate::assign_plan::slot_error;
use crate::cluster_close::{commit_lines, split_text, PUBLISH_TRIES};
use crate::session_cmd::{is_target, not_shared, stop, stop_if_any, watch_ci_of};
use crate::session_submit::{clear_marks, commit_tested, confirm_asked_files, doc_problems, leased, short_sha, shell_word, tell_unmarked_docs, tested, Desk, SubmitArgs, Tested};
use crate::text_arg::read_text_arg;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::module_rules::TestPlan;
use pm_core::review_state::PM_DIRECT_TIER;
use pm_core::session_rules::{commit_pairs, commit_pairs_value, message_text_problem, with_submit_record, SessionRole, SubmitRecord, REBASED_KEY};
use pm_core::worktree_records::{SessionRow, WorkCommit};
use pm_infra::areas_store::{repo_protected, repo_verify};
use pm_infra::branch_checkout::after_rebase;
use pm_infra::clock::now_local;
use pm_infra::ctx::Ctx;
use pm_infra::finish_git::current_branch;
use pm_infra::fs::{exists, is_file};
use pm_infra::guard::{place_in, Place as GuardPlace};
use pm_infra::halted::{cluster_on, halted, halted_text, must_merge, rebase_onto, resume, set_solving, solved_commits, solving, Rebased, Resumed, Solver, Solving};
use pm_infra::integration::{is_integration, Integration, Received};
use pm_infra::paths::{areas_file, slot_path, tickets_dir};
use pm_infra::pool_store::{edit_records, Records};
use pm_infra::process::InterruptGuard;
use pm_infra::record_push::{changed_paths, push_record, Place, Planned, Pushed};
use pm_infra::session_board::{open_work, records_of, shown, TicketFacts};
use pm_infra::session_commit::{content_of, inner_branch_problem, is_stray_repo, slot_changes, split_changes, with_slot_lock};
use pm_infra::stores::areas_rows;
use pm_infra::submodule_git::push_inner_commits;
use pm_infra::ticket_store::{read_ticket, write_ticket};
use pm_infra::verification::home_row_names;
use pm_infra::worktree_git::SlotGit;
use pm_pycompat::pyjson::JValue;
use pm_pycompat::pyyaml::Value;
use std::path::PathBuf;

/// 커밋했으나 티켓에 아직 적지 못한 것. 세션 행에 둔다.
const MADE_KEY: &str = "made";

/// 부른 것.
struct Request<'a> {
    row: &'a SessionRow,
    tickets: Vec<TicketFacts>,
    text: Option<String>,
    given: Given,
}

/// `--add` 와 `--leave` 로 적은 것. (슬롯, 그 안의 경로)와 PM 홈의 파일이다.
#[derive(Default)]
struct Given {
    add: Vec<(String, String)>,
    leave: Vec<(String, String)>,
    home: Vec<PathBuf>,
}

impl Given {
    fn of(paths: &[(String, String)], slot: &str) -> Vec<String> {
        paths.iter().filter(|(name, _)| name == slot).map(|(_, key)| key.clone()).collect()
    }
}

impl Request<'_> {
    fn ids(&self) -> String {
        self.tickets.iter().map(|ticket| ticket.id.as_str()).collect::<Vec<_>>().join(" ")
    }

    /// 다시 부를 명령의 앞부분.
    fn command(&self) -> String {
        format!("pm session submit {}", self.ids()).trim_end().to_string()
    }

    fn no_title(&self) -> Option<String> {
        self.title().is_none().then(|| format!("커밋의 제목이 없다. 무엇을 바꿨는지 적는다: `{} '<제목>'`", self.command()))
    }

    /// 커밋의 제목. 티켓이 있으면 글 대신 티켓의 제목이라도 쓴다.
    fn title(&self) -> Option<String> {
        let text = self.text.clone().or_else(|| self.tickets.first().map(|ticket| ticket.title.clone()))?;
        Some(if self.tickets.is_empty() { text } else { format!("{} {text}", self.ids().replace(' ', ", ")) })
    }
}

/// 낼 PM 홈의 파일들. board 는 다른 저장소다.
struct Docs {
    board: Vec<PathBuf>,
    home: Vec<PathBuf>,
}

pub(crate) fn submit_as_pm(ctx: &Ctx, args: &SubmitArgs, row: &SessionRow, guard: &InterruptGuard) -> Result<Exit, PmError> {
    write_made(ctx, row)?;
    let mut problems = Vec::new();
    if args.commit_only {
        problems.push("`--commit-only` 는 라운드를 맡은 세션의 것이다. 빼고 부른다".to_string());
    }
    let (targets, text) = match args.rest.split_last() {
        Some((last, targets)) if !is_target(last) => (targets, Some(read_text_arg(last)?)),
        _ => (args.rest.as_slice(), None),
    };
    problems.extend(text.as_deref().and_then(message_text_problem));
    let mut tickets = Vec::new();
    for target in targets {
        match own_ticket(ctx, &row.task, target)? {
            Ok(ticket) => tickets.push(ticket),
            Err(problem) => problems.push(problem),
        }
    }
    let given = read_given(ctx, args, &mut problems)?;
    let request = Request { row, tickets, text, given };
    let docs = changed_docs(ctx, &request, &mut problems)?;
    let slots = touched_slots(ctx, &request)?;
    if slots.len() > 1 {
        problems.push(format!("한 제출은 저장소 하나의 커밋이다. 슬롯 둘 이상의 파일을 고쳤다: {}. 나중에 낼 슬롯의 파일을 되돌리거나 그 일을 맡긴다: `pm session assign developer <티켓> '<글>'`", slots.join(", ")));
    }
    let has_docs = !docs.board.is_empty() || !docs.home.is_empty();
    if has_docs {
        problems.extend(request.no_title());
    }
    let done = match slots.as_slice() {
        [slot, ..] => with_slot_lock(ctx, slot, "pm 의 제출", &|| guard.interrupted(), || submit_code(ctx, &request, slot, problems, guard))?.flatten(),
        [] => {
            stop_if_any(&problems)?;
            // 고친 것이 없으면 앞에서 못 끝낸 올리기를 잇는다.
            if has_docs { Some(()) } else { return resume_publishing(ctx, &request, guard) }
        }
    };
    if done.is_none() || guard.interrupted() {
        return Ok(Exit::Interrupted);
    }
    submit_docs(ctx, &request, &docs).map_err(|error| not_shared(error, "코드의 커밋은 끝났고 문서는 그대로다"))?;
    tell_unmarked_docs(ctx, row)?;
    Ok(Exit::Success)
}

/// PM 이 직접 낼 수 있는 티켓. 이 task 가 잡았고 다른 세션이 하는 중이 아니어야 한다.
fn own_ticket(ctx: &Ctx, task: &str, id: &str) -> Result<Result<TicketFacts, String>, PmError> {
    if !id.starts_with("T-") {
        return Ok(Err(format!("{id}: PM 의 제출에는 티켓 번호를 적는다")));
    }
    let ticket = match TicketFacts::load(ctx, id)? {
        Ok(ticket) => ticket,
        Err(problem) => return Ok(Err(problem)),
    };
    if let Some(problem) = ticket.assign_problem(ctx, task)? {
        return Ok(Err(problem));
    }
    match ticket.status.as_str() {
        "claimed" => {}
        "draft" => return Ok(Err(format!("{id} 를 아직 잡지 않았다: `pm board promote {id}` 뒤에 `pm board claim {id} --task {task}`"))),
        _ => return Ok(Err(format!("{id} 를 아직 잡지 않았다: `pm board claim {id} --task {task}`"))),
    }
    let records = records_of(ctx)?;
    let doing = open_work(&records, task).find(|(_, work)| work.ticket.as_deref() == Some(id) && work.role != SessionRole::Researcher.as_str());
    Ok(match doing {
        Some((row, _)) => Err(format!("{id} 는 {} 가 하는 중이다. 그 세션이 내거나 `pm session end {} --force` 로 거둔 뒤에 낸다", row.name, row.name)),
        None => Ok(ticket),
    })
}

/// 적은 경로들. PM 은 슬롯이 여럿이고 PM 홈의 파일도 내므로 PM 홈 기준이다.
fn read_given(ctx: &Ctx, args: &SubmitArgs, problems: &mut Vec<String>) -> Result<Given, PmError> {
    let mut given = Given::default();
    for (paths, added) in [(&args.add, true), (&args.leave, false)] {
        for path in paths {
            let full = ctx.home.root.join(path);
            match place_in(&ctx.home, &full)? {
                GuardPlace::Slot { slot, key } if added => given.add.push((slot, key)),
                GuardPlace::Slot { slot, key } => given.leave.push((slot, key)),
                GuardPlace::Home(_) if added => given.home.push(full),
                // PM 홈의 표시 없는 변경은 그대로 둔다.
                GuardPlace::Home(_) => {}
                _ => problems.push(format!("{path}: PM 홈에서의 경로를 적는다(예: work/shop_1/api/x.py). 라운드와 시험 사본의 파일은 내지 않는다")),
            }
        }
    }
    Ok(given)
}

/// 이 세션의 표시나 적은 경로가 있는 슬롯들. 변경이 남지 않은 표시는 지운다.
fn touched_slots(ctx: &Ctx, request: &Request) -> Result<Vec<String>, PmError> {
    let records = records_of(ctx)?;
    let mut found = Vec::new();
    for lease in &records.leases {
        let marked: Vec<&String> = lease.editing.iter().filter(|(_, id)| *id == request.row.id).map(|(path, _)| path).collect();
        let named = request.given.add.iter().chain(&request.given.leave).any(|(slot, _)| *slot == lease.slot);
        if marked.is_empty() && !named {
            continue;
        }
        let others = || stop(match lease.session.as_str() {
            "" => format!("{} 은 이 task 가 잡은 슬롯이 아니다. 잡은 슬롯에서 고쳐 낸다: `pm config alloc {} --task {}`", lease.slot, lease.repo, request.row.task),
            task => format!("{} 은 task {task} 의 슬롯이다. 이 세션은 {} 의 것이다. 바뀐 것은 없다", lease.slot, request.row.task),
        });
        let foreign = lease.session != request.row.task;
        if foreign && named {
            return Err(others());
        }
        let tree = slot_path(&ctx.home, &lease.slot);
        if !is_file(&tree.join(".git")).map_err(EngineError::from)? {
            return Err(stop(format!("{} 에 git 폴더가 없다. `pm config status` 로 본다", lease.slot)));
        }
        let changed = slot_changes(ctx.git, &tree)?.iter().any(|change| marked.contains(&&change.path));
        if changed && foreign {
            return Err(others());
        }
        if changed || named || !foreign && halted(&SlotGit::new(ctx.git, ctx.env, &tree)?)?.is_some() {
            found.push(lease.slot.clone());
        } else {
            clear_marks(ctx, &Desk { row: request.row, slot: &lease.slot, tree: &tree })?;
        }
    }
    Ok(found)
}

// ── 코드 ──────────────────────────────────────────────────────────────────

/// 슬롯 하나의 변경을 시험하고 커밋하고, 통합 브랜치면 올린다. 슬롯 잠금 안에서 부른다. 끊기면 None 이다.
fn submit_code(ctx: &Ctx, request: &Request, slot: &str, mut problems: Vec<String>, guard: &InterruptGuard) -> Result<Option<()>, PmError> {
    let tree = slot_path(&ctx.home, slot);
    let (git, repo) = (SlotGit::new(ctx.git, ctx.env, &tree)?, leased(&records_of(ctx)?, slot)?.repo.clone());
    if halted(&git)?.is_some() {
        stop_if_any(&problems)?;
    }
    let solved = resume_halted(ctx, request, slot, &git)?;
    let branch = current_branch(ctx.git, &tree).map_err(EngineError::from)?;
    let (add, leave) = (Given::of(&request.given.add, slot), Given::of(&request.given.leave, slot));
    let changes = slot_changes(ctx.git, &tree)?;
    let used = |path: &String| solved.as_ref().is_some_and(|solved| solved.files.contains(path)) && !changes.iter().any(|change| change.path == *path);
    let left = |paths: Vec<String>| paths.into_iter().filter(|path| !used(path)).collect::<Vec<_>>();
    let editing = leased(&records_of(ctx)?, slot)?.editing.clone();
    let split = split_changes(&changes, &editing, request.row.id, false, &left(add), &left(leave)).unwrap_or_else(|found| {
        problems.extend(found);
        Default::default()
    });
    if !split.unmarked.is_empty() {
        let options = |option: &str| split.unmarked.iter().map(|path| format!(" {option} {}", shell_word(&format!("{slot}/{path}")))).collect::<String>();
        let command = format!("{} '<제목>'", request.command());
        problems.push(format!(
            "{slot} 에 아무도 표시하지 않은 변경이 있다: {}. 이 세션이 바꿨으면 `{command}{}`, 아니면 `{command}{}`",
            split.unmarked.join(", "), options("--add"), options("--leave")
        ));
    }
    let files = split.mine;
    if !files.is_empty() && !problems.iter().any(|problem| Some(problem) == request.no_title().as_ref()) {
        problems.extend(request.no_title());
    }
    if let Some(path) = files.iter().find(|path| is_stray_repo(path)) {
        problems.push(format!("{path} 는 submodule 로 등록하지 않은 git 저장소라 커밋에 넣지 못한다. 안의 `.git` 을 없앤다"));
    }
    match &branch {
        None => problems.push(format!("{slot} 에 브랜치가 없다. 고친 것을 들고 브랜치를 만든다: `pm config task branch {} {slot} <이름> --from <부모>`", request.row.task)),
        Some(name) if repo_protected(&ctx.home, &repo)?.contains(name) => problems.push(format!(
            "{slot} 의 {name} 은 보호 브랜치라 커밋하지 않는다. 고친 것을 들고 다른 브랜치로 옮긴다: `pm config task branch {} {slot} <이름> --from {name}`", request.row.task
        )),
        Some(name) => problems.extend(inner_branch_problem(ctx.git, &tree, name, &files)?),
    }
    if repo_verify(&ctx.home, &repo)?.is_none() && leased(&records_of(ctx)?, slot)?.verify.is_none() {
        problems.push(format!("저장소 {repo} 의 검증 방법을 정하지 않았다: `pm config verify {repo} 'command: <명령>'`"));
    }
    stop_if_any(&problems)?;
    let (branch, desk) = (branch.expect("브랜치가 없으면 위에서 멈췄다"), Desk { row: request.row, slot, tree: &tree });
    let mut tested_tree = None;
    if !files.is_empty() || solved.is_some() {
        let seen: Vec<String> = files.iter().chain(solved.iter().flat_map(|solved| &solved.files).filter(|path| !files.contains(path))).cloned().collect();
        confirm_asked_files(ctx, request.row, &repo, &seen, &request.ids())?;
        let content = content_of(ctx, slot, &tree, &files)?;
        let Some(Tested { ran, notice, now }) = tested(ctx, &desk, &TestPlan::Whole, &seen, &content, changes.len() - files.len(), guard)? else { return Ok(None) };
        let rebased = solved.as_ref().map(|solved| solved.files.clone()).unwrap_or_default();
        if !files.is_empty() {
            let record = |commit: WorkCommit| {
                note_made(ctx, request, &[commit], &rebased)?;
                clear_marks(ctx, &desk)
            };
            let message = request.title().expect("글이 없으면 위에서 멈췄다");
            let now = now.filter(|_| seen == files);
            if commit_tested(ctx, &desk, &branch, &files, &content, now, &message, &ran, &record, guard)?.is_none() {
                return Ok(None);
            }
        }
        notice.into_iter().for_each(|notice| ctx.out.line(notice));
        write_made(ctx, request.row)?;
        set_solving(ctx, slot, None)?;
        tested_tree = Some(content.tree);
    }
    if is_integration(ctx, &repo, &branch)? {
        let open = Integration::open(ctx, &tree, &repo, &branch)?;
        return publish_own(ctx, &desk, &open, tested_tree, guard);
    }
    ctx.out.line(&match cluster_on(ctx, Some(&branch))? {
        Some((cluster, _)) => format!("올리지 않았다. {cluster} 의 묶음 브랜치라 리뷰와 종결에 든다"),
        None => format!("올리지 않았다. {branch} 는 통합 브랜치가 아니다"),
    });
    Ok(Some(()))
}

/// 하다 만 재배치나 합침을 이 세션이 푼 파일로 이어 끝낸다. 묶음 브랜치면 푼 커밋이 티켓에 남아야 종결이 제출한 것으로 본다.
fn resume_halted(ctx: &Ctx, request: &Request, slot: &str, git: &SlotGit) -> Result<Option<Solving>, PmError> {
    let again = |text: String| stop(format!("{text}\n되돌리기: `pm worktree rebase {slot} --abort`"));
    if let Some(found) = halted(git)? {
        if let Some((_, tickets)) = cluster_on(ctx, found.branch.as_deref())?.filter(|_| request.tickets.is_empty()) {
            return Err(again(format!("충돌을 풀어 낼 때는 그 커밋의 티켓을 적는다: `pm session submit <티켓>`. 이 묶음의 티켓: {}", tickets.join(", "))));
        }
    }
    let (add, leave) = (Given::of(&request.given.add, slot), Given::of(&request.given.leave, slot));
    match resume(ctx, git, &Solver { slot, row: request.row, alone: false, add: &add, leave: &leave })? {
        Resumed::Nothing => {}
        Resumed::Done => ctx.out.line("재배치를 이어 끝냈다"),
        Resumed::Stuck(text) => return Err(again(format!("{text}\n`--add` 의 경로는 PM 홈에서 적는다: {slot}/<경로>"))),
        Resumed::Next(files, _) => {
            return Err(PmError::Reject(format!("재배치를 이어 갔다. 다음 커밋도 충돌한다.{files}\n충돌 표시를 고친 뒤 다시: `{}`", request.command())));
        }
    }
    let Some(state) = solving(&records_of(ctx)?, slot) else { return Ok(None) };
    after_rebase(ctx, slot, git, &state.onto).map_err(slot_error)?;
    if !request.tickets.is_empty() {
        let made: Vec<WorkCommit> = solved_commits(ctx, git, slot, &state)?.into_iter().map(|commit| WorkCommit { sha: commit.sha, patch: commit.patch, tests: Vec::new(), no_tests: Vec::new() }).collect();
        note_made(ctx, request, &made, &state.files)?;
    }
    Ok(Some(state))
}

/// 이 PC 에만 있는 통합 브랜치의 커밋을 올린다. 원격이 앞섰으면 재배치하고 새 바탕에서 다시 시험한 뒤 올린다. `tested_tree` 는 방금 시험을 통과한 내용이다.
/// 슬롯 잠금 안에서 부른다. 끊기면 None 이다.
fn publish_own(ctx: &Ctx, desk: &Desk, open: &Integration, mut tested_tree: Option<String>, guard: &InterruptGuard) -> Result<Option<()>, PmError> {
    const AGAIN: &str = "커밋은 이 PC 에 있다. 다시: `pm session submit`";
    let git = SlotGit::new(ctx.git, ctx.env, desk.tree)?;
    if !open.has_remote() {
        ctx.out.line("올리기: 원격이 없어 올리지 않았다");
        return Ok(Some(()));
    }
    for _ in 0..PUBLISH_TRIES {
        if guard.interrupted() {
            return Ok(None);
        }
        let own = match open.receive()? {
            Received::Unreachable(why) => return Err(stop(format!("{} 에 닿지 못했다 ({why}). {AGAIN}", open.shown()))),
            Received::Ready { unsent, .. } if unsent.is_empty() => {
                ctx.out.line(&format!("올리기: {} 에 다 올라가 있다", open.shown()));
                return Ok(Some(()));
            }
            Received::Ready { unsent, .. } => unsent,
            Received::Split(own) => {
                let onto = open.tracked()?.expect("갈라졌으면 원격의 끝이 있다");
                ctx.out.line(&if must_merge(ctx, &git, &onto)? {
                    format!("합치기: 원격이 앞섰다. 고침이 든 합친 커밋이 있어 재배치하지 않고 {} 를 합친다", open.shown())
                } else {
                    format!("재배치: 원격이 앞섰다. 커밋 {}개를 {} 위로 옮긴다", own.len(), open.shown())
                });
                match rebase_onto(ctx, &git, &onto, &|| guard.interrupted())? {
                    Rebased::Done => {}
                    Rebased::Interrupted => return Ok(None),
                    Rebased::Refused(why) => return Err(stop(format!("{}\ngit 이 시작하지 못했다. {why}\n{} 에 남은 변경을 내거나 되돌린 뒤 다시 부른다. {AGAIN}", split_text(open, &own)?, desk.slot))),
                    Rebased::Halted(found) => {
                        let files: String = found.unmerged.iter().map(|path| format!("\n  {}/{path}", desk.slot)).collect();
                        return Err(stop(format!("{} 충돌. 원격의 새 변경과 겹친다.{files}\n충돌 표시를 고친 뒤 다시: `pm session submit`\n되돌리기: `pm worktree rebase {} --abort`", found.what(), desk.slot)));
                    }
                }
                after_rebase(ctx, desk.slot, &git, &onto).map_err(slot_error)?;
                own
            }
        };
        let content = content_of(ctx, desk.slot, desk.tree, &[])?;
        if tested_tree.as_ref() != Some(&content.tree) {
            let others = slot_changes(ctx.git, desk.tree)?.len();
            if tested(ctx, desk, &TestPlan::Whole, &[], &content, others, guard)?.is_none() {
                return Ok(None);
            }
            tested_tree = Some(content.tree);
        }
        if own.len() > 1 {
            ctx.out.line(&format!("함께 올라갈 이 PC 의 커밋:{}", commit_lines(&own)));
        }
        if let Err(why) = push_inner_commits(ctx.git, desk.tree, open.tracked()?.as_deref(), &content.commit, &open.branch)? {
            return Err(stop(format!("안쪽 저장소의 커밋을 올리지 못했다. {why}\n{AGAIN}")));
        }
        match open.send(&content.commit)? {
            Pushed::Accepted => {
                ctx.out.line(&format!("올리기: {} 를 {} 에 올렸다", short_sha(&content.commit), open.shown()));
                watch_ci_of(ctx, &desk.row.task, &open.repo, &content.commit, &open.branch)?;
                return Ok(Some(()));
            }
            Pushed::Behind => ctx.out.line("올리기: 그 사이 원격이 앞섰다. 다시 받는다"),
            Pushed::Refused(why) => return Err(stop(format!("{} 의 원격이나 push 훅이 거절했다.\n{why}\n{AGAIN}", open.shown()))),
            Pushed::Unknown => return Err(stop(format!("{} 에 올라갔는지 모른다. {AGAIN}", short_sha(&content.commit)))),
            Pushed::Unreachable(why) => return Err(stop(format!("{} 에 닿지 못했다 ({why}). {AGAIN}", open.shown()))),
        }
    }
    Err(stop(format!("{} 이 계속 앞서 {PUBLISH_TRIES}번 만에 멈췄다. {AGAIN}", open.shown())))
}

/// 고친 것 없이 부른 때. 통합 브랜치를 든 이 task 의 슬롯에서 하다 만 재배치와 올리지 않은 커밋을 잇는다.
fn resume_publishing(ctx: &Ctx, request: &Request, guard: &InterruptGuard) -> Result<Exit, PmError> {
    let (records, mut resumed) = (records_of(ctx)?, false);
    for lease in own_slots(ctx, &records, &request.row.task)? {
        let tree = slot_path(&ctx.home, &lease);
        let git = SlotGit::new(ctx.git, ctx.env, &tree)?;
        let repo = &leased(&records, &lease)?.repo;
        let found = halted(&git)?;
        let branch = found.as_ref().map_or_else(|| current_branch(ctx.git, &tree).map_err(EngineError::from), |found| Ok(found.branch.clone()))?;
        let Some(branch) = branch else { continue };
        if !is_integration(ctx, repo, &branch)? {
            if let Some(found) = found {
                return Err(stop(halted_text(ctx, &git, &lease, &found)?));
            }
            continue;
        }
        let open = Integration::open(ctx, &tree, repo, &branch)?;
        if open.protected || (found.is_none() && !open.has_unsent()?) {
            continue;
        }
        resumed = true;
        let done = with_slot_lock(ctx, &lease, "pm 의 제출", &|| guard.interrupted(), || {
            resume_halted(ctx, request, &lease, &git)?;
            set_solving(ctx, &lease, None)?;
            publish_own(ctx, &Desk { row: request.row, slot: &lease, tree: &tree }, &open, None, guard)
        })?;
        if done.flatten().is_none() {
            return Ok(Exit::Interrupted);
        }
    }
    tell_unmarked_docs(ctx, request.row)?;
    if !resumed {
        let nothing = format!("낼 것이 없다. 이 세션이 고친 파일도 올리지 않은 커밋도 없다{}", unmarked_code(ctx, &records, &request.row.task)?);
        if !request.tickets.is_empty() || request.text.is_some() {
            return Err(stop(nothing));
        }
        ctx.out.line(&nothing);
    }
    Ok(Exit::Success)
}

/// 이 task 의 git 폴더가 있는 슬롯들.
fn own_slots(ctx: &Ctx, records: &Records, task: &str) -> Result<Vec<String>, PmError> {
    let mut found = Vec::new();
    for lease in records.leases.iter().filter(|lease| lease.session == task) {
        if is_file(&slot_path(&ctx.home, &lease.slot).join(".git")).map_err(EngineError::from)? {
            found.push(lease.slot.clone());
        }
    }
    Ok(found)
}

/// 셸로 고쳐 표시가 없는 슬롯 변경의 알림. 없으면 빈 글이다.
fn unmarked_code(ctx: &Ctx, records: &Records, task: &str) -> Result<String, PmError> {
    let mut found = Vec::new();
    for slot in own_slots(ctx, records, task)? {
        let editing = &leased(records, &slot)?.editing;
        found.extend(slot_changes(ctx.git, &slot_path(&ctx.home, &slot))?.into_iter().filter(|change| !editing.iter().any(|(path, _)| *path == change.path)).map(|change| format!("{slot}/{}", change.path)));
    }
    Ok(if found.is_empty() { String::new() } else { format!(". 표시 없는 변경: {}. 이 세션이 바꿨으면 `--add <경로>` 로 적는다", found.join(", ")) })
}

// ── 티켓에 남기기 ─────────────────────────────────────────────────────────

/// 티켓에 적을 커밋을 세션 행에 둔다. 티켓을 적지 않은 제출이면 하지 않는다.
fn note_made(ctx: &Ctx, request: &Request, commits: &[WorkCommit], rebased: &[String]) -> Result<(), PmError> {
    if request.tickets.is_empty() || commits.is_empty() {
        return Ok(());
    }
    let texts = |items: Vec<String>| JValue::Arr(items.into_iter().map(JValue::Str).collect());
    edit_records(&ctx.home, |records| {
        let Some(row) = records.by_id_mut(request.row.id) else { return Ok(()) };
        let mut pairs: Vec<(String, String)> = made(row).map(|made| made.commits).unwrap_or_default();
        pairs.extend(commits.iter().map(|commit| (commit.sha.clone(), commit.patch.clone())));
        let tests = commits.iter().flat_map(|commit| &commit.tests).map(|(command, code)| JValue::Arr(vec![JValue::Str(command.clone()), JValue::Int((*code).into())])).collect();
        let fields = vec![
            ("tickets".to_string(), texts(request.tickets.iter().map(|ticket| ticket.id.clone()).collect())),
            ("commits".into(), commit_pairs_value(&pairs)),
            ("tests".into(), JValue::Arr(tests)),
            (REBASED_KEY.into(), texts(rebased.to_vec())),
        ];
        row.extra.retain(|(key, _)| key != MADE_KEY);
        row.extra.push((MADE_KEY.to_string(), JValue::Obj(fields)));
        Ok(())
    })
}

struct Made {
    tickets: Vec<String>,
    commits: Vec<(String, String)>,
    tests: Vec<(String, i64)>,
    rebased: Vec<String>,
}

fn made(row: &SessionRow) -> Option<Made> {
    let value = row.extra.iter().find(|(key, _)| key == MADE_KEY).map(|(_, value)| value)?;
    let items = |key: &str| if let Some(JValue::Arr(items)) = value.get(key) { items.clone() } else { Vec::new() };
    let texts = |key: &str| items(key).iter().filter_map(|item| item.as_str().map(str::to_string)).collect();
    let tests = items("tests").iter().filter_map(|pair| if let JValue::Arr(pair) = pair { Some((pair.first()?.as_str()?.to_string(), i64::try_from(pair.get(1)?.as_int()?).ok()?)) } else { None }).collect();
    Some(Made { tickets: texts("tickets"), commits: commit_pairs(value.get("commits")).unwrap_or_default(), tests, rebased: texts(REBASED_KEY) })
}

/// 커밋한 것을 티켓 파일의 끝에 적어 올린다. 맡긴 구현 라운드가 없는 티켓이면 PM 이 직접 한 것으로 적는다. 끊겼으면 다음 제출이 처음에 부른다.
fn write_made(ctx: &Ctx, row: &SessionRow) -> Result<(), PmError> {
    let Some(made) = records_of(ctx)?.by_id(row.id).and_then(made) else { return Ok(()) };
    let rebased = (!made.rebased.is_empty()).then(|| (REBASED_KEY.to_string(), JValue::Arr(made.rebased.iter().cloned().map(JValue::Str).collect())));
    let record = SubmitRecord {
        submitted: now_local(ctx.clock)?,
        by: row.name.clone(),
        harness: row.harness.clone(),
        model: row.model.clone(),
        commits: made.commits,
        tests: made.tests,
        pm: env!("CARGO_PKG_VERSION").to_string(),
        extra: rebased.into_iter().collect(),
    };
    push_record(ctx, Place::Board, &mut |edits| {
        for id in &made.tickets {
            let ticket = TicketFacts::load(ctx, id)?.map_err(stop)?;
            let (mut front, body) = read_ticket(edits, &ctx.home, &ticket.path)?;
            if ticket.last_round(SessionRole::Developer.as_str()).is_none() {
                let Value::Map(fields) = &mut front else { unreachable!("매핑 확인을 지난 머리말") };
                fields.retain(|(key, _)| key.as_str() != Some("tier"));
                fields.push((Value::Str("tier".into()), Value::Str(PM_DIRECT_TIER.into())));
            }
            write_ticket(edits, &ticket.path, &front, &with_submit_record(&body, &record))?;
        }
        Ok(Planned::Go { message: format!("session submit {} {}", row.name, made.tickets.join(" ")), done: () })
    })
    .map_err(|error| not_shared(error, "커밋은 끝났고 티켓에 적지 못했다"))?
    .unwrap_or_else(|_| unreachable!("멈추지 않는 plan 이다"));
    ctx.out.line(&format!("티켓: {} 에 PM 이 직접 낸 커밋을 적었다", made.tickets.join(", ")));
    edit_records(&ctx.home, |records| {
        if let Some(row) = records.by_id_mut(row.id) {
            row.extra.retain(|(key, _)| key != MADE_KEY);
        }
        Ok(())
    })
}

// ── PM 홈의 파일 ──────────────────────────────────────────────────────────

/// PM 홈이 코드 저장소이기도 할 때 PM 이 여기서 고치는 자리.
const HOME_OWN: [&str; 7] = [".project_manager/", ".claude/", ".codex/", ".opencode/", ".agents/", "CLAUDE.md", "AGENTS.md"];

/// 표시했거나 적은 PM 홈의 파일 가운데 바뀐 것. 막는 까닭은 `problems` 에 더한다.
fn changed_docs(ctx: &Ctx, request: &Request, problems: &mut Vec<String>) -> Result<Docs, PmError> {
    let records = records_of(ctx)?;
    let marked = records.home_editing.iter().filter(|(_, id)| *id == request.row.id).map(|(path, _)| ctx.home.root.join(path));
    let areas = areas_file(&ctx.home).map_err(EngineError::from)?;
    let (board, home): (Vec<PathBuf>, Vec<PathBuf>) = marked.chain(request.given.home.iter().cloned()).partition(|path| path.starts_with(tickets_dir(&ctx.home)) || *path == areas);
    let changed = |place: Place, paths: &[PathBuf]| if paths.is_empty() { Ok(Vec::new()) } else { changed_paths(ctx, place, Some(paths)) };
    let docs = Docs { board: changed(Place::Board, &board)?, home: changed(Place::Home, &home)? };
    for path in &request.given.home {
        let known = |found: &[PathBuf]| found.iter().any(|found| shown(ctx, found) == shown(ctx, path));
        if !known(&docs.board) && !known(&docs.home) {
            problems.push(format!("--add {}: 변경이 없거나 git 이 무시하는 파일이다", shown(ctx, path)));
        }
        if let Some(holder) = records.home_editing.iter().find(|(marked, id)| *marked == shown(ctx, path) && *id != request.row.id).and_then(|(_, id)| records.by_id(*id)) {
            problems.push(format!("--add {}: {} 가 고치는 중인 파일이다", shown(ctx, path), holder.name));
        }
    }
    for path in &docs.board {
        if !exists(path).map_err(EngineError::from)? {
            problems.push(format!("{} 를 지웠다. 티켓 파일은 지우지 않는다. 그만둔 티켓이면 되살린 뒤 `pm board block <티켓> '<까닭>'`", shown(ctx, path)));
        }
    }
    if !docs.home.is_empty() && !home_row_names(ctx, &areas_rows(&ctx.home)?).map_err(slot_error)?.is_empty() {
        let code: Vec<String> = docs.home.iter().map(|path| shown(ctx, path)).filter(|path| !HOME_OWN.iter().any(|own| path == own || (own.ends_with('/') && path.starts_with(own)))).collect();
        if !code.is_empty() {
            problems.push(format!("PM 홈이 담은 저장소의 코드는 작업 폴더에서 고친다: {}. 작업 폴더를 빌린다: `pm config alloc <저장소> --task {}`", code.join(", "), request.row.task));
        }
    }
    problems.extend(doc_problems(ctx, request.row, &docs.home)?);
    Ok(docs)
}

/// board 와 PM 홈의 파일을 저장소마다 커밋 하나로 올리고 표시를 지운다.
fn submit_docs(ctx: &Ctx, request: &Request, docs: &Docs) -> Result<(), PmError> {
    for (place, paths, name) in [(Place::Board, &docs.board, "board 에"), (Place::Home, &docs.home, "PM 홈에")] {
        if paths.is_empty() {
            continue;
        }
        let message = request.title().expect("글이 없으면 앞에서 멈췄다");
        let recorded = push_record(ctx, place, &mut |edits| {
            for path in paths {
                edits.include(path)?;
            }
            if place == Place::Home {
                stop_if_any(&doc_problems(ctx, request.row, paths)?)?;
            }
            edits.mark_conflicts();
            Ok(Planned::Go { message: message.clone(), done: () })
        })?
        .unwrap_or_else(|_| unreachable!("멈추지 않는 plan 이다"));
        let names: Vec<String> = paths.iter().map(|path| shown(ctx, path)).collect();
        edit_records(&ctx.home, |records| {
            records.home_editing.retain(|(path, id)| *id != request.row.id || !names.contains(path));
            Ok(())
        })?;
        let did = if recorded.pushed { "올렸다" } else { "커밋했다" };
        ctx.out.line(&format!("문서: {} 를 {name} {did}{}", names.join(", "), recorded.note));
    }
    // 변경이 남지 않은 표시.
    edit_records(&ctx.home, |records| {
        records.clear_home_marks(request.row.id);
        Ok(())
    })
}
