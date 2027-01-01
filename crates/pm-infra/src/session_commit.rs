//! 슬롯의 변경을 제출하는 세션의 것만 골라 커밋한다 (ADR-0116).
//!
//! 순서는 부르는 쪽(`pm session submit`)이 정한다. 여기에는 변경 목록, 트리의 상태, 가르기, 시험, 커밋, 슬롯마다의 차례가 있다.

use crate::ctx::Ctx;
use crate::finish_git::{current_branch, git_in_progress};
use crate::doc_page_store::module_docs;
use crate::fs::{exclusive_file_lock_interruptible, force_rmtree, is_absent, is_file, lock_is_held, read_text, write_atomic_shared, FsError, DEFAULT_LOCK_MODE};
use crate::git::{called_process_error, GitOutput, GitRunner, RealGit, BOARD_GIT_TIMEOUT};
use crate::guard::{pm_write_refusal, is_local, edit_target, editing_refusal, mark_editing, place_in, write_refusal, Place};
use crate::paths::{commit_scratch_dir, display, rel_to_repo, slot_lock_file, slot_path, tickets_dir};
use crate::pool_store::read_records;
use crate::record_push::{make_commit, Edits};
use crate::shell_run::run_logged;
use crate::submodule_git::{attach_work_branch, tree_submodule_paths, work_branch_problem};
use crate::test_copy::prepare;
use crate::verification::resolve;
use crate::worktree_pool::SlotOpError;
use pm_core::board_git_rules::parse_porcelain_z;
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::module_rules::{tests_for, DocProblem, TestPlan};
use pm_core::verify_rules::VerifyValue;
use pm_core::worktree_records::SessionRow;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 변경 하나. `code` 는 `git status` 의 두 글자, `path` 는 슬롯 뿌리 기준 상대 경로(`/` 구분)다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotChange {
    pub code: String,
    pub path: String,
}

pub(crate) const UNTRACKED: &str = "??";
/// 슬롯의 차례를 기다리는 확인 간격.
const SLOT_LOCK_POLL: Duration = Duration::from_millis(200);

pub(crate) fn git_ok(git: &dyn GitRunner, tree: &Path, args: &[&str]) -> Result<String, EngineError> {
    let output = git.run(tree, args, &[], Some(BOARD_GIT_TIMEOUT))?;
    if output.code != 0 {
        return Err(called_process_error(tree, args, &output));
    }
    Ok(output.stdout)
}

/// 슬롯에 남은 변경 전부. 옮긴 파일은 지운 것과 새것 둘로 나온다. 초기화한 안쪽 저장소의 변경은 `<안쪽 경로>/…` 로 함께 나온다.
pub fn slot_changes(git: &dyn GitRunner, tree: &Path) -> Result<Vec<SlotChange>, EngineError> {
    let mut changes = repo_changes(git, tree)?;
    for inner in inner_repos(git, tree)? {
        changes.extend(repo_changes(git, &tree.join(&inner))?.into_iter().map(|change| SlotChange { path: format!("{inner}/{}", change.path), ..change }));
    }
    Ok(changes)
}

/// 초기화한 안쪽 저장소들의 경로. 바깥 것부터다.
fn inner_repos(git: &dyn GitRunner, tree: &Path) -> Result<Vec<String>, EngineError> {
    if !is_file(&tree.join(".gitmodules"))? {
        return Ok(Vec::new());
    }
    tree_submodule_paths(git, tree)
}

/// 저장소 하나의 변경. 안쪽 저장소는 가리키는 커밋이 바뀐 것만 나온다.
fn repo_changes(git: &dyn GitRunner, tree: &Path) -> Result<Vec<SlotChange>, EngineError> {
    let out = git_ok(git, tree, &["status", "--porcelain", "-z", "--no-renames", "--untracked-files=all", "--ignore-submodules=dirty"])?;
    Ok(parse_porcelain_z(&out).into_iter().map(|(code, path)| SlotChange { code, path }).collect())
}

/// 사람이 보는 슬롯의 이름. 대여한 폴더가 아니면 경로다.
fn slot_of(ctx: &Ctx, tree: &Path) -> Result<String, PmError> {
    let records = read_records(&ctx.home).map_err(EngineError::from)?;
    Ok(records.lease_at(&ctx.home, tree)?.map_or_else(|| display(tree), |lease| lease.slot.clone()))
}

