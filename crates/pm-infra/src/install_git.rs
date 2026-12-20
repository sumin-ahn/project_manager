//! 설치 대상의 git 안전 판정 (Python `infra/install_git.py` 의 `git_safe_relpaths`). 추적 중이고 바뀌지 않은 파일은 git 이 되살릴
//! 수 있어 백업 없이 덮는다.
//!
//! `.git` 이 없는 대상은 git 을 한 번도 띄우지 않고 엔진 오류다. git 없음·시간 초과·0 아닌 종료는 엔진 오류다(Python 은 모두
//! "판정 없음" 으로 보고 전부 백업한다, D10). 대상은 git 저장소의 최상위라(R6-05 가 `--into` 를 먼저 거른다) `rev-parse` 두 번과
//! 접두 환산은 옮기지 않는다(C4).

use crate::fs::{is_absent, FsError};
use crate::git::{called_process_error, GitRunner};
use crate::paths::display;
use pm_core::exit::EngineError;
use pm_core::install_rules::parse_status_dirty;
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

/// `ls-files`·`status` 의 시간 제한(`GIT_SAFE_TIMEOUT_SECONDS`).
pub const GIT_SAFE_TIMEOUT: Duration = Duration::from_secs(15);
const GIT_DIR_NAME: &str = ".git";
const TRACKED_ARGS: [&str; 2] = ["ls-files", "-z"];
const STATUS_ARGS: [&str; 3] = ["status", "--porcelain", "-z"];

fn run(git: &dyn GitRunner, root: &Path, args: &[&str]) -> Result<String, EngineError> {
    let output = git.run(root, args, &[], Some(GIT_SAFE_TIMEOUT))?;
    if output.code != 0 {
        return Err(called_process_error(root, args, &output));
    }
    Ok(output.stdout)
}

/// `.git` 이 있는가(없으면 git 을 띄우지 않고 엔진 오류).
pub fn require_git_dir(root: &Path) -> Result<(), EngineError> {
    let marker = root.join(GIT_DIR_NAME);
    match std::fs::symlink_metadata(&marker) {
        Ok(_) => Ok(()),
        Err(error) if is_absent(&error) => Err(EngineError::new("RuntimeError", format!("git 저장소 최상위가 아닙니다(`.git` 없음): {}", display(root)))),
        Err(error) => Err(FsError::io(error, &marker).into()),
    }
}

/// 추적 집합(`ls-files -z`)과 바뀐·추적 안 된 경로(`status --porcelain -z`)의 집합(홈 상대 `/` 경로). `.git` 이 없으면 git 0회.
pub fn tracked_and_dirty(git: &dyn GitRunner, root: &Path) -> Result<(BTreeSet<String>, BTreeSet<String>), EngineError> {
    require_git_dir(root)?;
    let tracked = run(git, root, &TRACKED_ARGS)?;
    let dirty = parse_status_dirty(&run(git, root, &STATUS_ARGS)?);
    Ok((tracked.split('\0').filter(|path| !path.is_empty()).map(str::to_string).collect(), dirty))
}

/// `git_safe_relpaths` — 추적 집합에서 바뀐·추적 안 된 경로를 뺀 집합.
pub fn git_safe_relpaths(git: &dyn GitRunner, root: &Path) -> Result<BTreeSet<String>, EngineError> {
    let (tracked, dirty) = tracked_and_dirty(git, root)?;
    Ok(tracked.difference(&dirty).cloned().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::scripted::{ok, ScriptedGit};
    use crate::git::GitError;
    use crate::tempdir::TempDir;

    fn repo(d: &TempDir) -> std::path::PathBuf {
        let root = d.path().join("home");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        root
    }

    /// `.git` 이 없는 폴더는 git 을 한 번도 띄우지 않고 엔진 오류다(Python `test_git_safe_relpaths_non_git_returns_none` 는 None).
    #[test]
    fn missing_git_dir_runs_no_git() {
        let d = TempDir::new();
        let git = ScriptedGit::new();
        let error = git_safe_relpaths(&git, d.path()).unwrap_err();
        assert_eq!(error.kind, "RuntimeError");
        assert_eq!(error.detail, format!("git 저장소 최상위가 아닙니다(`.git` 없음): {}", display(d.path())));
        assert!(git.calls.borrow().is_empty());
    }

    /// 추적 집합에서 바뀐·추적 안 된 경로를 뺀다. 부르는 것은 `ls-files -z` 와 `status --porcelain -z` 둘이고 시간 제한 15초다(Python
    /// `test_git_untracked_excluded_from_safe`).
    #[test]
    fn safe_set_is_tracked_minus_dirty() {
        let d = TempDir::new();
        let root = repo(&d);
        let git = ScriptedGit::new()
            .answer(&["ls-files", "-z"], || ok(0, "a.md\0b.md\0new.md\0c.md\0", ""))
            .answer(&["status", "--porcelain", "-z"], || ok(0, " M b.md\0?? u.md\0R  new.md\0c.md\0", ""));
        let safe = git_safe_relpaths(&git, &root).unwrap();
        assert_eq!(safe, ["a.md", "c.md"].map(String::from).into());
        let calls = git.calls.borrow();
        assert_eq!(calls.iter().map(|(_, args, _, timeout)| (args.join(" "), *timeout)).collect::<Vec<_>>(), [
            ("ls-files -z".to_string(), Some(GIT_SAFE_TIMEOUT)),
            ("status --porcelain -z".to_string(), Some(GIT_SAFE_TIMEOUT)),
        ]);
    }

    /// git 없음·0 아닌 종료는 엔진 오류다(Python `test_git_safe_relpaths_binary_absent_fail_soft` 는 None).
    #[test]
    fn git_failures_are_engine_errors() {
        let d = TempDir::new();
        let root = repo(&d);
        let missing = ScriptedGit::new().answer(&["ls-files", "-z"], || Err(GitError::Missing));
        assert_eq!(git_safe_relpaths(&missing, &root).unwrap_err().kind, "FileNotFoundError");
        let failing = ScriptedGit::new()
            .answer(&["ls-files", "-z"], || ok(0, "a.md\0", ""))
            .answer(&["status", "--porcelain", "-z"], || ok(128, "", "fatal: bad\n"));
        let error = git_safe_relpaths(&failing, &root).unwrap_err();
        assert_eq!(error.kind, "CalledProcessError");
        assert!(error.detail.ends_with("returned non-zero exit status 128."), "{}", error.detail);
    }
}
