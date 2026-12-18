//! 종결이 쓰는 git 관측 (Python `infra/finish_git.py`).
//!
//! 표준 출력만 받는 git 실행, 작업 트리 목록, 선언 경로 존재, blame 축약 sha, 상태 목록, 남은 변경 가르기, 빈 기준선 판정이다.
//! 종료 코드를 값으로 읽는 곳은 blame·`rev-parse --short` 의 128, 빈 기준선의 1·128 뿐이다. 상태 목록과 작업 트리 목록의 0 밖은
//! 관측 실패 형(`StatusObservationError`, `CloseObservationFailure`)이고 그 밖은 엔진 오류다. Python 판과 다르게 가는 곳: blame·
//! `rev-parse --short` 의 0·128 밖은 sha 없음이 아니라 엔진 오류다(D8).

use crate::board_git::path_exists;
use crate::git::{called_process_error, GitError, GitOutput, GitRunner};
use crate::paths::display;
use pm_core::exit::EngineError;
use pm_core::finish_rules::{is_blame_sha, is_local_runtime_path, scope_covers, CloseObservationFailure, StatusObservationError};
use pm_pycompat::pyfmt::{py_rstrip, py_splitlines, py_strip};
use std::path::{Path, PathBuf};

/// git 이 "그런 것 없음"(저장소 밖, 끝을 넘은 줄, HEAD 에 없는 경로)으로 끝나는 종료 코드.
const GIT_FATAL: i32 = 128;
/// `rev-parse --verify --quiet`·`symbolic-ref --quiet` 의 "없음" 종료 코드.
const GIT_QUIET_ABSENT: i32 = 1;
const WORKTREE_LINE: &str = "worktree ";
const BRANCH_LINE: &str = "branch ";
const PATHSPEC_MAGIC_PREFIX: &str = ":(";
const GLOB_CHARACTERS: [char; 3] = ['*', '?', '['];

