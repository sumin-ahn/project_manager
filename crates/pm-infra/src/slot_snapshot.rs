//! 슬롯 git 상태 기록 (Python `infra/slot_snapshot.py` 의 `_slot_head`·`_snapshot_submodule_pins`·`_snapshot_slot_git`·
//! `record_git_snapshot`, 적용 규칙은 `pm_core::slot_git_rules::apply_git_snapshot`)와 기록·live 대조(`compare_slot_git`·`_is_ancestor`).
//!
//! 상태 기록 `{branch, head, submodules: [{path, pin}], recorded_at}` 의 시각은 맥락의 시계에서 온다. 조회 실패는 엔진 오류다(F3·F4,
//! Python 은 None·빈 목록을 실제 상태처럼 기록한다). 커밋 없는 브랜치의 HEAD 는 실패가 아니라 값 없음이다(head null).

use crate::board_git::path_exists;
use crate::clock::now_local;
use crate::ctx::Ctx;
use crate::git::called_process_error;
use crate::lease_store::LeaseReadError;
use crate::paths::{display, leases_file, slot_path};
use crate::pool_store::{read_lease, read_leases, with_lease_lock, write_leases};
use crate::submodule_git::submodule_status;
use crate::worktree_git::{current_branch_at, SlotGit, SlotGitError};
use pm_core::exit::{EngineError, PmError};
use pm_core::slot_git_rules::{apply_git_snapshot, stripped_value, submodule_pins};
use pm_core::worktree_records::{head_relation, GitCompareResult, HeadRelation, Lease, IS_ANCESTOR_FALSE_RC, REV_PARSE_MISSING_RC};
use pm_pycompat::pyjson::{py_truthy, JValue};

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
    Ok(submodule_pins(&submodule_status(git)?))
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

/// `record_git_snapshot` — 대여 기록 잠금 안에서 엄격 읽기, 그 슬롯 행에 상태 기록 적용, 쓰기. 그 슬롯이 기록에 없으면 None. 돌려준 것은
/// 늘 새로 쓴 기록이다. 시각이 초 단위라 앞의 기록과 같을 수 있다. 슬롯 폴더가 없으면 오류다.
/// `base_branch` 는 읽기 전용 슬롯의 따라갈 부모 브랜치다.
pub fn record_git_snapshot(ctx: &Ctx, slot: &str, base_branch: Option<&str>) -> Result<Option<Lease>, PmError> {
    with_lease_lock(&ctx.home, || {
        let mut leases = read_leases(&ctx.home).map_err(EngineError::from)?;
        let Some(index) = leases.iter().position(|lease| lease.slot == slot) else { return Ok(None) };
        let Some(snapshot) = snapshot_slot_git(ctx, slot)? else {
            let folder = display(&slot_path(&ctx.home, slot));
            return Err(EngineError::new("실행 오류", format!("슬롯 폴더가 없어 git 상태를 기록하지 못했다: {folder}")).into());
        };
        apply_git_snapshot(&mut leases[index], Some(snapshot), base_branch);
        write_leases(&ctx.home, &leases)?;
        Ok(Some(leases[index].clone()))
    })
}

/// `merge-base --is-ancestor` 가 조상 판정을 못 하는 상태(기록 커밋이 저장소에 없음 등)로 알리는 종료 코드.
const IS_ANCESTOR_UNKNOWN_COMMIT_RC: i32 = 128;

/// `_is_ancestor` — `merge-base --is-ancestor -- <ancestor> <descendant>`. 종료 코드 0 참, 1 거짓, 128(커밋을 모름)도 거짓이다(K3, 후손이
/// 아니라 FAIL-LOUD 쪽). 그 밖은 엔진 오류(D6, Python 은 거짓).
pub fn is_ancestor(git: &SlotGit, ancestor: &str, descendant: &str) -> Result<bool, SlotGitError> {
    // 기록 head(대여 기록 칸)가 위치 인자로 가므로 `--` 뒤에 둔다.
    let args = ["merge-base", "--is-ancestor", "--", ancestor, descendant];
    let output = git.run(&args)?;
    match output.code {
        0 => Ok(true),
        IS_ANCESTOR_FALSE_RC | IS_ANCESTOR_UNKNOWN_COMMIT_RC => Ok(false),
        _ => Err(called_process_error(&git.cwd, &args, &output).into()),
    }
}

