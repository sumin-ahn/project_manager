//! 추가 리뷰 범위 해소 (Python `app/reviewer_scope.py`): 절대 `--paths`·티켓 touches·엔진 저장소와 PM 홈의 관계에서 diff 뿌리를 하나로
//! 정하고, 검토 경로를 그 저장소의 pathspec 으로 바꾼다.
//!
//! 판정 차례와 거절 글은 Python 그대로다(설계 4장, 거절 글 6~11). 슬롯 폴더 안의 경로로 git 을 부르기 전에 R3-04 `slot_worktree` 를
//! 거친다: `.git` 없는 슬롯 폴더면 git 0회로 엔진 오류다(Python 은 git 이 위로 올라가 PM 홈을 diff 뿌리로 잡는다, D1). 후보 슬롯 판정의
//! git 실패는 "변경 없음" 대신 엔진 오류다(D2). 대여 기록의 `.git` 없는 후보는 R4-03 `registered_worktrees` 가 엔진 오류로 끝낸다(P4).

use crate::ctx::Ctx;
use crate::paths::{home_at, path_repo_root, resolve_from_process, slot_from_cwd, PathError, TargetRepoResolutionError};
use crate::review_diff::{slot_selection_bases, stage_has_diff};
use crate::worktree_pool::{slot_worktree, SlotOpError};
use pm_core::exit::{EngineError, PmError};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

fn refused(text: impl Into<String>) -> TargetRepoResolutionError {
    TargetRepoResolutionError(text.into())
}

/// 경로 해소 실패를 (거절, 엔진 오류)로 가른다.
fn split_path_error(error: PathError) -> Result<TargetRepoResolutionError, PmError> {
    match error {
        PathError::TargetRepo(refusal) => Ok(refusal),
        PathError::PmHome(other) => Err(EngineError::new("PmHomeResolutionError", other.0).into()),
        PathError::Engine(error) => Err(error.into()),
    }
}

fn slot_error(error: SlotOpError) -> PmError {
    match error {
        SlotOpError::Pm(error) => error,
        SlotOpError::Refused(refusal) => EngineError::new(refusal.type_name(), refusal.to_string()).into(),
    }
}

/// 슬롯 확인(설계 4.3절) — 경로가 `<PM 홈>/work/<이름>` 아래면 `slot_worktree` 를 PM 홈으로 부른다. `.git` 없는 슬롯 폴더는 엔진 오류다.
fn check_slot(pm_home_ctx: &Ctx, path: &Path) -> Result<(), PmError> {
    if let Some(slot) = slot_from_cwd(&pm_home_ctx.home, path)? {
        slot_worktree(pm_home_ctx, &slot).map_err(slot_error)?;
    }
    Ok(())
}

/// `_ticket_worktree_candidates` — PM 홈 좌표 touches 가 가리키는 후보(정렬, 겹침 없음).
fn ticket_worktree_candidates(pm_home_ctx: &Ctx, pm_home: &Path, touches: &[String], candidates: &[PathBuf])
    -> Result<Vec<PathBuf>, PmError> {
    let mut selected = BTreeSet::new();
    for raw in touches {
        let path = Path::new(raw);
        let absolute = resolve_from_process(&if path.is_absolute() { path.to_path_buf() } else { pm_home.join(path) })?;
        check_slot(pm_home_ctx, &absolute)?;
        for candidate in candidates {
            if absolute.starts_with(candidate) {
                selected.insert(candidate.clone());
            }
        }
    }
    Ok(selected.into_iter().collect())
}

fn other_slot_refusal(engine: &Path, touches: &Path) -> TargetRepoResolutionError {
    refused(format!(
        "ticket touches가 실행 엔진 worktree와 다른 등록 worktree를 가리킵니다: engine={} touches={}",
        crate::paths::display(engine),
        crate::paths::display(touches)
    ))
}

