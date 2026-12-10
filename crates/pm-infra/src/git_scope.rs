//! 경로 범위 커밋 (Python `infra/git.py` 의 `git_scope_*`). 한 쓰기가 만진 경로만 stage·commit 한다.
//!
//! git 호출은 `git::git_scope_run`(30초)이다. 시간 초과는 `StepError::TimedOut` 으로 올려 부르는 쪽이 판정으로 받는다
//! (best-effort 의 보류 경고). 띄우기 실패와 뜻 없는 종료 코드는 엔진 오류다. 있음 확인은 없음(`NotFound`·`NotADirectory`)만
//! 거짓이고 그 밖의 OS 오류는 엔진 오류다.

use crate::board_git::path_exists;
use crate::git::{called_process_error, GitError, GitOutput, GitRunner, BOARD_GIT_TIMEOUT};
use crate::paths::resolve_lenient;
use pm_core::board_git_rules::parse_porcelain_z;
use pm_core::exit::EngineError;
use std::path::{Component, Path, PathBuf};

/// `check-ignore` 의 종료 코드 — 0 은 무시됨, 1 은 무시 없음.
const CHECK_IGNORE_MATCHED: i32 = 0;
const CHECK_IGNORE_NONE: i32 = 1;

/// 시간 초과를 판정으로 받는 구간의 오류.
#[derive(Debug)]
pub enum StepError {
    /// git 이 시간 제한을 넘겼다(결과 미상).
    TimedOut(GitError),
    Failed(EngineError),
}

impl StepError {
    /// 판정으로 받지 않는 자리 — 시간 초과도 엔진 오류다.
    pub fn into_engine(self) -> EngineError {
        match self {
            StepError::TimedOut(error) => EngineError::from(error),
            StepError::Failed(error) => error,
        }
    }
}

impl From<EngineError> for StepError {
    fn from(error: EngineError) -> Self {
        StepError::Failed(error)
    }
}

impl From<crate::fs::FsError> for StepError {
    fn from(error: crate::fs::FsError) -> Self {
        StepError::Failed(error.into())
    }
}

/// git 한 번 — 시간 초과는 `TimedOut`, 그 밖의 실행 실패는 엔진 오류.
pub(crate) fn step_run(runner: &dyn GitRunner, repo: &Path, args: &[&str]) -> Result<GitOutput, StepError> {
    match runner.run(repo, args, &[], Some(BOARD_GIT_TIMEOUT)) {
        Ok(output) => Ok(output),
        Err(error @ GitError::Timeout { .. }) => Err(StepError::TimedOut(error)),
        Err(error) => Err(EngineError::from(error).into()),
    }
}

/// 종료 코드 0 만 받는 git 한 번.
fn step_run_ok(runner: &dyn GitRunner, repo: &Path, args: &[&str]) -> Result<String, StepError> {
    let output = step_run(runner, repo, args)?;
    if output.code != 0 {
        return Err(called_process_error(repo, args, &output).into());
    }
    Ok(output.stdout)
}

/// Windows 경로 비교는 대소문자를 접는다(Python `PureWindowsPath`).
fn same_component(left: &Component, right: &Component) -> bool {
    if cfg!(windows) {
        left.as_os_str().to_string_lossy().to_lowercase() == right.as_os_str().to_string_lossy().to_lowercase()
    } else {
        left == right
    }
}

/// `git_scope_relpath` — 두 쪽을 `resolve_lenient` 한 뒤 `repo` 기준 상대 경로(`/` 구분). `repo` 밖이면 None.
pub fn scope_relpath(repo: &Path, path: &Path) -> Result<Option<String>, EngineError> {
    let (path, repo) = (resolve_lenient(path)?, resolve_lenient(repo)?);
    let mut path_parts = path.components();
    for repo_part in repo.components() {
        match path_parts.next() {
            Some(part) if same_component(&part, &repo_part) => {}
            _ => return Ok(None),
        }
    }
    let rest: Vec<String> = path_parts.map(|part| part.as_os_str().to_string_lossy().into_owned()).collect();
    Ok(Some(if rest.is_empty() { ".".to_string() } else { rest.join("/") }))
}

