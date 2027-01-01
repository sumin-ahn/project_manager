//! 검증 방법 해소·대상 트리 판정·실행 (Python `app/verification.py`).
//!
//! 검증 값은 슬롯(대여 행 `verify`) 다음 저장소(`areas.md` 의 `verify` 칸) 차례로 읽고 판정 규칙은 `pm_core::verify_rules` 하나다.
//! 대상 트리는 대여 행이 있는 슬롯 폴더이거나 PM 홈이다. 실행은 `shell_run` 의 셸 실행이다.

use crate::areas_store::{repo_verify, self_repo_git, HomeGitError};
use crate::ctx::Ctx;
use crate::paths::{display, resolve_lenient, slot_path};
use crate::pool_store::{read_lease, read_leases, with_lease_lock};
use crate::stores::areas_rows;
use crate::worktree_git::discover_bares;
use crate::worktree_pool::{SlotOpError, SlotRefusal};
use pm_core::areas_rules::row_get;
use pm_core::exit::EngineError;
use pm_core::slot_git_rules::git_remote_identity;
use pm_core::ticket_access::AreaRow;
use pm_core::verify_rules::{effective, Layer, Resolved, VerifyNotationError};
use pm_core::worktree_records::Lease;
use pm_pycompat::pyfmt::py_strip;
use std::path::Path;

/// 폴더가 검증 대상 트리로 판정되지 않는다(대여 행 없는 폴더, 맞는 저장소 행이 둘 이상). 표시 글은 Python 과 같다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyTargetError(pub String);

impl VerifyTargetError {
    pub const TYPE_NAME: &'static str = "VerifyTargetError";
}

impl std::fmt::Display for VerifyTargetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// 검증 대상 — 저장소 이름과 슬롯(PM 홈이면 None).
pub type VerifyTarget = (String, Option<String>);

/// `resolve(home, repo, slot)` — 그 저장소(와 슬롯)의 적용 검증 값과 출처. 슬롯 행이 없으면 `KeyError`, 표기 오류는 위치를 붙인
/// `VerifyNotationError`.
pub fn resolve(ctx: &Ctx, repo: &str, slot: Option<&str>) -> Result<Resolved, SlotOpError> {
    let repo_text = repo_verify(&ctx.home, repo)?;
    let resolved = match slot {
        Some(slot) => {
            let Some(lease) = read_lease(&ctx.home, slot)? else {
                return Err(SlotRefusal::NoLease(slot.to_string()).into());
            };
            effective_for(&lease, repo_text.as_deref())
        }
        None => effective(None, repo_text.as_deref()).map_err(|error| error.with_target(repo)),
    };
    resolved.map_err(|error| SlotRefusal::VerifyNotation(error).into())
}

/// `effective_for(lease, repo_text)` — 행 하나와 그 저장소 글의 적용 값. 틀린 값에는 층에 따라 슬롯이나 저장소 위치를 붙인다.
pub fn effective_for(lease: &Lease, repo_text: Option<&str>) -> Result<Resolved, VerifyNotationError> {
    effective(lease.verify.as_deref(), repo_text).map_err(|error| {
        let target = if error.layer == Layer::Slot { lease.slot.clone() } else { lease.repo.clone() };
        error.with_target(&target)
    })
}

/// 원격 주소의 정체(Python `_git_remote_identity` 의 `ValueError` 는 엔진 오류).
fn identity(value: &str) -> Result<pm_core::slot_git_rules::RemoteIdentity, EngineError> {
    git_remote_identity(value).map_err(|detail| EngineError::new("값 오류", detail))
}

/// `home_rows(home)` — 이 PM 홈과 같은 저장소(git 좌표)를 가리키는 `areas.md` 행 이름(bare 가 있으면 bare 이름으로 좁힌다). 홈이
/// git 저장소가 아니거나 자기 저장소의 최상위가 아니면 빈 목록이다(Python `self_repo_git` 의 None).
pub fn home_rows(ctx: &Ctx) -> Result<Vec<String>, SlotOpError> {
    let mut matched = home_row_names(ctx, &areas_rows(&ctx.home)?)?;
    let bares: Vec<String> = discover_bares(&ctx.home)?.into_iter().map(|(name, _)| name).collect();
    if !bares.is_empty() {
        matched.retain(|name| bares.contains(name));
    }
    Ok(matched)
}

