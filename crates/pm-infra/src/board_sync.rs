//! 티켓 쓰기 뒤의 best-effort 공유 (Python `app/board_sync.py`).
//!
//! board 잠금을 놓은 뒤 board git 잠금만 잡고, 이번 쓰기의 경로만 커밋한 다음 받기·올리기를 해 본다. 받기·올리기 실패와
//! 시간 초과는 경고만 내고 명령을 막지 않는다. git 띄우기 실패 같은 그 밖의 오류는 엔진 오류다.

use crate::board_git::{
    self, board_git_lock, has_tracked_changes, head_detached, pull_rebase, push, stage_and_commit, uncommitted_scope, Net,
};
use crate::env::Env;
use crate::git::GitRunner;
use crate::git_scope::StepError;
use crate::out::Out;
use pm_core::board_git_rules::local_commit_failed_lines;
use pm_core::exit::PmError;
use pm_core::home::Home;
use std::path::PathBuf;

/// `_warn_board_git_local_commit_failed`.
fn warn_local_commit_failed(
    out: &Out,
    message: &str,
    scope: &board_git::UncommittedScope,
    detail: Option<&str>,
) {
    for line in local_commit_failed_lines(message, &scope.entries, &scope.recovery_paths, detail) {
        out.err_line(&line);
    }
}

/// `_board_git_sync_best_effort` — 참이면 이번 경로가 로컬 커밋까지 됐다(올리기는 best-effort).
pub fn sync_best_effort(
    runner: &dyn GitRunner,
    home: &Home,
    env: &Env,
    out: &Out,
    message: &str,
    paths: &[PathBuf],
) -> Result<bool, PmError> {
    if !board_git::enabled(home, env)? {
        return Ok(true);
    }
    board_git_lock(home, env, || Ok(sync_locked(runner, home, out, message, paths)?))
}

/// 커밋 구간과 받기·올리기의 결과.
enum Section {
    /// 로컬 커밋이 생기지 않았고 이번 경로가 아직 미커밋이다(안내는 이미 냈다).
    LocalCommitFailed,
    /// 받기(None 이면 추적 변경 때문에 건너뜀)와 올리기(None 이면 받기 실패로 건너뜀).
    Synced { pull: Option<crate::git::GitOutput>, push: Option<crate::git::GitOutput> },
}

/// `_board_git_sync_best_effort_locked` — board git 잠금 보유 전제.
fn sync_locked(
    runner: &dyn GitRunner,
    home: &Home,
    out: &Out,
    message: &str,
    paths: &[PathBuf],
) -> Result<bool, pm_core::exit::EngineError> {
    if head_detached(runner, home)? {
        out.err_line("  ⚠ board sync 보류 — detached HEAD. board git 기록을 건너뛴다(orphan commit 누적 방지). `git -C .project_manager/board checkout <branch>`(예: main) 로 브랜치에 복귀하면 다음 mutation 이 일괄 commit·catch-up 한다. detached 에서 이미 쌓인 로컬 commit 이 있으면 복귀 후 `git -C .project_manager/board cherry-pick <sha>` 로 이식.");
        return Ok(false);
    }
    let mut committed = false;
    let mut wrote: Vec<&'static str> = Vec::new();
    let section = (|| -> Result<Section, StepError> {
        committed = stage_and_commit(runner, home, out, message, paths, &mut wrote, None)?.committed;
        if !committed {
            let scope = uncommitted_scope(runner, home, paths, &wrote)?;
            if !scope.entries.is_empty() {
                warn_local_commit_failed(out, message, &scope, None);
                return Ok(Section::LocalCommitFailed);
            }
        }
        let pull = if has_tracked_changes(runner, home)? { None } else { Some(done(pull_rebase(runner, home)?)?) };
        let push = match &pull {
            Some(pull) if pull.code != 0 => None,
            _ => Some(done(push(runner, home)?)?),
        };
        Ok(Section::Synced { pull, push })
    })();
    match section {
        Ok(Section::LocalCommitFailed) => Ok(false),
        Ok(Section::Synced { pull, push }) => {
            if pull.as_ref().is_some_and(|pull| pull.code != 0) {
                out.err_line("  ⚠ board sync 보류 — pull --rebase 실패(offline/conflict). 로컬 commit 은 보존되며 다음 mutation 이 catch-up 한다.");
            } else if push.as_ref().is_some_and(|push| push.code != 0) {
                out.err_line("  ⚠ board sync 보류 — push 실패(offline/auth/non-FF). 로컬 commit 은 보존되며 다음 mutation 이 catch-up 한다.");
            }
            Ok(true)
        }
        Err(StepError::Failed(error)) => Err(error),
        Err(StepError::TimedOut(timeout)) => {
            let scope = uncommitted_scope(runner, home, paths, &wrote)?;
            let detail = timeout.to_string();
            if !scope.entries.is_empty() {
                warn_local_commit_failed(out, message, &scope, Some(&detail));
                return Ok(false);
            }
            if committed {
                out.err_line("  ⚠ board sync 보류 — pull/push 예외. 로컬 commit 은 보존되며 다음 mutation 이 catch-up 한다.");
                return Ok(true);
            }
            out.err_line(&format!("  ⚠ board sync 보류(다음 mutation 이 catch-up): {detail}"));
            Ok(false)
        }
    }
}