/// `git_scope_pathspec` — 밖 경로·금지 구역 제외, 중복 제거(순서 보존).
pub fn scope_pathspec(repo: &Path, paths: &[PathBuf], exclude_prefixes: &[&str]) -> Result<Vec<String>, EngineError> {
    let mut rels: Vec<String> = Vec::new();
    for path in paths {
        let Some(rel) = scope_relpath(repo, path)? else { continue };
        if rels.contains(&rel) || exclude_prefixes.iter().any(|prefix| rel.starts_with(prefix)) {
            continue;
        }
        rels.push(rel);
    }
    Ok(rels)
}

/// `Path(repo) / rel` — Python `Path` 처럼 `.` 과 끝 구분자를 정리해 붙인다.
fn under(repo: &Path, rel: &str) -> PathBuf {
    repo.join(Path::new(rel).components().filter(|part| *part != Component::CurDir).collect::<PathBuf>())
}

/// `_git_scope_nested_git` — 조상 폴더 가운데 `.git` 을 가진 것이 있는가(경로 자신은 제외).
fn nested_git(repo: &Path, rel: &str) -> Result<bool, EngineError> {
    let relative = Path::new(rel);
    let mut parent = relative.parent();
    while let Some(folder) = parent.filter(|folder| !folder.as_os_str().is_empty() && *folder != Path::new(".")) {
        if path_exists(&under(repo, &folder.to_string_lossy()).join(".git"))? {
            return Ok(true);
        }
        parent = folder.parent();
    }
    Ok(false)
}

/// `_git_scope_is_directory` — 끝 `/` 표기나 실제 폴더.
fn is_directory(repo: &Path, rel: &str) -> Result<bool, EngineError> {
    Ok(rel.ends_with('/') || crate::fs::is_dir(&under(repo, rel))?)
}

/// `_git_scope_ignored` — `.gitignore` 에 걸리는 경로. 전체를 한 번 물어 매치가 있을 때만 경로별로 가른다.
fn ignored(runner: &dyn GitRunner, repo: &Path, pathspec: &[String]) -> Result<Vec<String>, StepError> {
    if pathspec.is_empty() {
        return Ok(Vec::new());
    }
    let mut args = vec!["check-ignore", "--"];
    args.extend(pathspec.iter().map(String::as_str));
    let all = step_run(runner, repo, &args)?;
    match all.code {
        CHECK_IGNORE_NONE => return Ok(Vec::new()),
        CHECK_IGNORE_MATCHED => {}
        _ => return Err(called_process_error(repo, &args, &all).into()),
    }
    let mut found = Vec::new();
    for path in pathspec {
        let one_args = ["check-ignore", "-q", "--", path.as_str()];
        let one = step_run(runner, repo, &one_args)?;
        match one.code {
            CHECK_IGNORE_MATCHED => found.push(path.clone()),
            CHECK_IGNORE_NONE => {}
            _ => return Err(called_process_error(repo, &one_args, &one).into()),
        }
    }
    Ok(found)
}

/// `_git_scope_expand_dir` — 폴더 선언을 그 아래 변경 파일 경로로(지워진 폴더도 index 로 덮인다).
fn expand_dir(runner: &dyn GitRunner, repo: &Path, rel: &str) -> Result<Vec<String>, StepError> {
    let out = step_run_ok(runner, repo, &["status", "--porcelain", "-z", "--untracked-files=all", "--", rel])?;
    Ok(parse_porcelain_z(&out).into_iter().map(|(_, path)| path).collect())
}