/// 이 슬롯에서 커밋할 수 없는 까닭 — 다른 브랜치, git 이 도중에 멈춘 작업, 풀리지 않은 충돌. `pm` 은 부탁할 PM 의 이름이다.
pub fn tree_problem(ctx: &Ctx, tree: &Path, branch: &str, pm: &str) -> Result<Option<String>, PmError> {
    let running = git_in_progress(ctx.git, tree).map_err(EngineError::from)?;
    if !running.is_empty() {
        return Ok(Some(format!("{} 에 git 이 도중에 멈춘 작업이 있다 ({}). 시작한 쪽이 마치거나 되돌린 뒤 다시 부른다", display(tree), running.join(", "))));
    }
    let current = current_branch(ctx.git, tree).map_err(EngineError::from)?;
    Ok(if current.as_deref() != Some(branch) {
        let place = slot_of(ctx, tree)?;
        Some(format!(
            "{place} 가 묶음 브랜치 {branch} 가 아니라 {} 에 있다. PM 에게 부탁한다: `pm session send {pm} '{place} 를 {branch} 로 바꿔 달라: pm worktree switch {place} {branch}'`",
            current.as_deref().unwrap_or("브랜치 없는 커밋")
        ))
    } else {
        None
    })
}

// ── 변경 가르기 (8.2절) ───────────────────────────────────────────────────

/// 가른 변경. `mine` 만 커밋한다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangeSplit {
    pub mine: Vec<String>,
    /// 다른 세션이 고치는 중인 파일과 그 등록 번호.
    pub others: Vec<(String, u64)>,
    /// 아무도 표시하지 않았고 `--add`, `--leave` 로도 정하지 않은 파일.
    pub unmarked: Vec<String>,
}

/// 등록하지 않은 안쪽 저장소인가. git 은 추적하지 않는 폴더를 파일로 펴서 보이지만 저장소인 폴더는 끝에 `/` 를 붙여 하나로 보인다. 커밋에 넣으면
/// 다른 곳에서 받을 수 없는 커밋을 가리키게 된다.
pub fn is_stray_repo(path: &str) -> bool {
    path.ends_with('/')
}

/// 변경을 세션 `me` 의 것과 아닌 것으로 가른다. `alone` 은 그 슬롯에 맡은 일이 있는 세션이 자기뿐인가다. `Err` 는 `--add`, `--leave` 로
/// 준 경로의 잘못 전부다.
pub fn split_changes(
    changes: &[SlotChange],
    editing: &[(String, u64)],
    me: u64,
    alone: bool,
    add: &[String],
    leave: &[String],
) -> Result<ChangeSplit, Vec<String>> {
    // 안쪽 저장소의 파일을 커밋한 뒤 끊기면 그 경로(가리키는 커밋)만 남는다. 그 아래를 고친 세션의 것이다.
    let holder = |path: &str| {
        let under = |marked: &str| marked.strip_prefix(path.trim_end_matches('/')).is_some_and(|rest| rest.starts_with('/'));
        let exact = editing.iter().find(|(marked, _)| marked == path);
        exact.or_else(|| editing.iter().find(|(marked, id)| *id == me && under(marked))).or_else(|| editing.iter().find(|(marked, _)| under(marked))).map(|(_, id)| *id)
    };
    let changed = |path: &String| changes.iter().any(|change| change.path == *path);
    let mut problems = Vec::new();
    for path in add {
        if !changed(path) {
            problems.push(format!("--add {path}: 변경이 없는 파일이다. 슬롯 뿌리에서의 상대 경로로 적는다"));
        } else if holder(path).is_some_and(|id| id != me) {
            problems.push(format!("--add {path}: 다른 세션이 고치는 중인 파일이다"));
        }
        if leave.contains(path) {
            problems.push(format!("{path}: --add 와 --leave 를 함께 줬다"));
        }
    }
    for path in leave {
        if !changed(path) {
            problems.push(format!("--leave {path}: 변경이 없는 파일이다. 슬롯 뿌리에서의 상대 경로로 적는다"));
        } else if holder(path) == Some(me) {
            problems.push(format!("--leave {path}: 이 세션이 고친 파일이다. 커밋하지 않으려면 되돌린다"));
        }
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    let mut split = ChangeSplit::default();
    for SlotChange { path, .. } in changes {
        match holder(path) {
            Some(id) if id != me => split.others.push((path.clone(), id)),
            Some(_) => split.mine.push(path.clone()),
            None if add.contains(path) => split.mine.push(path.clone()),
            None if leave.contains(path) => {}
            None if alone => split.mine.push(path.clone()),
            None => split.unmarked.push(path.clone()),
        }
    }
    Ok(split)
}

// ── 시험할 내용 (10.3절) ──────────────────────────────────────────────────

/// 시험하고 커밋할 내용. `commit` 의 부모는 슬롯의 HEAD 이고, 바깥에 바뀐 파일이 없으면 HEAD 자신이다. 브랜치는 이 커밋을 가리키지 않는다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Content {
    pub commit: String,
    pub tree: String,
    /// 바뀐 안쪽 저장소. 깊은 것부터다.
    pub inner: Vec<InnerContent>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InnerContent {
    /// 슬롯 뿌리에서의 경로.
    pub path: String,
    pub commit: String,
    pub tree: String,
}

/// 저장소 `outer`(슬롯 뿌리에서의 경로, 바깥이면 빈 글) 안에서의 이름. 밖이면 None 이다.
fn inside_of<'f>(outer: &str, file: &'f str) -> Option<&'f str> {
    if outer.is_empty() { Some(file) } else { file.strip_prefix(outer).and_then(|rest| rest.strip_prefix('/')) }
}