/// 받기·올리기의 시간 초과는 커밋 구간과 같은 판정(보류 경고)으로 받는다.
fn done(net: Net) -> Result<crate::git::GitOutput, StepError> {
    match net {
        Net::Done(output) => Ok(output),
        Net::TimedOut(error) => Err(StepError::TimedOut(error)),
    }
}

#[cfg(test)]
mod tests {
    //! `test_board_git_sync.py`·`test_board_claim_strict.py` 의 best-effort 시험과 시간 초과 세 갈래.
    use super::*;
    use crate::board_git::testhome::{advance_remote, captured, GitHome};
    use crate::git::scripted::{timed_out, Intercept, ScriptedGit};
    use crate::git::{GitOutput, RealGit, BOARD_GIT_TIMEOUT};
    use std::time::{Duration, Instant};

    fn sync_with(runner: &dyn GitRunner, h: &GitHome, message: &str, paths: &[PathBuf]) -> (bool, String) {
        let (out, err) = captured();
        let ready = sync_best_effort(runner, &h.home, &h.env, &out, message, paths).unwrap_or_else(|e| panic!("{e:?}"));
        (ready, err.text())
    }

    fn new_ticket(h: &GitHome, name: &str) -> PathBuf {
        let path = h.ticket("open", name);
        std::fs::write(&path, format!("{name}\n")).unwrap();
        path
    }

    fn remote_files(h: &GitHome) -> String {
        crate::board_git::testhome::sh(&h.env, &h.remote, &["ls-tree", "-r", "--name-only", "main"])
    }

    fn failing(code: i32) -> Result<GitOutput, crate::git::GitError> {
        Ok(GitOutput { code, stdout: String::new(), stderr: "simulated".into() })
    }

    #[test]
    fn best_effort_noop_on_legacy_does_not_call_git() {
        let dir = crate::tempdir::TempDir::new();
        std::fs::create_dir_all(dir.path().join(".project_manager/wiki/tickets/open")).unwrap();
        let home = crate::paths::home_at(dir.path(), None, None).unwrap();
        let git = ScriptedGit::new();
        let (out, _) = captured();
        assert!(sync_best_effort(&git, &home, &Env::capture(), &out, "noop", &[]).unwrap());
        assert!(git.calls.borrow().is_empty());
        assert!(!crate::board_git::lock_file(&home).exists());
    }

