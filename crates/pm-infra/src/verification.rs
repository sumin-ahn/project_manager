//! 검증 방법 해소 (Python `app/verification.py` 의 `resolve`·`effective_for`·`home_rows`).
//!
//! 검증 값은 슬롯(대여 행 `verify`) 다음 저장소(`areas.md` 의 `verify` 칸) 차례로 읽고 판정 규칙은 `pm_core::verify_rules` 하나다.
//! 대상 트리 판정과 실행은 뒤 단계다.

use crate::areas_store::{repo_verify, self_repo_git, HomeGitError};
use crate::ctx::Ctx;
use crate::pool_store::read_lease;
use crate::stores::areas_rows;
use crate::worktree_git::discover_bares;
use crate::worktree_pool::{SlotOpError, SlotRefusal};
use pm_core::areas_rules::row_get;
use pm_core::exit::EngineError;
use pm_core::slot_git_rules::git_remote_identity;
use pm_core::verify_rules::{effective, Layer, Resolved, VerifyNotationError};
use pm_core::worktree_records::Lease;
use pm_pycompat::pyfmt::py_strip;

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
    git_remote_identity(value).map_err(|detail| EngineError::new("ValueError", detail))
}

/// `home_rows(home)` — 이 PM 홈과 같은 저장소(git 좌표)를 가리키는 `areas.md` 행 이름(bare 가 있으면 bare 이름으로 좁힌다). 홈이
/// git 저장소가 아니거나 자기 저장소의 최상위가 아니면 빈 목록이다(Python `self_repo_git` 의 None).
pub fn home_rows(ctx: &Ctx) -> Result<Vec<String>, SlotOpError> {
    let coordinate = match self_repo_git(ctx.git, &ctx.home) {
        Ok(coordinate) => coordinate,
        Err(HomeGitError::NotRepository { .. } | HomeGitError::NotTop { .. }) => return Ok(Vec::new()),
        Err(error) => return Err(pm_core::exit::PmError::from(error).into()),
    };
    let home_identity = identity(&coordinate)?;
    let mut matched = Vec::new();
    for row in areas_rows(&ctx.home)? {
        let git = row_get(&row, "git").unwrap_or_default();
        if !py_strip(git).is_empty() && identity(git)? == home_identity {
            matched.push(row_get(&row, "repo").unwrap_or_default().to_string());
        }
    }
    let bares: Vec<String> = discover_bares(&ctx.home)?.into_iter().map(|(name, _)| name).collect();
    if !bares.is_empty() {
        matched.retain(|name| bares.contains(name));
    }
    Ok(matched)
}

#[cfg(test)]
mod tests {
    //! Python `test_verification.py` 의 이 모듈 몫 6개(설계 시험 대응표)와 `home_rows`.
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
        assert_eq!((refusal.type_name(), refusal.to_string().as_str()), ("KeyError", "'work/R_9'"));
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
            .on(|args| args.starts_with(&["remote"]).then(|| ok(2, "")));
        assert_eq!(home_rows(&home.ctx(&no_origin)).unwrap(), ["R"]);
    }
}