/// 파일들을 그것이 든 저장소마다 나눈다. (저장소의 경로, 그 안에서의 파일들)이 깊은 것부터이고 바깥이 끝이다. 파일이 없는 저장소도 든다.
fn by_repo(git: &dyn GitRunner, tree: &Path, files: &[String]) -> Result<Vec<(String, Vec<String>)>, EngineError> {
    let mut groups: Vec<(String, Vec<String>)> = inner_repos(git, tree)?.into_iter().map(|path| (path, Vec::new())).collect();
    groups.sort_by_key(|(path, _)| std::cmp::Reverse(path.len()));
    groups.push((String::new(), Vec::new()));
    for file in files {
        let (name, inside) = groups.iter_mut().find_map(|(path, inside)| Some((inside_of(path, file)?, inside))).expect("바깥 저장소는 모두 담는다");
        inside.push(name.to_string());
    }
    Ok(groups)
}

/// 이 파일들을 커밋하려면 브랜치에 올려야 하는 안쪽 저장소 가운데 올릴 수 없는 것의 까닭. 시험 앞에서 본다.
pub fn inner_branch_problem(git: &dyn GitRunner, tree: &Path, branch: &str, files: &[String]) -> Result<Option<String>, EngineError> {
    for path in inner_repos(git, tree)?.iter().filter(|path| files.iter().any(|file| inside_of(path, file).is_some())) {
        if let Some(problem) = work_branch_problem(git, &tree.join(path), branch)? {
            return Ok(Some(problem));
        }
    }
    Ok(None)
}

/// 저장소 `root` 의 목록을 git 에 줄 것과, 새 경로와 자리를 바꾼 지운 경로로 가른다. 폴더가 파일이나 링크가 됐거나 파일이 폴더가 된 것이고,
/// 옛 경로는 git 이 새 경로를 넣으면서 뺀다. 함께 주면 git 이 새 폴더나 링크 너머로 읽는다.
fn without_replaced(root: &Path, files: &[String]) -> Result<(Vec<String>, Vec<String>), EngineError> {
    let kind = |path: &str| match std::fs::symlink_metadata(root.join(path)) {
        Ok(metadata) => Ok(Some(metadata.is_dir())),
        Err(error) if is_absent(&error) => Ok(None),
        Err(error) => Err(EngineError::from(FsError::io(error, &root.join(path)))),
    };
    // 지금 파일이나 링크인 것. 링크가 된 폴더의 옛 파일은 링크 너머에 같은 이름이 있으면 있는 것으로 보이나, 위의 링크가 함께 있어 옛 것으로 가려진다.
    let mut present: BTreeSet<&str> = BTreeSet::new();
    for file in files {
        if kind(file)? == Some(false) {
            present.insert(file);
        }
    }
    let (mut kept, mut replaced) = (Vec::new(), Vec::new());
    for file in files {
        let above = file.match_indices('/').any(|(at, _)| present.contains(&file[..at]));
        let below = || {
            let inside = format!("{file}/");
            present.range(inside.as_str()..).next().is_some_and(|path| path.starts_with(&inside))
        };
        if above || (!present.contains(file.as_str()) && below()) { replaced.push(file.clone()) } else { kept.push(file.clone()) }
    }
    Ok((kept, replaced))
}

/// 임시 폴더를 비워 만든다.
fn empty_scratch(home: &Home, slot: &str) -> Result<PathBuf, EngineError> {
    let scratch = commit_scratch_dir(home, slot);
    force_rmtree(&scratch)?;
    std::fs::create_dir_all(&scratch).map_err(|error| FsError::io(error, &scratch))?;
    Ok(scratch)
}

