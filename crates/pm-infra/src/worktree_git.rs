//! 슬롯 작업 폴더의 git 조회 (Python `infra/worktree_git.py` 의 목록·등록 확인·슬롯 번호·현재 브랜치·dirty·bare 검사·되돌리기와
//! `infra/git.py` 의 `_bare_missing_branches`).
//!
//! 갇힌 git 은 `SlotGit`(작업 폴더 하나에 묶인 실행기와 `PM_GIT_TIMEOUT` 시간 제한) 하나로 부른다. 값은 git 의 표준 출력에서만
//! 읽고 메시지에 넣는 git 출력은 받은 글(표준 출력 뒤 표준 오류)이다. git 이 없거나 띄우지 못하면 엔진 오류다(F14).
//! 종료 코드에 정해진 뜻이 없는 실패는 엔진 오류이고, 실패를 값으로 바꾸는 자리는 설계 8장의 K 행뿐이다.

use crate::board_git::path_exists;
use crate::ctx::Ctx;
use crate::env::Env;
use crate::fnmatch::glob_names;
use crate::git::{called_process_error, Captured, GitError, GitOutput, GitRunner, CLONE_GIT_TIMEOUT};
use crate::paths::{bare_repo_path, display, repos_dir, resolve_lenient, slot_from_worktree_path, slot_path};
use crate::ticket_store::name_order;
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::platform::Os;
use pm_core::slot_git_rules::{branch_from_symref, excerpt, parse_worktree_porcelain, porcelain_status_lines, slot_number};
use pm_core::worktree_records::{GitWorktree, SlotFoldersRefused};
use pm_pycompat::pyfmt::py_repr_str;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 공용 bare 저장소 폴더 이름의 끝(`<repo>.git`).
const BARE_SUFFIX: &str = ".git";
/// `symbolic-ref -q HEAD` 가 분리된 HEAD 에 내는 종료 코드.
pub const SYMBOLIC_REF_DETACHED_RC: i32 = 1;
/// `show-ref --verify --quiet` 가 없는 ref 에 내는 종료 코드.
pub const SHOW_REF_MISSING_RC: i32 = 1;

// ── 오류 ─────────────────────────────────────────────────────────────────

/// 슬롯 git 조작의 실패.
#[derive(Debug)]
pub enum SlotGitError {
    /// Python `SlotFoldersRefused(target, reason)`.
    Refused(SlotFoldersRefused),
    /// Python `BranchParentError(text)`.
    BranchParent(String),
    /// git 실행 실패·시간 초과·OS 오류·뜻이 정해지지 않은 종료 코드.
    Engine(EngineError),
}

impl SlotGitError {
    /// Python 예외 이름.
    pub fn type_name(&self) -> &str {
        match self {
            SlotGitError::Refused(_) => SlotFoldersRefused::TYPE_NAME,
            SlotGitError::BranchParent(_) => "BranchParentError",
            SlotGitError::Engine(error) => &error.kind,
        }
    }
}

impl std::fmt::Display for SlotGitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SlotGitError::Refused(refused) => write!(f, "{refused}"),
            SlotGitError::BranchParent(text) => f.write_str(text),
            SlotGitError::Engine(error) => f.write_str(&error.detail),
        }
    }
}

impl From<GitError> for SlotGitError {
    fn from(error: GitError) -> Self {
        SlotGitError::Engine(error.into())
    }
}

impl From<EngineError> for SlotGitError {
    fn from(error: EngineError) -> Self {
        SlotGitError::Engine(error)
    }
}

impl From<crate::fs::FsError> for SlotGitError {
    fn from(error: crate::fs::FsError) -> Self {
        SlotGitError::Engine(error.into())
    }
}

impl From<SlotFoldersRefused> for SlotGitError {
    fn from(refused: SlotFoldersRefused) -> Self {
        SlotGitError::Refused(refused)
    }
}

impl From<SlotGitError> for EngineError {
    /// 잡지 않은 Python 예외 꼴 — 형 이름이 kind 다.
    fn from(error: SlotGitError) -> Self {
        match error {
            SlotGitError::Engine(error) => error,
            other => EngineError::new(other.type_name().to_string(), other.to_string()),
        }
    }
}

impl From<SlotGitError> for PmError {
    fn from(error: SlotGitError) -> Self {
        PmError::Engine(error.into())
    }
}

// ── 옵션 꼴 값 ───────────────────────────────────────────────────────────

/// 위치 인자 거절의 오류 종류.
const OPTION_LIKE_KIND: &str = "ValueError";

/// 바깥 값(명령 인자·등록부 칸·대여 기록 칸·설정 값)이 git 의 위치 인자로 가는데 그 하위 명령이 `--` 로 값을 가르지 못하는 자리에서
/// `-` 로 시작하는 값을 git 을 부르기 전에 엔진 오류로 거절한다. git 은 그런 값을 옵션으로 읽는다(`--upload-pack=…` 는 명령을 실행한다).
/// `what` 은 값의 이름(오류 글에 쓴다).
pub fn positional<'v>(value: &'v str, what: &str) -> Result<&'v str, EngineError> {
    if value.starts_with('-') {
        return Err(EngineError::new(
            OPTION_LIKE_KIND,
            format!("{what} {} 이 `-` 로 시작한다 — git 이 옵션으로 읽으므로 넘기지 않는다", pm_pycompat::pyfmt::py_repr_str(value)),
        ));
    }
    Ok(value)
}

// ── 갇힌 git ─────────────────────────────────────────────────────────────

/// Python `_real_git_runner(cwd)` 자리 — 한 작업 폴더에 묶인 갇힌 git.
pub struct SlotGit<'a> {
    pub runner: &'a dyn GitRunner,
    pub cwd: PathBuf,
    pub timeout: Duration,
}