/// `_resolve_diff_root(home, engine_repo, paths=, base=, ticket_selected=)` — diff 뿌리를 하나로 정한다(설계 4.1절 2). 거절은 안쪽 값,
/// git·파일·슬롯 실패는 바깥 오류다.
pub fn resolve_diff_root(
    ctx: &Ctx,
    pm_home: &Path,
    engine_repo: &Path,
    paths: &[String],
    base: &str,
    ticket_selected: bool,
) -> Result<Result<PathBuf, TargetRepoResolutionError>, PmError> {
    let pm_home_ctx = Ctx { home: home_at(pm_home, None, None)?, cwd: ctx.cwd, env: ctx.env, git: ctx.git, out: ctx.out, clock: ctx.clock };
    let engine = resolve_from_process(engine_repo)?;
    let pm_home_resolved = resolve_from_process(pm_home)?;
    let mut absolute_roots = BTreeSet::new();
    for raw in paths.iter().filter(|raw| Path::new(raw).is_absolute()) {
        let resolved = resolve_from_process(Path::new(raw))?;
        check_slot(&pm_home_ctx, &resolved)?;
        if let Some(root) = path_repo_root(ctx.git, &resolved)? {
            absolute_roots.insert(root);
        }
    }
    if absolute_roots.len() > 1 {
        return Ok(Err(refused("--paths가 여러 git repo를 가리킵니다 — 추가 리뷰 1회는 diff 대상 저장소 하나만 허용합니다.")));
    }
    let registered = || crate::lease_store::registered_worktrees(pm_home);
    if let Some(root) = absolute_roots.into_iter().next() {
        let selected = resolve_from_process(&root)?;
        if !ticket_selected {
            return Ok(Ok(selected));
        }
        let candidates = match registered() {
            Ok(candidates) => candidates,
            Err(error) => return split_path_error(error).map(Err),
        };
        if engine != pm_home_resolved && candidates.contains(&selected) && selected != engine {
            return Ok(Err(other_slot_refusal(&engine, &selected)));
        }
        return Ok(Ok(selected));
    }
    let candidates = match registered() {
        Ok(candidates) => candidates,
        Err(error) => return split_path_error(error).map(Err),
    };
    if ticket_selected && !candidates.is_empty() {
        let selected = ticket_worktree_candidates(&pm_home_ctx, pm_home, paths, &candidates)?;
        if selected.len() == 1 {
            if engine != pm_home_resolved && selected[0] != engine {
                return Ok(Err(other_slot_refusal(&engine, &selected[0])));
            }
            return Ok(Ok(selected[0].clone()));
        }
        if selected.len() > 1 {
            return Ok(Err(refused("ticket touches가 여러 등록 worktree를 가리킵니다 — diff 대상 저장소가 모호합니다.")));
        }
    }
    if engine != pm_home_resolved || candidates.is_empty() {
        return Ok(Ok(engine));
    }
    let mut changed: Vec<PathBuf> = Vec::new();
    for stage_base in slot_selection_bases(base) {
        changed.clear();
        for candidate in &candidates {
            if stage_has_diff(ctx.git, candidate, stage_base, paths)? {
                changed.push(candidate.clone());
            }
        }
        if !changed.is_empty() {
            break;
        }
    }
    if changed.len() == 1 {
        return Ok(Ok(changed.remove(0)));
    }
    if candidates.len() == 1 {
        return Ok(Ok(candidates[0].clone()));
    }
    let listed = if changed.is_empty() { &candidates } else { &changed };
    let detail = listed.iter().map(|path| crate::paths::display(path)).collect::<Vec<_>>().join(", ");
    let detail = if detail.is_empty() { "(후보 0)".to_string() } else { detail };
    Ok(Err(refused(format!(
        "명시 경로에서 diff worktree를 하나로 해소할 수 없습니다. ticket touches에 등록 슬롯 경로를 포함하거나 절대 --paths를 사용하세요: {detail}\n  · 변경을 이미 \
         커밋했다면 `--base <공통 base ref>`로 기준 커밋을 명시하세요 — 직전 커밋 한 칸(HEAD~1..HEAD)은 아무 것도 안 한 슬롯도 공유 base 의 마지막 \
         커밋으로 걸리므로 슬롯 소유 근거로 쓰지 않습니다."
    ))))
}

/// Python `PurePath(raw).as_posix()`(상대 경로) — 빈 마디와 `.` 마디를 빼고 `/` 로 잇는다. 남는 것이 없으면 `.`.
fn pure_posix(path: &Path) -> String {
    let parts: Vec<String> = path
        .components()
        .filter_map(|component| match component {
            Component::CurDir => None,
            other => Some(other.as_os_str().to_string_lossy().into_owned()),
        })
        .collect();
    if parts.is_empty() { ".".to_string() } else { parts.join("/") }
}

/// `absolute` 가 `root` 아래면 그 상대 경로(`.` 포함)의 posix 글.
fn relative_posix(absolute: &Path, root: &Path) -> Option<String> {
    absolute.strip_prefix(root).ok().map(pure_posix)
}

