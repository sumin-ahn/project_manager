//! 슬롯의 변경을 제출하는 세션의 것만 골라 커밋한다 (ADR-0116).
//!
//! 순서는 부르는 쪽(`pm session submit`)이 정한다. 여기에는 변경 목록, 트리의 상태, 가르기, 시험, 커밋, 슬롯마다의 차례가 있다.

use crate::ctx::Ctx;
use crate::finish_git::{current_branch, git_in_progress};
use crate::fs::{exclusive_file_lock_interruptible, is_absent, lock_is_held, read_text, write_atomic_shared, FsError, DEFAULT_LOCK_MODE};
use crate::git::{called_process_error, GitOutput, GitRunner, RealGit, BOARD_GIT_TIMEOUT};
use crate::guard::{edit_target, editing_refusal, mark_editing, place_in, write_refusal, Place};
use crate::paths::{display, slot_lock_file, slot_path};
use crate::pool_store::read_records;
use crate::shell_run::run_logged;
use crate::verification::resolve;
use crate::worktree_pool::SlotOpError;
use pm_core::board_git_rules::parse_porcelain_z;
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::verify_rules::VerifyValue;
use pm_core::worktree_records::SessionRow;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 변경 하나. `code` 는 `git status` 의 두 글자, `path` 는 슬롯 뿌리 기준 상대 경로(`/` 구분)다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotChange {
    pub code: String,
    pub path: String,
}

const UNTRACKED: &str = "??";
/// 슬롯의 차례를 기다리는 확인 간격.
const SLOT_LOCK_POLL: Duration = Duration::from_millis(200);

fn git_ok(git: &dyn GitRunner, tree: &Path, args: &[&str]) -> Result<String, EngineError> {
    let output = git.run(tree, args, &[], Some(BOARD_GIT_TIMEOUT))?;
    if output.code != 0 {
        return Err(called_process_error(tree, args, &output));
    }
    Ok(output.stdout)
}

/// 슬롯에 남은 변경 전부. 옮긴 파일은 지운 것과 새것 둘로 나온다. 안쪽 저장소는 가리키는 커밋이 바뀐 것만 나온다.
pub fn slot_changes(git: &dyn GitRunner, tree: &Path) -> Result<Vec<SlotChange>, EngineError> {
    let out = git_ok(git, tree, &["status", "--porcelain", "-z", "--no-renames", "--untracked-files=all", "--ignore-submodules=dirty"])?;
    Ok(parse_porcelain_z(&out).into_iter().map(|(code, path)| SlotChange { code, path }).collect())
}

/// 이 슬롯에서 커밋할 수 없는 까닭 — 다른 브랜치, git 이 도중에 멈춘 작업, 풀리지 않은 충돌.
pub fn tree_problem(ctx: &Ctx, tree: &Path, branch: &str) -> Result<Option<String>, PmError> {
    let current = current_branch(ctx.git, tree).map_err(EngineError::from)?;
    if current.as_deref() != Some(branch) {
        return Ok(Some(format!(
            "{} 가 묶음 브랜치 {branch} 가 아니라 {} 에 있다. 되돌리는 명령은 `pm worktree switch` 다. PM 에게 부탁한다: `pm session send pm '<부탁>'`",
            display(tree),
            current.as_deref().unwrap_or("브랜치 없는 커밋")
        )));
    }
    let running = git_in_progress(ctx.git, tree).map_err(EngineError::from)?;
    Ok((!running.is_empty()).then(|| {
        format!("{} 에 git 이 도중에 멈춘 작업이 있다 ({}). 마치거나 되돌린 뒤 다시 부른다", display(tree), running.join(", "))
    }))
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
    let holder = |path: &str| editing.iter().find(|(marked, _)| marked == path).map(|(_, id)| *id);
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

// ── 시험 (10.3절) ─────────────────────────────────────────────────────────

/// 제출할 때 돌린 시험들과 그 출력을 덧붙인 파일.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestsRun {
    pub tests: Vec<(String, i64)>,
    pub log: PathBuf,
}

/// 커밋할 파일 `files` 때문에 돌릴 시험을 슬롯에서 돌린다. 모듈 문서가 없는 홈에서는 저장소의 검증 명령 하나다. 검증하지 않기로 한
/// 저장소면 빈 목록, 정하지 않았으면 거절이다.
pub fn run_submit_tests(ctx: &Ctx, slot: &str, tree: &Path, _files: &[String], log: &Path) -> Result<TestsRun, PmError> {
    let records = read_records(&ctx.home).map_err(EngineError::from)?;
    let Some(lease) = records.leases.iter().find(|lease| lease.slot == slot) else {
        return Err(PmError::Reject(format!("멈춤: {slot} 이 대여 기록에 없다")));
    };
    let resolved = resolve(ctx, &lease.repo, Some(slot)).map_err(|error| match error {
        SlotOpError::Pm(error) => error,
        SlotOpError::Refused(refusal) => PmError::Reject(format!("멈춤: {refusal}")),
    })?;
    let tests = match resolved.value {
        None => {
            return Err(PmError::Reject(format!(
                "멈춤: 저장소 {} 의 검증 방법을 정하지 않았다. PM 에게 부탁한다: `pm session send pm '<부탁>'` (`pm config verify {}`)",
                lease.repo, lease.repo
            )))
        }
        Some(VerifyValue::None) => Vec::new(),
        Some(VerifyValue::Command(command)) => {
            let code = run_logged(ctx, tree, &command, log)?;
            vec![(command, code)]
        }
    };
    Ok(TestsRun { tests, log: log.to_path_buf() })
}