impl<'a> SlotGit<'a> {
    /// 시간 제한은 `Captured::worktree(env)?.timeout`(`PM_GIT_TIMEOUT`, 제한 없음이면 1,800초).
    pub fn new(runner: &'a dyn GitRunner, env: &Env, cwd: &Path) -> Result<SlotGit<'a>, EngineError> {
        Ok(SlotGit { runner, cwd: cwd.to_path_buf(), timeout: Captured::worktree(env)?.timeout })
    }

    pub fn run(&self, args: &[&str]) -> Result<GitOutput, GitError> {
        self.runner.run(&self.cwd, args, &[], Some(self.timeout))
    }

    /// 기억한 답을 쓰지 않는 조회.
    pub fn run_fresh(&self, args: &[&str]) -> Result<GitOutput, GitError> {
        self.runner.run_fresh(&self.cwd, args, &[], Some(self.timeout))
    }

    /// 종료 코드가 0 이 아니면 `CalledProcessError` 꼴 엔진 오류.
    pub fn run_checked(&self, args: &[&str]) -> Result<GitOutput, SlotGitError> {
        let output = self.run(args)?;
        if output.code != 0 {
            return Err(called_process_error(&self.cwd, args, &output).into());
        }
        Ok(output)
    }

    /// `show-ref --verify --quiet <ref>` — 0 있음, 1 없음, 그 밖은 엔진 오류(F10).
    pub fn ref_exists(&self, reference: &str) -> Result<bool, SlotGitError> {
        let args = ["show-ref", "--verify", "--quiet", reference];
        let output = self.run(&args)?;
        match output.code {
            0 => Ok(true),
            SHOW_REF_MISSING_RC => Ok(false),
            _ => Err(called_process_error(&self.cwd, &args, &output).into()),
        }
    }
}

/// 받은 글(Python `stdout + stderr`).
pub fn received(output: &GitOutput) -> String {
    format!("{}{}", output.stdout, output.stderr)
}

// ── 조회 ─────────────────────────────────────────────────────────────────

/// `_is_dirty` — `status --porcelain` 의 항목 줄이 하나라도 있으면 dirty. 종료 코드가 0 이 아니면 엔진 오류(F5).
pub fn is_dirty(git: &SlotGit) -> Result<bool, SlotGitError> {
    let output = git.run_checked(&["status", "--porcelain"])?;
    Ok(!porcelain_status_lines(&output.stdout).is_empty())
}

/// `_is_valid_bare` — `-C <bare> rev-parse --is-bare-repository` 의 표준 출력에 `true` 가 있고 `-C <bare> rev-parse --verify HEAD`
/// 가 0 이면 참. 종료 코드 실패는 거짓(K4, 검사의 답). `runner`·`cwd`·`timeout` 은 부르는 쪽(clone 실행이나 bare 의 갇힌 git)이 준다.
pub fn is_valid_bare(runner: &dyn GitRunner, cwd: &Path, bare: &Path, timeout: Duration) -> Result<bool, SlotGitError> {
    let bare = display(bare);
    let probe = runner.run(cwd, &["-C", &bare, "rev-parse", "--is-bare-repository"], &[], Some(timeout))?;
    if probe.code != 0 || !pm_core::gitattributes_rules::py_split_whitespace(&probe.stdout).contains(&"true") {
        return Ok(false);
    }
    let head = runner.run(cwd, &["-C", &bare, "rev-parse", "--verify", "HEAD"], &[], Some(timeout))?;
    Ok(head.code == 0)
}

/// 두 절대 경로가 `resolve_lenient` 로 같은 곳인가. git 이 준 경로가 상대 경로면(git 은 내지 않는다) 같지 않다.
pub(crate) fn same_resolved(entry_path: &str, target: &Path) -> Result<bool, SlotGitError> {
    let path = Path::new(entry_path);
    if !path.is_absolute() {
        return Ok(false);
    }
    Ok(resolve_lenient(path)? == target)
}

/// `_worktree_registered` — bare 의 `worktree list --porcelain` 에 이 경로(풀어서 맞댐)가 bare 아닌 항목으로 있는가. 목록 조회가
/// 실패하면 `RuntimeError` 엔진 오류(Python 과 같은 글). 항목 경로 해석의 OS 오류도 엔진 오류다(F12).
pub fn worktree_registered(home: &Home, bare_git: &SlotGit, path: &Path) -> Result<bool, SlotGitError> {
    let output = bare_git.run(&["worktree", "list", "--porcelain"])?;
    if output.code != 0 {
        return Err(EngineError::new(
            "RuntimeError",
            format!(
                "git worktree list failed (rc={}, out={}) — 등록 여부를 관측하지 못해 아무것도 지우지 않았다.",
                output.code,
                py_repr_str(excerpt(&received(&output)))
            ),
        )
        .into());
    }
    let target = resolve_lenient(path)?;
    for entry in worktree_entries(home, &output.stdout)? {
        if !entry.bare && same_resolved(&entry.path, &target)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `_parse_worktree_porcelain(home, out)` — 해석 뒤 슬롯 칸을 채운다.
pub fn worktree_entries(home: &Home, stdout: &str) -> Result<Vec<GitWorktree>, SlotGitError> {
    parse_worktree_porcelain(stdout)
        .into_iter()
        .map(|entry| {
            Ok(GitWorktree {
                slot: slot_from_worktree_path(home, &entry.path)?,
                path: entry.path,
                branch: entry.branch,
                detached: entry.detached,
                bare: entry.bare,
            })
        })
        .collect()
}

/// `_discover_bares` — `.repos/*.git` 의 (repo, bare 경로), Python `sorted(Path)` 순. `.repos` 가 없으면 빈 목록(K10).
pub fn discover_bares(home: &Home) -> Result<Vec<(String, PathBuf)>, SlotGitError> {
    let dir = repos_dir(home);
    let mut names = glob_names(&dir, &format!("*{BARE_SUFFIX}"))?;
    names.sort_by_key(|name| name_order(Os::CURRENT, name));
    Ok(names
        .into_iter()
        .map(|name| {
            let repo = name[..name.len() - BARE_SUFFIX.len()].to_string();
            (repo, dir.join(&name))
        })
        .collect())
}

/// `list_git_worktrees` — `repo` 가 있으면 그 bare 하나, 없으면 `.repos` 의 모든 bare 에서 `worktree list --porcelain`. 한 bare 의
/// 종료 코드 실패는 엔진 오류다(F6, Python 은 그 bare 를 건너뛴다).
pub fn list_git_worktrees(ctx: &Ctx, repo: Option<&str>) -> Result<Vec<GitWorktree>, SlotGitError> {
    let bares = match repo {
        Some(repo) => vec![(repo.to_string(), bare_repo_path(&ctx.home, repo))],
        None => discover_bares(&ctx.home)?,
    };
    let mut result = Vec::new();
    for (_, bare) in bares {
        let git = SlotGit::new(ctx.git, ctx.env, &bare)?;
        let output = git.run_checked(&["worktree", "list", "--porcelain"])?;
        result.extend(worktree_entries(&ctx.home, &output.stdout)?);
    }
    Ok(result)
}

/// `_git_slot_numbers` — 그 repo 의 git 작업 폴더 목록에서 `work/<repo>_<N>` 슬롯 번호(ASCII 숫자만, D14).
pub fn git_slot_numbers(ctx: &Ctx, repo: &str) -> Result<BTreeSet<u64>, SlotGitError> {
    let mut numbers = BTreeSet::new();
    for worktree in list_git_worktrees(ctx, Some(repo))? {
        if worktree.bare {
            continue;
        }
        let Some(slot) = worktree.slot.as_deref() else { continue };
        numbers.extend(slot_number(repo, slot)?);
    }
    Ok(numbers)
}

/// 묶인 작업 폴더의 현재 브랜치 — `symbolic-ref -q HEAD`(D3). 0 이면 `refs/heads/` 를 뗀 이름(그 꼴이 아니면 None), 1(분리 HEAD)은
/// None, 그 밖은 엔진 오류(F8).
pub fn current_branch_at(git: &SlotGit) -> Result<Option<String>, SlotGitError> {
    let args = ["symbolic-ref", "-q", "HEAD"];
    let output = git.run(&args)?;
    match output.code {
        0 => Ok(branch_from_symref(&output.stdout)),
        SYMBOLIC_REF_DETACHED_RC => Ok(None),
        _ => Err(called_process_error(&git.cwd, &args, &output).into()),
    }
}

/// `current_branch(home, slot)` — 슬롯 폴더가 없으면 None(없음·중간이 폴더 아님만), 있으면 `current_branch_at`.
pub fn current_branch(ctx: &Ctx, slot: &str) -> Result<Option<String>, SlotGitError> {
    let path = slot_path(&ctx.home, slot);
    if !path_exists(&path)? {
        return Ok(None);
    }
    current_branch_at(&SlotGit::new(ctx.git, ctx.env, &path)?)
}

/// `_rollback_worktree` — bare 에서 `worktree remove <경로> --force`, 실패하면 `worktree prune`. 둘 다 실패하면 prune 의
/// `CalledProcessError` 엔진 오류에 remove 의 실패를 원인 줄로 붙인다(F13).
pub fn rollback_worktree(ctx: &Ctx, repo: &str, slot_path: &Path) -> Result<(), SlotGitError> {
    let git = SlotGit::new(ctx.git, ctx.env, &bare_repo_path(&ctx.home, repo))?;
    let path = display(slot_path);
    let remove_args = ["worktree", "remove", path.as_str(), "--force"];
    let removed = git.run(&remove_args)?;
    if removed.code == 0 {
        return Ok(());
    }
    let prune_args = ["worktree", "prune"];
    let pruned = git.run(&prune_args)?;
    if pruned.code != 0 {
        let remove_failure = called_process_error(&git.cwd, &remove_args, &removed);
        let mut error = called_process_error(&git.cwd, &prune_args, &pruned);
        for line in remove_failure.lines() {
            error = error.caused_by(line);
        }
        return Err(error.into());
    }
    Ok(())
}

/// `_bare_missing_branches` — `branches` 가운데 `.repos/<repo>.git` 에 없는 것. 목록이 비었거나 bare 폴더가 없으면 빈 목록(F9).
/// clone 실행(`ctx.cwd`, 600초)으로 `-C <bare> rev-parse --is-bare-repository` 를 먼저 보고 실패하면 엔진 오류, 브랜치마다
/// `show-ref --verify --quiet` 가 0 있음·1 없음·그 밖은 엔진 오류다.
pub fn bare_missing_branches(ctx: &Ctx, repo: &str, branches: &[String]) -> Result<Vec<String>, SlotGitError> {
    let bare = bare_repo_path(&ctx.home, repo);
    if branches.is_empty() || !path_exists(&bare)? {
        return Ok(Vec::new());
    }
    let bare_text = display(&bare);
    let run = |args: &[&str]| ctx.git.run(ctx.cwd, args, &[], Some(CLONE_GIT_TIMEOUT));
    let probe_args = ["-C", bare_text.as_str(), "rev-parse", "--is-bare-repository"];
    let probe = run(&probe_args)?;
    if probe.code != 0 {
        return Err(called_process_error(ctx.cwd, &probe_args, &probe).into());
    }
    let mut missing = Vec::new();
    for branch in branches {
        let reference = format!("refs/heads/{branch}");
        let args = ["-C", bare_text.as_str(), "show-ref", "--verify", "--quiet", reference.as_str()];
        let output = run(&args)?;
        match output.code {
            0 => {}
            SHOW_REF_MISSING_RC => missing.push(branch.clone()),
            _ => return Err(called_process_error(ctx.cwd, &args, &output).into()),
        }
    }
    Ok(missing)
}

#[cfg(test)]
pub(crate) mod slot_fixture {
    //! 슬롯 git 시험의 실제 저장소 — 격리 git 설정, 원본(폴더 이름에 공백·한글, submodule 둘), `.repos/R.git` bare, 슬롯
    //! `work/R_1`. 호출 기록 실행기와 고정 시계도 둔다. 임시 폴더는 시험이 실패해도 `TempDir` 가 지운다.
    use super::*;
    use crate::board_git::testhome::{captured, hermetic_env, sh, Memory, PlainDir, GIT_HOME};
    use crate::clock::{Clock, UtcInstant};
    use crate::git::{ChildStreams, RealGit};
    use crate::out::Out;
    use crate::paths::home_at;
    use std::cell::RefCell;
    use std::ffi::OsString;

    /// 호출 하나의 실행 방식.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Mode {
        /// 갇힌 git(`run`).
        Captured,
        /// 기억을 쓰지 않는 갇힌 git(`run_fresh`).
        Fresh,
        /// 대화형 git(`run_interactive`).
        Interactive,
    }

    /// 기록한 호출 하나.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Call {
        pub mode: Mode,
        pub cwd: PathBuf,
        pub args: Vec<String>,
        pub timeout: Option<Duration>,
        pub code: Option<i32>,
    }

    /// 감싼 실행기로 넘기며 호출을 모두 기록하는 실행기(`run`·`run_fresh`·`run_interactive` 를 각각 감싼 실행기의 같은 메서드로).
    pub struct Recorder<'a> {
        inner: &'a dyn GitRunner,
        pub calls: RefCell<Vec<Call>>,
    }

