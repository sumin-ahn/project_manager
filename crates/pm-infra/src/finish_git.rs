//! 종결과 제출이 쓰는 git 관측 — 작업 트리 목록, 도중에 멈춘 작업, 든 브랜치. 못 보면 "없음" 이 아니라 관측 실패다.

use crate::board_git::path_exists;
use crate::git::{GitError, GitRunner};
use crate::paths::display;
use pm_core::exit::EngineError;
use pm_core::finish_rules::CloseObservationFailure;
use pm_pycompat::pyfmt::{py_rstrip, py_splitlines, py_strip};
use std::path::{Path, PathBuf};

const WORKTREE_LINE: &str = "worktree ";
const BRANCH_LINE: &str = "branch ";

/// 종결 관측 실패.
#[derive(Debug)]
pub enum FinishGitError {
    Close(CloseObservationFailure),
    Engine(EngineError),
}

impl From<EngineError> for FinishGitError {
    fn from(error: EngineError) -> Self {
        FinishGitError::Engine(error)
    }
}

impl From<FinishGitError> for EngineError {
    fn from(error: FinishGitError) -> Self {
        match error {
            FinishGitError::Close(error) => error.into(),
            FinishGitError::Engine(error) => error,
        }
    }
}

/// `_default_run_git_stdout_at(cwd, args)` — 기계 파싱용 git 실행. 시간 제한이 없고 표준 출력만 돌려준다(표준 오류는 버린다).
pub fn run_git_stdout_at(runner: &dyn GitRunner, cwd: &Path, args: &[&str]) -> Result<(i32, String), GitError> {
    let output = runner.run(cwd, args, &[], None)?;
    Ok((output.code, output.stdout))
}

/// `_worktree_list(folder)` — `folder` 가 속한 저장소의 작업 트리 전부 `(경로, 체크아웃한 브랜치 ref 또는 None)`. 디스크에서
/// 사라진 트리는 뺀다. 실행 실패와 0 밖의 종료 코드는 `CloseObservationFailure` 다.
pub fn worktree_list(runner: &dyn GitRunner, folder: &Path) -> Result<Vec<(PathBuf, Option<String>)>, FinishGitError> {
    let shown = display(folder);
    let (rc, out) = run_git_stdout_at(runner, folder, &["worktree", "list", "--porcelain"]).map_err(|error| {
        FinishGitError::Close(CloseObservationFailure(format!("작업 트리 목록을 관측하지 못했다 ({shown}) — {}: {error}", error.type_name())))
    })?;
    if rc != 0 {
        return Err(FinishGitError::Close(CloseObservationFailure(format!(
            "작업 트리 목록을 관측하지 못했다 ({shown} · rc={rc}): {}",
            py_rstrip(&out)
        ))));
    }
    let mut trees: Vec<(PathBuf, Option<String>)> = Vec::new();
    for line in py_splitlines(&out, false) {
        if let Some(tree) = line.strip_prefix(WORKTREE_LINE) {
            trees.push((porcelain_path(py_strip(tree)), None));
        } else if let (Some(branch), Some(last)) = (line.strip_prefix(BRANCH_LINE), trees.last_mut()) {
            last.1 = Some(py_strip(branch).to_string());
        }
    }
    let mut present = Vec::new();
    for (tree, branch) in trees {
        if path_exists(&tree).map_err(EngineError::from)? {
            present.push((tree, branch));
        }
    }
    Ok(present)
}

/// git 출력의 경로 글 → Python `Path(글)`. Windows 는 `/` 를 `\\` 로 바꾼다(`WindowsPath` 와 같은 표시, git 은 `/` 로 낸다).
fn porcelain_path(text: &str) -> PathBuf {
    if cfg!(windows) { PathBuf::from(text.replace('/', "\\")) } else { PathBuf::from(text) }
}