/// 커밋과 그 트리의 번호. 언제나 새로 읽는다. 읽지 못하면 None 이고, 까닭은 부르는 쪽이 하나씩 다시 물어 낸다.
pub(crate) fn commit_and_tree(git: &dyn GitRunner, folder: &Path, name: &str) -> Result<Option<(String, String)>, EngineError> {
    let output = git.run_fresh(folder, &["rev-parse", &format!("{name}^{{commit}}"), &format!("{name}^{{tree}}")], &[], Some(BOARD_GIT_TIMEOUT))?;
    Ok(match output.stdout.lines().collect::<Vec<_>>()[..] {
        [commit, tree] if output.code == 0 => Some((commit.trim().to_string(), tree.trim().to_string())),
        _ => None,
    })
}

/// `files`(슬롯 뿌리 기준)만 바꾼 내용. 슬롯의 파일, index, 브랜치는 그대로다. 파일이 없으면 HEAD 의 내용이다. 슬롯 잠금 안에서 부른다.
pub fn content_of(ctx: &Ctx, slot: &str, tree: &Path, files: &[String]) -> Result<Content, PmError> {
    let scratch = empty_scratch(&ctx.home, slot)?;
    let mut inner = Vec::new();
    let groups = by_repo(ctx.git, tree, files)?;
    for (index, (path, inside)) in groups.into_iter().filter(|(path, inside)| path.is_empty() || !inside.is_empty()).enumerate() {
        let root = tree.join(&path);
        // 바꾼 파일이 없는 바깥 저장소는 HEAD 그대로다. 읽지 못하면 아래가 그 까닭을 낸다.
        if let Some((commit, tree)) = if inside.is_empty() { commit_and_tree(ctx.git, &root, "HEAD")? } else { None } {
            force_rmtree(&scratch).map_err(EngineError::from)?;
            return Ok(Content { commit, tree, inner });
        }
        let mut edits = Edits::in_repo(&root);
        for file in &without_replaced(&root, &inside)?.0 {
            edits.include(&root.join(file))?;
        }
        let tmp = scratch.join(index.to_string());
        std::fs::create_dir_all(&tmp).map_err(|error| EngineError::from(FsError::io(error, &tmp)))?;
        let (commit, tree) = match make_commit(ctx.git, &tmp, "시험할 내용", &edits)? {
            Some(made) => (made.commit, made.tree),
            None => (git_ok(ctx.git, &root, &["rev-parse", "HEAD"])?.trim().to_string(), git_ok(ctx.git, &root, &["rev-parse", "HEAD^{tree}"])?.trim().to_string()),
        };
        if path.is_empty() {
            force_rmtree(&scratch).map_err(EngineError::from)?;
            return Ok(Content { commit, tree, inner });
        }
        inner.push(InnerContent { path, commit, tree });
    }
    unreachable!("바깥 저장소는 언제나 있다")
}

// ── 시험 (10.3절) ─────────────────────────────────────────────────────────

/// 제출할 때 돌린 시험들과 그 출력을 덧붙인 파일.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestsRun {
    pub tests: Vec<(String, i64)>,
    pub log: PathBuf,
    /// 시험을 돌린 모듈의 이름들. 전체 시험이면 비어 있다.
    pub names: Vec<String>,
    /// 시험이 없는 모듈의 이름들.
    pub no_tests: Vec<String>,
    /// 저장소의 전체 시험인가.
    pub whole: bool,
}

/// 이 파일들을 커밋할 때 돌릴 시험. 그 저장소의 모듈 문서를 읽을 수 없거나 문서끼리 맞지 않으면 어느 시험이 빠졌는지 모르므로 거절이다.
pub fn test_plan(ctx: &Ctx, repo: &str, files: &[String]) -> Result<TestPlan, PmError> {
    let found = module_docs(&ctx.home)?;
    let stop = |why: &str, problem: &DocProblem| PmError::Reject(format!("멈춤: 모듈 문서{why} 돌릴 시험을 정하지 못한다. {problem}. PM 에게 알린다: `pm session send pm '<글>'`"));
    if let Some(problem) = found.unread.iter().find(|problem| problem.concerns(repo)) {
        return Err(stop("를 읽을 수 없어", problem));
    }
    if let Some(problem) = found.problems_of(repo).next() {
        return Err(stop("에 문제가 있어", problem));
    }
    Ok(tests_for(&found.docs, repo, files))
}

