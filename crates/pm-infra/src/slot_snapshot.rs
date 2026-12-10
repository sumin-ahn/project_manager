//! 슬롯 git 상태 기록 (Python `infra/slot_snapshot.py` 의 `_slot_head`·`_snapshot_submodule_pins`·`_snapshot_slot_git`·
//! `record_git_snapshot`, 적용 규칙은 `pm_core::slot_git_rules::apply_git_snapshot`).
//!
//! 상태 기록 `{branch, head, submodules: [{path, pin}], recorded_at}` 의 시각은 맥락의 시계에서 온다. 조회 실패는 엔진 오류다(F3·F4,
//! Python 은 None·빈 목록을 실제 상태처럼 기록한다). 커밋 없는 브랜치의 HEAD 는 실패가 아니라 값 없음이다(head null).

use crate::board_git::path_exists;
use crate::clock::now_local;
use crate::ctx::Ctx;
use crate::paths::slot_path;
use crate::pool_store::{read_leases, with_lease_lock, write_leases};
use crate::git::called_process_error;
use crate::worktree_git::{current_branch_at, SlotGit, SlotGitError};
use pm_core::exit::{EngineError, PmError};
use pm_core::slot_git_rules::{apply_git_snapshot, stripped_value, submodule_pins};
use pm_core::worktree_records::{Lease, REV_PARSE_MISSING_RC};
use pm_pycompat::pyjson::JValue;

/// `_slot_head` — `rev-parse -q --verify HEAD` 의 커밋. 종료 코드 0 은 그 값(빈 출력은 None), 1 은 커밋 없는 브랜치라 None, 그 밖은
/// 엔진 오류(F4). Python 은 `rev-parse HEAD` 의 모든 실패를 None 으로 기록한다(인자가 다른 자리, `symbolic-ref -q` 다음 둘째).
pub fn slot_head(git: &SlotGit) -> Result<Option<String>, SlotGitError> {
    let args = ["rev-parse", "-q", "--verify", "HEAD"];
    let output = git.run(&args)?;
    match output.code {
        0 => Ok(stripped_value(&output.stdout)),
        REV_PARSE_MISSING_RC => Ok(None),
        _ => Err(called_process_error(&git.cwd, &args, &output).into()),
    }
}

/// `_snapshot_submodule_pins` — `submodule status` 의 (경로, pin). 종료 코드 실패는 엔진 오류(F3).
pub fn snapshot_submodule_pins(git: &SlotGit) -> Result<Vec<(String, String)>, SlotGitError> {
    let output = git.run_checked(&["submodule", "status"])?;
    Ok(submodule_pins(&output.stdout))
}

/// `_snapshot_slot_git` — 슬롯 폴더가 없으면 None(K11). 있으면 `symbolic-ref -q HEAD`(D3), `rev-parse -q --verify HEAD`, `submodule status` 로
/// `{branch, head, submodules, recorded_at}`.
pub fn snapshot_slot_git(ctx: &Ctx, slot: &str) -> Result<Option<JValue>, SlotGitError> {
    let path = slot_path(&ctx.home, slot);
    if !path_exists(&path)? {
        return Ok(None);
    }
    let git = SlotGit::new(ctx.git, ctx.env, &path)?;
    let text = |value: Option<String>| value.map_or(JValue::Null, JValue::Str);
    let branch = text(current_branch_at(&git)?);
    let head = text(slot_head(&git)?);
    let submodules = snapshot_submodule_pins(&git)?
        .into_iter()
        .map(|(path, pin)| JValue::Obj(vec![("path".to_string(), JValue::Str(path)), ("pin".to_string(), JValue::Str(pin))]))
        .collect();
    Ok(Some(JValue::Obj(vec![
        ("branch".to_string(), branch),
        ("head".to_string(), head),
        ("submodules".to_string(), JValue::Arr(submodules)),
        ("recorded_at".to_string(), JValue::Str(now_local(ctx.clock)?)),
    ])))
}

/// `record_git_snapshot` — 대여 기록 잠금 안에서 엄격 읽기, 그 슬롯 행에 상태 기록 적용, 쓰기. 그 슬롯이 기록에 없으면 None.
/// `base_branch` 는 읽기 전용 슬롯의 따라갈 부모 브랜치다.
pub fn record_git_snapshot(ctx: &Ctx, slot: &str, base_branch: Option<&str>) -> Result<Option<Lease>, PmError> {
    with_lease_lock(&ctx.home, || {
        let mut leases = read_leases(&ctx.home).map_err(EngineError::from)?;
        let Some(index) = leases.iter().position(|lease| lease.slot == slot) else { return Ok(None) };
        let snapshot = snapshot_slot_git(ctx, slot)?;
        apply_git_snapshot(&mut leases[index], snapshot, base_branch);
        write_leases(&ctx.home, &leases)?;
        Ok(Some(leases[index].clone()))
    })
}

