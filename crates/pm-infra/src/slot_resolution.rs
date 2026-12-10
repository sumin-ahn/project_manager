//! dev·sync 의 현재 슬롯 해소 (Python `app/slot_resolution.py` 의 `_resolve_current_slot`, 나머지는 4·5단계).

use crate::ctx::Ctx;
use crate::lease_store::session_name;
use crate::paths::{normalize_slot, slot_from_cwd};
use crate::pool_store::read_leases;
use crate::worktree_pool::{locked, SlotOpError, SlotRefusal, STATE_LEASED};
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
}