    impl<'a> Recorder<'a> {
        pub fn new(inner: &'a dyn GitRunner) -> Recorder<'a> {
            Recorder { inner, calls: RefCell::new(Vec::new()) }
        }

        fn record(&self, mode: Mode, cwd: &Path, args: &[&str], timeout: Option<Duration>, code: Option<i32>) {
            self.calls.borrow_mut().push(Call {
                mode,
                cwd: cwd.to_path_buf(),
                args: args.iter().map(|arg| arg.to_string()).collect(),
                timeout,
                code,
            });
        }

        /// 기록을 비우고 돌려준다.
        pub fn take(&self) -> Vec<Call> {
            std::mem::take(&mut *self.calls.borrow_mut())
        }
    }

    impl GitRunner for Recorder<'_> {
        fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>)
            -> Result<GitOutput, GitError> {
            let result = self.inner.run(cwd, args, env_add, timeout);
            self.record(Mode::Captured, cwd, args, timeout, result.as_ref().ok().map(|output| output.code));
            result
        }

        fn run_interactive(&self, cwd: &Path, args: &[&str], streams: ChildStreams, timeout: Option<Duration>)
            -> Result<i32, GitError> {
            let result = self.inner.run_interactive(cwd, args, streams, timeout);
            self.record(Mode::Interactive, cwd, args, timeout, result.as_ref().ok().copied());
            result
        }