    #[test]
    fn best_effort_local_commit_failure_is_loud_and_scope_isolated() {
        let h = GitHome::with(false);
        let old = h.ticket("open", "T-0001-a.md");
        let changed = h.ticket("claimed", "T-0001-a.md");
        std::fs::rename(&old, &changed).unwrap();
        std::fs::write(h.ticket("open", "T-0003-t.md"), "무관\n").unwrap();
        let before = h.head();
        let base = RealGit::new(&h.env).unwrap();
        let git = Intercept::new(&base)
            .on(&["commit"], |_, _, _| failing(1))
            .on(&["pull"], |_, _, _| panic!("local commit 실패 뒤 pull"))
            .on(&["push"], |_, _, _| panic!("local commit 실패 뒤 push"));
        let (ready, err) = sync_with(&git, &h, "block T-0001", &[old, changed]);
        assert!(!ready);
        assert_eq!(h.head(), before);
        let staged = h.git(&["diff", "--cached", "--name-status"]);
        assert!(staged.contains("tickets/open/T-0001-a.md") && staged.contains("tickets/claimed/T-0001-a.md"));
        assert!(!staged.contains("T-0003-t.md"));
        assert!(err.contains("local commit 실패") && err.contains("uncommitted"), "{err}");
        assert!(err.contains("tickets/open/T-0001-a.md") && err.contains("tickets/claimed/T-0001-a.md"), "{err}");
        assert!(err.contains(".gitattributes") && !err.contains("T-0003-t.md"), "{err}");
        assert!(!err.contains("로컬 commit 은 보존"), "{err}");
        assert!(err.contains("git -C .project_manager/board add") && err.contains(" commit -m "), "{err}");
    }

    #[test]
    fn best_effort_commit_false_without_scoped_change_is_normal_noop() {
        let h = GitHome::new();
        std::fs::write(h.ticket("open", "T-0003-t.md"), "무관\n").unwrap();
        let outside = h.dir.path().join("outside-board.md");
        let (_, err) = sync_with(&RealGit::new(&h.env).unwrap(), &h, "noop", &[outside]);
        assert!(!err.contains("local commit 실패") && !err.contains("T-0003-t.md"), "{err}");
    }

    #[test]
    fn best_effort_pull_exception_after_local_commit_preserves_ready_state() {
        let h = GitHome::new();
        let changed = new_ticket(&h, "T-0002-t.md");
        let before = h.head();
        let base = RealGit::new(&h.env).unwrap();
        let git = Intercept::new(&base).on(&["pull"], |_, cwd, args| timed_out(cwd, args, BOARD_GIT_TIMEOUT));
        let (ready, err) = sync_with(&git, &h, "new T-0002", &[changed]);
        assert!(ready);
        assert_ne!(h.head(), before);
        assert_eq!(err, "  ⚠ board sync 보류 — pull/push 예외. 로컬 commit 은 보존되며 다음 mutation 이 catch-up 한다.\n");
    }

    #[test]
    fn commit_section_timeout_with_uncommitted_scope_is_local_commit_failure() {
        let h = GitHome::new();
        let changed = new_ticket(&h, "T-0002-t.md");
        let base = RealGit::new(&h.env).unwrap();
        let git = Intercept::new(&base).on(&["commit"], |_, cwd, args| timed_out(cwd, args, BOARD_GIT_TIMEOUT));
        let (ready, err) = sync_with(&git, &h, "new T-0002", &[changed]);
        assert!(!ready);
        let first = err.lines().next().unwrap();
        assert!(first.starts_with("  ⚠ board local commit 실패") && first.ends_with("timed out after 30 seconds)"), "{err}");
        assert!(err.contains("?? tickets/open/T-0002-t.md") || err.contains("A  tickets/open/T-0002-t.md"), "{err}");
    }

