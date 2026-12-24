//! 완료 기록의 stage 선언과 영향 domain 입력 (Python `app/finish_context.py` 와 `domain/finish_rules.py` 의 `StageScope`·
//! `RepoStagePlan`).
//!
//! stage 선언원은 티켓 `touches` 와 이 실행이 쓴 산출물 둘뿐이고, 판정은 `git_scope` 의 범위·stage 가능 필터 한 벌을 쓴다.
//! Python 판과 다르게 가는 곳: domain 알림의 touch 좌표 오류는 경로마다 경고 뒤 빼기가 아니라 엔진 오류(D4), 저장소 정체성 확인
//! 실패도 엔진 오류다(R2-11).

use crate::ctx::Ctx;
use crate::finish_store::{engine_written_paths, ticket_snapshot, ticket_touches};
use crate::git_scope::{scope_pathspec, stageable};
use crate::repo_coordinates::{normalize_repo_path_in, RepoCoordError};
use pm_core::exit::EngineError;
use pm_core::finish_rules::has_worktree_touch_prefix;
use std::path::{Path, PathBuf};

/// 한 저장소의 stage 선언. `pathspec` 은 그 저장소 기준 상대 경로(`/` 구분)이고 `git add -A -- <pathspec>` 에 그대로 쓴다.
/// `error` 는 선언을 산출하지 못한 까닭(touches 좌표 오류, staged 삭제 관측 실패)이며 그때 `pathspec` 은 비었다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageScope {
    pub pathspec: Vec<String>,
    pub error: Option<String>,
}

/// 저장소 하나의 stage 계획.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoStagePlan {
    pub label: &'static str,
    pub cwd: PathBuf,
    pub scope: StageScope,
}

/// `stage_scope` 의 입력. `touches` 가 None 이면 티켓에서 읽는다. `touches_workspace` 가 있으면 슬롯 접두 touch 를 그 폴더 좌표로
/// 옮긴다.
pub struct ScopeInput<'a> {
    pub repo: &'a Path,
    pub include_touches: bool,
    pub include_engine_outputs: bool,
    pub touches_workspace: Option<&'a Path>,
    pub touches: Option<&'a [String]>,
}

/// `git diff --cached` 로 미리 `git rm` 한 선언 삭제를 찾는 인자 머리.
const STAGED_DELETIONS: [&str; 7] = ["diff", "--cached", "--no-renames", "--name-only", "-z", "--diff-filter=D", "--"];