/// `git_scope_stageable` — `add`·`commit` 이 맞출 수 있는 파일 경로만(폴더 펼치기, 중첩 git·없음·미추적·무시 제외,
/// 폴더는 하나도 남기지 않는다).
pub fn stageable(runner: &dyn GitRunner, repo: &Path, pathspec: &[String]) -> Result<Vec<String>, StepError> {
    let mut expanded: Vec<String> = Vec::new();
    for declared in pathspec {
        let candidate = under(repo, declared);
        let expand = crate::fs::is_dir(&candidate)? || !path_exists(&candidate)?;
        let candidates = if expand {
            let files = expand_dir(runner, repo, declared)?;
            if files.is_empty() { vec![declared.clone()] } else { files }
        } else {
            vec![declared.clone()]
        };
        for candidate in candidates {
            if !candidate.is_empty() && !expanded.contains(&candidate) {
                expanded.push(candidate);
            }
        }
    }
    let mut kept = Vec::new();
    for path in expanded {
        if !nested_git(repo, &path)? {
            kept.push(path);
        }
    }
    let mut on_disk = Vec::new();
    for path in &kept {
        if path_exists(&under(repo, path))? {
            on_disk.push(path.clone());
        }
    }
    let unknown: Vec<&String> = kept.iter().filter(|path| !on_disk.contains(path)).collect();
    let mut tracked: Vec<String> = Vec::new();
    if !unknown.is_empty() {
        let mut args = vec!["ls-files", "-z", "--"];
        args.extend(unknown.iter().map(|path| path.as_str()));
        let out = step_run_ok(runner, repo, &args)?;
        tracked = out.split('\0').filter(|line| !line.is_empty()).map(str::to_string).collect();
    }
    let stageable: Vec<String> =
        kept.into_iter().filter(|path| on_disk.contains(path) || tracked.contains(path)).collect();
    let ignored = ignored(runner, repo, &stageable)?;
    let mut result = Vec::new();
    for path in stageable {
        if !ignored.contains(&path) && !is_directory(repo, &path)? {
            result.push(path);
        }
    }
    Ok(result)
}