// ── 커밋 (8.3절) ──────────────────────────────────────────────────────────

/// 커밋의 끝. `Refused` 는 git 이 낸 글이고 index 는 부르기 전과 같다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitOutcome {
    Made { sha: String, patch: String },
    Refused(String),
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

/// `files`(슬롯 뿌리 기준, 지운 파일 포함)만 커밋한다. 다른 변경과 남이 index 에 올린 것은 그대로다. 경로가 많아도 명령 줄이 넘치지
/// 않게 `scratch` 파일로 준다.
pub fn commit_files(ctx: &Ctx, tree: &Path, files: &[String], message: &str, scratch: &Path) -> Result<CommitOutcome, PmError> {
    let added: Vec<String> = slot_changes(ctx.git, tree)?
        .into_iter()
        .filter(|change| change.code == UNTRACKED && files.contains(&change.path))
        .map(|change| change.path)
        .collect();
    let run = |args: &[&str], paths: &str| -> Result<GitOutput, EngineError> {
        let args: Vec<&str> = ["--literal-pathspecs"].iter().chain(args).copied().chain([paths, "--pathspec-file-nul"]).collect();
        // 커밋 훅이 오래 걸릴 수 있어 시간 제한을 두지 않는다.
        Ok(ctx.git.run(tree, &args, &[], None)?)
    };
    if !added.is_empty() {
        let paths = write_paths(scratch, &added)?;
        let output = run(&["add", "-N"], &paths)?;
        if output.code != 0 {
            remove_scratch(scratch)?;
            return Ok(CommitOutcome::Refused(refusal_text(&output)));
        }
    }
    let paths = write_paths(scratch, files)?;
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

/// 슬롯의 파일들을 지우고 세션 `row` 가 고친 것으로 표시한다. git 이 추적하는 파일과 이 세션이 만든 새 파일만 지운다. 하나라도 걸리면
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
        if let Some(refused) = (!row.is_pm()).then(|| write_refusal(row, &place)).flatten() {
            problems.push(refused);
            continue;
        }
        let Place::Slot { slot, key } = place else {
            problems.push(format!("{shown} 는 슬롯의 파일이 아니다. 슬롯(work/<저장소>_<N>) 의 파일만 지운다"));
            continue;
        };
        let tree = slot_path(&ctx.home, &slot);
        let mine = records.leases.iter().any(|lease| lease.slot == slot && lease.editing.contains(&(key.clone(), row.id)));
        if !mine && git_ok(ctx.git, &tree, &["--literal-pathspecs", "ls-files", "-z", "--", &key])?.is_empty() {
            problems.push(format!("{key} 는 git 이 추적하지 않고 이 세션이 만들지도 않은 파일이라 되살릴 수 없다. 지워야 하면 사용자에게 부탁한다"));
            continue;
        }
        match edit_target(ctx, &records, row, &slot, &key)? {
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

/// 한 슬롯의 제출을 차례로 한다. 다른 세션이 쥐고 있으면 누구를 기다리는지 한 줄을 내고 기다린다. 기다리다 끊기면 None 이다.
pub fn with_slot_lock<T>(
    ctx: &Ctx,
    slot: &str,
    id: u64,
    interrupted: &dyn Fn() -> bool,
    body: impl FnOnce() -> Result<T, PmError>,
) -> Result<Option<T>, PmError> {
    let lock = slot_lock_file(&ctx.home, slot);
    let holder = lock.with_extension("by");
    if lock_is_held(&lock).map_err(EngineError::from)? {
        let number = read_text(&holder).ok().and_then(|text| text.trim().parse::<u64>().ok());
        let records = read_records(&ctx.home).map_err(EngineError::from)?;
        let name = number.and_then(|number| records.by_id(number)).map_or("다른 세션".to_string(), |row| row.name.clone());
        ctx.out.line(&format!("{slot} 에서 {name} 가 제출하는 중이다. 끝나기를 기다린다."));
        ctx.out.flush();
    }
    exclusive_file_lock_interruptible(&lock, DEFAULT_LOCK_MODE, SLOT_LOCK_POLL, interrupted, || {
        write_atomic_shared(&holder, id.to_string().as_bytes()).map_err(EngineError::from)?;
        body()
    })
}
