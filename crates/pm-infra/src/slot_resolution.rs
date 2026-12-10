//! dev·sync 의 현재 슬롯 해소 (Python `app/slot_resolution.py` 의 `_resolve_current_slot`, 나머지는 4·5단계)와 명시·`--repo` 단독
//! 해소 (Python `infra/worktree_paths.py` 의 `_explicit_slot_path`·`_resolve_actor_slot_for_repo`).

use crate::ctx::Ctx;
use crate::lease_store::{resolve_actor_workspace, session_name, slot_path_resolution};
use crate::paths::{leases_file, normalize_slot, slot_from_cwd};
use crate::pool_store::read_leases;
use crate::worktree_pool::{locked, SlotOpError, SlotRefusal, STATE_LEASED};
use pm_core::identity_args::SlotPathStatus;
use pm_core::worktree_records::SlotResolutionError;
use pm_pycompat::pyfmt::py_repr_str;

const SLOT_FLAGS_HINT: &str = "`--repo <name> --slot <N>`";

fn unresolved(text: String) -> SlotOpError {
    SlotRefusal::SlotResolution(SlotResolutionError(text)).into()
}

/// `_resolve_current_slot(home, slot_arg)` — 명시 값 > 작업 폴더가 슬롯 안 > 기본 세션의 leased 슬롯 하나. 어느 값이든 정규화
/// (`normalize_slot`)를 지나야 한다. 세션을 정하지 못하면(설계 D3) 그 사실을 거절 글로 낸다.
pub fn resolve_current_slot(ctx: &Ctx, slot_arg: Option<&str>) -> Result<String, SlotOpError> {
    if let Some(slot) = slot_arg {
        return Ok(normalize_slot(&ctx.home, slot)?);
    }
    if let Some(slot) = slot_from_cwd(&ctx.home, ctx.cwd)? {
        return Ok(normalize_slot(&ctx.home, &slot)?);
    }
    let Some(session) = session_name(&ctx.home, ctx.env, None)? else {
        return Err(unresolved(format!("세션이 정해지지 않아 leased 슬롯을 고를 수 없다. {SLOT_FLAGS_HINT} 으로 대상 슬롯을 명시하라.")));
    };
    let mine: Vec<String> = locked(ctx, || {
        Ok(read_leases(&ctx.home)?
            .into_iter()
            .filter(|lease| lease.state == STATE_LEASED && lease.session == session)
            .map(|lease| lease.slot)
            .collect())
    })?;
    match mine.as_slice() {
        [slot] => Ok(normalize_slot(&ctx.home, slot)?),
        [] => Err(unresolved(format!(
            "세션 {} 의 leased 슬롯이 없다 — {SLOT_FLAGS_HINT} 으로 대상 슬롯을 명시하라.",
            py_repr_str(&session)
        ))),
        many => Err(unresolved(format!(
            "세션 {} 의 leased 슬롯이 {}개({}) — {SLOT_FLAGS_HINT} 으로 어느 슬롯인지 명시하라.",
            py_repr_str(&session),
            many.len(),
            many.join(", ")
        ))),
    }
}

/// `_explicit_slot_path(home, repo, number)` — 명시 `--repo X --slot N` 의 대상은 그 번호를 점유한 활성 행의 slot 경로 값이다.
/// 기록 없음·행 없음은 `<repo>_<N>`(뒤의 `resolve_current_slot` 이 `work/` 를 붙인다), 같은 번호를 서로 다른 경로가 주장하면
/// 거절, 대여 기록 읽기·형식 실패는 엔진 오류다(Python 은 `<repo>_<N>` 으로 계속, 설계 W8).
pub fn explicit_slot_path(ctx: &Ctx, repo: &str, number: u64) -> Result<String, SlotOpError> {
    let canonical = format!("{repo}_{number}");
    let resolution = slot_path_resolution(repo, number, &leases_file(&ctx.home))?;
    match resolution.status {
        SlotPathStatus::Conflict => Err(unresolved(format!(
            "대상 슬롯을 특정할 수 없다 — {}. 슬롯 대여 기록을 정리한 뒤 다시 실행하라.",
            resolution.detail
        ))),
        SlotPathStatus::Ok => Ok(resolution.path.expect("Ok 판정은 경로가 있다")),
        SlotPathStatus::RowAbsent | SlotPathStatus::RecordMissing => Ok(canonical),
    }
}