#[cfg(test)]
mod tests {
    //! Python 시험 11개(설계 12.2절 5·6·7·35~39·49~52)와 실제 저장소의 호출 순서(설계 5.2절 git 상태 기록 3), F3·F4, 고정 시계.
    use super::*;
    use crate::git::scripted::{ok, ScriptedGit};
    use crate::git::{GitRunner, RealGit};
    use crate::pool_store::list_leases;
    use crate::worktree_git::slot_fixture::*;
    use pm_core::worktree_records::{LEASE_ROLE_READONLY, LEASE_ROLE_WORK};
    use pm_pycompat::pyjson::{dumps, loads, JsonLayout};

    const NEW_SHA: &str = "1111111111111111111111111111111111111111";
    const OLD_SHA: &str = "0000000000000000000000000000000000000000";

    /// Python `FakeGit(head, head_sha, submodule_status_out)`.
    fn fake(head: Option<&'static str>, submodules: &'static str) -> ScriptedGit {
        ScriptedGit::new()
            .answer(&["symbolic-ref", "-q", "HEAD"], move || match head {
                Some(head) => ok(0, &format!("refs/heads/{head}\n"), ""),
                None => ok(1, "", ""),
            })
            .answer(&["rev-parse", "-q", "--verify", "HEAD"], || ok(0, &format!("{NEW_SHA}\n"), ""))
            .answer(&["submodule", "status"], move || ok(0, submodules, ""))
    }

    fn lease(role: &str, git: Option<&str>) -> Lease {
        Lease {
            slot: SLOT.into(),
            repo: "R".into(),
            session: String::new(),
            started: "t".into(),
            state: "leased".into(),
            git: git.map(|text| loads(text).unwrap()),
            role: role.into(),
            bound: false,
            verify: None,
            extra: Vec::new(),
        }
    }

    fn seed(home: &SlotHome, leases: &[Lease]) {
        with_lease_lock(&home.home, || Ok(write_leases(&home.home, leases)?)).unwrap();
    }

    fn one_line(value: &JValue) -> String {
        dumps(value, JsonLayout::OneLine)
    }