/// `stage_scope(home, ticket, log_file, run_git, …)` — 이 완료 기록이 `input.repo` 에서 stage 할 커밋 pathspec. 선언 경로를 범위로
/// 거른 뒤 stage 가능한 파일만 남기고(폴더 펼치기, 서브모듈 안·없음·미추적·무시 제외), 미리 `git rm` 한 선언 삭제를 더한다.
/// touches 좌표 오류와 staged 삭제 관측의 0 밖 종료 코드는 빈 pathspec 과 사유(`error`)다. 그 밖의 git·파일 실패는 엔진 오류다.
pub fn stage_scope(ctx: &Ctx, ticket: &str, log_file: &Path, input: &ScopeInput) -> Result<StageScope, EngineError> {
    let repo = input.repo;
    let mut declared: Vec<PathBuf> = Vec::new();
    if input.include_touches {
        let mut touches = match input.touches {
            Some(touches) => touches.to_vec(),
            None => ticket_touches(&ticket_snapshot(&ctx.home, ticket)?)?,
        };
        if let Some(workspace) = input.touches_workspace.filter(|_| touches.iter().any(|touch| has_worktree_touch_prefix(touch))) {
            let mut normalized = Vec::with_capacity(touches.len());
            for touch in &touches {
                match normalize_repo_path_in(touch, &ctx.home.root, workspace) {
                    Ok(path) => normalized.push(path.as_str().to_string()),
                    Err(RepoCoordError::Coordinate(reason)) => {
                        return Ok(StageScope { pathspec: Vec::new(), error: Some(format!("touches 좌표 정규화 실패 ({reason})")) })
                    }
                    Err(RepoCoordError::Engine(error)) => return Err(error),
                }
            }
            touches = normalized;
        }
        declared.extend(touches.iter().map(|touch| repo.join(touch)));
    }
    if input.include_engine_outputs {
        declared.extend(engine_written_paths(&ctx.home, ctx.env, ticket, log_file)?);
    }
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
            return Ok(StageScope {
                pathspec: Vec::new(),
                error: Some(format!("선언 경로의 staged 삭제를 관측하지 못했다 (git diff --cached rc={})", output.code)),
            });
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
    Ok(StageScope { pathspec, error: None })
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

    const SLOT: &str = "work/project_manager_1";

    fn ctx<'a>(kit: &'a Kit, git: &'a dyn GitRunner) -> Ctx<'a> {
        Ctx { home: kit.home.clone(), cwd: kit.root(), env: &kit.env, git, out: &kit.out, clock: &SystemClock }
    }

    fn ticket(kit: &Kit, id: &str, touches: &str) {
        write_file(&tickets_dir(&kit.home).join("claimed").join(format!("{id}-t.md")), &format!("---\nid: {id}\nstatus: claimed\ntouches: {touches}\n---\n\n# {id}\n"));
    }

    /// 실제 git 을 감싸 호출을 기록하고 `fail` 인자가 든 호출에는 128 로 답한다.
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

    fn input<'a>(repo: &'a Path, touches: Option<&'a [String]>, workspace: Option<&'a Path>, outputs: bool) -> ScopeInput<'a> {
        ScopeInput { repo, include_touches: touches.is_some(), include_engine_outputs: outputs, touches_workspace: workspace, touches }
    }

    /// `stage_scope_real_git_add_stages_untracked_new_round_file` — 추적 안 된 새 라운드 파일도 실제 `git add` 로 stage 된다.
    #[test]
    fn stage_scope_real_git_add_stages_untracked_new_round_file() {
        let kit = Kit::new();
        ticket(&kit, "T-0753", "[]");
        let round = kit.write(".project_manager/wiki/tickets/rounds/T-0753/01-developer.md", "dev round\n");
        let git = kit.git();
        let ctx = ctx(&kit, &git);
        let scope = stage_scope(&ctx, "T-0753", &kit.root().join("log.md"), &input(kit.root(), None, None, true)).unwrap();
        assert_eq!(scope.error, None);
        let round_rel = ".project_manager/wiki/tickets/rounds/T-0753/01-developer.md";
        assert!(scope.pathspec.contains(&round_rel.to_string()) && round.exists(), "{scope:?}");
        let mut args = vec!["add", "-A", "--"];
        args.extend(scope.pathspec.iter().map(String::as_str));
        kit.sh(kit.root(), &args);
        assert!(kit.sh(kit.root(), &["diff", "--cached", "--name-only"]).lines().any(|line| line == round_rel));
    }

    /// `task_stage_scope_rejects_root_or_absolute_before_real_git_stage`(2) — 슬롯 전체·절대 경로 상대부는 git 에 닿기 전에 스코프 오류다.
    #[test]
    fn task_stage_scope_rejects_root_or_absolute_before_real_git_stage() {
        for (touch, message) in [(format!("{SLOT}/."), "slot 전체"), (format!("{SLOT}//abs"), "절대경로")] {
            let kit = Kit::new();
            let workspace = kit.root().join(SLOT);
            kit.init(&workspace);
            write_file(&workspace.join("root-change.py"), "untracked\n");
            let git = recording(&kit, "-");
            let touches = vec![touch.clone()];
            let ctx = ctx(&kit, &git);
            let scope = stage_scope(&ctx, "T-0473", &kit.root().join("log.md"), &input(&workspace, Some(&touches), Some(&workspace), false)).unwrap();
            assert_eq!(scope.pathspec, Vec::<String>::new());
            let error = scope.error.unwrap();
            assert!(error.contains("좌표 정규화 실패") && error.contains(message), "{error}");
            assert!(git.calls.borrow().is_empty(), "{:?}", git.calls.borrow());
            assert_eq!(kit.sh(&workspace, &["diff", "--cached", "--name-only"]), "");
        }
    }

    /// `scope_stage_pathspec_survives_unmatched_path_in_real_git`(R4-03) — 없는 경로가 섞여도 실제 `git add` 가 죽지 않는다.
    #[test]
    fn scope_stage_pathspec_survives_unmatched_path_in_real_git() {
        let kit = Kit::new();
        kit.write("kept.md", "k\n");
        let raw = kit.run(kit.root(), &["add", "-A", "--", "kept.md", "never/existed.md"], &[]);
        assert_ne!(raw.code, 0, "필터 없는 add 는 죽는다(전제)");
        let git = kit.git();
        let ctx = ctx(&kit, &git);
        let touches = vec!["kept.md".to_string(), "never/existed.md".to_string()];
        let scope = stage_scope(&ctx, "T-0001", &kit.root().join("log.md"), &input(kit.root(), Some(&touches), None, false)).unwrap();
        assert_eq!(scope, StageScope { pathspec: vec!["kept.md".into()], error: None });
        kit.sh(kit.root(), &["add", "-A", "--", "kept.md"]);
        assert_eq!(kit.sh(kit.root(), &["diff", "--cached", "--name-only"]), "kept.md\n");
    }

    /// 서브모듈(중첩 git) 안 경로와 무시된 경로는 빠지고, 미리 `git rm` 한 선언 삭제는 커밋 pathspec 에 실린다.
    #[test]
    fn stage_scope_drops_nested_and_ignored_paths_and_keeps_staged_deletions() {
        let kit = Kit::new();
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
        let scope = stage_scope(&ctx, "T-0001", &kit.root().join("log.md"), &input(kit.root(), Some(&touches), None, false)).unwrap();
        assert_eq!(scope, StageScope { pathspec: vec!["keep.py".into(), "gone.py".into()], error: None });
    }

    /// staged 삭제 조회의 0 밖 종료 코드는 빈 pathspec 과 사유다(통과가 아니다).
    #[test]
    fn stage_scope_staged_deletion_query_failure_is_a_scope_error() {
        let kit = Kit::new();
        kit.write("keep.py", "k\n");
        kit.commit(kit.root(), "seed");
        let git = recording(&kit, "diff");
        let ctx = ctx(&kit, &git);
        let touches = vec!["src".to_string()];
        let scope = stage_scope(&ctx, "T-0001", &kit.root().join("log.md"), &input(kit.root(), Some(&touches), None, false)).unwrap();
        assert_eq!(scope, StageScope { pathspec: Vec::new(), error: Some("선언 경로의 staged 삭제를 관측하지 못했다 (git diff --cached rc=128)".into()) });
    }
}