/// 이 PM 홈과 같은 저장소를 가리키는 행의 이름(bare 로 좁히지 않는다. 다른 저장소만 bare 로 등록한 홈도 자기 행을 가진다).
pub fn home_row_names(ctx: &Ctx, rows: &[AreaRow]) -> Result<Vec<String>, SlotOpError> {
    let coordinate = match self_repo_git(ctx.git, &ctx.home) {
        Ok(coordinate) => coordinate,
        Err(HomeGitError::NotRepository { .. } | HomeGitError::NotTop { .. }) => return Ok(Vec::new()),
        Err(error) => return Err(pm_core::exit::PmError::from(error).into()),
    };
    let home_identity = identity(&coordinate)?;
    let mut matched = Vec::new();
    for row in rows {
        let git = row_get(row, "git").unwrap_or_default();
        if !py_strip(git).is_empty() && identity(git)? == home_identity {
            matched.push(row_get(row, "repo").unwrap_or_default().to_string());
        }
    }
    Ok(matched)
}

/// `_home_target(home)` — PM 홈이 담은 등록 저장소. 맞는 행이 하나면 `(행 이름, None)`, 없으면 None, 둘 이상이면 거절(좌표 값은 글에
/// 싣지 않는다).
fn home_target(ctx: &Ctx) -> Result<Result<Option<VerifyTarget>, VerifyTargetError>, SlotOpError> {
    let matched = home_rows(ctx)?;
    match matched.len() {
        0 => Ok(Ok(None)),
        1 => Ok(Ok(Some((matched[0].clone(), None)))),
        _ => Ok(Err(VerifyTargetError(format!(
            "PM 홈 git 좌표와 같은 저장소를 가리키는 areas.md 행이 둘 이상이다: {}. 어느 저장소 값으로 검증할지 정할 수 없다 — 한 행만 남긴다.",
            matched.join(", ")
        )))),
    }
}

/// `tree_target(home, tree)` — 폴더 `tree`(절대 경로)의 검증 대상. 대여 행 폴더면 `(repo, slot)`, PM 홈이면 `home_target`, 그 밖은
/// 거절. 경로는 링크를 풀어 견준다(Python `Path.resolve`). 대여 기록은 대여 잠금 안에서 엄격히 읽는다(손상은 엔진 오류).
pub fn tree_target(ctx: &Ctx, tree: &Path) -> Result<Result<Option<VerifyTarget>, VerifyTargetError>, SlotOpError> {
    let target = resolve_lenient(tree)?;
    if target == resolve_lenient(&ctx.home.root)? {
        return home_target(ctx);
    }
    let leases = with_lease_lock(&ctx.home, || Ok(read_leases(&ctx.home).map_err(EngineError::from)?))?;
    for lease in leases {
        if resolve_lenient(&slot_path(&ctx.home, &lease.slot))? == target {
            return Ok(Ok(Some((lease.repo, Some(lease.slot)))));
        }
    }
    Ok(Err(VerifyTargetError(format!(
        "{} 는 검증 대상 트리가 아니다 — 대여 행이 있는 슬롯 폴더(work/<repo>_<N>)나 PM 홈에서 실행한다.",
        display(&target)
    ))))
}

/// `run(home, tree, command)` — 대상 트리에서 셸로 실행하고 종료 값을 돌려준다. 출력은 물려준 표준 출력·오류로 바로 흐른다.
pub fn run(ctx: &Ctx, tree: &Path, command: &str) -> Result<i64, EngineError> {
    crate::shell_run::run_inherited(ctx, tree, command)
}

#[cfg(test)]
mod tests {
    //! Python `test_verification.py` 의 이 모듈 몫 6개(설계 시험 대응표)와 `home_rows`, 대상 트리 판정.
    use super::*;
    use crate::paths::areas_file;
    use crate::worktree_pool::fake::*;
    use pm_core::verify_rules::VerifyValue;