    #[test]
    fn commit_timeout_after_backfill_lists_root_files() {
        // 보강한 루트 파일은 커밋 구간이 시간 초과해도 안내의 상태·복구 줄에 함께 실린다(Python `root_files_written`).
        let h = GitHome::with(false);
        let changed = new_ticket(&h, "T-0002-t.md");
        let base = RealGit::new(&h.env).unwrap();
        let git = Intercept::new(&base).on(&["commit"], |_, cwd, args| timed_out(cwd, args, BOARD_GIT_TIMEOUT));
        let (ready, err) = sync_with(&git, &h, "new T-0002", &[changed]);
        assert!(!ready);
        assert!(err.contains("\n    상태: A  .gitattributes, A  .gitignore, A  tickets/open/T-0002-t.md\n"), "{err}");
        assert!(err.contains("add -A -- tickets/open/T-0002-t.md .gitattributes .gitignore`"), "{err}");
    }

    #[test]
    fn commit_section_timeout_without_change_warns_and_is_not_ready() {
        let h = GitHome::new();
        let base = RealGit::new(&h.env).unwrap();
        let git = Intercept::new(&base).on(&["rev-parse", "HEAD"], |_, cwd, args| timed_out(cwd, args, BOARD_GIT_TIMEOUT));
        let (ready, err) = sync_with(&git, &h, "noop", &[h.ticket("open", "T-0001-a.md")]);
        assert!(!ready);
        assert!(err.starts_with("  ⚠ board sync 보류(다음 mutation 이 catch-up): Command '['git', '-C', "), "{err}");
        assert!(err.trim_end().ends_with("'rev-parse', 'HEAD']' timed out after 30 seconds"), "{err}");
    }

    #[test]
    fn best_effort_push_failure_does_not_block() {
        let h = GitHome::new();
        let changed = new_ticket(&h, "T-0002-t.md");
        std::fs::remove_dir_all(&h.remote).unwrap();
        let before = h.head();
        let (ready, err) = sync_with(&RealGit::new(&h.env).unwrap(), &h, "new T-0002", &[changed]);
        assert!(ready);
        assert_ne!(h.head(), before);
        assert_eq!(err, "  ⚠ board sync 보류 — pull --rebase 실패(offline/conflict). 로컬 commit 은 보존되며 다음 mutation 이 catch-up 한다.\n");
    }

    #[test]
    fn push_rejected_warns_and_keeps_local_commit() {
        let h = GitHome::new();
        h.hook(&h.remote_hooks(), "pre-receive", "echo '원격 규칙: 거절' >&2\nexit 1");
        let changed = new_ticket(&h, "T-0002-t.md");
        let (ready, err) = sync_with(&RealGit::new(&h.env).unwrap(), &h, "new T-0002", &[changed]);
        assert!(ready);
        assert_eq!(err, "  ⚠ board sync 보류 — push 실패(offline/auth/non-FF). 로컬 commit 은 보존되며 다음 mutation 이 catch-up 한다.\n");
        assert_ne!(h.head(), h.remote_head());
    }

    #[test]
    fn best_effort_detached_skips_commit_no_orphan() {
        let h = GitHome::new();
        h.git(&["checkout", "-q", "--detach"]);
        let changed = new_ticket(&h, "T-0002-t.md");
        let before = h.head();
        let (ready, err) = sync_with(&RealGit::new(&h.env).unwrap(), &h, "new T-0002", &[changed.clone()]);
        assert!(!ready);
        assert_eq!(h.head(), before);
        assert!(err.contains("detached HEAD") && err.contains("보류"), "{err}");
        assert!(changed.exists());
        assert!(crate::board_git::head_detached(&RealGit::new(&h.env).unwrap(), &h.home).unwrap());
    }

    #[test]
    fn best_effort_attached_still_commits() {
        let h = GitHome::new();
        let changed = new_ticket(&h, "T-0002-t.md");
        let before = h.head();
        let (ready, err) = sync_with(&RealGit::new(&h.env).unwrap(), &h, "new T-0002", &[changed]);
        assert!(ready && err.is_empty(), "{err}");
        assert_ne!(h.head(), before);
        assert_eq!(h.head(), h.remote_head());
    }