/// `git_scope_stage_and_commit` — `add -A --` 와 `commit -m … --` 쌍. 커밋이 생겼는지는 부르는 쪽이 HEAD 로 판정한다
/// (Python 과 같이 두 호출의 종료 코드는 보지 않는다).
pub fn stage_and_commit(
    runner: &dyn GitRunner,
    repo: &Path,
    message: &str,
    pathspec: &[String],
    after_stage: &mut dyn FnMut() -> Result<(), StepError>,
) -> Result<(), StepError> {
    let mut add = vec!["add", "-A", "--"];
    add.extend(pathspec.iter().map(String::as_str));
    step_run(runner, repo, &add)?;
    after_stage()?;
    let mut commit = vec!["commit", "-m", message, "--"];
    commit.extend(pathspec.iter().map(String::as_str));
    step_run(runner, repo, &commit)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board_git::testhome::GitHome;
    use crate::git::scripted::{ok, ScriptedGit};
    use crate::git::RealGit;

    fn stage(h: &GitHome, pathspec: &[&str]) -> Vec<String> {
        let declared: Vec<String> = pathspec.iter().map(|p| p.to_string()).collect();
        stageable(&RealGit::new(&h.env).unwrap(), h.board(), &declared).map_err(StepError::into_engine).unwrap()
    }

    #[test]
    fn deleted_directory_is_expanded_so_the_deletion_is_committed() {
        let h = GitHome::new();
        std::fs::create_dir_all(h.board().join("src")).unwrap();
        std::fs::write(h.board().join("src/a.md"), "a\n").unwrap();
        h.git(&["add", "-A"]);
        h.git(&["commit", "-qm", "src"]);
        std::fs::remove_dir_all(h.board().join("src")).unwrap();
        let pathspec = stage(&h, &["src"]);
        assert_eq!(pathspec, ["src/a.md"]);
        let git = RealGit::new(&h.env).unwrap();
        stage_and_commit(&git, h.board(), "rm src", &pathspec, &mut || Ok(())).map_err(StepError::into_engine).unwrap();
        assert!(!h.git(&["ls-tree", "-r", "--name-only", "HEAD"]).contains("src/a.md"), "삭제가 커밋에 실려야 한다");
    }

    #[test]
    fn directory_is_never_left_in_the_pathspec() {
        let h = GitHome::new();
        std::fs::create_dir_all(h.board().join("newdir/sub")).unwrap();
        std::fs::write(h.board().join("newdir/c.md"), "c\n").unwrap();
        std::fs::write(h.board().join("newdir/sub/d.md"), "d\n").unwrap();
        let mut pathspec = stage(&h, &["newdir"]);
        pathspec.sort();
        assert_eq!(pathspec, ["newdir/c.md", "newdir/sub/d.md"]);
        std::fs::create_dir_all(h.board().join("empty")).unwrap();
        assert!(stage(&h, &["empty"]).is_empty(), "변경 없는 폴더는 사라진다");
    }

    #[test]
    fn missing_ignored_and_nested_paths_are_dropped() {
        let h = GitHome::new();
        std::fs::write(h.board().join(".gitignore"), format!("{}*.local\n", pm_core::board_git_rules::GITIGNORE_BLOCK)).unwrap();
        std::fs::write(h.board().join("x.local"), "x\n").unwrap();
        std::fs::create_dir_all(h.board().join("nested/.git")).unwrap();
        std::fs::write(h.board().join("nested/f.md"), "f\n").unwrap();
        std::fs::write(h.board().join("keep.md"), "k\n").unwrap();
        let pathspec = stage(&h, &["nope.md", "x.local", "nested/f.md", "keep.md", "notes.md"]);
        assert_eq!(pathspec, ["keep.md", "notes.md"]);
    }

    #[test]
    fn check_ignore_unexpected_code_is_engine_error() {
        let h = GitHome::new();
        let git = ScriptedGit::new().answer(&["check-ignore", "--", "notes.md"], || ok(128, "", "fatal: not a git repository\n"));
        let error = stageable(&git, h.board(), &["notes.md".to_string()]).unwrap_err().into_engine();
        assert_eq!(error.kind, "CalledProcessError");
        assert!(error.detail.ends_with("'check-ignore', '--', 'notes.md']' returned non-zero exit status 128."), "{}", error.detail);
    }

    #[test]
    fn expand_and_ls_files_failures_are_engine_errors() {
        let h = GitHome::new();
        let status = ["status", "--porcelain", "-z", "--untracked-files=all", "--", "gone"];
        let git = ScriptedGit::new().answer(&status, || ok(128, "", ""));
        assert_eq!(stageable(&git, h.board(), &["gone".to_string()]).unwrap_err().into_engine().kind, "CalledProcessError");
        let git = ScriptedGit::new()
            .answer(&status, || ok(0, "", ""))
            .answer(&["ls-files", "-z", "--", "gone"], || ok(128, "", ""));
        assert_eq!(stageable(&git, h.board(), &["gone".to_string()]).unwrap_err().into_engine().kind, "CalledProcessError");
    }

    #[test]
    fn scope_pathspec_excludes_outside_and_drafts() {
        let h = GitHome::new();
        let paths = vec![
            h.ticket("open", "T-0001-a.md"),
            h.board().join("tickets/.drafts/T-0009-d.md"),
            h.dir.path().join("outside.md"),
            h.ticket("open", "T-0001-a.md"),
        ];
        assert_eq!(scope_pathspec(h.board(), &paths, &["tickets/.drafts/"]).unwrap(), ["tickets/open/T-0001-a.md"]);
        assert_eq!(scope_relpath(h.board(), h.board()).unwrap().as_deref(), Some("."));
    }

    #[test]
    fn timeout_is_step_timeout() {
        let h = GitHome::new();
        let git = ScriptedGit::new().answer(&["add", "-A", "--", "a"], || {
            Err(GitError::Timeout { argv: vec!["git".into()], after: BOARD_GIT_TIMEOUT })
        });
        let result = stage_and_commit(&git, h.board(), "m", &["a".to_string()], &mut || Ok(()));
        assert!(matches!(result, Err(StepError::TimedOut(_))));
    }
}