    fn areas(home: &PoolHome, rows: &str) {
        std::fs::write(areas_file(&home.home).unwrap(), format!("| repo | git | base | verify |\n|---|---|---|---|\n{rows}")).unwrap();
    }

    #[test]
    fn resolve_two_layers() {
        let home = PoolHome::new();
        areas(&home, "| R | x.git | main | command: make repo |\n");
        home.seed(&[Lease { verify: Some("command: make slot".into()), ..lease("work/R_1", "R", "", "idle") }, lease("work/R_2", "R", "", "idle")]);
        let git = FakeGit::new();
        let ctx = home.ctx(&git);
        assert_eq!(resolve(&ctx, "R", Some("work/R_1")).unwrap().value, Some(VerifyValue::Command("make slot".into())));
        let inherited = resolve(&ctx, "R", Some("work/R_2")).unwrap();
        assert_eq!((inherited.value, inherited.source), (Some(VerifyValue::Command("make repo".into())), Some(Layer::Repo)));
        assert_eq!(resolve(&ctx, "R", None).unwrap().value, Some(VerifyValue::Command("make repo".into())));
    }

    #[test]
    fn resolve_slot_none_hides_the_repo_command() {
        let home = PoolHome::new();
        areas(&home, "| R | x.git | main | command: make repo |\n");
        home.seed(&[Lease { verify: Some("none".into()), ..lease("work/R_1", "R", "", "idle") }]);
        let git = FakeGit::new();
        let resolved = resolve(&home.ctx(&git), "R", Some("work/R_1")).unwrap();
        assert_eq!((resolved.value, resolved.source), (Some(VerifyValue::None), Some(Layer::Slot)));
    }

    #[test]
    fn resolve_missing_lease_is_a_key_error_and_bad_values_name_their_place() {
        let home = PoolHome::new();
        areas(&home, "| R | x.git | main | bogus |\n");
        home.seed(&[Lease { verify: Some("bogus".into()), ..lease("work/R_1", "R", "", "idle") }]);
        let git = FakeGit::new();
        let ctx = home.ctx(&git);
        let missing = resolve(&ctx, "R", Some("work/R_9")).unwrap_err();
        let refusal = missing.refusal().unwrap();
        assert_eq!((refusal.type_name(), refusal.to_string().as_str()), ("키 없음", "'work/R_9'"));
        let SlotRefusal::VerifyNotation(slot_error) = resolve(&ctx, "R", Some("work/R_1")).unwrap_err().refusal().unwrap().clone_notation() else { unreachable!() };
        assert_eq!(slot_error.target.as_deref(), Some("work/R_1"));
        let SlotRefusal::VerifyNotation(repo_error) = resolve(&ctx, "R", None).unwrap_err().refusal().unwrap().clone_notation() else { unreachable!() };
        assert_eq!(repo_error.target.as_deref(), Some("R"));
    }

    /// Python `test_resolve_does_not_read_the_old_names`: 옛 저장 이름(`areas.md` 의 `test_cmd` 칸, 대여 행 `test_cmd`, local.conf
    /// `test.cmd`)은 읽지 않는다.
    #[test]
    fn resolve_does_not_read_the_old_names() {
        let home = PoolHome::new();
        std::fs::write(
            areas_file(&home.home).unwrap(),
            "| repo | prefix | git | test_cmd | owner | base | protected | area_owner |\n|---|---|---|---|---|---|---|---|\n| app |  | g | make old | me | main |  | me |\n",
        )
        .unwrap();
        std::fs::write(home.root().join(".project_manager/local.conf"), "test.cmd=make conf\n").unwrap();
        let old = Lease { extra: vec![("test_cmd".to_string(), pm_pycompat::pyjson::JValue::Str("make lease".into()))], ..lease("work/app_1", "app", "", "idle") };
        home.seed(&[old]);
        let git = FakeGit::new();
        let resolved = resolve(&home.ctx(&git), "app", Some("work/app_1")).unwrap();
        assert_eq!((resolved.value, resolved.source), (None, None));
    }