/// 계획의 시험을 돌린다. 첫 실패에서 멈춘다. `others` 는 슬롯에 남은 다른 변경의 수다. 0 이면 슬롯에서, 아니면 `content` 만 꺼낸 사본에서 돈다.
/// 검증하지 않기로 한 저장소면 빈 목록, 검증 방법을 정하지 않았으면 거절이다.
pub fn run_submit_tests(ctx: &Ctx, slot: &str, tree: &Path, plan: &TestPlan, content: &Content, others: usize, log: &Path) -> Result<TestsRun, PmError> {
    let mut ran = TestsRun { tests: Vec::new(), log: log.to_path_buf(), names: Vec::new(), no_tests: Vec::new(), whole: *plan == TestPlan::Whole };
    let mut commands: Vec<String> = Vec::new();
    match plan {
        TestPlan::Whole => commands.extend(whole_command(ctx, slot)?),
        TestPlan::Modules(modules) => {
            for (name, test) in modules {
                match test {
                    Some(test) => {
                        ran.names.push(name.clone());
                        if !commands.contains(test) {
                            commands.push(test.clone());
                        }
                    }
                    None => ran.no_tests.push(name.clone()),
                }
            }
        }
    }
    if commands.is_empty() {
        return Ok(ran);
    }
    let what = if ran.whole { "전체".to_string() } else { ran.names.join(", ") };
    let place = if others == 0 { String::new() } else { format!(" (사본에서. 이 슬롯에 남의 변경 {others}개)") };
    ctx.out.line(&format!("시험 시작: {what}{place}"));
    ctx.out.flush();
    let at = if others == 0 { tree.to_path_buf() } else { prepare(ctx, slot, tree, content)? };
    for command in commands {
        let code = run_logged(ctx, &at, &command, log)?;
        ran.tests.push((command, code));
        if code != 0 {
            break;
        }
    }
    Ok(ran)
}

/// 저장소의 검증 명령. 검증하지 않기로 했으면 None 이다.
fn whole_command(ctx: &Ctx, slot: &str) -> Result<Option<String>, PmError> {
    let records = read_records(&ctx.home).map_err(EngineError::from)?;
    let Some(lease) = records.leases.iter().find(|lease| lease.slot == slot) else {
        return Err(PmError::Reject(format!("멈춤: {slot} 이 대여 기록에 없다")));
    };
    let resolved = resolve(ctx, &lease.repo, Some(slot)).map_err(|error| match error {
        SlotOpError::Pm(error) => error,
        SlotOpError::Refused(refusal) => PmError::Reject(format!("멈춤: {refusal}")),
    })?;
    match resolved.value {
        None => Err(PmError::Reject(format!(
            "멈춤: 저장소 {} 의 검증 방법을 정하지 않았다. PM 에게 부탁한다: `pm session send pm '<부탁>'` (`pm config verify {}`)",
            lease.repo, lease.repo
        ))),
        Some(VerifyValue::None) => Ok(None),
        Some(VerifyValue::Command(command)) => Ok(Some(command)),
    }
}

// ── 커밋 (8.3절) ──────────────────────────────────────────────────────────

/// 커밋의 끝. `Refused` 는 git 이 낸 글이고 index 는 부르기 전과 같다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitOutcome {
    Made { sha: String, patch: String },
    Refused(String),
    /// 시험하는 동안 내용이 바뀐 파일. 커밋하지 않았다.
    Changed(Vec<String>),
    /// 커밋했으나 커밋 훅이 내용을 바꿔 시험한 것과 다르다.
    Differs { sha: String, patch: String, paths: Vec<String> },
}

/// 시험한 내용을 커밋한다. 시험이 끝난 뒤의 내용 `now`(None 이면 여기서 만든다)가 시험한 것과 다르면 커밋하지 않는다. 안쪽 저장소는 깊은 것부터 `branch` 에 커밋하고, 바깥 커밋이 그것을
/// 가리킨다. 슬롯 잠금 안에서 부른다.
#[allow(clippy::too_many_arguments)]
pub fn commit_content(ctx: &Ctx, slot: &str, tree: &Path, branch: &str, files: &[String], tested: &Content, now: Option<Content>, message: &str) -> Result<CommitOutcome, PmError> {
    let now = now.map_or_else(|| content_of(ctx, slot, tree, files), Ok)?;
    let mut changed = Vec::new();
    for (before, after) in tested.inner.iter().zip(&now.inner) {
        changed.extend(different_paths(ctx.git, tree, &before.path, &before.tree, &after.tree)?);
    }
    changed.extend(different_paths(ctx.git, tree, "", &tested.tree, &now.tree)?);
    if !changed.is_empty() {
        return Ok(CommitOutcome::Changed(changed));
    }
    let scratch = empty_scratch(&ctx.home, slot)?;
    let made = commit_repos(ctx, tree, branch, files, &now, message, &scratch.join("paths"));
    force_rmtree(&scratch).map_err(EngineError::from)?;
    made
}