/// 도중에 멈춘 git 작업의 표지(git 폴더 안의 이름).
const IN_PROGRESS_MARKERS: [&str; 6] = ["rebase-merge", "rebase-apply", "MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "BISECT_LOG"];
/// 풀리지 않은 충돌 항목을 부르는 이름.
const UNMERGED_ENTRIES: &str = "풀리지 않은 충돌 항목";

/// 그 트리에 git 이 도중에 멈춘 작업의 표지 이름들(없으면 빈 목록). `rev-parse`·`ls-files` 의 0 밖 종료와 표지 자리 읽기의 OS 오류는
/// "표지 없음" 이 아니라 관측 실패다.
pub fn git_in_progress(runner: &dyn GitRunner, tree: &Path) -> Result<Vec<&'static str>, FinishGitError> {
    let observed = |text: String| FinishGitError::Close(CloseObservationFailure(text));
    let mut args = vec!["rev-parse"];
    for marker in IN_PROGRESS_MARKERS {
        args.extend(["--git-path", marker]);
    }
    let (rc, out) = run_git_stdout_at(runner, tree, &args).map_err(EngineError::from)?;
    let places: Vec<&str> = py_splitlines(&out, false);
    if rc != 0 || places.len() != IN_PROGRESS_MARKERS.len() {
        return Err(observed(format!("진행 중 표지 자리를 관측하지 못했다 ({} · git rev-parse rc={rc}): {}", display(tree), py_rstrip(&out))));
    }
    let mut found = Vec::new();
    for (marker, place) in IN_PROGRESS_MARKERS.iter().zip(places) {
        // git 은 작업 트리 기준 상대 경로나 절대 경로(`/` 구분)를 준다. `join` 은 절대 경로면 그 경로를 쓴다.
        let path = tree.join(place);
        match std::fs::symlink_metadata(&path) {
            Ok(_) => found.push(*marker),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(observed(format!("진행 중 표지 {marker} 를 읽지 못했다 ({}): {error}", display(&path)))),
        }
    }
    let (rc, out) = run_git_stdout_at(runner, tree, &["ls-files", "--unmerged", "-z"]).map_err(EngineError::from)?;
    if rc != 0 {
        return Err(observed(format!("풀리지 않은 충돌 항목을 관측하지 못했다 ({} · git ls-files rc={rc}): {}", display(tree), py_rstrip(&out))));
    }
    if !out.is_empty() {
        found.push(UNMERGED_ENTRIES);
    }
    Ok(found)
}

/// 그 트리가 든 브랜치. HEAD 가 브랜치에서 떨어졌으면 None 이다.
pub fn current_branch(runner: &dyn GitRunner, tree: &Path) -> Result<Option<String>, FinishGitError> {
    let (rc, out) = run_git_stdout_at(runner, tree, &["symbolic-ref", "--quiet", "--short", "HEAD"]).map_err(EngineError::from)?;
    let name = py_strip(&out);
    Ok((rc == 0 && !name.is_empty()).then(|| name.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board_git::testhome::{hermetic_env, sh, PlainDir};
    use crate::git::scripted::ScriptedGit;
    use crate::git::RealGit;

    /// 실제 git 저장소(브랜치 main, 커밋 없음)와 격리 환경.
    fn repository() -> (PlainDir, crate::env::Env, PathBuf) {
        let dir = PlainDir::new();
        let env = hermetic_env(dir.path());
        let repo = dir.path().join("r");
        std::fs::create_dir_all(&repo).unwrap();
        sh(&env, &repo, &["init", "-q"]);
        sh(&env, &repo, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        (dir, env, repo)
    }

    fn commit_all(env: &crate::env::Env, repo: &Path) {
        sh(env, repo, &["add", "-A"]);
        sh(env, repo, &["commit", "-qm", "c"]);
    }

    /// 작업 트리 둘과 사라진 트리 하나: 사라진 트리는 빼고 브랜치 ref 를 붙인다. 떨어진 HEAD 는 None. 저장소 밖과 실행 실패는 관측 실패다.
    #[test]
    fn worktree_list_reports_present_trees_with_their_branch() {
        let (dir, env, repo) = repository();
        std::fs::write(repo.join("a.txt"), "1\n").unwrap();
        commit_all(&env, &repo);
        let second = dir.path().join("second");
        let gone = dir.path().join("gone");
        sh(&env, &repo, &["worktree", "add", "-q", "-b", "task/x", &display(&second)]);
        sh(&env, &repo, &["worktree", "add", "-q", "--detach", &display(&gone)]);
        std::fs::remove_dir_all(&gone).unwrap();
        let runner = RealGit::new(&env).unwrap();
        let trees = worktree_list(&runner, &second).unwrap();
        let shown: Vec<(String, Option<String>)> = trees.iter().map(|(tree, branch)| (display(tree), branch.clone())).collect();
        assert_eq!(shown, [(display(&repo), Some("refs/heads/main".into())), (display(&second), Some("refs/heads/task/x".into()))]);
        sh(&env, &second, &["checkout", "-q", "--detach"]);
        assert_eq!(worktree_list(&runner, &repo).unwrap()[1].1, None);
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let Err(FinishGitError::Close(error)) = worktree_list(&runner, &outside) else { panic!("관측 실패여야 한다") };
        assert_eq!(error.0, format!("작업 트리 목록을 관측하지 못했다 ({} · rc=128): ", display(&outside)));
        let missing = ScriptedGit::new().answer(&["worktree", "list", "--porcelain"], || Err(GitError::Missing));
        let Err(FinishGitError::Close(error)) = worktree_list(&missing, &outside) else { panic!("관측 실패여야 한다") };
        assert!(error.0.ends_with("— OS 오류: 'git' 실행 파일을 찾지 못했다"), "{}", error.0);
    }
}