    /// 홈이 git 저장소가 아니면 빈 목록(Python `self_repo_git` 의 None). 원격 없는 홈은 홈 경로가 좌표다.
    #[test]
    fn home_rows_follow_home_coordinate() {
        let home = PoolHome::new();
        let not_repo = FakeGit::new().on(|args| (args == ["rev-parse", "--show-toplevel"]).then(|| ok(128, "")));
        assert_eq!(home_rows(&home.ctx(&not_repo)).unwrap(), Vec::<String>::new());
        let root = crate::paths::display(home.root());
        areas(&home, &format!("| R | {root} | main | |\n| Q | other.git | main | |\n"));
        std::fs::remove_dir_all(home.root().join(".repos/R.git")).unwrap();
        let top = format!("{root}\n");
        let no_origin = FakeGit::new()
            .on(move |args| (args == ["rev-parse", "--show-toplevel"]).then(|| ok(0, &top)))
            .on(|args| (args == ["remote", "get-url", "origin"]).then(|| ok(2, "")));
        assert_eq!(home_rows(&home.ctx(&no_origin)).unwrap(), ["R"]);
    }

    // ── tree_target — Python `test_verification.py` 의 PM 홈 형상·슬롯 폴더 시험 ──

    /// git 최상위가 홈이고 원격이 `origin`(None 이면 원격 없음: 원격 목록이 비고 주소는 2 로 끝난다)인 가짜 git.
    fn home_git(home: &PoolHome, origin: Option<&'static str>) -> FakeGit {
        let top = format!("{}\n", crate::paths::display(home.root()));
        FakeGit::new()
            .on(move |args| (args == ["rev-parse", "--show-toplevel"]).then(|| ok(0, &top)))
            .on(move |args| (args == ["remote"]).then(|| ok(0, if origin.is_some() { "origin\n" } else { "" })))
            .on(move |args| (args == ["remote", "get-url", "origin"]).then(|| origin.map_or_else(|| ok(2, ""), |origin| ok(0, &format!("{origin}\n")))))
    }

    fn rows(home: &PoolHome, rows: &[(&str, &str)]) {
        let body: String = rows.iter().map(|(repo, git)| format!("| {repo} | {git} | main | |\n")).collect();
        areas(home, &body);
    }

    fn only_bares(home: &PoolHome, names: &[&str]) {
        std::fs::remove_dir_all(home.root().join(".repos")).unwrap();
        for name in names {
            std::fs::create_dir_all(home.root().join(".repos").join(format!("{name}.git"))).unwrap();
        }
    }

    fn target(home: &PoolHome, git: &FakeGit, tree: &Path) -> Result<Option<VerifyTarget>, VerifyTargetError> {
        tree_target(&home.ctx(git), tree).unwrap()
    }

    /// 폴더 이름과 제품 행 이름이 같아도 폴더 이름으로 맞추지 않는다.
    #[test]
    fn tree_target_split_home_like_this_pm_home_is_not_a_target() {
        let home = PoolHome::new();
        rows(&home, &[("project_manager", "git@github.com:me/project_manager.git")]);
        only_bares(&home, &["project_manager"]);
        let git = home_git(&home, Some("git@github.com:me/project_manager_dev.git"));
        assert_eq!(target(&home, &git, home.root()), Ok(None));
    }

    #[test]
    fn tree_target_split_home_with_own_row_is_not_a_target() {
        let home = PoolHome::new();
        rows(&home, &[("home", "git@h:me/home.git"), ("app", "git@h:me/app.git")]);
        only_bares(&home, &["app"]);
        let git = home_git(&home, Some("git@h:me/home.git"));
        assert_eq!(target(&home, &git, home.root()), Ok(None));
    }

    #[test]
    fn tree_target_embedded_home_with_slots_is_its_own_row() {
        let home = PoolHome::new();
        rows(&home, &[("home", "git@h:me/home.git")]);
        only_bares(&home, &["home"]);
        let git = home_git(&home, Some("git@h:me/home.git"));
        assert_eq!(target(&home, &git, home.root()), Ok(Some(("home".into(), None))));
    }