/// 저장소마다의 커밋. 안쪽의 깊은 것부터이고 바깥이 끝이다.
fn commit_repos(ctx: &Ctx, tree: &Path, branch: &str, files: &[String], now: &Content, message: &str, scratch: &Path) -> Result<CommitOutcome, PmError> {
    let mut groups = by_repo(ctx.git, tree, files)?;
    let mut committed: Vec<String> = Vec::new();
    let mut differs = Vec::new();
    for at in 0..groups.len() {
        let (path, inside) = groups[at].clone();
        if !path.is_empty() && inside.is_empty() {
            continue;
        }
        let root = tree.join(&path);
        let expected = match now.inner.iter().find(|inner| inner.path == path) {
            Some(inner) => inner.tree.clone(),
            None if path.is_empty() => now.tree.clone(),
            // 더 안쪽을 가리키는 커밋만 바뀌는 저장소다.
            None => git_ok(ctx.git, &root, &["rev-parse", "HEAD^{tree}"])?.trim().to_string(),
        };
        if !path.is_empty() {
            attach_work_branch(ctx.git, &root, branch)?;
        }
        let (sha, patch) = match commit_files(ctx, &root, &inside, message, scratch)? {
            CommitOutcome::Made { sha, patch } => (sha, patch),
            refused => return Ok(refused),
        };
        // 가리키는 커밋은 시험할 때 사본에 직접 놓았으므로 견주지 않는다.
        let changed: Vec<String> = different_paths(ctx.git, tree, &path, &expected, &sha)?.into_iter().filter(|found| !committed.contains(found)).collect();
        if !changed.is_empty() {
            // 훅의 `git add` 는 커밋에만 들고 슬롯의 index 는 훅 앞의 내용으로 남는다. 두면 다시 부른 제출이 커밋할 것이 없는 커밋을 한다.
            let mut paths = without_replaced(&root, &inside)?.0;
            paths.extend(changed.iter().filter_map(|found| inside_of(&path, found)).map(str::to_string));
            let from = write_paths(scratch, &paths)?;
            git_ok(ctx.git, &root, &["--literal-pathspecs", "reset", "-q", &from, "--pathspec-file-nul"])?;
            remove_scratch(scratch)?;
        }
        differs.extend(changed);
        if path.is_empty() {
            return Ok(if differs.is_empty() { CommitOutcome::Made { sha, patch } } else { CommitOutcome::Differs { sha, patch, paths: differs } });
        }
        let (name, holder) = groups[at + 1..].iter_mut().find_map(|(outer, inside)| Some((inside_of(outer, &path)?.to_string(), inside))).expect("바깥 저장소는 모두 담는다");
        if !holder.contains(&name) {
            holder.push(name);
        }
        committed.push(path);
    }
    unreachable!("바깥 저장소는 언제나 있다")
}

/// 저장소 하나(슬롯 뿌리에서의 경로)의 두 트리에서 다른 파일들. 슬롯 뿌리 기준이다.
fn different_paths(git: &dyn GitRunner, tree: &Path, repo: &str, before: &str, after: &str) -> Result<Vec<String>, EngineError> {
    if before == after {
        return Ok(Vec::new());
    }
    let out = git_ok(git, &tree.join(repo), &["diff-tree", "-r", "-z", "--name-only", "--no-renames", before, after])?;
    Ok(out.split('\0').filter(|name| !name.is_empty()).map(|name| if repo.is_empty() { name.to_string() } else { format!("{repo}/{name}") }).collect())
}

/// 경로 목록 파일을 지운다. 이미 없으면 된 것이다.
fn remove_scratch(scratch: &Path) -> Result<(), EngineError> {
    match std::fs::remove_file(scratch) {
        Err(error) if !is_absent(&error) => Err(FsError::io(error, scratch).into()),
        _ => Ok(()),
    }
}

fn write_paths(scratch: &Path, paths: &[String]) -> Result<String, EngineError> {
    let mut bytes = Vec::new();
    for path in paths {
        bytes.extend_from_slice(path.as_bytes());
        bytes.push(0);
    }
    write_atomic_shared(scratch, &bytes)?;
    Ok(format!("--pathspec-from-file={}", display(scratch)))
}