        fn run_fresh(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>)
            -> Result<GitOutput, GitError> {
            let result = self.inner.run_fresh(cwd, args, env_add, timeout);
            self.record(Mode::Fresh, cwd, args, timeout, result.as_ref().ok().map(|output| output.code));
            result
        }
    }

    /// 정해 둔 순간과 오프셋(시스템 시간대에 기대지 않는다).
    pub struct FixedClock {
        pub at: UtcInstant,
        pub offset: i32,
    }

    impl Clock for FixedClock {
        fn now(&self) -> UtcInstant {
            self.at
        }

        fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
            Ok(self.offset)
        }
    }

    /// 2026-12-10T00:00:00Z, 현지 +09:00.
    pub const FIXED_CLOCK: FixedClock = FixedClock { at: UtcInstant { secs: 1_796_860_800, micros: 0 }, offset: 9 * 3600 };
    pub const FIXED_LOCAL: &str = "2026-12-10T09:00:00+09:00";
    pub const FIXED_UTC: &str = "2026-12-10T00:00:00+00:00";

    /// 슬롯 시험 저장소(설계 측정 스크립트 `measure_calls.py` 와 같은 꼴).
    pub struct SlotHome {
        /// 임시 폴더(값이 사라질 때 지운다).
        _dir: PlainDir,
        pub env: Env,
        pub home: Home,
        pub origin: PathBuf,
        pub bare: PathBuf,
        pub slot: PathBuf,
        pub cwd: PathBuf,
    }

    /// 원본 저장소의 파일(폴더 이름에 공백·한글).
    pub const ORIGIN_FILES: [&str; 5] = ["a/x.txt", "b/y.txt", "한글 폴더/z.txt", "sp ace/w.txt", "top.txt"];
    /// submodule 경로(추가 순서).
    pub const SUBMODULES: [&str; 2] = ["vendor/sub", "libs/한 글"];
    pub const SLOT: &str = "work/R_1";

    /// 시험 환경 표 — 격리 git 설정에 더해 로컬 경로 submodule(`protocol.file.allow`)과 긴 경로(`core.longpaths`)를 시험 홈의
    /// `.gitconfig` 에 적는다(엔진이 띄우는 git 도 받아야 해 `-c` 로는 줄 수 없다). 커밋 시각은 고정이다.
    pub fn slot_env(dir: &Path) -> Env {
        let base = hermetic_env(dir);
        let config = dir.join(GIT_HOME).join(".gitconfig");
        let mut text = std::fs::read_to_string(&config).unwrap();
        text.push_str("[protocol \"file\"]\n\tallow = always\n[core]\n\tlongpaths = true\n");
        std::fs::write(&config, text).unwrap();
        let mut pairs: Vec<(OsString, OsString)> =
            base.iter().map(|(name, value)| (name.to_os_string(), value.to_os_string())).collect();
        let extra: [(&str, &str); 4] = [
            ("GIT_AUTHOR_DATE", "2026-12-10T00:00:00+00:00"),
            ("GIT_COMMITTER_DATE", "2026-12-10T00:00:00+00:00"),
            ("PM_GIT_TIMEOUT", ""),
            ("PM_SUBMODULE_TIMEOUT", ""),
        ];
        for (name, value) in extra {
            pairs.retain(|(key, _)| !key.to_string_lossy().eq_ignore_ascii_case(name));
            if !name.starts_with("PM_") {
                pairs.push((name.into(), value.into()));
            }
        }
        Env::from_pairs(pairs)
    }

    impl SlotHome {
        /// 원본·submodule 원본·bare·슬롯(`work/R_1`, 분리 HEAD, submodule 받음).
        pub fn new() -> SlotHome {
            let home = SlotHome::bare_only();
            home.git(&home.bare, &["worktree", "add", "-q", "--detach", &display(&home.slot), "origin/main"]);
            home.git(&home.slot, &["submodule", "update", "-q", "--init", "--recursive", "--force"]);
            home
        }

        /// 원본·bare 까지(슬롯 없음).
        pub fn bare_only() -> SlotHome {
            let dir = PlainDir::new();
            let root = dir.path().join("h 한글");
            let env = slot_env(dir.path());
            let sub = dir.path().join("suborigin");
            std::fs::create_dir_all(&sub).unwrap();
            sh(&env, &sub, &["init", "-q"]);
            sh(&env, &sub, &["symbolic-ref", "HEAD", "refs/heads/main"]);
            std::fs::write(sub.join("s.txt"), "s\n").unwrap();
            sh(&env, &sub, &["add", "-A"]);
            sh(&env, &sub, &["commit", "-q", "-m", "sub init"]);
            let origin = dir.path().join("origin");
            std::fs::create_dir_all(&origin).unwrap();
            sh(&env, &origin, &["init", "-q"]);
            sh(&env, &origin, &["symbolic-ref", "HEAD", "refs/heads/main"]);
            for rel in ORIGIN_FILES {
                let path = origin.join(rel);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, format!("{rel}\n")).unwrap();
            }
            sh(&env, &origin, &["add", "-A"]);
            sh(&env, &origin, &["commit", "-q", "-m", "init 한글"]);
            for path in SUBMODULES {
                sh(&env, &origin, &["submodule", "add", "-q", &display(&sub), path]);
            }
            sh(&env, &origin, &["commit", "-q", "-m", "subs"]);
            sh(&env, &origin, &["branch", "release"]);
            for folder in [".project_manager/.local", ".project_manager/wiki", "work", ".repos"] {
                std::fs::create_dir_all(root.join(folder)).unwrap();
            }
            let home = home_at(&root, None, None).unwrap();
            let bare = bare_repo_path(&home, "R");
            sh(&env, dir.path(), &["clone", "-q", "--bare", &display(&origin), &display(&bare)]);
            sh(&env, &bare, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
            sh(&env, &bare, &["fetch", "-q", "origin"]);
            let slot = slot_path(&home, SLOT);
            let cwd = dir.path().to_path_buf();
            SlotHome { _dir: dir, env, home, origin, bare, slot, cwd }
        }

        /// 준비용 git(기록하지 않는다, 실패하면 시험 실패).
        pub fn git(&self, cwd: &Path, args: &[&str]) -> String {
            sh(&self.env, cwd, args)
        }

        /// 준비용 git 의 종료 코드(실패해도 된다).
        pub fn git_code(&self, cwd: &Path, args: &[&str]) -> i32 {
            RealGit::new(&self.env).unwrap().run(cwd, args, &[], None).unwrap().code
        }

        pub fn sha(&self, cwd: &Path, rev: &str) -> String {
            self.git(cwd, &["rev-parse", rev]).trim().to_string()
        }

        /// 표준 출력을 버리고 표준 오류를 받는 출력기.
        pub fn out(&self) -> (Out, Memory) {
            captured()
        }

        /// 이 홈의 실행 맥락.
        pub fn ctx<'a>(&'a self, git: &'a dyn GitRunner, out: &'a Out) -> Ctx<'a> {
            Ctx { home: self.home.clone(), cwd: &self.cwd, env: &self.env, git, out, clock: &FIXED_CLOCK }
        }

        /// 경로 표시를 자리표시로(`{bare}`, `{slot}`, `{slot2}`, `{home}`).
        pub fn shown(&self, text: &str) -> String {
            let places = [
                (display(&self.bare), "{bare}"),
                (display(&self.slot), "{slot}"),
                (display(&slot_path(&self.home, "work/R_2")), "{slot2}"),
                (display(&self.home.root), "{home}"),
                (display(&self.cwd), "{cwd}"),
            ];
            let mut text = text.to_string();
            for (path, mark) in places {
                // git 은 Windows 경로를 `/` 로 적는다.
                text = text.replace(&path, mark).replace(&path.replace('\\', "/"), mark);
            }
            text
        }

        /// 호출 기록을 `<방식> <작업 폴더> <인자…> <시간 제한>` 한 줄씩으로(경로는 자리표시).
        pub fn call_lines(&self, calls: &[Call]) -> Vec<String> {
            calls
                .iter()
                .map(|call| {
                    let mode = match call.mode {
                        Mode::Captured => "cap",
                        Mode::Fresh => "fresh",
                        Mode::Interactive => "int",
                    };
                    let timeout = call.timeout.map_or("없음".to_string(), |after| after.as_secs().to_string());
                    self.shown(&format!("{mode} {} | {} | {timeout}", display(&call.cwd), call.args.join(" ")))
                })
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    //! Python `tests/test_worktree_pool.py` 의 이 모듈 시험 16개(설계 12.2절 9~23·29·48·53)와 호출 순서(설계 5.2절), 실패 자리
    //! F5·F6·F8·F9·F12·F13·F14. 실제 git 은 `slot_fixture` 의 임시 저장소에서만 돈다.
    use super::slot_fixture::*;
    use super::*;
    use crate::git::scripted::{ok, ScriptedGit};
    use crate::git::{CachingGit, RealGit};

    #[test]
    fn current_branch_follows_symbolic_ref_quiet() {
        // 12.2절 9·12·14~18: 분리 HEAD 는 rc 1 → None, rc 128 은 엔진 오류(D3·F8), 실제 브랜치·태그 충돌·`heads/` 이름·unborn 은 이름.
        let home = SlotHome::new();
        let real = RealGit::new(&home.env).unwrap();
        let recorder = Recorder::new(&real);
        let (out, _) = home.out();
        let ctx = home.ctx(&recorder, &out);
        assert_eq!(current_branch(&ctx, SLOT).unwrap(), None, "분리 HEAD(실제 git, -q 의 rc 1)");
        assert_eq!(home.call_lines(&recorder.take()), ["cap {slot} | symbolic-ref -q HEAD | 1800"]);
        home.git(&home.slot, &["checkout", "-q", "-b", "v1.3.0"]);
        home.git(&home.slot, &["tag", "v1.3.0"]);
        assert_eq!(current_branch(&ctx, SLOT).unwrap().as_deref(), Some("v1.3.0"), "태그와 같은 이름도 순수 이름");
        home.git(&home.slot, &["checkout", "-q", "-b", "heads/x"]);
        assert_eq!(current_branch(&ctx, SLOT).unwrap().as_deref(), Some("heads/x"), "refs/heads/ 접두만 뗀다");
        home.git(&home.slot, &["checkout", "-q", "--orphan", "unborn"]);
        assert_eq!(current_branch(&ctx, SLOT).unwrap().as_deref(), Some("unborn"), "커밋 없는 브랜치도 이름");
        // 실제 git 의 rc 128: 깨진 `.git` 파일(없는 폴더를 가리킴).
        std::fs::create_dir_all(home.home.root.join("work/broken")).unwrap();
        std::fs::write(home.home.root.join("work/broken/.git"), "gitdir: /nonexistent/x\n").unwrap();
        let error = current_branch(&ctx, "work/broken").unwrap_err();
        assert_eq!(error.type_name(), "CalledProcessError", "{error}");
    }

    #[test]
    fn current_branch_scripted_answers() {
        // 12.2절 10·12·13·14: 빈 출력·refs/heads 아닌 출력·rc 1 은 None, rc 128·git 없음은 엔진 오류.
        let home = SlotHome::bare_only();
        std::fs::create_dir_all(&home.slot).unwrap();
        let (out, _) = home.out();
        let args = ["symbolic-ref", "-q", "HEAD"];
        let answer = |code: i32, stdout: &'static str| ScriptedGit::new().answer(&args, move || ok(code, stdout, ""));
        for (code, stdout, expected) in [
            (0, "", None),
            (0, "refs/tags/x\n", None),
            (0, "refs/heads/\n", None),
            (0, "  refs/heads/a1  \n", Some("a1")),
            (0, "refs/heads/refs/heads/y\n", Some("refs/heads/y")),
            (1, "", None),
        ] {
            let git = answer(code, stdout);
            assert_eq!(current_branch(&home.ctx(&git, &out), SLOT).unwrap().as_deref(), expected, "{code} {stdout:?}");
        }
        let failing = answer(128, "");
        assert!(matches!(current_branch(&home.ctx(&failing, &out), SLOT), Err(SlotGitError::Engine(_))));
        let missing = ScriptedGit::new().answer(&args, || Err(GitError::Missing));
        let error = current_branch(&home.ctx(&missing, &out), SLOT).unwrap_err();
        assert_eq!(error.type_name(), "FileNotFoundError", "F14: git 없음은 엔진 오류");
        // 12.2절 11: 슬롯 폴더가 없으면 git 을 부르지 않고 None.
        let never = ScriptedGit::new();
        assert_eq!(current_branch(&home.ctx(&never, &out), "work/R_9").unwrap(), None);
        assert!(never.calls.borrow().is_empty());
    }

    #[test]
    fn is_dirty_reads_porcelain_entries_from_stdout() {
        // 12.2절 19·20·21: 표준 오류 경고는 무시하고 항목 줄만 본다. 종료 코드 실패는 엔진 오류(F5, Python 은 dirty).
        let home = SlotHome::bare_only();
        let args = ["status", "--porcelain"];
        let dirty = |code: i32, stdout: &'static str, stderr: &'static str| {
            let git = ScriptedGit::new().answer(&args, move || ok(code, stdout, stderr));
            is_dirty(&SlotGit::new(&git, &home.env, &home.slot).unwrap())
        };
        assert!(!dirty(0, "", "warning: CRLF will be replaced\n").unwrap());
        assert!(dirty(0, " M a.txt\n", "warning: x\n").unwrap());
        assert!(!dirty(0, "warning: in stdout\n\n", "").unwrap(), "항목 꼴이 아닌 줄은 dirty 가 아니다");
        assert_eq!(dirty(128, "", "fatal: not a git repository\n").unwrap_err().type_name(), "CalledProcessError");
    }

    #[test]
    fn list_and_slot_numbers_and_registration_on_real_bare() {
        // 12.2절 22·23·53: 실제 bare 의 목록 해석, 슬롯 번호, 경로 값 맞대기. 호출은 bare 에서 `worktree list --porcelain` 하나씩.
        let home = SlotHome::new();
        let real = RealGit::new(&home.env).unwrap();
        let recorder = Recorder::new(&real);
        let (out, _) = home.out();
        let ctx = home.ctx(&recorder, &out);
        let listed = list_git_worktrees(&ctx, Some("R")).unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed[0].bare && listed[0].slot.is_none());
        assert_eq!(
            (listed[1].slot.as_deref(), listed[1].branch.as_deref(), listed[1].detached, listed[1].bare),
            (Some(SLOT), None, true, false)
        );
        assert_eq!(list_git_worktrees(&ctx, None).unwrap(), listed, "모든 bare");
        assert_eq!(git_slot_numbers(&ctx, "R").unwrap(), BTreeSet::from([1]));
        let bare_git = SlotGit::new(&recorder, &home.env, &home.bare).unwrap();
        assert!(worktree_registered(&home.home, &bare_git, &home.slot).unwrap());
        assert!(!worktree_registered(&home.home, &bare_git, &home.home.root.join("work/R_2")).unwrap());
        assert_eq!(
            home.call_lines(&recorder.take()),
            ["cap {bare} | worktree list --porcelain | 1800"; 5],
            "list(repo)·list(전체)·슬롯 번호·등록 둘(설계 5.2절)"
        );
    }

    #[test]
    fn list_failures_are_engine_errors() {
        // 12.2절 22: bare 하나의 rc≠0 은 엔진 오류(F6, D7), 실행 실패도 그대로 올라간다. 등록 확인의 목록 실패는 RuntimeError.
        let home = SlotHome::bare_only();
        let (out, _) = home.out();
        let args = ["worktree", "list", "--porcelain"];
        let failing = ScriptedGit::new().answer(&args, || ok(128, "", "fatal: x\n"));
        let error = list_git_worktrees(&home.ctx(&failing, &out), None).unwrap_err();
        assert_eq!(error.type_name(), "CalledProcessError");
        let timing_out = ScriptedGit::new().answer(&args, move || crate::git::scripted::timed_out(Path::new("/b"), &args, Duration::from_secs(1)));
        assert_eq!(list_git_worktrees(&home.ctx(&timing_out, &out), Some("R")).unwrap_err().type_name(), "TimeoutExpired");
        let bare_git = SlotGit::new(&failing, &home.env, &home.bare).unwrap();
        let error = worktree_registered(&home.home, &bare_git, &home.slot).unwrap_err();
        assert_eq!(error.type_name(), "RuntimeError");
        assert_eq!(
            error.to_string(),
            "git worktree list failed (rc=128, out='fatal: x') — 등록 여부를 관측하지 못해 아무것도 지우지 않았다."
        );
    }

    #[cfg(unix)]
    #[test]
    fn worktree_registered_path_resolution_failure_is_engine_error() {
        // F12: 항목 경로 해석의 OS 오류(고리 링크)는 건너뛰지 않고 엔진 오류.
        let home = SlotHome::bare_only();
        let looped = home.home.root.join("work/loop");
        std::os::unix::fs::symlink(&looped, &looped).unwrap();
        let porcelain = format!("worktree {}\nbare\n\nworktree {}\ndetached\n", display(&home.bare), display(&looped));
        let git = ScriptedGit::new().answer(&["worktree", "list", "--porcelain"], move || ok(0, &porcelain, ""));
        let bare_git = SlotGit::new(&git, &home.env, &home.bare).unwrap();
        let error = worktree_registered(&home.home, &bare_git, &home.slot).unwrap_err();
        assert_eq!(error.type_name(), "RuntimeError", "{error}");
        // 같은 해석을 쓰는 `branch_checked_out_elsewhere` 도 그 브랜치를 쥔 항목의 경로 해석 오류는 엔진 오류다.
        let held = format!("worktree {}\nbare\n\nworktree {}\nHEAD {}\nbranch refs/heads/x\n", display(&home.bare), display(&looped), "1".repeat(40));
        let git = ScriptedGit::new().answer(&["worktree", "list", "--porcelain"], move || ok(0, &held, ""));
        let bare_git = SlotGit::new(&git, &home.env, &home.bare).unwrap();
        let error = crate::branch_store::branch_checked_out_elsewhere(&home.home, &bare_git, "x", SLOT).unwrap_err();
        assert_eq!(error.type_name(), "RuntimeError", "{error}");
    }

    #[test]
    fn valid_bare_needs_bare_true_and_head() {
        // 12.2절 29: 실제 bare 는 참, HEAD 없는 빈 bare·작업 폴더는 거짓(K4). 호출 둘(설계 5.2절, clone 실행은 ctx.cwd 에서 600초).
        let home = SlotHome::bare_only();
        let real = RealGit::new(&home.env).unwrap();
        let recorder = Recorder::new(&real);
        assert!(is_valid_bare(&recorder, &home.bare, &home.bare, Duration::from_secs(1800)).unwrap());
        assert!(is_valid_bare(&recorder, &home.cwd, &home.bare, CLONE_GIT_TIMEOUT).unwrap());
        assert_eq!(
            home.call_lines(&recorder.take()),
            [
                "cap {bare} | -C {bare} rev-parse --is-bare-repository | 1800",
                "cap {bare} | -C {bare} rev-parse --verify HEAD | 1800",
                "cap {cwd} | -C {bare} rev-parse --is-bare-repository | 600",
                "cap {cwd} | -C {bare} rev-parse --verify HEAD | 600",
            ]
        );
        let empty = home.home.root.join(".repos/E.git");
        home.git(&home.cwd, &["init", "-q", "--bare", &display(&empty)]);
        assert!(!is_valid_bare(&recorder, &home.cwd, &empty, CLONE_GIT_TIMEOUT).unwrap(), "HEAD 없는 빈 bare");
        assert!(!is_valid_bare(&recorder, &home.cwd, &home.origin, CLONE_GIT_TIMEOUT).unwrap(), "작업 폴더는 bare 아님");
        let warned = ScriptedGit::new()
            .answer(&["-C", &display(&home.bare), "rev-parse", "--is-bare-repository"], || ok(0, "true\n", "warning: x\n"))
            .answer(&["-C", &display(&home.bare), "rev-parse", "--verify", "HEAD"], || ok(0, "abc\n", ""));
        assert!(is_valid_bare(&warned, &home.cwd, &home.bare, CLONE_GIT_TIMEOUT).unwrap(), "표준 오류 경고에 흔들리지 않는다");
        let missing = ScriptedGit::new().answer(&["-C", &display(&home.bare), "rev-parse", "--is-bare-repository"], || Err(GitError::Missing));
        assert_eq!(is_valid_bare(&missing, &home.cwd, &home.bare, CLONE_GIT_TIMEOUT).unwrap_err().type_name(), "FileNotFoundError");
    }

    #[test]
    fn bare_missing_branches_probe_and_show_ref() {
        // 설계 5.2절: clone 실행(600초)으로 bare 확인 뒤 브랜치마다 show-ref. bare 없음은 빈 목록, 확인 실패는 엔진 오류(F9).
        let home = SlotHome::bare_only();
        let real = RealGit::new(&home.env).unwrap();
        let recorder = Recorder::new(&real);
        let (out, _) = home.out();
        let ctx = home.ctx(&recorder, &out);
        let branches = vec!["main".to_string(), "nope".to_string()];
        assert_eq!(bare_missing_branches(&ctx, "R", &branches).unwrap(), ["nope"]);
        assert_eq!(
            home.call_lines(&recorder.take()),
            [
                "cap {cwd} | -C {bare} rev-parse --is-bare-repository | 600",
                "cap {cwd} | -C {bare} show-ref --verify --quiet refs/heads/main | 600",
                "cap {cwd} | -C {bare} show-ref --verify --quiet refs/heads/nope | 600",
            ]
        );
        assert!(bare_missing_branches(&ctx, "없음", &branches).unwrap().is_empty());
        assert!(bare_missing_branches(&ctx, "R", &[]).unwrap().is_empty());
        assert!(recorder.take().is_empty(), "bare 없음·빈 목록은 git 을 부르지 않는다");
        let bare = display(&home.bare);
        let broken = ScriptedGit::new().answer(&["-C", &bare, "rev-parse", "--is-bare-repository"], || ok(128, "", "fatal\n"));
        let error = bare_missing_branches(&home.ctx(&broken, &out), "R", &branches).unwrap_err();
        assert_eq!(error.type_name(), "CalledProcessError");
        let odd = ScriptedGit::new()
            .answer(&["-C", &bare, "rev-parse", "--is-bare-repository"], || ok(0, "true\n", ""))
            .answer(&["-C", &bare, "show-ref", "--verify", "--quiet", "refs/heads/main"], || ok(128, "", "fatal\n"));
        assert_eq!(bare_missing_branches(&home.ctx(&odd, &out), "R", &branches[..1]).unwrap_err().type_name(), "CalledProcessError");
    }

    #[test]
    fn rollback_uses_bare_context_and_prune_fallback() {
        // 12.2절 48: bare 에서 remove --force. remove 가 실패하면 prune, 둘 다 실패하면 엔진 오류(F13).
        let home = SlotHome::new();
        let real = RealGit::new(&home.env).unwrap();
        let recorder = Recorder::new(&real);
        let (out, _) = home.out();
        let ctx = home.ctx(&recorder, &out);
        rollback_worktree(&ctx, "R", &home.slot).unwrap();
        assert!(!home.slot.exists());
        assert_eq!(home.call_lines(&recorder.take()), ["cap {bare} | worktree remove {slot} --force | 1800"]);
        assert_eq!(list_git_worktrees(&ctx, Some("R")).unwrap().len(), 1, "등록도 지워졌다");
        let slot = display(&home.slot);
        let remove = ["worktree", "remove", slot.as_str(), "--force"];
        let pruned = ScriptedGit::new().answer(&remove, || ok(128, "", "fatal: x\n")).answer(&["worktree", "prune"], || ok(0, "", ""));
        rollback_worktree(&home.ctx(&pruned, &out), "R", &home.slot).unwrap();
        assert_eq!(pruned.count(&["worktree", "prune"]), 1);
        let both = ScriptedGit::new()
            .answer(&remove, || ok(128, "", "fatal: remove failed\n"))
            .answer(&["worktree", "prune"], || ok(1, "", "fatal: prune failed\n"));
        let error: EngineError = rollback_worktree(&home.ctx(&both, &out), "R", &home.slot).unwrap_err().into();
        assert_eq!(error.kind, "CalledProcessError");
        assert!(error.detail.contains("'prune'"), "{}", error.detail);
        assert!(error.causes.iter().any(|cause| cause.contains("'remove'")), "{:?}", error.causes);
    }

    #[test]
    fn caching_runner_reuses_symbolic_ref_reads() {
        // D18: 기억 실행기 아래에서 같은 목록 조회는 한 번만 돈다.
        let home = SlotHome::new();
        let real = RealGit::new(&home.env).unwrap();
        let recorder = Recorder::new(&real);
        let caching = CachingGit::new(&recorder);
        let (out, _) = home.out();
        let ctx = home.ctx(&caching, &out);
        assert_eq!(current_branch(&ctx, SLOT).unwrap(), None);
        assert_eq!(current_branch(&ctx, SLOT).unwrap(), None);
        assert_eq!(recorder.take().len(), 1, "같은 조회는 한 번만 돈다");
    }

    #[test]
    fn discover_bares_sorted_and_missing_repos_is_empty() {
        // K10: `.repos` 가 없으면 빈 목록. 이름 순(Python sorted(Path)).
        let home = SlotHome::bare_only();
        for name in ["b.git", "A.git", "c.txt"] {
            std::fs::create_dir_all(home.home.root.join(".repos").join(name)).unwrap();
        }
        let names: Vec<String> = discover_bares(&home.home).unwrap().into_iter().map(|(repo, _)| repo).collect();
        let expected: Vec<&str> = if cfg!(windows) { vec!["A", "b", "R"] } else { vec!["A", "R", "b"] };
        assert_eq!(names, expected);
        std::fs::remove_dir_all(home.home.root.join(".repos")).unwrap();
        assert!(discover_bares(&home.home).unwrap().is_empty());
    }

    /// 리뷰 F-001: 위치 인자 검사 — `-` 로 시작하면 `ValueError` 엔진 오류(값과 이름이 글에 든다), 그 밖은 값 그대로.
    #[test]
    fn positional_rejects_option_like_values() {
        for value in ["main", "origin/main", "a-b", "", "@{-1}"] {
            assert_eq!(positional(value, "기준").unwrap(), value);
        }
        for value in ["-x", "--upload-pack=touch MARK", "-"] {
            let error = positional(value, "기준").unwrap_err();
            assert_eq!(error.kind, "ValueError");
            assert!(error.detail.starts_with("기준 '") && error.detail.contains("`-` 로 시작한다"), "{}", error.detail);
        }
    }
}