    #[test]
    fn tree_target_embedded_home_without_slots_or_origin_matches_its_path() {
        let home = PoolHome::new();
        let root = crate::paths::display(home.root());
        rows(&home, &[("home", &root)]);
        only_bares(&home, &[]);
        let git = home_git(&home, None);
        assert_eq!(target(&home, &git, home.root()), Ok(Some(("home".into(), None))));
    }

    #[test]
    fn tree_target_split_home_before_the_first_repo_is_its_own_row() {
        let home = PoolHome::new();
        rows(&home, &[("home", "https://h.example/me/home.git")]);
        only_bares(&home, &[]);
        let git = home_git(&home, Some("https://h.example/me/home.git"));
        assert_eq!(target(&home, &git, home.root()), Ok(Some(("home".into(), None))));
    }

    /// 같은 저장소를 가리키는 행 둘은 거절이고 글에 좌표 값을 싣지 않는다.
    #[test]
    fn tree_target_two_rows_naming_the_same_repository_stop() {
        let home = PoolHome::new();
        rows(&home, &[("home", "git@host:me/home.git"), ("mirror", "https://host/me/home")]);
        only_bares(&home, &[]);
        let git = home_git(&home, Some("ssh://git@host:22/me/home"));
        let error = target(&home, &git, home.root()).unwrap_err();
        assert!(error.0.contains("home") && error.0.contains("mirror") && !error.0.contains("ssh://"), "{}", error.0);
    }

    /// 브랜치 없는 HEAD 도 판정한다(최상위·원격만 읽고 브랜치를 묻지 않는다).
    #[test]
    fn tree_target_branchless_home_head_is_still_judged() {
        let home = PoolHome::new();
        rows(&home, &[("home", "git@h:me/home.git")]);
        only_bares(&home, &[]);
        let git = home_git(&home, Some("git@h:me/home.git"));
        assert_eq!(target(&home, &git, home.root()), Ok(Some(("home".into(), None))));
        assert!(!git.did(&["symbolic-ref"]) && !git.did(&["branch"]));
    }

    #[test]
    fn tree_target_home_that_is_not_a_git_top_is_not_a_target() {
        let home = PoolHome::new();
        let root = crate::paths::display(home.root());
        rows(&home, &[("home", &root)]);
        let git = FakeGit::new().on(|args| (args == ["rev-parse", "--show-toplevel"]).then(|| ok(128, "")));
        assert_eq!(target(&home, &git, home.root()), Ok(None));
    }

    #[test]
    fn tree_target_slot_folder_is_its_lease_row() {
        let home = PoolHome::new();
        let slot = home.make_slot("work/app_1");
        home.seed(&[lease("work/app_1", "app", "", "idle")]);
        let git = FakeGit::new();
        assert_eq!(target(&home, &git, &slot), Ok(Some(("app".into(), Some("work/app_1".into())))));
        assert!(git.argvs().is_empty(), "슬롯 폴더 판정은 git 을 부르지 않는다");
    }

    #[test]
    fn tree_target_other_folders_are_errors() {
        let home = PoolHome::new();
        home.seed(&[lease("work/app_1", "app", "", "idle")]);
        let git = FakeGit::new();
        for relative in ["work/app_1/src", "work/app_9", "docs"] {
            let folder = home.root().join(relative);
            std::fs::create_dir_all(&folder).unwrap();
            let error = target(&home, &git, &folder).unwrap_err();
            assert!(error.0.ends_with("는 검증 대상 트리가 아니다 — 대여 행이 있는 슬롯 폴더(work/<repo>_<N>)나 PM 홈에서 실행한다."), "{}", error.0);
        }
    }

    /// 손상된 대여 기록은 "대상 아님" 으로 바꾸지 않고 엔진 오류로 멈춘다.
    #[test]
    fn tree_target_corrupt_lease_records_stop_with_the_original_error() {
        let home = PoolHome::new();
        let slot = home.make_slot("work/app_1");
        std::fs::write(home.root().join(".project_manager/.local/worktree-leases.json"), "{\"leases\": \"broken\"}\n").unwrap();
        let git = FakeGit::new();
        assert!(matches!(tree_target(&home.ctx(&git), &slot), Err(SlotOpError::Pm(pm_core::exit::PmError::Engine(_)))));
    }

}