/// `_resolve_actor_slot_for_repo(home, repo)` — `--repo` 단독의 대상은 그 저장소의 활성 슬롯 하나(행의 slot 값, 정규화를 지난다).
/// 없으면 거절, 둘 이상이거나 기록이 서로 어긋나면 거절, 대여 기록 손상은 엔진 오류다(Python 은 "활성 슬롯이 없다", 설계 W8).
pub fn resolve_actor_slot_for_repo(ctx: &Ctx, repo: &str) -> Result<String, SlotOpError> {
    let Some(workspace) = resolve_actor_workspace(repo, &leases_file(&ctx.home))? else {
        return Err(unresolved(format!(
            "repo {} 의 활성(leased) 슬롯이 없다 — `--slot <N>` 으로 대상 슬롯을 명시하라.",
            py_repr_str(repo)
        )));
    };
    Ok(normalize_slot(&ctx.home, &workspace.slot)?)
}

#[cfg(test)]
mod tests {
    //! Python `test_worktree_pool.py` 의 `_resolve_current_slot` 시험 7개와 바꿔 옮긴 기본 세션 시험 4개(설계 D3).
    use super::*;
    use crate::env::Env;
    use crate::worktree_pool::fake::*;

    fn refusal_text(error: SlotOpError) -> String {
        match error {
            SlotOpError::Refused(refusal) => {
                assert_eq!(refusal.type_name(), "SlotResolutionError");
                refusal.to_string()
            }
            other => panic!("거절이 아니다: {other}"),
        }
    }

    #[test]
    fn explicit_slot_is_normalized_and_bounded() {
        let home = PoolHome::new();
        let git = FakeGit::new();
        let ctx = home.ctx(&git);
        assert_eq!(resolve_current_slot(&ctx, Some("R_1")).unwrap(), "work/R_1");
        assert_eq!(resolve_current_slot(&ctx, Some("work/R_2/")).unwrap(), "work/R_2");
        for value in ["", "../x", "/etc", "work/R_1/sub", "work\\R_1"] {
            refusal_text(resolve_current_slot(&ctx, Some(value)).unwrap_err());
        }
        #[cfg(unix)]
        {
            let outside = home.root().parent().unwrap().to_path_buf();
            std::os::unix::fs::symlink(&outside, home.root().join("work/escape")).unwrap();
            assert!(refusal_text(resolve_current_slot(&ctx, Some("work/escape")).unwrap_err()).contains("symlink 탈출 거부"));
        }
    }

    #[test]
    fn slot_from_session_lease_or_cwd() {
        let mut home = PoolHome::new();
        home.env = Env::from_pairs([("PM_SESSION_NAME", "t1")]);
        home.seed(&[lease("work/R_1", "R", "t1", "leased"), lease("work/R_2", "R", "t2", "leased")]);
        let git = FakeGit::new();
        assert_eq!(resolve_current_slot(&home.ctx(&git), None).unwrap(), "work/R_1");
        home.seed(&[lease("work/R_1", "R", "t1", "leased"), lease("work/R_3", "R", "t1", "leased")]);
        assert_eq!(
            refusal_text(resolve_current_slot(&home.ctx(&git), None).unwrap_err()),
            "세션 't1' 의 leased 슬롯이 2개(work/R_1, work/R_3) — `--repo <name> --slot <N>` 으로 어느 슬롯인지 명시하라."
        );
        home.seed(&[]);
        assert_eq!(
            refusal_text(resolve_current_slot(&home.ctx(&git), None).unwrap_err()),
            "세션 't1' 의 leased 슬롯이 없다 — `--repo <name> --slot <N>` 으로 대상 슬롯을 명시하라."
        );
        let deep = home.make_slot("work/R_7").join("vendor");
        std::fs::create_dir_all(&deep).unwrap();
        let ctx = crate::ctx::Ctx { cwd: &deep, ..home.ctx(&git) };
        assert_eq!(resolve_current_slot(&ctx, None).unwrap(), "work/R_7");
    }

