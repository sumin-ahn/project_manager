//! 커밋할 경로의 범위 (Python `infra/git.py` 의 `git_scope_*`).
//!
//! git 호출은 `git::git_scope_run`(30초)이다. 시간 초과는 `StepError::TimedOut` 으로 올려 부르는 쪽이 판정으로 받는다. 띄우기 실패와 뜻 없는 종료 코드는 엔진 오류다. 있음 확인은 없음(`NotFound`·`NotADirectory`)만
//! 거짓이고 그 밖의 OS 오류는 엔진 오류다.

use crate::git::{called_process_error, GitError, GitOutput, GitRunner, BOARD_GIT_TIMEOUT};
use crate::paths::resolve_lenient;
use pm_core::exit::EngineError;
use std::path::{Component, Path};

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

/// `_git_scope_ignored` — `.gitignore` 에 걸리는 경로. 전체를 한 번 물어 매치가 있을 때만 경로별로 가른다.
pub fn ignored(runner: &dyn GitRunner, repo: &Path, pathspec: &[String]) -> Result<Vec<String>, StepError> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board_git::testhome::GitHome;
    use crate::git::scripted::{ok, ScriptedGit};

    #[test]
    fn check_ignore_unexpected_code_is_engine_error() {
        let h = GitHome::new();
        let git = ScriptedGit::new().answer(&["check-ignore", "--", "notes.md"], || ok(128, "", "fatal: not a git repository\n"));
        let error = ignored(&git, h.board(), &["notes.md".to_string()]).unwrap_err().into_engine();
        assert_eq!(error.kind, "명령 실패");
        assert!(error.detail.ends_with("'check-ignore', '--', 'notes.md']' returned non-zero exit status 128."), "{}", error.detail);
    }

    #[test]
    fn scope_relpath_is_inside_or_none() {
        let h = GitHome::new();
        assert_eq!(scope_relpath(h.board(), h.board()).unwrap().as_deref(), Some("."));
        assert_eq!(scope_relpath(h.board(), &h.ticket("open", "T-0001-a.md")).unwrap().as_deref(), Some("tickets/open/T-0001-a.md"));
        assert_eq!(scope_relpath(h.board(), &h.dir.path().join("outside.md")).unwrap(), None);
    }
}