    #[test]
    fn best_effort_catches_up_when_remote_advanced() {
        let h = GitHome::new();
        advance_remote(h.dir.path(), &h.remote, "catchup-other");
        for name in ["T-0005-t.md", "T-0006-t.md"] {
            let path = new_ticket(&h, name);
            sync_with(&RealGit::new(&h.env).unwrap(), &h, "new", &[path]);
        }
        let remote = remote_files(&h);
        assert!(remote.contains("tickets/open/T-0005-t.md") && remote.contains("tickets/open/T-0006-t.md"), "{remote}");
    }

    #[test]
    fn best_effort_still_pushes_when_tracked_dirty() {
        let h = GitHome::new();
        std::fs::write(h.board().join("notes.md"), "original\nmy edit\n").unwrap();
        let path = new_ticket(&h, "T-0007-t.md");
        let base = RealGit::new(&h.env).unwrap();
        let git = Intercept::new(&base);
        sync_with(&git, &h, "new T-0007", &[path]);
        assert_eq!(git.count_prefix(&["pull"]), 0);
        assert!(git.count_prefix(&["commit"]) == 1 && git.count_prefix(&["push"]) == 1);
        assert!(git.calls.borrow().iter().all(|(_, env)| env.is_empty()), "{:?}", git.calls.borrow());
        assert!(remote_files(&h).contains("tickets/open/T-0007-t.md"));
        assert_eq!(std::fs::read_to_string(h.board().join("notes.md")).unwrap(), "original\nmy edit\n");
    }

    #[test]
    fn no_remote_home_warnings_follow_python() {
        // 원격 없는 홈: 추적 변경이 없으면 pull 실패 경고, 있으면 받기를 건너뛰고 push 실패 경고(Python 과 같다).
        let h = GitHome::new();
        h.git(&["remote", "remove", "origin"]);
        let first = new_ticket(&h, "T-0002-t.md");
        let (ready, err) = sync_with(&RealGit::new(&h.env).unwrap(), &h, "new T-0002", &[first]);
        assert!(ready);
        assert!(err.contains("pull --rebase 실패(offline/conflict)"), "{err}");
        std::fs::write(h.board().join("notes.md"), "edit\n").unwrap();
        let second = new_ticket(&h, "T-0003-t.md");
        let (ready, err) = sync_with(&RealGit::new(&h.env).unwrap(), &h, "new T-0003", &[second]);
        assert!(ready);
        assert!(err.contains("push 실패(offline/auth/non-FF)"), "{err}");
    }

    #[test]
    fn sync_waits_for_board_git_lock() {
        let h = GitHome::new();
        new_ticket(&h, "T-0002-t.md");
        let lock = crate::board_git::lock_file(&h.home);
        std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
        let holder = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&lock).unwrap();
        holder.lock().unwrap();
        let (root, board) = (h.home.root.clone(), h.board().to_path_buf());
        let dir = h.dir.path().to_path_buf();
        let started = Instant::now();
        let worker = std::thread::spawn(move || {
            let env = crate::board_git::testhome::hermetic_env(&dir);
            let home = crate::paths::home_at(&root, None, None).unwrap();
            let (out, _) = captured();
            sync_best_effort(&RealGit::new(&env).unwrap(), &home, &env, &out, "new", &[board.join("tickets/open/T-0002-t.md")])
                .map_err(|e| format!("{e:?}"))
        });
        std::thread::sleep(Duration::from_millis(300));
        assert!(!worker.is_finished(), "다른 핸들이 잠금을 쥔 동안 끝나면 안 된다");
        holder.unlock().unwrap();
        assert!(worker.join().unwrap().unwrap());
        assert!(started.elapsed() >= Duration::from_millis(300));
    }
}