    /// 바꿔 옮김(다른 동작 D3): 세션을 정하지 못하면(환경 없음, leased 행이 없거나 둘 이상) 호스트-pid 이름 대신 그 사실을 말한다.
    #[test]
    fn no_session_names_the_missing_session() {
        let home = PoolHome::new();
        let git = FakeGit::new();
        let expected = "세션이 정해지지 않아 leased 슬롯을 고를 수 없다. `--repo <name> --slot <N>` 으로 대상 슬롯을 명시하라.";
        assert_eq!(refusal_text(resolve_current_slot(&home.ctx(&git), None).unwrap_err()), expected);
        home.seed(&[lease("work/R_1", "R", "t1", "leased"), lease("work/R_2", "R", "t2", "leased")]);
        assert_eq!(refusal_text(resolve_current_slot(&home.ctx(&git), None).unwrap_err()), expected);
        home.seed(&[lease("work/R_1", "R", "", "idle")]);
        assert_eq!(refusal_text(resolve_current_slot(&home.ctx(&git), None).unwrap_err()), expected);
        home.seed(&[lease("work/R_1", "R", "only", "leased")]);
        assert_eq!(resolve_current_slot(&home.ctx(&git), None).unwrap(), "work/R_1", "leased 행이 하나면 그 session");
    }

    /// `test_resolve_actor_slot_for_repo_single_active_normalizes`, `test_resolve_actor_slot_for_repo_none_active_fails_loud`,
    /// `test_resolve_actor_slot_for_repo_translates_identity_args_ambiguous` — 하나면 정규형, 없으면 거절, 둘이면 거절. 손상 기록은 엔진 오류(바꿈, 설계 W8).
    #[test]
    fn actor_slot_for_repo() {
        let home = PoolHome::new();
        let git = FakeGit::new();
        assert_eq!(
            refusal_text(resolve_actor_slot_for_repo(&home.ctx(&git), "A").unwrap_err()),
            "repo 'A' 의 활성(leased) 슬롯이 없다 — `--slot <N>` 으로 대상 슬롯을 명시하라."
        );
        home.seed(&[lease("work/A_1", "A", "s1", "leased")]);
        assert_eq!(resolve_actor_slot_for_repo(&home.ctx(&git), "A").unwrap(), "work/A_1");
        home.seed(&[lease("work/A_1", "A", "s1", "leased"), lease("work/A_2", "A", "s2", "leased")]);
        assert!(refusal_text(resolve_actor_slot_for_repo(&home.ctx(&git), "A").unwrap_err()).contains("활성 슬롯 2개(work/A_1, work/A_2)"));
        std::fs::write(crate::paths::leases_file(&home.home), "{not json").unwrap();
        assert!(resolve_actor_slot_for_repo(&home.ctx(&git), "A").unwrap_err().engine_error().is_some());
    }

    /// `_explicit_slot_path` — 행 경로 값(홈 자신 `.` 포함), 행 없음·기록 없음은 `<repo>_<N>`, 모순은 거절, 손상은 엔진 오류.
    #[test]
    fn explicit_slot_path_follows_the_record_row() {
        let home = PoolHome::new();
        let git = FakeGit::new();
        assert_eq!(explicit_slot_path(&home.ctx(&git), "A", 1).unwrap(), "A_1");
        home.seed(&[lease(".", "A", "A_1", "leased")]);
        assert_eq!(explicit_slot_path(&home.ctx(&git), "A", 1).unwrap(), ".");
        assert_eq!(explicit_slot_path(&home.ctx(&git), "A", 2).unwrap(), "A_2");
        home.seed(&[lease("work/A_1", "A", "A_1", "leased"), lease("nested/A_1", "A", "A_1", "leased")]);
        assert_eq!(
            refusal_text(explicit_slot_path(&home.ctx(&git), "A", 1).unwrap_err()),
            "대상 슬롯을 특정할 수 없다 — repo 'A' 슬롯 번호 1 를 서로 다른 경로 2개(nested/A_1, work/A_1)가 주장한다 — 기록이 서로 \
             어긋나 임의로 고르지 않는다. 슬롯 대여 기록을 정리한 뒤 다시 실행하라."
        );
        std::fs::write(crate::paths::leases_file(&home.home), "[").unwrap();
        assert!(explicit_slot_path(&home.ctx(&git), "A", 1).unwrap_err().engine_error().is_some());
    }
}