/// `files`(저장소 `tree` 의 뿌리 기준, 지운 파일 포함)만 커밋한다. 다른 변경과 남이 index 에 올린 것은 그대로다. 경로가 많아도 명령 줄이 넘치지
/// 않게 `scratch` 파일로 준다.
fn commit_files(ctx: &Ctx, tree: &Path, files: &[String], message: &str, scratch: &Path) -> Result<CommitOutcome, PmError> {
    let (files, replaced) = without_replaced(tree, files)?;
    let added: Vec<String> = repo_changes(ctx.git, tree)?
        .into_iter()
        .filter(|change| change.code == UNTRACKED && files.contains(&change.path))
        .map(|change| change.path)
        .collect();
    let run = |args: &[&str], paths: &str| -> Result<GitOutput, EngineError> {
        let args: Vec<&str> = ["--literal-pathspecs"].iter().chain(args).copied().chain([paths, "--pathspec-file-nul"]).collect();
        // 커밋 훅이 오래 걸릴 수 있어 시간 제한을 두지 않는다.
        Ok(ctx.git.run(tree, &args, &[], None)?)
    };
    // 새 경로를 올리면 자리를 바꾼 옛 경로가 index 에서 빠진다. 거절되면 되돌릴 (종류, 내용, 경로)다.
    let mut held: Vec<String> = Vec::new();
    if !added.is_empty() && !replaced.is_empty() {
        let staged = git_ok(ctx.git, tree, &["ls-files", "--stage", "-z"])?;
        held = staged.split('\0').filter_map(|line| line.split_once('\t')).filter(|(_, path)| replaced.iter().any(|old| old == path)).filter_map(|(entry, path)| {
            let mut fields = entry.split(' ');
            Some(format!("{},{},{path}", fields.next()?, fields.next()?))
        }).collect();
    }
    if !added.is_empty() {
        let paths = write_paths(scratch, &added)?;
        let output = run(&["add", "-N"], &paths)?;
        if output.code != 0 {
            remove_scratch(scratch)?;
            return Ok(CommitOutcome::Refused(refusal_text(&output)));
        }
    }
    let paths = write_paths(scratch, &files)?;
    let committed = run(&["commit", "-q", "--only", "-m", message], &paths)?;
    ctx.git.forget_remembered();
    if committed.code != 0 {
        if !added.is_empty() {
            let paths = write_paths(scratch, &added)?;
            let reset = run(&["reset", "-q"], &paths)?;
            if reset.code != 0 {
                return Err(called_process_error(tree, &["reset", "-q"], &reset).into());
            }
        }
        for entry in &held {
            git_ok(ctx.git, tree, &["update-index", "--add", "--cacheinfo", entry])?;
        }
        remove_scratch(scratch)?;
        return Ok(CommitOutcome::Refused(refusal_text(&committed)));
    }
    remove_scratch(scratch)?;
    let sha = git_ok(ctx.git, tree, &["rev-parse", "HEAD"])?.trim().to_string();
    let patch = RealGit::new(ctx.env)?.patch_id(tree, &sha)?;
    Ok(CommitOutcome::Made { sha, patch })
}

fn refusal_text(output: &GitOutput) -> String {
    let text = format!("{}{}", output.stderr, output.stdout);
    if text.trim().is_empty() { format!("git 종료 {}", output.code) } else { text.trim().to_string() }
}

// ── 지우기 (5.1절) ────────────────────────────────────────────────────────

/// 폴더의 자리를 물을 때 그 안에 있다고 치는 이름. 지울 파일이 링크여도 가리키는 쪽이 아니라 링크의 자리를 얻는다.
const PROBE_NAME: &str = ".pm-place";

/// 파일 자신의 자리(링크를 따라가지 않는다).
fn own_place(home: &Home, path: &Path) -> Result<Place, EngineError> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else { return Ok(Place::Outside) };
    Ok(match place_in(home, &folder.join(PROBE_NAME))? {
        Place::Slot { slot, key } => {
            let folder = key.strip_suffix(PROBE_NAME).unwrap_or_default();
            Place::Slot { slot, key: format!("{folder}{}", name.to_string_lossy()) }
        }
        other => other,
    })
}