/// `_normalize_review_paths(home, paths, diff_root=, ticket_selected=)` — 절대 경로는 diff 뿌리 기준 상대(밖이면 거절), 티켓 선택의 상대
/// 경로는 PM 홈 기준으로 풀어 diff 뿌리 기준 상대(안 되면 저장소 상대로 둔다), 그 밖은 그대로. 0개면 거절, 겹침은 첫 자리만.
pub fn normalize_review_paths(pm_home: &Path, paths: &[String], diff_root: &Path, ticket_selected: bool)
    -> Result<Result<Vec<String>, TargetRepoResolutionError>, EngineError> {
    let mut normalized: Vec<String> = Vec::new();
    for raw in paths {
        let path = Path::new(raw);
        let value = if path.is_absolute() {
            match relative_posix(&resolve_from_process(path)?, diff_root) {
                Some(value) => value,
                None => {
                    return Ok(Err(refused(format!(
                        "검토 경로가 해소된 diff worktree 밖입니다: {raw} (diff={})",
                        crate::paths::display(diff_root)
                    ))));
                }
            }
        } else if ticket_selected {
            relative_posix(&resolve_from_process(&pm_home.join(path))?, diff_root).unwrap_or_else(|| pure_posix(path))
        } else {
            pure_posix(path)
        };
        if !value.is_empty() && !normalized.contains(&value) {
            normalized.push(value);
        }
    }
    if normalized.is_empty() {
        return Ok(Err(refused("검토 경로가 0개로 해소됐습니다.")));
    }
    Ok(Ok(normalized))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::scripted::Intercept;
    use crate::git::RealGit;
    use crate::harness::delegate_fixture::Fixture;
    use crate::review_diff::tests::git_ok;

    /// 측정 C 꼴 홈 — PM 홈 git 저장소, 대여한 슬롯 둘(따로 만든 저장소), 대여 기록에 있고 `.git` 이 없는 슬롯 하나는 선택.
    struct ScopeHome {
        fixture: Fixture,
        pm_home: PathBuf,
    }

    impl ScopeHome {
        fn new(slots: &[&str]) -> ScopeHome {
            let fixture = Fixture::new();
            let pm_home = fixture.root().to_path_buf();
            let git = RealGit::new(&fixture.env).unwrap();
            std::fs::write(pm_home.join(".gitignore"), ".project_manager/.local/\nwork/\n").unwrap();
            git_ok(&git, &pm_home, &["init", "-q"]);
            git_ok(&git, &pm_home, &["add", "-A"]);
            git_ok(&git, &pm_home, &["commit", "-q", "-m", "home"]);
            let mut rows = Vec::new();
            for slot in slots {
                let path = pm_home.join("work").join(slot);
                std::fs::create_dir_all(&path).unwrap();
                git_ok(&git, &path, &["init", "-q"]);
                std::fs::write(path.join("a.txt"), "a\n").unwrap();
                git_ok(&git, &path, &["add", "-A"]);
                git_ok(&git, &path, &["commit", "-q", "-m", "slot"]);
                rows.push(format!("{{\"slot\": \"work/{slot}\", \"state\": \"leased\"}}"));
            }
            std::fs::write(pm_home.join(".project_manager/.local/worktree-leases.json"), format!("{{\"leases\": [{}]}}", rows.join(", "))).unwrap();
            ScopeHome { fixture, pm_home }
        }

        fn slot(&self, name: &str) -> PathBuf {
            self.pm_home.join("work").join(name)
        }

        fn resolve(&self, git: &dyn crate::git::GitRunner, engine: &Path, paths: &[&str], base: &str, ticket: bool)
            -> Result<Result<PathBuf, TargetRepoResolutionError>, PmError> {
            let ctx = Ctx { git, ..self.fixture.ctx(git) };
            let owned: Vec<String> = paths.iter().map(|path| path.to_string()).collect();
            resolve_diff_root(&ctx, &self.pm_home, engine, &owned, base, ticket)
        }

        fn ok(&self, engine: &Path, paths: &[&str], base: &str, ticket: bool) -> PathBuf {
            let git = RealGit::new(&self.fixture.env).unwrap();
            self.resolve(&git, engine, paths, base, ticket).unwrap().unwrap()
        }

        fn refusal(&self, engine: &Path, paths: &[&str], base: &str, ticket: bool) -> String {
            let git = RealGit::new(&self.fixture.env).unwrap();
            self.resolve(&git, engine, paths, base, ticket).unwrap().unwrap_err().0
        }
    }

    fn text(path: &Path) -> String {
        crate::paths::display(path)
    }

    /// 절대 `--paths` — 비티켓은 그 저장소 뿌리, 두 저장소면 거절 6.
    #[test]
    fn absolute_paths_pick_one_repository() {
        let home = ScopeHome::new(&["code_1", "code_2"]);
        let one = text(&home.slot("code_1").join("a.txt"));
        assert_eq!(home.ok(&home.pm_home, &[&one], "HEAD", false), home.slot("code_1"));
        let two = text(&home.slot("code_2").join("a.txt"));
        assert_eq!(home.refusal(&home.pm_home, &[&one, &two], "HEAD", false), "--paths가 여러 git repo를 가리킵니다 — 추가 리뷰 1회는 diff 대상 저장소 하나만 허용합니다.");
    }

    /// Python `test_ticket_touching_other_registered_slot_names_anchor_mismatch` — 엔진이 슬롯이고 touches 가 다른 슬롯이면 거절 7(touches·절대 경로 둘 다).
    #[test]
    fn ticket_touching_other_registered_slot_names_anchor_mismatch() {
        let home = ScopeHome::new(&["slot", "second"]);
        let refusal = home.refusal(&home.slot("second"), &["work/slot/src"], "HEAD", true);
        assert_eq!(refusal, format!("ticket touches가 실행 엔진 worktree와 다른 등록 worktree를 가리킵니다: engine={} touches={}", text(&home.slot("second")), text(&home.slot("slot"))));
        let absolute = text(&home.slot("slot").join("a.txt"));
        assert!(home.refusal(&home.slot("second"), &[&absolute], "HEAD", true).starts_with("ticket touches가 실행 엔진 worktree와 다른"));
        assert_eq!(home.ok(&home.slot("slot"), &["work/slot/src"], "HEAD", true), home.slot("slot"));
    }

    /// touches — 한 슬롯이면 그 슬롯, 두 슬롯이면 거절 8.
    #[test]
    fn ticket_touches_select_the_slot() {
        let home = ScopeHome::new(&["code_1", "code_2"]);
        assert_eq!(home.ok(&home.pm_home, &["work/code_1/a.txt", "README.md"], "HEAD", true), home.slot("code_1"));
        assert_eq!(
            home.refusal(&home.pm_home, &["work/code_1/a.txt", "work/code_2/a.txt"], "HEAD", true),
            "ticket touches가 여러 등록 worktree를 가리킵니다 — diff 대상 저장소가 모호합니다."
        );
    }

    /// 엔진 저장소가 PM 홈이 아니면 엔진 저장소, 후보가 없으면 엔진 저장소.
    #[test]
    fn engine_repository_and_no_candidates() {
        let home = ScopeHome::new(&["code_1", "code_2"]);
        assert_eq!(home.ok(&home.slot("code_2"), &["src/"], "HEAD", false), home.slot("code_2"));
        let bare = ScopeHome::new(&[]);
        assert_eq!(bare.ok(&bare.pm_home, &["src/"], "HEAD", false), bare.pm_home);
    }

    /// 후보 판정 — 바뀐 후보 하나, 후보 하나, 바뀐 것 없는 후보 둘(거절 9, 후보 목록과 `--base` 안내).
    #[test]
    fn changed_candidate_selection() {
        let home = ScopeHome::new(&["code_1", "code_2"]);
        let none = home.refusal(&home.pm_home, &["a.txt"], "HEAD", false);
        assert_eq!(
            none,
            format!(
                "명시 경로에서 diff worktree를 하나로 해소할 수 없습니다. ticket touches에 등록 슬롯 경로를 포함하거나 절대 --paths를 사용하세요: {}, {}\n  · 변경을 이미 커밋했다면 `--base <공통 base ref>`로 기준 커밋을 명시하세요 — 직전 커밋 한 칸(HEAD~1..HEAD)은 아무 것도 안 한 슬롯도 공유 base 의 마지막 커밋으로 걸리므로 슬롯 소유 근거로 쓰지 않습니다.",
                text(&home.slot("code_1")),
                text(&home.slot("code_2"))
            )
        );
        std::fs::write(home.slot("code_2").join("a.txt"), "changed\n").unwrap();
        assert_eq!(home.ok(&home.pm_home, &["a.txt"], "HEAD", false), home.slot("code_2"));
        let single = ScopeHome::new(&["only"]);
        assert_eq!(single.ok(&single.pm_home, &["a.txt"], "HEAD", false), single.slot("only"));
    }

    /// D2: 후보 판정의 git 실패(없는 base)는 거절 글로 가리지 않고 엔진 오류다.
    #[test]
    fn candidate_git_failure_is_an_engine_error() {
        let home = ScopeHome::new(&["code_1", "code_2"]);
        let git = RealGit::new(&home.fixture.env).unwrap();
        let Err(PmError::Engine(error)) = home.resolve(&git, &home.pm_home, &["a.txt"], "missing-base", false) else { panic!("엔진 오류여야 한다") };
        assert_eq!(error.kind, "RuntimeError");
        assert!(error.detail.starts_with("git diff 실패 (rc=128): "), "{}", error.detail);
    }

    /// D1: `.git` 없는 슬롯 폴더 안의 절대 경로·touches 는 git 0회로 엔진 오류다(Python 은 PM 홈을 diff 뿌리로 잡는다). 없는 슬롯 폴더는
    /// 그 갈래 밖이다.
    #[test]
    fn slot_without_git_is_an_engine_error_without_git_calls() {
        let home = ScopeHome::new(&["code_1"]);
        let broken = home.slot("code_3");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(broken.join("x.txt"), "x\n").unwrap();
        let rows = "{\"leases\": [{\"slot\": \"work/code_1\", \"state\": \"leased\"}, {\"slot\": \"work/code_3\", \"state\": \"leased\"}]}";
        std::fs::write(home.pm_home.join(".project_manager/.local/worktree-leases.json"), rows).unwrap();
        let real = RealGit::new(&home.fixture.env).unwrap();
        for (paths, ticket) in [(vec![text(&broken.join("x.txt"))], false), (vec!["work/code_3/x.txt".to_string()], true)] {
            let recording = Intercept::new(&real);
            let borrowed: Vec<&str> = paths.iter().map(String::as_str).collect();
            let Err(PmError::Engine(error)) = home.resolve(&recording, &home.pm_home, &borrowed, "HEAD", ticket) else { panic!("엔진 오류여야 한다: {paths:?}") };
            assert_eq!(error.kind, "RuntimeError");
            assert!(error.detail.starts_with("슬롯 'work/code_3' 의 폴더 "), "{}", error.detail);
            assert_eq!(recording.calls.borrow().len(), 0, "git 0회");
        }
        std::fs::write(home.pm_home.join(".project_manager/.local/worktree-leases.json"), "{\"leases\": [{\"slot\": \"work/code_1\"}]}").unwrap();
        assert_eq!(home.ok(&home.pm_home, &["work/code_9/x.txt"], "HEAD", true), home.slot("code_1"), "폴더가 없는 슬롯은 확인 밖이고 후보 판정으로 간다");
    }

    /// 검토 경로 — 절대 경로 밖이면 거절 10, 0개면 거절 11, 겹침은 첫 자리만, 티켓 상대 경로는 PM 홈 기준.
    #[test]
    fn review_paths_are_normalized_against_the_diff_root() {
        let home = ScopeHome::new(&["slot"]);
        let slot = home.slot("slot");
        let normalize = |paths: &[&str], ticket| {
            let owned: Vec<String> = paths.iter().map(|path| path.to_string()).collect();
            normalize_review_paths(&home.pm_home, &owned, &slot, ticket).unwrap()
        };
        assert_eq!(normalize(&["./src//a.py", "src/a.py", "b/"], false).unwrap(), ["src/a.py", "b"]);
        assert_eq!(normalize(&["work/slot/src", "legacy/x.py"], true).unwrap(), ["src", "legacy/x.py"]);
        let outside = text(&home.pm_home.join("README.md"));
        assert_eq!(normalize(&[&outside], false).unwrap_err().0, format!("검토 경로가 해소된 diff worktree 밖입니다: {outside} (diff={})", text(&slot)));
        assert_eq!(normalize(&[], false).unwrap_err().0, "검토 경로가 0개로 해소됐습니다.");
    }

    /// Python `test_repository_root_is_a_valid_review_pathspec` — 저장소 뿌리는 `.` 이다.
    #[test]
    fn repository_root_is_a_valid_review_pathspec() {
        let home = ScopeHome::new(&["slot"]);
        let slot = home.slot("slot");
        let normalize = |paths: Vec<String>, ticket| normalize_review_paths(&home.pm_home, &paths, &slot, ticket).unwrap().unwrap();
        assert_eq!(normalize(vec![".".into()], false), ["."]);
        assert_eq!(normalize(vec![text(&slot)], false), ["."]);
        assert_eq!(normalize(vec!["work/slot".into()], true), ["."]);
    }
}