/// 기록 `git` 칸의 head — 없음·null·거짓 값은 None, 글은 그 값, 참인 글 아닌 값은 대여 기록 형식 오류(Python 은 git 인자에서 TypeError).
fn recorded_head<'a>(ctx: &Ctx, slot: &str, recorded: &'a JValue) -> Result<Option<&'a str>, EngineError> {
    match recorded.get("head") {
        Some(JValue::Str(head)) => Ok(Some(head)),
        Some(value) if py_truthy(value) => Err(LeaseReadError::Format {
            path: display(&leases_file(&ctx.home)),
            detail: format!("{slot} 의 git.head 가 글이 아니다"),
        }
        .into()),
        _ => Ok(None),
    }
}

/// `compare_slot_git` — 대여 기록의 `git`(기대)과 슬롯 live 상태의 대조. 대여 기록은 잠금 안 엄격 읽기다(깨짐은 엔진 오류, D5). 행이
/// 없거나 `git` 이 객체가 아니면 기록 없음이고 git 을 부르지 않는다(D14). 슬롯 폴더가 없으면 live 는 빈 값이다. head 관계는
/// `merge-base --is-ancestor` 로 완화한다(crash 뒤 재개를 경보로 만들지 않는다).
pub fn compare_slot_git(ctx: &Ctx, slot: &str) -> Result<GitCompareResult, PmError> {
    let recorded = read_lease(&ctx.home, slot)?.and_then(|lease| lease.git).filter(|git| matches!(git, JValue::Obj(_)));
    let Some(recorded) = recorded else {
        return Ok(GitCompareResult {
            slot: slot.to_string(),
            unrecorded: true,
            recorded_branch: JValue::Null,
            live_branch: JValue::Null,
            branch_match: false,
            head_relation: HeadRelation::Unknown,
        });
    };
    let live = snapshot_slot_git(ctx, slot)?;
    let field = |value: Option<&JValue>, key: &str| value.and_then(|value| value.get(key)).cloned().unwrap_or(JValue::Null);
    let recorded_branch = field(Some(&recorded), "branch");
    let live_branch = field(live.as_ref(), "branch");
    let live_head = live.as_ref().and_then(|live| live.get("head")).and_then(JValue::as_str);
    let recorded_head = recorded_head(ctx, slot, &recorded)?;
    let path = slot_path(&ctx.home, slot);
    let relation = head_relation(&recorded_branch, recorded_head, &live_branch, live_head, |ancestor: &str, descendant: &str| {
        is_ancestor(&SlotGit::new(ctx.git, ctx.env, &path)?, ancestor, descendant)
    })?;
    Ok(GitCompareResult {
        slot: slot.to_string(),
        unrecorded: false,
        branch_match: recorded_branch == live_branch,
        recorded_branch,
        live_branch,
        head_relation: relation,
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
    use crate::submodule_git::{gitlink_entries, INDEX_ENTRIES};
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
            .answer(&INDEX_ENTRIES, move || ok(0, &gitlink_entries((!submodules.is_empty()).then_some("vendor/lib")), ""))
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
            editing: Vec::new(),
            waiting: Vec::new(),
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
        let git = ScriptedGit::new()
            .answer(&INDEX_ENTRIES, || ok(0, &gitlink_entries(["vendor/my lib"]), ""))
            .answer(&["submodule", "status"], move || ok(0, &format!("+{sha} vendor/my lib (heads/master)\n"), ""));
        let pins = snapshot_submodule_pins(&SlotGit::new(&git, &home.env, &home.slot).unwrap()).unwrap();
        assert_eq!(pins, [("vendor/my lib".to_string(), sha.to_string())]);
    }

    #[test]
    fn head_and_pin_failures_are_engine_errors() {
        // F3·F4: Python 은 None·빈 목록을 실제 상태처럼 기록한다.
        let home = SlotHome::bare_only();
        let git = ScriptedGit::new()
            .answer(&["rev-parse", "-q", "--verify", "HEAD"], || ok(128, "", "fatal: bad\n"))
            .answer(&INDEX_ENTRIES, || ok(0, &gitlink_entries(["vendor/lib"]), ""))
            .answer(&["submodule", "status"], || ok(128, "", "fatal: bad\n"));
        let slot_git = SlotGit::new(&git, &home.env, &home.slot).unwrap();
        assert_eq!(slot_head(&slot_git).unwrap_err().type_name(), "명령 실패");
        assert_eq!(snapshot_submodule_pins(&slot_git).unwrap_err().type_name(), "명령 실패");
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
        assert_eq!(slot_head(&broken).unwrap_err().type_name(), "명령 실패");
        assert_eq!(snapshot_slot_git(&home.ctx(&real, &out), SLOT).unwrap_err().type_name(), "명령 실패");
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
                "cap {slot} | ls-files -s -z --full-name -- :/ | 1800",
                "cap {slot} | submodule status | 1800",
            ]
        );
    }

    // ── 기록·live 대조 (T-1121): Python `test_worktree_pool.py` 의 `_is_ancestor`·`compare_slot_git` 시험 10개와 실제 git·K3·D5·D6·D14 ──

    /// Python `FakeGit(head, head_sha, ancestor_ok)` — 상태 기록 셋과 조상 검사 하나(종료 코드).
    fn compare_git(head: Option<&'static str>, head_sha: &'static str, ancestor_rc: i32) -> ScriptedGit {
        ScriptedGit::new()
            .answer(&["symbolic-ref", "-q", "HEAD"], move || match head {
                Some(head) => ok(0, &format!("refs/heads/{head}\n"), ""),
                None => ok(1, "", ""),
            })
            .answer(&["rev-parse", "-q", "--verify", "HEAD"], move || ok(0, &format!("{head_sha}\n"), ""))
            .answer(&INDEX_ENTRIES, || ok(0, "", ""))
            .answer(&["merge-base", "--is-ancestor", "--", OLD_SHA, NEW_SHA], move || ok(ancestor_rc, "", ""))
    }

    /// Python `_seed_git_lease(branch, head)` — git 칸이 있는 leased 행.
    fn seed_git(home: &SlotHome, branch: &str, head: &str) {
        let git = format!(r#"{{"branch": "{branch}", "head": "{head}", "submodules": [], "recorded_at": "t"}}"#);
        seed(home, &[lease(LEASE_ROLE_WORK, Some(&git))]);
    }

    fn compared(home: &SlotHome, git: &ScriptedGit) -> GitCompareResult {
        let (out, _) = home.out();
        compare_slot_git(&home.ctx(git, &out), SLOT).unwrap()
    }

    fn scripted_home() -> SlotHome {
        let home = SlotHome::bare_only();
        std::fs::create_dir_all(&home.slot).unwrap();
        home
    }

    fn engine_error(error: PmError) -> EngineError {
        match error {
            PmError::Engine(error) => error,
            PmError::Reject(text) => panic!("거절이 아니다: {text}"),
        }
    }

    #[test]
    fn is_ancestor_rc0_true_rc1_false() {
        // K3: 128(커밋을 모름)도 거짓, 그 밖(129)은 엔진 오류(D6, Python 은 거짓).
        let home = scripted_home();
        for (code, expected) in [(0, Some(true)), (1, Some(false)), (128, Some(false)), (129, None)] {
            let git = ScriptedGit::new().answer(&["merge-base", "--is-ancestor", "--", OLD_SHA, NEW_SHA], move || ok(code, "", "fatal: x\n"));
            let slot_git = SlotGit::new(&git, &home.env, &home.slot).unwrap();
            match expected {
                Some(answer) => assert_eq!(is_ancestor(&slot_git, OLD_SHA, NEW_SHA).unwrap(), answer, "{code}"),
                None => assert_eq!(is_ancestor(&slot_git, OLD_SHA, NEW_SHA).unwrap_err().type_name(), "명령 실패"),
            }
        }
    }

    #[test]
    fn compare_slot_git_unrecorded_when_no_git_field() {
        // D14: 기록 없는 행(그리고 행 없음, git 칸이 글)은 git 을 부르지 않는다 — 표가 빈 실행기라 부르면 패닉이다.
        let home = scripted_home();
        let silent = ScriptedGit::new();
        for git in [None, Some(r#""옛 글""#)] {
            seed(&home, &[lease(LEASE_ROLE_WORK, git)]);
            let result = compared(&home, &silent);
            assert!(result.unrecorded && !result.fail_loud() && !result.branch_match, "{git:?}");
            assert_eq!(result.head_relation, HeadRelation::Unknown);
        }
        seed(&home, &[]);
        assert!(compared(&home, &silent).unrecorded);
        assert!(silent.calls.borrow().is_empty());
    }

    #[test]
    fn compare_slot_git_match_passes() {
        let home = scripted_home();
        seed_git(&home, "a1", OLD_SHA);
        let result = compared(&home, &compare_git(Some("a1"), OLD_SHA, 0));
        assert!(result.branch_match && result.head_relation == HeadRelation::Match);
        assert!(!result.unrecorded && !result.fail_loud());
    }

    #[test]
    fn compare_slot_git_head_descendant_is_notice_not_fail() {
        let home = scripted_home();
        seed_git(&home, "a1", OLD_SHA);
        let result = compared(&home, &compare_git(Some("a1"), NEW_SHA, 0));
        assert_eq!(result.head_relation, HeadRelation::Descendant);
        assert!(!result.fail_loud());
    }

    #[test]
    fn compare_slot_git_branch_change_is_fail_loud() {
        let home = scripted_home();
        seed_git(&home, "a1", OLD_SHA);
        let result = compared(&home, &compare_git(Some("a2"), OLD_SHA, 0));
        assert!(!result.branch_match && result.fail_loud());
        assert_eq!((result.recorded_branch, result.live_branch), (JValue::Str("a1".into()), JValue::Str("a2".into())));
    }

    #[test]
    fn compare_slot_git_head_nonancestor_is_fail_loud() {
        let home = scripted_home();
        seed_git(&home, "a1", OLD_SHA);
        let result = compared(&home, &compare_git(Some("a1"), NEW_SHA, 1));
        assert_eq!(result.head_relation, HeadRelation::Diverged);
        assert!(result.fail_loud());
        // D6: 종료 코드 129 는 엔진 오류다(Python 은 diverged).
        let (out, _) = home.out();
        let git = compare_git(Some("a1"), NEW_SHA, 129);
        let error = engine_error(compare_slot_git(&home.ctx(&git, &out), SLOT).unwrap_err());
        assert_eq!(error.kind, "명령 실패");
    }

    #[test]
    fn compare_slot_git_tag_collision_branch_is_not_fail_loud() {
        let home = scripted_home();
        seed_git(&home, "v1.3.0", OLD_SHA);
        let result = compared(&home, &compare_git(Some("v1.3.0"), OLD_SHA, 0));
        assert!(result.branch_match && result.head_relation == HeadRelation::Match && !result.fail_loud());
    }

    #[test]
    fn compare_slot_git_polluted_recorded_heads_prefix_stays_mismatch() {
        let home = scripted_home();
        seed_git(&home, "heads/v1.3.0", OLD_SHA);
        let result = compared(&home, &compare_git(Some("v1.3.0"), OLD_SHA, 0));
        assert!(!result.branch_match && result.fail_loud());
    }

    #[test]
    fn compare_slot_git_broken_records_are_engine_errors() {
        // D5: Python 은 깨진 대여 기록을 기록 없음으로 읽는다. 참인 글 아닌 head 도 형식 오류다.
        let home = scripted_home();
        let (out, _) = home.out();
        let silent = ScriptedGit::new();
        std::fs::create_dir_all(&home.home.local_dir).unwrap();
        std::fs::write(leases_file(&home.home), "{broken").unwrap();
        let error = engine_error(compare_slot_git(&home.ctx(&silent, &out), SLOT).unwrap_err());
        assert_eq!(error.kind, "대여 기록");
        std::fs::write(leases_file(&home.home), "{}").unwrap();
        let git = compare_git(Some("a1"), OLD_SHA, 0);
        seed(&home, &[lease(LEASE_ROLE_WORK, Some(r#"{"branch": "a1", "head": 5}"#))]);
        let error = engine_error(compare_slot_git(&home.ctx(&git, &out), SLOT).unwrap_err());
        assert_eq!(error.detail, format!("대여 기록 형식 오류: {}: {SLOT} 의 git.head 가 글이 아니다", display(&leases_file(&home.home))));
        // 거짓 값 head(빈 글·null)는 unknown 이다.
        seed(&home, &[lease(LEASE_ROLE_WORK, Some(r#"{"branch": "a1", "head": ""}"#))]);
        assert_eq!(compare_slot_git(&home.ctx(&git, &out), SLOT).unwrap().head_relation, HeadRelation::Unknown);
    }

    /// 실제 저장소 슬롯의 대조(설계 표 6-6). 기록은 `record_git_snapshot` 으로 남긴다.
    fn real_compare(home: &SlotHome) -> GitCompareResult {
        let real = RealGit::new(&home.env).unwrap();
        let (out, _) = home.out();
        compare_slot_git(&home.ctx(&real, &out), SLOT).unwrap()
    }

    fn real_record(home: &SlotHome) {
        let real = RealGit::new(&home.env).unwrap();
        let (out, _) = home.out();
        record_git_snapshot(&home.ctx(&real, &out), SLOT, None).unwrap().unwrap();
    }

    #[test]
    fn switch_then_phase0_compare_is_clean() {
        // 바꿔 옮김: 실제 git 으로 브랜치를 바꾼 뒤 상태를 기록하면 대조는 match 다.
        let home = SlotHome::new();
        seed(&home, &[lease(LEASE_ROLE_WORK, None)]);
        home.git(&home.slot, &["checkout", "-q", "-b", "task/main"]);
        real_record(&home);
        let result = real_compare(&home);
        assert!(result.branch_match && result.head_relation == HeadRelation::Match && !result.fail_loud());
        // 기록 뒤 커밋: descendant.
        home.git(&home.slot, &["commit", "-q", "--allow-empty", "-m", "다음"]);
        assert_eq!(real_compare(&home).head_relation, HeadRelation::Descendant);
    }

    #[test]
    fn raw_git_switch_still_diverges() {
        let home = SlotHome::new();
        seed(&home, &[lease(LEASE_ROLE_WORK, None)]);
        home.git(&home.slot, &["checkout", "-q", "-b", "a1"]);
        real_record(&home);
        home.git(&home.slot, &["checkout", "-q", "-b", "a2"]);
        let result = real_compare(&home);
        assert!(!result.branch_match && result.head_relation == HeadRelation::Diverged && result.fail_loud());
    }

    #[test]
    fn real_compare_covers_measured_cases() {
        // 저장 측정 `compare.*`: 관계없는 커밋 diverged, 기록 커밋이 저장소에 없음(128) diverged, 기록 head null unknown,
        // 분리 HEAD 는 branch None, 커밋 없는 브랜치 unknown, 슬롯 폴더 없음은 live 빈 값.
        let home = SlotHome::new();
        seed(&home, &[lease(LEASE_ROLE_WORK, None)]);
        home.git(&home.slot, &["checkout", "-q", "-b", "a1"]);
        real_record(&home);
        home.git(&home.slot, &["checkout", "-q", "--orphan", "tmp"]);
        home.git(&home.slot, &["commit", "-q", "--allow-empty", "-m", "관계없음"]);
        home.git(&home.slot, &["branch", "-q", "-f", "a1", "tmp"]);
        home.git(&home.slot, &["checkout", "-q", "a1"]);
        let unrelated = real_compare(&home);
        assert!(unrelated.branch_match && unrelated.head_relation == HeadRelation::Diverged && unrelated.fail_loud());
        let missing = r#"{"branch": "a1", "head": "1234567890123456789012345678901234567890", "submodules": [], "recorded_at": "t"}"#;
        seed(&home, &[lease(LEASE_ROLE_WORK, Some(missing))]);
        assert_eq!(real_compare(&home).head_relation, HeadRelation::Diverged, "merge-base 128");
        seed(&home, &[lease(LEASE_ROLE_WORK, Some(r#"{"branch": "a1", "head": null}"#))]);
        let null_head = real_compare(&home);
        assert!(null_head.branch_match && null_head.head_relation == HeadRelation::Unknown && !null_head.fail_loud());
        seed(&home, &[lease(LEASE_ROLE_WORK, Some(r#"{"branch": "a1", "head": "abc"}"#))]);
        home.git(&home.slot, &["checkout", "-q", "--detach"]);
        let detached = real_compare(&home);
        assert_eq!((detached.live_branch.clone(), detached.branch_match, detached.head_relation), (JValue::Null, false, HeadRelation::Diverged));
        assert_eq!(
            pm_core::bootstrap_rules::phase0_diverge_reason(&detached),
            "기록 branch `a1` ≠ live branch `None` — 브랜치가 바뀜(세션 중 checkout 또는 외부 개입)"
        );
        home.git(&home.slot, &["checkout", "-q", "--orphan", "fresh"]);
        seed(&home, &[lease(LEASE_ROLE_WORK, Some(r#"{"branch": "fresh", "head": "abc"}"#))]);
        let unborn = real_compare(&home);
        assert!(unborn.branch_match && unborn.head_relation == HeadRelation::Unknown && !unborn.fail_loud());
        std::fs::remove_dir_all(&home.slot).unwrap();
        seed(&home, &[lease(LEASE_ROLE_WORK, Some(r#"{"branch": "a1", "head": "abc"}"#))]);
        let gone = real_compare(&home);
        assert_eq!((gone.live_branch.clone(), gone.branch_match, gone.head_relation), (JValue::Null, false, HeadRelation::Unknown));
        assert!(gone.fail_loud());
    }

    /// 리뷰 F-001: 기록 head(대여 기록 칸)는 `--` 뒤에 가서 `-` 로 시작해도 옵션이 아니다(실제 git 은 객체 이름 오류 128 → 거짓).
    #[test]
    fn is_ancestor_passes_recorded_heads_after_end_of_options() {
        let home = SlotHome::new();
        let real = crate::git::RealGit::new(&home.env).unwrap();
        let slot_git = SlotGit::new(&real, &home.env, &home.slot).unwrap();
        let mark = home.slot.join("MARK");
        let evil = format!("--output={}", crate::paths::display(&mark));
        assert!(!is_ancestor(&slot_git, &evil, "HEAD").unwrap());
        assert!(!mark.exists());
    }
}