/// 종결 관측 실패.
#[derive(Debug)]
pub enum FinishGitError {
    Close(CloseObservationFailure),
    Status(StatusObservationError),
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
            FinishGitError::Status(error) => error.into(),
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

/// `_path_exists_in(root, relative)` — 선언 경로가 `root` 안에 있는가. 빈 값, 경로 magic(`:(`), glob 글자는 거짓이다(판정 불능을
/// 존재로 세지 않는다). 절대 경로는 `root` 를 무시한다. 확인의 OS 오류(없음 밖)는 엔진 오류다.
pub fn path_exists_in(root: &Path, relative: &str) -> Result<bool, EngineError> {
    let candidate = py_strip(relative);
    if candidate.is_empty() || candidate.starts_with(PATHSPEC_MAGIC_PREFIX) || candidate.contains(GLOB_CHARACTERS) {
        return Ok(false);
    }
    Ok(path_exists(&root.join(candidate))?)
}

/// 표준 출력과 종료 코드 — 0 이면 `Some(출력)`, 128 이면 None, 그 밖은 엔진 오류.
fn zero_or_fatal(runner: &dyn GitRunner, cwd: &Path, args: &[&str]) -> Result<Option<String>, EngineError> {
    let output: GitOutput = runner.run(cwd, args, &[], None)?;
    match output.code {
        0 => Ok(Some(output.stdout)),
        GIT_FATAL => Ok(None),
        _ => Err(called_process_error(cwd, args, &output)),
    }
}

/// `_git_blame_short_sha(code_tree, path, line)` — 그 줄을 들인 커밋의 축약 sha. 커밋 안 된 줄(0 으로만 된 sha), 128, 빈 출력은
/// None 이다.
pub fn git_blame_short_sha(runner: &dyn GitRunner, code_tree: &Path, path: &str, line: u64) -> Result<Option<String>, EngineError> {
    let range = format!("-L{line},{line}");
    let Some(out) = zero_or_fatal(runner, code_tree, &["blame", "--porcelain", &range, "--", path])? else { return Ok(None) };
    let Some(sha) = out.split_whitespace().next() else { return Ok(None) };
    if !is_blame_sha(sha) || sha.bytes().all(|byte| byte == b'0') {
        return Ok(None);
    }
    let Some(short) = zero_or_fatal(runner, code_tree, &["rev-parse", "--short", sha])? else { return Ok(None) };
    let short = py_strip(&short);
    Ok((!short.is_empty()).then(|| short.to_string()))
}

/// `status_entries(run_git, strict=True)` — 지금 작업 트리 상태 `(XY, 경로)`. `-z` 와 `--untracked-files=all` 로 비 ASCII 경로를
/// 글 그대로, 새 폴더를 파일로 펼쳐 받는다. 0 밖의 종료 코드는 `StatusObservationError` 다.
pub fn status_entries(runner: &dyn GitRunner, cwd: &Path) -> Result<Vec<(String, String)>, FinishGitError> {
    let (rc, out) = run_git_stdout_at(runner, cwd, &["status", "--porcelain", "-z", "--untracked-files=all"]).map_err(EngineError::from)?;
    if rc != 0 {
        return Err(FinishGitError::Status(StatusObservationError(format!("git status 조회 실패 (rc={rc}): {}", py_strip(&out)))));
    }
    Ok(pm_core::board_git_rules::parse_porcelain_z(&out))
}

/// `split_dirty(entries, pathspec)` — (선언 범위 밖 staged 줄, stage 안 된 남은 변경 줄). `.project_manager/.local` 아래는 뺀다.
pub fn split_dirty(entries: &[(String, String)], pathspec: &[String]) -> Result<(Vec<String>, Vec<String>), EngineError> {
    let mut staged_out = Vec::new();
    let mut unstaged = Vec::new();
    for (code, path) in entries {
        if is_local_runtime_path(path) {
            continue;
        }
        let mut chars = code.chars();
        let (Some(index), Some(worktree)) = (chars.next(), chars.next()) else {
            return Err(EngineError::new("ValueError", format!("상태 코드가 두 글자가 아니다: {code:?} {path}")));
        };
        let covered = scope_covers(pathspec, path);
        if !matches!(index, ' ' | '?') && !covered {
            staged_out.push(format!("{code} {path}"));
        }
        if worktree != ' ' && !covered {
            unstaged.push(format!("{code} {path}"));
        }
    }
    Ok((staged_out, unstaged))
}

/// 종료 코드 — 0 이면 `Some(출력)`, 1·128 이면 None, 그 밖은 엔진 오류.
fn zero_or_absent(runner: &dyn GitRunner, cwd: &Path, args: &[&str]) -> Result<Option<String>, EngineError> {
    let output = runner.run(cwd, args, &[], None)?;
    match output.code {
        0 => Ok(Some(output.stdout)),
        GIT_QUIET_ABSENT | GIT_FATAL => Ok(None),
        _ => Err(called_process_error(cwd, args, &output)),
    }
}

/// `_unborn_baseline(cwd, branch)` — 이 트리의 HEAD 가 커밋이 없는 `branch` 인가(새 채택자의 첫 종결). HEAD 에 커밋이 있으면, HEAD 가
/// 떨어졌거나 다른 브랜치면, 저장소 밖이면 거짓이다.
pub fn unborn_baseline(runner: &dyn GitRunner, cwd: &Path, branch: &str) -> Result<bool, EngineError> {
    if zero_or_absent(runner, cwd, &["rev-parse", "--verify", "--quiet", "HEAD"])?.is_some() {
        return Ok(false);
    }
    Ok(zero_or_absent(runner, cwd, &["symbolic-ref", "--quiet", "HEAD"])?.is_some_and(|out| py_strip(&out) == format!("refs/heads/{branch}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board_git::testhome::{hermetic_env, sh, PlainDir};
    use crate::git::scripted::{ok, ScriptedGit};
    use crate::git::RealGit;

    fn entries(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items.iter().map(|(code, path)| (code.to_string(), path.to_string())).collect()
    }

    fn scope(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn lines(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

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

    #[test]
    fn split_dirty_sees_staged_out_of_scope() {
        let items = entries(&[("M ", "others/wip.md"), ("M ", "mine/a.py"), (" M", "others/edit.md"), ("??", "others/new.md")]);
        let (staged_out, unstaged) = split_dirty(&items, &scope(&["mine/a.py"])).unwrap();
        assert_eq!(staged_out, lines(&["M  others/wip.md"]));
        assert_eq!(unstaged, lines(&[" M others/edit.md", "?? others/new.md"]));
    }

    #[test]
    fn split_dirty_scope_covers_declared_directory() {
        assert_eq!(split_dirty(&entries(&[("M ", "src/deep/a.py")]), &scope(&["src"])).unwrap().0, Vec::<String>::new());
    }

    #[test]
    fn split_dirty_excludes_all_project_manager_local_runtime_state() {
        let items = entries(&[
            ("??", ".project_manager/.local/log.lock"),
            (" M", ".project_manager/.local/tasks/orch-dev/pm_state.md"),
            ("M ", ".project_manager/.local/worktree-leases.json"),
            ("??", ".project_manager/.local"),
            ("??", ".project_manager/.locality/keep.md"),
        ]);
        assert_eq!(split_dirty(&items, &scope(&["src"])).unwrap(), (vec![], lines(&["?? .project_manager/.locality/keep.md"])));
    }

    #[test]
    fn split_dirty_scope_covers_excludes_unstaged_before_stage() {
        let items = entries(&[(" M", "src/a.py"), ("??", "others/new.md")]);
        assert_eq!(split_dirty(&items, &scope(&["src/a.py"])).unwrap(), (vec![], lines(&["?? others/new.md"])));
    }

    #[test]
    fn split_dirty_scope_filter_is_a_noop_after_staging() {
        assert_eq!(split_dirty(&entries(&[(" M", "src/a.py")]), &scope(&["src/a.py"])).unwrap(), (vec![], vec![]));
        assert_eq!(split_dirty(&entries(&[("M ", "src/a.py")]), &scope(&["src/a.py"])).unwrap(), (vec![], vec![]));
        // 한 글자 코드는 파서가 내지 않지만 들어오면 panic 없이 엔진 오류다.
        assert_eq!(split_dirty(&entries(&[("M", "x")]), &scope(&[])).unwrap_err().kind, "ValueError");
    }

    /// `-z` 로 비 ASCII·공백 경로를 글 그대로 읽는다. 저장소 밖은 `StatusObservationError`(측정 `status.strict.nonrepo`).
    #[test]
    fn status_entries_reads_non_ascii_paths_as_real_paths() {
        let (dir, env, repo) = repository();
        std::fs::write(repo.join("한글-파일.md"), "k\n").unwrap();
        std::fs::write(repo.join("a b.md"), "s\n").unwrap();
        let raw = sh(&env, &repo, &["status", "--porcelain"]);
        assert!(raw.contains("\\355") || raw.contains('"'), "{raw}");
        let runner = RealGit::new(&env).unwrap();
        let paths: Vec<String> = status_entries(&runner, &repo).unwrap().into_iter().map(|(_, path)| path).collect();
        assert!(paths.contains(&"한글-파일.md".to_string()) && paths.contains(&"a b.md".to_string()), "{paths:?}");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let Err(FinishGitError::Status(error)) = status_entries(&runner, &outside) else { panic!("관측 실패여야 한다") };
        assert_eq!(error.0, "git status 조회 실패 (rc=128): ");
        assert_eq!(EngineError::from(FinishGitError::Status(error)).kind, "StatusObservationError");
    }

    #[test]
    fn status_entries_expands_new_untracked_directory() {
        let (_dir, env, repo) = repository();
        std::fs::write(repo.join("seed.md"), "s\n").unwrap();
        commit_all(&env, &repo);
        std::fs::create_dir_all(repo.join("raw").join("spikes")).unwrap();
        std::fs::write(repo.join("raw").join("spikes").join("new.md"), "n\n").unwrap();
        let paths: Vec<String> = status_entries(&RealGit::new(&env).unwrap(), &repo).unwrap().into_iter().map(|(_, path)| path).collect();
        assert!(paths.contains(&"raw/spikes/new.md".to_string()) && !paths.contains(&"raw/".to_string()), "{paths:?}");
    }

    /// D8: blame·`rev-parse --short` 의 0·128 밖 종료 코드와 git 없음은 sha 없음이 아니라 엔진 오류다.
    #[test]
    fn blame_other_codes_are_engine_errors() {
        let tree = Path::new("/t");
        let blame = ["blame", "--porcelain", "-L3,3", "--", "a.txt"];
        let sha = "a".repeat(40);
        let short_args = ["rev-parse", "--short", sha.as_str()];
        let with = |blame_code: i32, short_code: i32| {
            let sha = sha.clone();
            ScriptedGit::new().answer(&blame, move || ok(blame_code, &format!("{sha} 3 3 1\n"), "")).answer(&short_args, move || ok(short_code, "aaaaaaa\n", "fatal: x\n"))
        };
        assert_eq!(git_blame_short_sha(&with(0, 0), tree, "a.txt", 3).unwrap().as_deref(), Some("aaaaaaa"));
        assert_eq!(git_blame_short_sha(&with(128, 0), tree, "a.txt", 3).unwrap(), None);
        assert_eq!(git_blame_short_sha(&with(0, 128), tree, "a.txt", 3).unwrap(), None);
        for (blame_code, short_code) in [(1, 0), (129, 0), (0, 1), (0, 255)] {
            let error = git_blame_short_sha(&with(blame_code, short_code), tree, "a.txt", 3).unwrap_err();
            assert_eq!(error.kind, "CalledProcessError", "{blame_code} {short_code}");
        }
        let missing = ScriptedGit::new().answer(&blame, || Err(GitError::Missing));
        assert_eq!(git_blame_short_sha(&missing, tree, "a.txt", 3).unwrap_err().kind, "FileNotFoundError");
        let odd = ScriptedGit::new().answer(&blame, || ok(0, "zzz 3 3\n", ""));
        assert_eq!(git_blame_short_sha(&odd, tree, "a.txt", 3).unwrap(), None);
        let empty = ScriptedGit::new().answer(&blame, || ok(0, "  \n", ""));
        assert_eq!(git_blame_short_sha(&empty, tree, "a.txt", 3).unwrap(), None);
    }

    /// 실제 git(측정 `git.blame.*`): 커밋된 줄은 축약 sha, 커밋 안 된 줄(0 sha)과 끝을 넘은 줄(128)은 None.
    #[test]
    fn blame_short_sha_reads_committed_lines_only() {
        let (_dir, env, repo) = repository();
        std::fs::write(repo.join("a.txt"), "1\n2\n").unwrap();
        commit_all(&env, &repo);
        std::fs::write(repo.join("a.txt"), "1\n2\nnew\n").unwrap();
        let runner = RealGit::new(&env).unwrap();
        let head = py_strip(&sh(&env, &repo, &["rev-parse", "--short", "HEAD"])).to_string();
        assert_eq!(git_blame_short_sha(&runner, &repo, "a.txt", 1).unwrap(), Some(head));
        assert_eq!(git_blame_short_sha(&runner, &repo, "a.txt", 3).unwrap(), None);
        assert_eq!(git_blame_short_sha(&runner, &repo, "a.txt", 9).unwrap(), None);
        assert_eq!(git_blame_short_sha(&runner, &repo, "zz.txt", 1).unwrap(), None);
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
        assert!(error.0.ends_with("— FileNotFoundError: [Errno 2] No such file or directory: 'git'"), "{}", error.0);
    }

    /// 빈 기준선: 커밋 없는 그 브랜치만 참(측정 `git.unborn`). 떨어진 HEAD·다른 브랜치·저장소 밖은 거짓, 1·128 밖은 엔진 오류다.
    #[test]
    fn unborn_baseline_needs_both_observations() {
        let (dir, env, repo) = repository();
        let runner = RealGit::new(&env).unwrap();
        assert!(unborn_baseline(&runner, &repo, "main").unwrap());
        assert!(!unborn_baseline(&runner, &repo, "other").unwrap());
        std::fs::write(repo.join("a.txt"), "1\n").unwrap();
        commit_all(&env, &repo);
        assert!(!unborn_baseline(&runner, &repo, "main").unwrap());
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        assert!(!unborn_baseline(&runner, &outside, "main").unwrap());
        let verify = ["rev-parse", "--verify", "--quiet", "HEAD"];
        let symbolic = ["symbolic-ref", "--quiet", "HEAD"];
        let detached = ScriptedGit::new().answer(&verify, || ok(1, "", "")).answer(&symbolic, || ok(1, "", ""));
        assert!(!unborn_baseline(&detached, &repo, "main").unwrap());
        let odd = ScriptedGit::new().answer(&verify, || ok(2, "", ""));
        assert_eq!(unborn_baseline(&odd, &repo, "main").unwrap_err().kind, "CalledProcessError");
        let odd_symbolic = ScriptedGit::new().answer(&verify, || ok(1, "", "")).answer(&symbolic, || ok(129, "", ""));
        assert_eq!(unborn_baseline(&odd_symbolic, &repo, "main").unwrap_err().kind, "CalledProcessError");
    }

    /// 측정 `path_exists_in`: 있는 파일·앞뒤 공백 참, glob·magic·빈 값 거짓, 절대 경로는 뿌리를 무시한다.
    #[test]
    fn path_exists_in_refuses_patterns_and_reads_absolute_paths() {
        let (dir, _env, repo) = repository();
        std::fs::write(repo.join("a.txt"), "1\n").unwrap();
        let absolute = display(&dir.path().join("r").join("a.txt"));
        let found: Vec<bool> = ["a.txt", " a.txt ", "a*", ":(glob)a", "", absolute.as_str(), "none.txt"].iter().map(|relative| path_exists_in(&repo, relative).unwrap()).collect();
        assert_eq!(found, [true, true, false, false, false, true, false]);
    }
}