    fn old_git(base: bool) -> String {
        let base = if base { format!(r#""base": {{"branch": "main", "commit": "{OLD_SHA}"}}, "#) } else { String::new() };
        format!(r#"{{{base}"branch": "a1", "head": "{OLD_SHA}", "submodules": [], "recorded_at": "t"}}"#)
    }

    #[test]
    fn snapshot_records_branch_head_submodules_with_fixed_clock() {
        // 12.2절 50·49: 브랜치·HEAD·pin·시각(고정 시계), base 없음. 슬롯 폴더가 없으면 None(K11).
        let home = SlotHome::bare_only();
        std::fs::create_dir_all(&home.slot).unwrap();
        let (out, _) = home.out();
        let git = fake(Some("a5-pay"), " 47da353aa vendor/lib\n");
        let snapshot = snapshot_slot_git(&home.ctx(&git, &out), SLOT).unwrap().unwrap();
        assert_eq!(
            one_line(&snapshot),
            format!(r#"{{"branch": "a5-pay", "head": "{NEW_SHA}", "submodules": [{{"path": "vendor/lib", "pin": "47da353aa"}}], "recorded_at": "{FIXED_LOCAL}"}}"#)
        );
        assert_eq!(snapshot_slot_git(&home.ctx(&git, &out), "work/A_404").unwrap(), None);
    }

    #[test]
    fn submodule_pins_strip_flag_and_keep_space_path() {
        // 12.2절 51·52.
        let home = SlotHome::bare_only();
        let git = fake(None, " aaa111 vendor/clean\n+bbb222 vendor/drift\n-ccc333 vendor/uninit\n");
        let pins = snapshot_submodule_pins(&SlotGit::new(&git, &home.env, &home.slot).unwrap()).unwrap();
        let expected = [("vendor/clean", "aaa111"), ("vendor/drift", "bbb222"), ("vendor/uninit", "ccc333")];
        assert_eq!(pins, expected.map(|(path, pin)| (path.to_string(), pin.to_string())));
        let sha = "47da353aa9d261e231ec9b6bbaf1a1cbc7626d9c";
        let git = ScriptedGit::new().answer(&["submodule", "status"], move || ok(0, &format!("+{sha} vendor/my lib (heads/master)\n"), ""));
        let pins = snapshot_submodule_pins(&SlotGit::new(&git, &home.env, &home.slot).unwrap()).unwrap();
        assert_eq!(pins, [("vendor/my lib".to_string(), sha.to_string())]);
    }

    #[test]
    fn head_and_pin_failures_are_engine_errors() {
        // F3·F4: Python 은 None·빈 목록을 실제 상태처럼 기록한다.
        let home = SlotHome::bare_only();
        let git = ScriptedGit::new()
            .answer(&["rev-parse", "-q", "--verify", "HEAD"], || ok(128, "", "fatal: bad\n"))
            .answer(&["submodule", "status"], || ok(128, "", "fatal: bad\n"));
        let slot_git = SlotGit::new(&git, &home.env, &home.slot).unwrap();
        assert_eq!(slot_head(&slot_git).unwrap_err().type_name(), "CalledProcessError");
        assert_eq!(snapshot_submodule_pins(&slot_git).unwrap_err().type_name(), "CalledProcessError");
    }

    #[test]
    fn unborn_branch_slot_snapshot_records_null_head() {
        // 커밋 없는 브랜치(`checkout --orphan`)의 슬롯: Python `_snapshot_slot_git` 처럼 branch 는 그 이름, head 는 null 이다. HEAD 를
        // 읽는 다른 자리(기준 커밋, 끝 커밋)도 Python 과 같이 값 없음이다. 깨진 `.git` 파일 슬롯은 지금처럼 엔진 오류다.
        let home = SlotHome::new();
        home.git(&home.slot, &["checkout", "-q", "--orphan", "fresh"]);
        let real = RealGit::new(&home.env).unwrap();
        let recorder = Recorder::new(&real);
        let (out, _) = home.out();
        let ctx = home.ctx(&recorder, &out);
        let snapshot = snapshot_slot_git(&ctx, SLOT).unwrap().unwrap();
        assert_eq!(snapshot.get("branch"), Some(&JValue::Str("fresh".into())));
        assert_eq!(snapshot.get("head"), Some(&JValue::Null));
        assert_eq!(home.call_lines(&recorder.take())[1], "cap {slot} | rev-parse -q --verify HEAD | 1800");
        assert_eq!(crate::branch_store::resolve_base_commit(&ctx, SLOT, "HEAD").unwrap(), None, "기준 커밋: Python 도 None");
        assert!(!crate::branch_store::local_branch_exists(&SlotGit::new(&real, &home.env, &home.slot).unwrap(), "fresh").unwrap(), "끝 커밋 없음");
        std::fs::remove_dir_all(&home.slot).unwrap();
        std::fs::create_dir_all(&home.slot).unwrap();
        std::fs::write(home.slot.join(".git"), "gitdir: 없는 곳\n").unwrap();
        let broken = SlotGit::new(&real, &home.env, &home.slot).unwrap();
        assert_eq!(slot_head(&broken).unwrap_err().type_name(), "CalledProcessError");
        assert_eq!(snapshot_slot_git(&home.ctx(&real, &out), SLOT).unwrap_err().type_name(), "CalledProcessError");
    }

    #[test]
    fn apply_snapshot_rules() {
        // 12.2절 5·6·7: 읽기 전용 + 기준 브랜치 → base 새로(커밋은 방금 head), 작업 슬롯은 base 를 버린다, 상태 기록 None 은 그대로.
        let home = SlotHome::bare_only();
        std::fs::create_dir_all(&home.slot).unwrap();
        let (out, _) = home.out();
        let readonly_git = fake(None, "");
        let ctx = home.ctx(&readonly_git, &out);
        let mut readonly = lease(LEASE_ROLE_READONLY, None);
        apply_git_snapshot(&mut readonly, snapshot_slot_git(&ctx, SLOT).unwrap(), Some("develop"));
        assert_eq!(one_line(readonly.git.as_ref().unwrap().get("base").unwrap()), format!(r#"{{"branch": "develop", "commit": "{NEW_SHA}"}}"#));
        let work_git = fake(Some("feat"), "");
        let ctx = home.ctx(&work_git, &out);
        let mut work = lease(LEASE_ROLE_WORK, Some(&old_git(true)));
        apply_git_snapshot(&mut work, snapshot_slot_git(&ctx, SLOT).unwrap(), Some("develop"));
        assert!(work.git.as_ref().unwrap().get("base").is_none());
        let mut absent = lease(LEASE_ROLE_WORK, Some(&old_git(true)));
        absent.slot = "work/A_404".into();
        let before = absent.git.clone();
        apply_git_snapshot(&mut absent, snapshot_slot_git(&ctx, "work/A_404").unwrap(), None);
        assert_eq!(absent.git, before);
    }

    #[test]
    fn record_git_snapshot_writes_records_under_lock() {
        // 12.2절 35~39: 기록에 쓰고(base 규칙), 기록에 없는 슬롯은 None.
        let home = SlotHome::bare_only();
        std::fs::create_dir_all(&home.slot).unwrap();
        let (out, _) = home.out();
        let git = fake(Some("a1"), "");
        let ctx = home.ctx(&git, &out);
        seed(&home, &[lease(LEASE_ROLE_WORK, None)]);
        let written = record_git_snapshot(&ctx, SLOT, None).unwrap().unwrap();
        let recorded = written.git.as_ref().unwrap();
        assert_eq!((recorded.get("branch"), recorded.get("head")), (Some(&JValue::Str("a1".into())), Some(&JValue::Str(NEW_SHA.into()))));
        assert_eq!(list_leases(&home.home).unwrap()[0].git, written.git, "기록에 남는다");
        let readonly_git = fake(None, "");
        let ctx = home.ctx(&readonly_git, &out);
        seed(&home, &[lease(LEASE_ROLE_READONLY, None)]);
        let based = record_git_snapshot(&ctx, SLOT, Some("develop")).unwrap().unwrap();
        assert_eq!(one_line(based.git.as_ref().unwrap().get("base").unwrap()), format!(r#"{{"branch": "develop", "commit": "{NEW_SHA}"}}"#));
        seed(&home, &[lease(LEASE_ROLE_READONLY, Some(&old_git(true)))]);
        let kept = record_git_snapshot(&ctx, SLOT, None).unwrap().unwrap();
        let kept_git = kept.git.as_ref().unwrap();
        assert_eq!(one_line(kept_git.get("base").unwrap()), format!(r#"{{"branch": "main", "commit": "{OLD_SHA}"}}"#));
        assert_eq!(kept_git.get("head"), Some(&JValue::Str(NEW_SHA.into())));
        let JValue::Obj(pairs) = kept_git else { panic!("객체") };
        assert_eq!(pairs[0].0, "base", "base 가 맨 앞");
        let ctx = home.ctx(&git, &out);
        seed(&home, &[lease(LEASE_ROLE_WORK, Some(&old_git(true)))]);
        let dropped = record_git_snapshot(&ctx, SLOT, None).unwrap().unwrap();
        assert!(dropped.git.as_ref().unwrap().get("base").is_none());
        assert_eq!(record_git_snapshot(&ctx, "work/A_9", None).unwrap(), None);
    }

    #[test]
    fn real_snapshot_follows_measured_calls() {
        // 설계 5.2절 git 상태 기록 3 호출(첫 호출 `-q`, D3)과 대화형 submodule 받기(3600초)·작업 폴더 더하기(1800초).
        let home = SlotHome::bare_only();
        let real = RealGit::new(&home.env).unwrap();
        let recorder = Recorder::new(&real);
        let (out, _) = home.out();
        let ctx = home.ctx(&recorder, &out);
        let slot = crate::paths::display(&home.slot);
        let streams = out.child_streams().unwrap();
        let add_timeout = crate::git::env_git_timeout(&home.env, crate::git::GIT_TIMEOUT_VAR, crate::git::WORKTREE_GIT_TIMEOUT_DEFAULT).unwrap();
        let code = recorder.run_interactive(&home.bare, &["worktree", "add", "--detach", &slot, "origin/main"], streams, add_timeout).unwrap();
        assert_eq!(code, 0);
        let sub_timeout = crate::git::env_git_timeout(&home.env, crate::git::SUBMODULE_TIMEOUT_VAR, crate::git::SUBMODULE_GIT_TIMEOUT_DEFAULT).unwrap();
        let code = recorder.run_interactive(&home.slot, &["submodule", "update", "--init", "--recursive", "--force"], streams, sub_timeout).unwrap();
        assert_eq!(code, 0);
        seed(&home, &[lease(LEASE_ROLE_WORK, None)]);
        let written = record_git_snapshot(&ctx, SLOT, None).unwrap().unwrap();
        let head = home.sha(&home.slot, "HEAD");
        let pin = home.sha(&home.slot.join("vendor/sub"), "HEAD");
        assert_eq!(
            one_line(written.git.as_ref().unwrap()),
            format!(
                r#"{{"branch": null, "head": "{head}", "submodules": [{{"path": "libs/한 글", "pin": "{pin}"}}, {{"path": "vendor/sub", "pin": "{pin}"}}], "recorded_at": "{FIXED_LOCAL}"}}"#
            )
        );
        assert_eq!(
            home.call_lines(&recorder.take()),
            [
                "int {bare} | worktree add --detach {slot} origin/main | 1800",
                "int {slot} | submodule update --init --recursive --force | 3600",
                "cap {slot} | symbolic-ref -q HEAD | 1800",
                "cap {slot} | rev-parse -q --verify HEAD | 1800",
                "cap {slot} | submodule status | 1800",
            ]
        );
    }
}