/// 슬롯의 파일들(PM 이면 PM 홈의 파일도)을 지우고 세션 `row` 가 고친 것으로 표시한다. git 이 추적하는 파일과 이 세션이 만든 새 파일만 지운다. 하나라도 걸리면
/// 아무것도 지우지 않고 까닭 전부를 돌려준다.
pub fn remove_files(ctx: &Ctx, row: &SessionRow, paths: &[PathBuf]) -> Result<Result<(), Vec<String>>, PmError> {
    let records = read_records(&ctx.home).map_err(EngineError::from)?;
    let (mut marks, mut problems) = (Vec::new(), Vec::new());
    for path in paths {
        let shown = display(path);
        match std::fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_dir() => {
                problems.push(format!("{shown} 는 폴더다. 지울 파일을 적는다"));
                continue;
            }
            Ok(_) => {}
            Err(error) if is_absent(&error) => {
                problems.push(format!("{shown} 가 없다"));
                continue;
            }
            Err(error) => return Err(EngineError::from(FsError::io(error, path)).into()),
        }
        let place = own_place(&ctx.home, path)?;
        if let Some(refused) = if row.is_pm() { None } else { write_refusal(&ctx.home, &records, row, &place)? } {
            problems.push(refused);
            continue;
        }
        let (slot, tree, key) = match &place {
            Place::Slot { slot, key } => (Some(slot.clone()), slot_path(&ctx.home, slot), key.clone()),
            Place::Home(_) if row.is_pm() => {
                let rel = rel_to_repo(&ctx.home, path).replace('\\', "/");
                if let Some(refused) = pm_write_refusal(&ctx.home, &Place::Home(rel.clone()), &row.task)? {
                    problems.push(refused);
                    continue;
                }
                if is_local(&ctx.home, &rel) || path.starts_with(tickets_dir(&ctx.home)) {
                    problems.push(format!("{shown} 는 엔진이 적는 파일이라 지우지 않는다"));
                    continue;
                }
                (None, ctx.home.root.clone(), rel)
            }
            _ => {
                problems.push(format!("{shown} 는 슬롯의 파일이 아니다. 슬롯(work/<저장소>_<N>) 의 파일만 지운다"));
                continue;
            }
        };
        let marked = (key.clone(), row.id);
        let mine = match &slot {
            Some(slot) => records.lease(slot).is_some_and(|lease| lease.editing.contains(&marked)),
            None => records.home_editing.contains(&marked),
        };
        if !mine && git_ok(ctx.git, &tree, &["--literal-pathspecs", "ls-files", "-z", "--", &key])?.is_empty() {
            problems.push(format!("{key} 는 git 이 추적하지 않고 이 세션이 만들지도 않은 파일이라 되살릴 수 없다. 지워야 하면 사용자에게 부탁한다"));
            continue;
        }
        match edit_target(ctx, &records, row, slot.as_deref(), &key)? {
            Ok(mark) => marks.push(mark),
            Err(refused) => problems.push(refused),
        }
    }
    if problems.is_empty() {
        if let Err((key, holder)) = mark_editing(&ctx.home, row.id, &marks)? {
            problems.push(editing_refusal(&read_records(&ctx.home).map_err(EngineError::from)?, row, &key, holder));
        }
    }
    if !problems.is_empty() {
        return Ok(Err(problems));
    }
    for path in paths {
        std::fs::remove_file(path).map_err(|error| EngineError::from(FsError::io(error, path)))?;
    }
    Ok(Ok(()))
}

// ── 슬롯마다의 차례 (7.5절) ───────────────────────────────────────────────

/// 한 슬롯을 쓰는 일(제출, 전체 시험, 종결)을 차례로 한다. `doing` 은 하는 일의 글이다. 다른 쪽이 쥐고 있으면 무엇을 기다리는지 한 줄을 내고
/// 기다린다. 기다리다 끊기면 None 이다.
pub fn with_slot_lock<T>(
    ctx: &Ctx,
    slot: &str,
    doing: &str,
    interrupted: &dyn Fn() -> bool,
    body: impl FnOnce() -> Result<T, PmError>,
) -> Result<Option<T>, PmError> {
    let lock = slot_lock_file(&ctx.home, slot);
    let holder = lock.with_extension("by");
    if lock_is_held(&lock).map_err(EngineError::from)? {
        // 쥔 쪽이 아직 적지 않았을 수 있다.
        let doing = if is_file(&holder).map_err(EngineError::from)? { read_text(&holder).map_err(EngineError::from)? } else { "다른 일".into() };
        ctx.out.line(&format!("{slot} 을 쓰는 중이다 ({}). 끝나기를 기다린다.", doing.trim()));
        ctx.out.flush();
    }
    exclusive_file_lock_interruptible(&lock, DEFAULT_LOCK_MODE, SLOT_LOCK_POLL, interrupted, || {
        write_atomic_shared(&holder, doing.as_bytes()).map_err(EngineError::from)?;
        body()
    })
}
