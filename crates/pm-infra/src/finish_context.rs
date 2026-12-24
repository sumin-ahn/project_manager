//! 묶음 종결이 PM 홈에서 커밋할 경로.

use crate::ctx::Ctx;
use crate::finish_store::engine_written_paths;
use crate::git_scope::{scope_pathspec, stageable};
use pm_core::exit::EngineError;
use std::path::{Path, PathBuf};

/// `git diff --cached` 로 미리 `git rm` 한 선언 삭제를 찾는 인자 머리.
const STAGED_DELETIONS: [&str; 7] = ["diff", "--cached", "--no-renames", "--name-only", "-z", "--diff-filter=D", "--"];

/// 이 티켓의 종결이 PM 홈에서 커밋할 경로(홈 기준 상대 경로, `/` 구분). 선언 `touches` 와 엔진이 쓴 파일을 범위로 거른 뒤 stage 가능한
/// 파일만 남기고(폴더 펼치기, 서브모듈 안·없음·미추적·무시 제외), 미리 `git rm` 한 선언 삭제를 더한다. 실패는 엔진 오류다.
pub fn stage_scope(ctx: &Ctx, ticket: &str, log_file: &Path, touches: &[String]) -> Result<Vec<String>, EngineError> {
    let repo = ctx.home.root.as_path();
    let mut declared: Vec<PathBuf> = touches.iter().map(|touch| repo.join(touch)).collect();
    declared.extend(engine_written_paths(&ctx.home, ctx.env, ticket, log_file)?);
    let mut pathspec = stageable(ctx.git, repo, &scope_pathspec(repo, &declared, &[])?).map_err(|error| error.into_engine())?;
    let mut unfiled = Vec::new();
    for path in &declared {
        if !crate::fs::is_file(path)? {
            unfiled.push(path.clone());
        }
    }
    let relative = if unfiled.is_empty() { Vec::new() } else { scope_pathspec(repo, &unfiled, &[])? };
    if !relative.is_empty() {
        let mut args: Vec<&str> = STAGED_DELETIONS.to_vec();
        args.extend(relative.iter().map(String::as_str));
        let output = ctx.git.run(repo, &args, &[], None)?;
        if output.code != 0 {
            return Err(EngineError::new("GitError", format!("선언 경로의 staged 삭제를 관측하지 못했다 (git diff --cached rc={}): {}", output.code, output.stderr.trim())));
        }
        let mut seen: Vec<&str> = Vec::new();
        for path in output.stdout.split('\0').filter(|path| !path.is_empty()) {
            if !seen.contains(&path) {
                seen.push(path);
                if !pathspec.iter().any(|known| known == path) {
                    pathspec.push(path.to_string());
                }
            }
        }
    }
    Ok(pathspec)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::SystemClock;
    use crate::freshness_lint::testkit::{write_file, Kit};
    use crate::git::{GitError, GitOutput, GitRunner, RealGit};
    use crate::paths::tickets_dir;
    use std::cell::RefCell;
    use std::time::Duration;

    /// 이 티켓의 명세 파일을 뺀 경로들.
    fn without_spec(scope: Vec<String>) -> Vec<String> {
        assert!(scope.iter().any(|path| path.ends_with("/T-0001-t.md")), "{scope:?}");
        scope.into_iter().filter(|path| !path.ends_with("/T-0001-t.md")).collect()
    }

    fn ctx<'a>(kit: &'a Kit, git: &'a dyn GitRunner) -> Ctx<'a> {
        Ctx { home: kit.home.clone(), cwd: kit.root(), env: &kit.env, git, out: &kit.out, clock: &SystemClock }
    }

    fn ticket(kit: &Kit, id: &str, touches: &str) {
        write_file(&tickets_dir(&kit.home).join("claimed").join(format!("{id}-t.md")), &format!("---\nid: {id}\nstatus: claimed\ntouches: {touches}\n---\n\n# {id}\n"));
    }

    /// 실제 git 을 감싸 호출을 감싸 `fail` 인자가 든 호출에는 128 로 답한다.
    struct Recording<'a> {
        inner: RealGit<'a>,
        fail: &'static str,
        calls: RefCell<Vec<(std::path::PathBuf, Vec<String>)>>,
    }

    impl GitRunner for Recording<'_> {
        fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
            self.calls.borrow_mut().push((cwd.to_path_buf(), args.iter().map(|arg| arg.to_string()).collect()));
            if args.contains(&self.fail) {
                return Ok(GitOutput { code: 128, stdout: String::new(), stderr: "fatal: 합성 실패\n".into() });
            }
            self.inner.run(cwd, args, env_add, timeout)
        }
    }

    fn recording<'a>(kit: &'a Kit, fail: &'static str) -> Recording<'a> {
        Recording { inner: kit.git(), fail, calls: RefCell::new(Vec::new()) }
    }

    // ── stage_scope ──

    /// `stage_scope_real_git_add_stages_untracked_new_round_file` — 추적 안 된 새 라운드 파일도 실제 `git add` 로 stage 된다.
    #[test]
    fn stage_scope_real_git_add_stages_untracked_new_round_file() {
        let kit = Kit::new();
        ticket(&kit, "T-0753", "[]");
        let round = kit.write(".project_manager/wiki/tickets/rounds/T-0753/01-developer.md", "dev round\n");
        let git = kit.git();
        let ctx = ctx(&kit, &git);
        let scope = stage_scope(&ctx, "T-0753", &kit.root().join("log.md"), &[]).unwrap();
        let round_rel = ".project_manager/wiki/tickets/rounds/T-0753/01-developer.md";
        assert!(scope.contains(&round_rel.to_string()) && round.exists(), "{scope:?}");
        let mut args = vec!["add", "-A", "--"];
        args.extend(scope.iter().map(String::as_str));
        kit.sh(kit.root(), &args);
        assert!(kit.sh(kit.root(), &["diff", "--cached", "--name-only"]).lines().any(|line| line == round_rel));
    }

    /// `scope_stage_pathspec_survives_unmatched_path_in_real_git`(R4-03) — 없는 경로가 섞여도 실제 `git add` 가 죽지 않는다.
    #[test]
    fn scope_stage_pathspec_survives_unmatched_path_in_real_git() {
        let kit = Kit::new();
        ticket(&kit, "T-0001", "[]");
        kit.write("kept.md", "k\n");
        let raw = kit.run(kit.root(), &["add", "-A", "--", "kept.md", "never/existed.md"], &[]);
        assert_ne!(raw.code, 0, "필터 없는 add 는 죽는다(전제)");
        let git = kit.git();
        let ctx = ctx(&kit, &git);
        let touches = vec!["kept.md".to_string(), "never/existed.md".to_string()];
        let scope = stage_scope(&ctx, "T-0001", &kit.root().join("log.md"), &touches).unwrap();
        assert_eq!(without_spec(scope), ["kept.md"]);
        kit.sh(kit.root(), &["add", "-A", "--", "kept.md"]);
        assert_eq!(kit.sh(kit.root(), &["diff", "--cached", "--name-only"]), "kept.md\n");
    }

    /// 서브모듈(중첩 git) 안 경로와 무시된 경로는 빠지고, 미리 `git rm` 한 선언 삭제는 커밋 pathspec 에 실린다.
    #[test]
    fn stage_scope_drops_nested_and_ignored_paths_and_keeps_staged_deletions() {
        let kit = Kit::new();
        ticket(&kit, "T-0001", "[]");
        kit.write(".gitignore", "*.tmp\n");
        kit.write("gone.py", "g\n");
        kit.write("keep.py", "k\n");
        kit.commit(kit.root(), "seed");
        kit.sh(kit.root(), &["rm", "-q", "gone.py"]);
        kit.write("note.tmp", "t\n");
        let nested = kit.root().join("sub");
        kit.init(&nested);
        write_file(&nested.join("inner.py"), "i\n");
        let git = kit.git();
        let ctx = ctx(&kit, &git);
        let touches: Vec<String> = ["keep.py", "gone.py", "note.tmp", "sub/inner.py"].iter().map(|t| t.to_string()).collect();
        let scope = stage_scope(&ctx, "T-0001", &kit.root().join("log.md"), &touches).unwrap();
        assert_eq!(without_spec(scope), ["keep.py", "gone.py"]);
    }

    /// staged 삭제 조회가 실패하면 빈 목록이 아니라 오류다.
    #[test]
    fn a_failed_staged_deletion_query_is_an_error() {
        let kit = Kit::new();
        ticket(&kit, "T-0001", "[]");
        kit.write("keep.py", "k\n");
        kit.commit(kit.root(), "seed");
        let git = recording(&kit, "diff");
        let ctx = ctx(&kit, &git);
        let touches = vec!["src".to_string()];
        let scope = stage_scope(&ctx, "T-0001", &kit.root().join("log.md"), &touches).unwrap_err();
        assert!(scope.detail.starts_with("선언 경로의 staged 삭제를 관측하지 못했다 (git diff --cached rc=128)"), "{scope:?}");
    }
}
