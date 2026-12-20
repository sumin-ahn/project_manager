//! `regression run|check` 명령 시험 (Python `test_regression_verify.py`, `test_board_regression.py`, `test_board_multipm.py`,
//! `test_task_workspace_wiring.py`, `test_subprocess_encoding.py` 의 회귀 몫).
//!
//! 가짜 검증 명령은 임시 폴더의 셸 스크립트다(`common::verify_home`). 실제 cargo·pytest 는 띄우지 않는다.
use crate::common;

use common::verify_home::{json_str, Fake, VerifyHome, SLOT, TASK};
use common::Run;
use std::path::Path;

fn ok(run: &Run) {
    assert_eq!(run.code, 0, "{run:?}");
}

fn code(run: &Run, expected: i32) {
    assert_eq!(run.code, expected, "{run:?}");
}

/// 기록 JSON 의 한 키 값(파싱).
fn field(text: &str, key: &str) -> pm_pycompat::pyjson::JValue {
    let pm_pycompat::pyjson::JValue::Obj(fields) = pm_pycompat::pyjson::loads(text).unwrap() else { panic!("객체 아님: {text}") };
    fields.into_iter().find(|(name, _)| name == key).map(|(_, value)| value).unwrap_or(pm_pycompat::pyjson::JValue::Null)
}

fn keys(text: &str) -> Vec<String> {
    let pm_pycompat::pyjson::JValue::Obj(fields) = pm_pycompat::pyjson::loads(text).unwrap() else { panic!() };
    fields.into_iter().map(|(name, _)| name).collect()
}

fn text_of(value: pm_pycompat::pyjson::JValue) -> String {
    value.as_str().unwrap_or_else(|| panic!("글 아님: {value:?}")).to_string()
}

/// 슬롯 둘(task t1 의 `work/app_1`, task t2 의 `work/app_2`).
fn two_slots(tag: &str, fake: Fake) -> (VerifyHome, std::path::PathBuf) {
    let v = VerifyHome::new(tag, fake);
    let second = v.add_slot("app", 2, "t2");
    (v, second)
}

/// 작업공간 기록 파일 이름들(`regression-workspace-*.json`).
fn workspace_records(v: &VerifyHome) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(v.local())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("regression-workspace-"))
        .collect();
    names.sort();
    names
}

fn workspace_record_for(v: &VerifyHome, slot: &Path) -> Option<String> {
    workspace_records(v)
        .into_iter()
        .map(|name| std::fs::read_to_string(v.local().join(name)).unwrap())
        .find(|text| text_of(field(text, "conf_anchor")) == slot.display().to_string())
}

// ── test_regression_verify.py ─────────────────────────────────────────

#[test]
fn none_runs_nothing_and_writes_no_record() {
    let v = VerifyHome::new("reg-none", Fake::Fail);
    v.areas(Some("none"), Some("none"));
    for action in ["run", "check"] {
        let run = v.pm(&["regression", action, "--task", TASK]);
        ok(&run);
        assert!(run.out.contains("regression: 검증 없음(출처: 저장소). 실행·기록하지 않는다."), "{run:?}");
    }
    assert!(v.record("regression.json").is_none());
}

#[test]
fn command_rc0_is_green_with_the_new_record_keys() {
    let v = VerifyHome::new("reg-green", Fake::Pass);
    let run = v.pm(&["regression", "run", "--task", TASK]);
    ok(&run);
    let record = v.record("regression.json").unwrap();
    assert_eq!(keys(&record), ["head", "status", "rc", "conf_anchor", "command", "ts"]);
    assert_eq!(text_of(field(&record, "status")), "pass");
    assert_eq!(text_of(field(&record, "head")), v.head(&v.slot));
    assert_eq!(text_of(field(&record, "conf_anchor")), v.slot.display().to_string());
    assert_eq!(text_of(field(&record, "command")), v.fake(Fake::Pass));
}

#[test]
fn command_nonzero_rc_is_recorded_red() {
    let v = VerifyHome::new("reg-red", Fake::Fail);
    let run = v.pm(&["regression", "run", "--task", TASK]);
    code(&run, 1);
    assert!(run.out.contains("regression: fail (rc=3) @ "), "{run:?}");
    let record = v.record("regression.json").unwrap();
    assert_eq!(field(&record, "rc"), pm_pycompat::pyjson::JValue::Int(3));
    assert_eq!(text_of(field(&record, "status")), "fail");
}

#[test]
fn head_moving_during_the_run_is_red_head_drift() {
    let v = VerifyHome::new("reg-drift", Fake::Commit);
    let before = v.head(&v.slot);
    let run = v.pm(&["regression", "run", "--task", TASK]);
    code(&run, 1);
    assert!(run.out.contains("regression: fail (rc=head-drift) @ "), "{run:?}");
    let record = v.record("regression.json").unwrap();
    assert_eq!(text_of(field(&record, "rc")), "head-drift");
    assert_eq!(text_of(field(&record, "head")), before);
    assert_ne!(v.head(&v.slot), before);
}

#[test]
fn slot_value_overrides_the_repo_value() {
    let v = VerifyHome::new("reg-slotval", Fake::Fail);
    let pass = v.fake(Fake::Pass);
    v.leases(&format!(
        r#"{{"leases": [{{"slot": "{SLOT}", "repo": "app", "session": "{TASK}", "state": "leased", "role": "work", "verify": "command: {pass}"}}], "tasks": [{{"name": "{TASK}"}}]}}"#
    ));
    let run = v.pm(&["regression", "run", "--task", TASK]);
    ok(&run);
    assert_eq!(text_of(field(&v.record("regression.json").unwrap(), "command")), pass);
}

/// Python `test_regression_verify.py::test_bad_stored_slot_value_is_refused` — 대여 기록에 저장된 슬롯 검증 값이 표기 오류(`user`)면 run·check
/// 모두 `[중단]` 과 `pm-config verify <슬롯> <값>` 안내로 1 이고, 아무것도 실행·기록하지 않는다.
#[test]
fn bad_stored_slot_value_is_refused() {
    let v = VerifyHome::new("reg-badslot", Fake::Pass);
    v.leases(&format!(
        r#"{{"leases": [{{"slot": "{SLOT}", "repo": "app", "session": "{TASK}", "state": "leased", "role": "work", "verify": "user"}}], "tasks": [{{"name": "{TASK}"}}]}}"#
    ));
    for action in ["run", "check"] {
        let run = v.pm(&["regression", action, "--task", TASK]);
        code(&run, 1);
        assert!(run.err.starts_with("[중단] ") && run.err.contains(&format!("pm-config verify {SLOT} <값>")), "{action}: {run:?}");
        assert!(v.record("regression.json").is_none(), "{action}: 기록을 썼다");
        assert!(workspace_records(&v).is_empty(), "{action}: 작업공간 기록을 썼다");
    }
}

#[test]
fn slot_none_turns_off_the_repo_command() {
    let v = VerifyHome::new("reg-slotnone", Fake::Fail);
    v.leases(&format!(
        r#"{{"leases": [{{"slot": "{SLOT}", "repo": "app", "session": "{TASK}", "state": "leased", "role": "work", "verify": "none"}}], "tasks": [{{"name": "{TASK}"}}]}}"#
    ));
    let run = v.pm(&["regression", "run", "--task", TASK]);
    ok(&run);
    assert!(run.out.contains("regression: 검증 없음(출처: 슬롯)."), "{run:?}");
    assert!(v.record("regression.json").is_none());
}

#[test]
fn check_never_runs_and_a_changed_command_is_stale() {
    let v = VerifyHome::new("reg-chk-cmd", Fake::Pass);
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    let before = v.record("regression.json").unwrap();
    ok(&v.pm(&["regression", "check", "--task", TASK]));
    assert_eq!(v.record("regression.json").unwrap(), before, "check 는 실행·기록하지 않는다");
    let echo = v.fake(Fake::Echo);
    v.areas(None, Some(&echo));
    let check = v.pm(&["regression", "check", "--task", TASK]);
    code(&check, 1);
    assert!(check.err.contains("regression: stale(") && check.err.contains("재실행 필요."), "{check:?}");
    assert!(!check.out.contains("out-line"));
}

#[test]
fn check_without_record_is_missing() {
    let v = VerifyHome::new("reg-chk-missing", Fake::Pass);
    let check = v.pm(&["regression", "check", "--task", TASK]);
    code(&check, 1);
    assert!(check.err.contains("regression: 기록 없음. `board.py regression run` 필요."), "{check:?}");
}

/// 바꿔 옮김(D3) — 옛 키 기록은 stale 이 아니라 엔진 오류다.
#[test]
fn check_old_key_record_is_stale() {
    let v = VerifyHome::new("reg-chk-old", Fake::Pass);
    let old = format!(
        r#"{{"head": "{}", "status": "pass", "rc": 0, "n": 3, "conf_anchor": {}, "command": {}, "ts": "x"}}"#,
        v.head(&v.slot),
        json_str(&v.slot.display().to_string()),
        json_str(&v.fake(Fake::Pass))
    );
    std::fs::write(v.local().join("regression.json"), old).unwrap();
    let check = v.pm(&["regression", "check", "--task", TASK]);
    code(&check, 1);
    assert!(check.err.starts_with("[엔진 오류] 회귀 기록: 회귀 기록 형식 오류: "), "{check:?}");
}

/// 분리 홈(홈 자기 행 없음)은 검증 대상이 아니다.
#[test]
fn split_home_is_not_a_target() {
    let v = VerifyHome::new("reg-split", Fake::Fail);
    std::fs::write(
        v.home.pm_dir().join("areas.md"),
        "| repo | prefix | git | verify | owner | base | protected | area_owner |\n|---|---|---|---|---|---|---|---|\n| app |  | https://example.invalid/me/app.git | none | me | main |  | me |\n",
    )
    .unwrap();
    let run = v.pm(&["regression", "run"]);
    ok(&run);
    assert_eq!(run.out, "regression: 검증 대상 아님(PM 홈이 담은 등록 저장소가 없다). 실행·기록하지 않는다.\n");
    assert!(v.record("regression.json").is_none());
}

#[test]
fn folder_without_lease_is_refused() {
    let v = VerifyHome::new("reg-nolease", Fake::Pass);
    let other = v.home.root.join("elsewhere");
    std::fs::create_dir_all(&other).unwrap();
    let run = v.pm(&["regression", "run", "--cwd", other.to_str().unwrap()]);
    code(&run, 1);
    assert!(run.err.contains("는 검증 대상 트리가 아니다 — 대여 행이 있는 슬롯 폴더(work/<repo>_<N>)나 PM 홈에서 실행한다."), "{run:?}");
    assert!(v.record("regression.json").is_none());
}

#[test]
fn embedded_home_runs_its_own_row_value() {
    let v = VerifyHome::new("reg-embedded", Fake::Fail);
    let pass = v.fake(Fake::Pass);
    v.areas(Some(&pass), None);
    let run = v.pm(&["regression", "run"]);
    ok(&run);
    let record = v.record("regression.json").unwrap();
    assert_eq!(text_of(field(&record, "conf_anchor")), v.home.root.display().to_string());
    assert_eq!(text_of(field(&record, "head")), v.head(&v.home.root));
}

#[test]
fn walk_with_one_unset_slot_runs_nothing() {
    let (v, second) = two_slots("reg-walk-unset", Fake::Pass);
    v.areas(None, None);
    let pass = v.fake(Fake::Pass);
    v.leases(&format!(
        r#"{{"leases": [{{"slot": "{SLOT}", "repo": "app", "session": "{TASK}", "state": "leased", "role": "work", "verify": "command: {pass}"}}, {{"slot": "work/app_2", "repo": "app", "session": "t2", "state": "leased", "role": "work"}}], "tasks": [{{"name": "{TASK}"}}, {{"name": "t2"}}]}}"#
    ));
    let run = v.pm(&["regression", "run"]);
    code(&run, 1);
    assert!(run.err.contains("regression: 검증 방법을 정하지 않았다(work/app_2)."), "{run:?}");
    assert!(run.err.contains("이 슬롯만 정하려면 `pm-config verify work/app_2 <값>`."), "{run:?}");
    assert!(!run.out.contains("$ "), "실행 0회: {run:?}");
    assert!(workspace_records(&v).is_empty());
    let _ = second;
}

#[test]
fn walk_runs_each_slot_with_its_own_value() {
    let (v, second) = two_slots("reg-walk-own", Fake::Pass);
    let echo = v.fake(Fake::Echo);
    v.leases(&format!(
        r#"{{"leases": [{{"slot": "{SLOT}", "repo": "app", "session": "{TASK}", "state": "leased", "role": "work"}}, {{"slot": "work/app_2", "repo": "app", "session": "t2", "state": "leased", "role": "work", "verify": "command: {echo}"}}], "tasks": [{{"name": "{TASK}"}}, {{"name": "t2"}}]}}"#
    ));
    let run = v.pm(&["regression", "run"]);
    ok(&run);
    assert!(run.out.contains("regression(M=2): skip 0 · run 2 · green"), "{run:?}");
    assert_eq!(text_of(field(&workspace_record_for(&v, &v.slot).unwrap(), "command")), v.fake(Fake::Pass));
    assert_eq!(text_of(field(&workspace_record_for(&v, &second).unwrap(), "command")), echo);
    assert_eq!(text_of(field(&workspace_record_for(&v, &second).unwrap(), "session")), "t2");
}

#[test]
fn walk_skips_none_slots_and_reports_red() {
    let (v, _second) = two_slots("reg-walk-none", Fake::Fail);
    v.leases(&format!(
        r#"{{"leases": [{{"slot": "{SLOT}", "repo": "app", "session": "{TASK}", "state": "leased", "role": "work"}}, {{"slot": "work/app_2", "repo": "app", "session": "t2", "state": "leased", "role": "work", "verify": "none"}}], "tasks": [{{"name": "{TASK}"}}, {{"name": "t2"}}]}}"#
    ));
    let run = v.pm(&["regression", "run"]);
    code(&run, 1);
    assert!(run.err.contains("regression(M=2): skip 0 · run 1 · 검증 없음 [t2@work/app_2] · RED [t1@work/app_1]"), "{run:?}");
}

#[test]
fn walk_check_lists_no_verify_slots_outside_green() {
    let (v, _second) = two_slots("reg-walk-chk", Fake::Pass);
    v.leases(&format!(
        r#"{{"leases": [{{"slot": "{SLOT}", "repo": "app", "session": "{TASK}", "state": "leased", "role": "work"}}, {{"slot": "work/app_2", "repo": "app", "session": "t2", "state": "leased", "role": "work", "verify": "none"}}], "tasks": [{{"name": "{TASK}"}}, {{"name": "t2"}}]}}"#
    ));
    ok(&v.pm(&["regression", "run"]));
    let check = v.pm(&["regression", "check"]);
    ok(&check);
    assert_eq!(check.out, "regression(M=2): green [t1@work/app_1] · 검증 없음 [t2@work/app_2]\n");
}

#[test]
fn piped_walk_prints_each_label_before_its_child_output() {
    let (v, second) = two_slots("reg-walk-pipe", Fake::Echo);
    let run = v.pm(&["regression", "run"]);
    ok(&run);
    let first_label = run.out.find("regression[t1@work/app_1]: $ ").unwrap();
    let first_child = run.out.find("out-line").unwrap();
    let second_label = run.out.find("regression[t2@work/app_2]: $ ").unwrap();
    let second_child = run.out[second_label..].find("out-line").unwrap() + second_label;
    assert!(first_label < first_child && first_child < second_label && second_label < second_child, "{run:?}");
    let _ = second;
}

#[test]
fn cwd_turns_off_the_walk() {
    let (v, second) = two_slots("reg-cwd-walk", Fake::Pass);
    let run = v.pm(&["regression", "run", "--cwd", second.to_str().unwrap()]);
    ok(&run);
    assert!(!run.out.contains("M=2"), "{run:?}");
    assert_eq!(text_of(field(&v.record("regression.json").unwrap(), "conf_anchor")), second.display().to_string());
    assert!(workspace_records(&v).is_empty());
}

// ── test_board_regression.py (회귀 명령 몫) ───────────────────────────

#[test]
fn check_rejects_a_damaged_core_record() {
    let v = VerifyHome::new("reg-damaged", Fake::Pass);
    for (text, detail) in [("{broken", "Expecting property name"), ("[1]", "최상위가 list 다")] {
        std::fs::write(v.local().join("regression.json"), text).unwrap();
        let check = v.pm(&["regression", "check", "--task", TASK]);
        code(&check, 1);
        assert!(check.err.starts_with("[엔진 오류] 회귀 기록: 회귀 기록 형식 오류: ") && check.err.contains(detail), "{check:?}");
    }
}

/// 바꿔 옮김(D3) — 옛 키 기록은 엔진 오류, 명령이 바뀐 green 기록은 stale.
#[test]
fn check_rejects_old_record_and_command_drift() {
    let v = VerifyHome::new("reg-old-drift", Fake::Pass);
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    let record = v.record("regression.json").unwrap();
    std::fs::write(v.local().join("regression.json"), record.replacen("\"ts\"", "\"session\": null, \"ts\"", 1)).unwrap();
    let check = v.pm(&["regression", "check", "--task", TASK]);
    assert!(check.err.contains("키가 다르다"), "{check:?}");
    std::fs::write(v.local().join("regression.json"), &record).unwrap();
    v.areas(None, Some(&v.fake(Fake::Echo)));
    let check = v.pm(&["regression", "check", "--task", TASK]);
    code(&check, 1);
    assert!(check.err.contains("regression: stale("), "{check:?}");
}

#[test]
fn single_run_records_target_cwd_head_and_anchor() {
    let v = VerifyHome::new("reg-single", Fake::Pass);
    let run = v.pm(&["regression", "run", "--cwd", v.slot.to_str().unwrap()]);
    ok(&run);
    assert!(run.out.contains(&format!("regression: $ {}  (cwd={})", v.fake(Fake::Pass), v.slot.display())), "{run:?}");
    let record = v.record("regression.json").unwrap();
    assert_eq!(text_of(field(&record, "head")), v.head(&v.slot));
    assert_eq!(text_of(field(&record, "conf_anchor")), v.slot.display().to_string());
}

#[test]
fn single_check_turns_stale_when_recorded_target_head_changes() {
    let v = VerifyHome::new("reg-single-stale", Fake::Pass);
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    v.commit(&v.slot);
    let check = v.pm(&["regression", "check", "--task", TASK]);
    code(&check, 1);
    assert!(check.err.contains("regression: stale("), "{check:?}");
}

#[test]
fn single_check_fails_closed_for_a_record_of_another_tree() {
    let v = VerifyHome::new("reg-other-tree", Fake::Pass);
    v.areas(Some(&v.fake(Fake::Pass)), Some(&v.fake(Fake::Pass)));
    ok(&v.pm(&["regression", "run"]));
    let check = v.pm(&["regression", "check", "--task", TASK]);
    code(&check, 1);
    assert!(check.err.contains("regression: stale("), "{check:?}");
}

#[test]
fn run_real_red_keeps_its_rc() {
    let v = VerifyHome::new("reg-real-red", Fake::Fail);
    code(&v.pm(&["regression", "run", "--task", TASK]), 1);
    let check = v.pm(&["regression", "check", "--task", TASK]);
    code(&check, 1);
    assert!(check.err.contains("regression: RED @ ") && check.err.contains("(rc=3). push 차단."), "{check:?}");
}

/// 상대 `--cwd` 도 절대 경로로 기록한다(실행 폴더 기준).
#[test]
fn recorded_anchor_is_absolute() {
    let v = VerifyHome::new("reg-relative", Fake::Pass);
    let run = v.pm(&["regression", "run", "--cwd", "work/app_1"]);
    ok(&run);
    assert_eq!(text_of(field(&v.record("regression.json").unwrap(), "conf_anchor")), v.slot.display().to_string());
}

/// 실 자식 하나 — 자식 출력은 그대로 이어지고(표준 출력·오류 분리) rc 로 판정한다.
#[test]
fn run_regression_cmd_with_real_child_splits_streams() {
    let v = VerifyHome::new("reg-streams", Fake::Echo);
    let run = v.pm(&["regression", "run", "--task", TASK]);
    ok(&run);
    // 물려받은 출력은 바이트 그대로다(Windows 의 `echo` 는 CRLF).
    assert!(run.out.contains("out-line") && !run.out.contains("err-line"), "{run:?}");
    assert!(run.err.contains("err-line") && !run.err.contains("out-line"), "{run:?}");
}

#[test]
fn multi_slot_regression_keeps_per_slot_head_override() {
    let (v, second) = two_slots("reg-multi-head", Fake::Pass);
    ok(&v.pm(&["regression", "run"]));
    assert_eq!(text_of(field(&workspace_record_for(&v, &v.slot).unwrap(), "head")), v.head(&v.slot));
    assert_eq!(text_of(field(&workspace_record_for(&v, &second).unwrap(), "head")), v.head(&second));
}

#[test]
fn multi_check_label_names_rc_and_missing() {
    let (v, second) = two_slots("reg-multi-label", Fake::Fail);
    v.leases(&format!(
        r#"{{"leases": [{{"slot": "{SLOT}", "repo": "app", "session": "{TASK}", "state": "leased", "role": "work"}}, {{"slot": "work/app_2", "repo": "app", "session": "t2", "state": "leased", "role": "work"}}], "tasks": [{{"name": "{TASK}"}}, {{"name": "t2"}}]}}"#
    ));
    code(&v.pm(&["regression", "run", "--task", TASK]), 1);
    code(&v.pm(&["regression", "run"]), 1);
    std::fs::remove_file(v.local().join(workspace_records(&v).into_iter().find(|name| {
        text_of(field(&std::fs::read_to_string(v.local().join(name)).unwrap(), "conf_anchor")) == second.display().to_string()
    }).unwrap()))
    .unwrap();
    let check = v.pm(&["regression", "check"]);
    code(&check, 1);
    assert!(check.err.contains("미검증 슬롯 [t1@work/app_1=red(rc=3), t2@work/app_2=missing]"), "{check:?}");
}

#[test]
fn multi_run_skips_green_slots() {
    let (v, _second) = two_slots("reg-multi-skip", Fake::Pass);
    ok(&v.pm(&["regression", "run"]));
    let again = v.pm(&["regression", "run"]);
    ok(&again);
    assert!(again.out.contains("regression(M=2): skip 2 · run 0 · green"), "{again:?}");
}

/// 플랫폼 선언이 없는 core 실행은 자식 하나와 6키 기록이다.
#[test]
fn no_platform_core_keeps_one_child_and_the_flat_record_shape() {
    let v = VerifyHome::new("reg-flat", Fake::Echo);
    let run = v.pm(&["regression", "run", "--task", TASK]);
    ok(&run);
    assert_eq!(run.out.matches("out-line").count(), 1);
    assert_eq!(keys(&v.record("regression.json").unwrap()), ["head", "status", "rc", "conf_anchor", "command", "ts"]);
}

/// 플랫폼 선언이 있어도 regression run 은 core 만 돈다(플랫폼 칸은 live-test record 몫).
#[test]
fn t0936_development_core_only() {
    let v = VerifyHome::new("reg-core-only", Fake::Pass);
    v.platforms(&[("linux", &v.fake(Fake::Echo))]);
    let run = v.pm(&["regression", "run", "--task", TASK]);
    ok(&run);
    assert!(!run.out.contains("out-line"), "{run:?}");
    assert_eq!(keys(&v.record("regression.json").unwrap()), ["head", "status", "rc", "conf_anchor", "command", "ts"]);
}

#[test]
fn t0936_multi_slot_core_only() {
    let (v, second) = two_slots("reg-multi-core", Fake::Pass);
    v.platforms(&[("linux", &v.fake(Fake::Echo))]);
    let run = v.pm(&["regression", "run"]);
    ok(&run);
    assert!(!run.out.contains("out-line"), "{run:?}");
    assert!(workspace_record_for(&v, &second).is_some());
}

/// 기록 head 는 실행 시작 HEAD 다(실행 중 바뀌면 head-drift).
#[test]
fn t0936_core_start_head_binding() {
    let v = VerifyHome::new("reg-start-head", Fake::Commit);
    let start = v.head(&v.slot);
    code(&v.pm(&["regression", "run", "--task", TASK]), 1);
    assert_eq!(text_of(field(&v.record("regression.json").unwrap(), "head")), start);
}

/// 바꿔 옮김(D2·D3) — 키가 더해지거나 빠진 기록, 깨진 파일은 엔진 오류다.
#[test]
fn t0936_core_record_integrity() {
    let v = VerifyHome::new("reg-integrity", Fake::Pass);
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    let record = v.record("regression.json").unwrap();
    for broken in [record.replacen("\"ts\"", "\"extra\": 1, \"ts\"", 1), record.replacen(", \"command\"", ", \"x_command\"", 1)] {
        std::fs::write(v.local().join("regression.json"), broken).unwrap();
        let check = v.pm(&["regression", "check", "--task", TASK]);
        code(&check, 1);
        assert!(check.err.contains("[엔진 오류] 회귀 기록: 회귀 기록 형식 오류: ") && check.err.contains("키가 다르다"), "{check:?}");
    }
}

#[test]
fn t0936_core_record_integrity_corrupt_file() {
    let v = VerifyHome::new("reg-corrupt", Fake::Pass);
    std::fs::write(v.local().join("regression.json"), b"\xff\xfe").unwrap();
    let check = v.pm(&["regression", "check", "--task", TASK]);
    code(&check, 1);
    assert!(check.err.starts_with("[엔진 오류]"), "{check:?}");
    let run = v.pm(&["regression", "run", "--task", TASK]);
    ok(&run);
}

/// 바꿔 옮김 — 기록 자리가 없으면(처음) check 는 기록 없음, run 은 자리를 만들어 쓴다.
#[test]
fn t0936_core_record_integrity_cold_flag_coordinates() {
    let v = VerifyHome::new("reg-cold", Fake::Pass);
    assert!(v.record("regression.json").is_none());
    code(&v.pm(&["regression", "check", "--task", TASK]), 1);
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    assert!(v.record("regression.json").is_some());
}

#[test]
fn t0983_all_workspaces_run_with_own_commands_and_records() {
    let (v, second) = two_slots("reg-t0983-all", Fake::Pass);
    let run = v.pm(&["regression", "run"]);
    ok(&run);
    for (slot, session) in [(&v.slot, TASK), (&second, "t2")] {
        let record = workspace_record_for(&v, slot).unwrap();
        assert_eq!(keys(&record), ["head", "status", "rc", "conf_anchor", "command", "ts", "session"]);
        assert_eq!(text_of(field(&record, "session")), session);
    }
    assert!(v.record("regression.json").is_none());
}

#[test]
fn t0983_green_reuse_and_second_workspace_defects() {
    let (v, second) = two_slots("reg-t0983-reuse", Fake::Pass);
    ok(&v.pm(&["regression", "run"]));
    v.commit(&second);
    let run = v.pm(&["regression", "run"]);
    ok(&run);
    assert!(run.out.contains("skip 1 · run 1"), "{run:?}");
}

/// 환경의 세션 이름은 순회를 좁히지 않는다.
#[test]
fn t0983_env_never_narrows_the_workspaces() {
    let (v, _second) = two_slots("reg-t0983-env", Fake::Pass);
    for name in ["PM_SESSION_NAME", "CLAUDE_SESSION_NAME"] {
        let run = v.home.pm_env(&["regression", "check"], &[(name, TASK)]);
        code(&run, 1);
        assert!(run.err.contains("regression(M=2): 미검증 슬롯 [t1@work/app_1=missing, t2@work/app_2=missing]"), "{run:?}");
    }
}

#[test]
fn t0983_idle_and_readonly_are_not_run_targets() {
    let v = VerifyHome::new("reg-t0983-idle", Fake::Pass);
    v.add_slot("app", 2, "t2");
    v.add_slot("app", 3, "t3");
    v.leases(&format!(
        r#"{{"leases": [{{"slot": "{SLOT}", "repo": "app", "session": "{TASK}", "state": "leased", "role": "work"}}, {{"slot": "work/app_2", "repo": "app", "session": "t2", "state": "idle", "role": "work"}}, {{"slot": "work/app_3", "repo": "app", "session": "t3", "state": "leased", "role": "readonly"}}], "tasks": [{{"name": "{TASK}"}}, {{"name": "t2"}}, {{"name": "t3"}}]}}"#
    ));
    let run = v.pm(&["regression", "run"]);
    ok(&run);
    assert!(!run.out.contains("M="), "대여 작업공간 하나면 순회가 아니다: {run:?}");
}

#[test]
fn t0983_bad_records_is_refused_before_execution() {
    let v = VerifyHome::new("reg-t0983-bad", Fake::Pass);
    v.leases(r#"{"leases": [{"slot": "work/app_1", "repo": "app", "state": "leased", "role": "work"}], "tasks": []}"#);
    let run = v.pm(&["regression", "run"]);
    code(&run, 1);
    assert!(run.err.starts_with("[중단] "), "{run:?}");
    assert!(!run.out.contains("$ "));
}

#[test]
fn t0983_second_failure_still_runs_third_and_names_workspace() {
    let v = VerifyHome::new("reg-t0983-third", Fake::Pass);
    v.add_slot("app", 2, "t2");
    v.add_slot("app", 3, "t3");
    let fail = v.fake(Fake::Fail);
    v.leases(&format!(
        r#"{{"leases": [{{"slot": "{SLOT}", "repo": "app", "session": "{TASK}", "state": "leased", "role": "work"}}, {{"slot": "work/app_2", "repo": "app", "session": "t2", "state": "leased", "role": "work", "verify": "command: {fail}"}}, {{"slot": "work/app_3", "repo": "app", "session": "t3", "state": "leased", "role": "work"}}], "tasks": [{{"name": "{TASK}"}}, {{"name": "t2"}}, {{"name": "t3"}}]}}"#
    ));
    let run = v.pm(&["regression", "run"]);
    code(&run, 1);
    assert!(run.out.contains("regression[t3@work/app_3]: pass"), "{run:?}");
    assert!(run.err.contains("regression(M=3): skip 0 · run 3 · RED [t2@work/app_2]"), "{run:?}");
}

/// 옛 task 이름 기록(`regression-<task>.json`)은 작업공간 증거가 아니다.
#[test]
fn t0983_old_task_record_is_not_shared_workspace_evidence() {
    let (v, _second) = two_slots("reg-t0983-oldtask", Fake::Pass);
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    std::fs::rename(v.local().join("regression.json"), v.local().join("regression-t1.json")).unwrap();
    let check = v.pm(&["regression", "check"]);
    code(&check, 1);
    assert!(check.err.contains("t1@work/app_1=missing"), "{check:?}");
}

#[test]
fn t0983_single_pinned_and_task_selection_contracts() {
    let (v, second) = two_slots("reg-t0983-single", Fake::Pass);
    let run = v.pm(&["regression", "run", "--task", "t2"]);
    ok(&run);
    assert!(run.out.starts_with(&format!("regression: 작업공간(task t2) → {}\n", second.display())), "{run:?}");
    assert_eq!(text_of(field(&v.record("regression.json").unwrap(), "conf_anchor")), second.display().to_string());
}

/// 작업공간 기록은 자기 좌표(conf_anchor·session)가 맞아야 green 이다.
#[test]
fn t0983_workspace_record_requires_its_coordinates() {
    let (v, second) = two_slots("reg-t0983-coord", Fake::Pass);
    ok(&v.pm(&["regression", "run"]));
    let name = workspace_records(&v)
        .into_iter()
        .find(|name| text_of(field(&std::fs::read_to_string(v.local().join(name)).unwrap(), "conf_anchor")) == second.display().to_string())
        .unwrap();
    let text = std::fs::read_to_string(v.local().join(&name)).unwrap();
    std::fs::write(v.local().join(&name), text.replace("\"session\": \"t2\"", "\"session\": \"other\"")).unwrap();
    let check = v.pm(&["regression", "check"]);
    code(&check, 1);
    assert!(check.err.contains("t2@work/app_2=stale"), "{check:?}");
}

/// 작업공간 기록 읽기 실패는 PM 홈 기록으로 대신하지 않는다(엔진 오류).
#[test]
fn t0983_io_failure_never_falls_back_to_home() {
    let (v, _second) = two_slots("reg-t0983-io", Fake::Pass);
    ok(&v.pm(&["regression", "run"]));
    for name in workspace_records(&v) {
        std::fs::write(v.local().join(name), "{broken").unwrap();
    }
    let check = v.pm(&["regression", "check"]);
    code(&check, 1);
    assert!(check.err.starts_with("[엔진 오류] 회귀 기록: "), "{check:?}");
}

#[test]
fn t0983_row_command_drift_only_reruns_its_workspace() {
    let (v, _second) = two_slots("reg-t0983-cmd", Fake::Pass);
    ok(&v.pm(&["regression", "run"]));
    let echo = v.fake(Fake::Echo);
    v.leases(&format!(
        r#"{{"leases": [{{"slot": "{SLOT}", "repo": "app", "session": "{TASK}", "state": "leased", "role": "work"}}, {{"slot": "work/app_2", "repo": "app", "session": "t2", "state": "leased", "role": "work", "verify": "command: {echo}"}}], "tasks": [{{"name": "{TASK}"}}, {{"name": "t2"}}]}}"#
    ));
    let run = v.pm(&["regression", "run"]);
    ok(&run);
    assert!(run.out.contains("skip 1 · run 1") && run.out.contains("regression[t2@work/app_2]: $ "), "{run:?}");
}

#[test]
fn t0983_second_workspace_head_drift_is_red() {
    let (v, _second) = two_slots("reg-t0983-drift", Fake::Pass);
    let commit = v.fake(Fake::Commit);
    v.leases(&format!(
        r#"{{"leases": [{{"slot": "{SLOT}", "repo": "app", "session": "{TASK}", "state": "leased", "role": "work"}}, {{"slot": "work/app_2", "repo": "app", "session": "t2", "state": "leased", "role": "work", "verify": "command: {commit}"}}], "tasks": [{{"name": "{TASK}"}}, {{"name": "t2"}}]}}"#
    ));
    let run = v.pm(&["regression", "run"]);
    code(&run, 1);
    assert!(run.out.contains("regression[t2@work/app_2]: fail (rc=head-drift)"), "{run:?}");
}

/// 기록 자리가 무효(보호 훅 폴더 꼴의 뿌리에 홈 표지 없음, R7-06 P1)면 pass 기록을 쓰지 않는다.
#[test]
fn t0983_broken_sidecar_never_gets_a_pass_record() {
    let v = VerifyHome::new("reg-t0983-sidecar", Fake::Pass);
    broken_sidecar(&v, &v.slot);
    let run = v.pm(&["regression", "run", "--task", TASK]);
    code(&run, 1);
    assert!(run.err.contains("regression: 보호 훅 engine-root 기록 자리가 무효다. 실행·기록하지 않는다."), "{run:?}");
    let check = v.pm(&["regression", "check", "--task", TASK]);
    code(&check, 1);
    assert!(v.record("regression.json").is_none());
}

/// 대상 트리의 hooksPath 를 보호 훅 폴더 꼴(`<뿌리>/.project_manager/.local/repo-hooks/app`)로 두되 그 뿌리에 홈 표지
/// (`install.json`)가 없다(무효, R7-06 설계 11.2절).
pub fn broken_sidecar(v: &VerifyHome, tree: &Path) {
    let hooks = tree.join("hooks-root").join(".project_manager").join(".local").join("repo-hooks").join("app");
    std::fs::create_dir_all(&hooks).unwrap();
    v.home.git(tree, &["config", "core.hooksPath", hooks.to_str().unwrap()]);
}

#[test]
fn t0983_selected_task_workspace_stays_single() {
    let (v, _second) = two_slots("reg-t0983-selected", Fake::Pass);
    let check = v.pm(&["regression", "check", "--task", TASK]);
    code(&check, 1);
    assert!(check.err.contains("regression: 기록 없음."), "{check:?}");
    assert!(!check.err.contains("M=2"));
}

#[test]
fn t0983_single_lease_keeps_this_tree_path() {
    let v = VerifyHome::new("reg-t0983-onelease", Fake::Pass);
    v.areas(Some(&v.fake(Fake::Pass)), Some(&v.fake(Fake::Pass)));
    ok(&v.pm(&["regression", "run"]));
    assert_eq!(text_of(field(&v.record("regression.json").unwrap(), "conf_anchor")), v.home.root.display().to_string());
}

#[test]
fn t0983_unicode_workspace_names_have_distinct_flags() {
    let v = VerifyHome::new("reg-t0983-uni", Fake::Pass);
    v.add_slot("app", 2, "작업");
    ok(&v.pm(&["regression", "run"]));
    assert_eq!(workspace_records(&v).len(), 2);
}

// ── test_board_multipm.py (회귀 몫) ───────────────────────────────────

#[test]
fn regression_run_rc0_records_pass_unchanged() {
    let v = VerifyHome::new("mp-rc0", Fake::Pass);
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    assert_eq!(text_of(field(&v.record("regression.json").unwrap(), "status")), "pass");
}

#[test]
fn regression_run_nonzero_records_fail_with_its_rc() {
    let v = VerifyHome::new("mp-rc", Fake::Fail);
    code(&v.pm(&["regression", "run", "--task", TASK]), 1);
    let check = v.pm(&["regression", "check", "--task", TASK]);
    code(&check, 1);
    assert!(check.err.contains("(rc=3). push 차단."), "{check:?}");
}

#[test]
fn regression_run_single_lease_uses_shared_flag_and_repo_cwd() {
    let v = VerifyHome::new("mp-single", Fake::Pass);
    v.areas(Some(&v.fake(Fake::Pass)), None);
    let run = v.pm(&["regression", "run"]);
    ok(&run);
    assert!(run.out.contains(&format!("(cwd={})", v.home.root.display())), "{run:?}");
    assert!(v.record("regression.json").is_some());
}

#[test]
fn regression_multi_run_all_missing_runs_all_green() {
    let (v, second) = two_slots("mp-all", Fake::Pass);
    ok(&v.pm(&["regression", "run"]));
    assert!(workspace_record_for(&v, &v.slot).is_some() && workspace_record_for(&v, &second).is_some());
}

#[test]
fn regression_multi_run_one_unset_slot_runs_nothing() {
    let (v, _second) = two_slots("mp-unset", Fake::Pass);
    v.areas(None, None);
    let run = v.pm(&["regression", "run"]);
    code(&run, 1);
    assert!(run.err.contains("regression: 검증 방법을 정하지 않았다(work/app_1)."), "{run:?}");
    assert!(workspace_records(&v).is_empty());
}

#[test]
fn regression_multi_run_one_red_blocks_push() {
    let (v, _second) = two_slots("mp-red", Fake::Pass);
    let fail = v.fake(Fake::Fail);
    v.leases(&format!(
        r#"{{"leases": [{{"slot": "{SLOT}", "repo": "app", "session": "{TASK}", "state": "leased", "role": "work", "verify": "command: {fail}"}}, {{"slot": "work/app_2", "repo": "app", "session": "t2", "state": "leased", "role": "work"}}], "tasks": [{{"name": "{TASK}"}}, {{"name": "t2"}}]}}"#
    ));
    let run = v.pm(&["regression", "run"]);
    code(&run, 1);
    assert!(run.err.contains("RED [t1@work/app_1]"), "{run:?}");
}

#[test]
fn regression_multi_run_check_first_skips_green_runs_missing() {
    let (v, second) = two_slots("mp-skip", Fake::Pass);
    ok(&v.pm(&["regression", "run"]));
    let name = workspace_records(&v)
        .into_iter()
        .find(|name| text_of(field(&std::fs::read_to_string(v.local().join(name)).unwrap(), "conf_anchor")) == second.display().to_string())
        .unwrap();
    std::fs::remove_file(v.local().join(name)).unwrap();
    let run = v.pm(&["regression", "run"]);
    ok(&run);
    assert!(run.out.contains("skip 1 · run 1") && run.out.contains("regression[t2@work/app_2]: $ "), "{run:?}");
}

#[test]
fn regression_multi_run_stale_head_reruns() {
    let (v, _second) = two_slots("mp-stale", Fake::Pass);
    ok(&v.pm(&["regression", "run"]));
    v.commit(&v.slot);
    let run = v.pm(&["regression", "run"]);
    ok(&run);
    assert!(run.out.contains("skip 1 · run 1") && run.out.contains("regression[t1@work/app_1]: $ "), "{run:?}");
}

#[test]
fn regression_multi_check_all_green_passes() {
    let (v, _second) = two_slots("mp-green", Fake::Pass);
    ok(&v.pm(&["regression", "run"]));
    let check = v.pm(&["regression", "check"]);
    ok(&check);
    assert_eq!(check.out, "regression(M=2): green [t1@work/app_1, t2@work/app_2]\n");
}

#[test]
fn regression_multi_check_one_stale_blocks_and_names() {
    let (v, second) = two_slots("mp-one-stale", Fake::Pass);
    ok(&v.pm(&["regression", "run"]));
    v.commit(&second);
    let check = v.pm(&["regression", "check"]);
    code(&check, 1);
    assert_eq!(check.err, "regression(M=2): 미검증 슬롯 [t2@work/app_2=stale(rc=0)]. `regression run` 필요.\n");
}

#[test]
fn regression_multi_check_missing_flag_blocks() {
    let (v, _second) = two_slots("mp-missing", Fake::Pass);
    let check = v.pm(&["regression", "check"]);
    code(&check, 1);
    assert!(check.err.contains("=missing"), "{check:?}");
}

#[test]
fn regression_multi_check_red_flag_blocks() {
    let (v, _second) = two_slots("mp-redflag", Fake::Fail);
    code(&v.pm(&["regression", "run"]), 1);
    let check = v.pm(&["regression", "check"]);
    code(&check, 1);
    assert!(check.err.contains("t1@work/app_1=red(rc=3)"), "{check:?}");
}

#[test]
fn regression_multi_check_skips_none_slots() {
    let (v, _second) = two_slots("mp-none", Fake::Pass);
    v.leases(&format!(
        r#"{{"leases": [{{"slot": "{SLOT}", "repo": "app", "session": "{TASK}", "state": "leased", "role": "work", "verify": "none"}}, {{"slot": "work/app_2", "repo": "app", "session": "t2", "state": "leased", "role": "work"}}], "tasks": [{{"name": "{TASK}"}}, {{"name": "t2"}}]}}"#
    ));
    ok(&v.pm(&["regression", "run"]));
    let check = v.pm(&["regression", "check"]);
    ok(&check);
    assert_eq!(check.out, "regression(M=2): green [t2@work/app_2] · 검증 없음 [t1@work/app_1]\n");
}

#[test]
fn regression_multi_run_recovers_after_fix() {
    let (v, _second) = two_slots("mp-recover", Fake::Fail);
    code(&v.pm(&["regression", "run"]), 1);
    v.areas(None, Some(&v.fake(Fake::Pass)));
    ok(&v.pm(&["regression", "run"]));
    ok(&v.pm(&["regression", "check"]));
}

#[test]
fn regression_multi_check_ignores_env_session() {
    let (v, _second) = two_slots("mp-env", Fake::Pass);
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    let check = v.home.pm_env(&["regression", "check"], &[("PM_SESSION_NAME", TASK)]);
    code(&check, 1);
}

#[test]
fn regression_multi_check_ignores_claude_env_alias() {
    let (v, _second) = two_slots("mp-alias", Fake::Pass);
    let check = v.home.pm_env(&["regression", "check"], &[("CLAUDE_SESSION_NAME", TASK)]);
    code(&check, 1);
    assert!(check.err.contains("M=2"), "{check:?}");
}

#[test]
fn regression_multi_run_ignores_env_session() {
    let (v, _second) = two_slots("mp-run-env", Fake::Fail);
    let run = v.home.pm_env(&["regression", "run"], &[("PM_SESSION_NAME", "t2")]);
    code(&run, 1);
    assert!(run.err.contains("run 2"), "{run:?}");
}

#[test]
fn regression_run_explicit_session_narrows_in_multi() {
    let (v, second) = two_slots("mp-narrow", Fake::Pass);
    let run = v.pm(&["regression", "run", "--task", "t2"]);
    ok(&run);
    assert!(!run.out.contains("M=2"));
    assert_eq!(text_of(field(&v.record("regression.json").unwrap(), "conf_anchor")), second.display().to_string());
}

#[test]
fn regression_run_explicit_cwd_skips_multi_dispatch() {
    let (v, _second) = two_slots("mp-cwd", Fake::Pass);
    let run = v.pm(&["regression", "run", "--cwd", v.slot.to_str().unwrap()]);
    ok(&run);
    assert!(!run.out.contains("M=2") && v.record("regression.json").is_some(), "{run:?}");
}

// ── test_task_workspace_wiring.py (회귀 몫) ───────────────────────────

#[test]
fn regression_run_task_threads_absolute_cwd_and_surfaces() {
    let v = VerifyHome::new("tw-abs", Fake::Pass);
    let run = v.pm(&["regression", "run", "--task", TASK]);
    ok(&run);
    assert!(run.out.starts_with(&format!("regression: 작업공간(task t1) → {}\n", v.slot.display())), "{run:?}");
    assert!(run.out.contains(&format!("(cwd={})", v.slot.display())));
}

#[test]
fn regression_run_task_ambiguous_holding_fails_loud() {
    let v = VerifyHome::new("tw-ambiguous", Fake::Pass);
    v.add_slot("app", 2, TASK);
    let run = v.pm(&["regression", "run", "--task", TASK]);
    code(&run, 1);
    assert!(run.err.starts_with("[중단]"), "{run:?}");
    assert!(v.record("regression.json").is_none());
}

#[test]
fn regression_run_task_repo_selects_unique_owned_workspace() {
    let v = VerifyHome::new("tw-repo", Fake::Pass);
    let other = v.add_slot("other", 1, TASK);
    let run = v.pm(&["regression", "run", "--task", TASK, "--repo", "app"]);
    ok(&run);
    assert_eq!(text_of(field(&v.record("regression.json").unwrap(), "conf_anchor")), v.slot.display().to_string());
    let _ = other;
}

#[test]
fn regression_run_rejects_task_cwd_before_subprocess() {
    let v = VerifyHome::new("tw-task-cwd", Fake::Pass);
    let run = v.pm(&["regression", "run", "--task", TASK, "--cwd", v.slot.to_str().unwrap()]);
    code(&run, 1);
    assert_eq!(run.err, "[중단] --task 모드에서는 --cwd를 명시할 수 없다, 외부 경로 override를 허용하지 않는다. 기존 repo/slot 좌표로 선택하라.\n");
    assert!(v.record("regression.json").is_none());
}

#[test]
fn regression_run_non_task_cwd_remains_override() {
    let v = VerifyHome::new("tw-cwd", Fake::Pass);
    ok(&v.pm(&["regression", "run", "--cwd", v.slot.to_str().unwrap()]));
    assert_eq!(text_of(field(&v.record("regression.json").unwrap(), "conf_anchor")), v.slot.display().to_string());
}

// ── test_subprocess_encoding.py ─────────────────────────────────────

/// 검증 명령 자식은 `PYTHONUTF8=1`·`PYTHONIOENCODING=utf-8` 을 받고 나머지 환경은 그대로다.
#[test]
fn regression_run_child_forces_utf8_env() {
    let v = VerifyHome::new("enc", Fake::Pass);
    let folder = v.home.tmp.0.join("fake");
    #[cfg(unix)]
    let command = {
        let path = folder.join("envprint");
        common::fake_exec::write_executable(&path, "#!/bin/sh\necho \"U=$PYTHONUTF8 E=$PYTHONIOENCODING K=$KEEP_ME\"\n");
        path
    };
    #[cfg(windows)]
    let command = {
        let path = folder.join("envprint.cmd");
        std::fs::write(&path, "@echo off\r\necho U=%PYTHONUTF8% E=%PYTHONIOENCODING% K=%KEEP_ME%\r\n").unwrap();
        path
    };
    v.areas(None, Some(command.to_str().unwrap()));
    let run = v.home.pm_env(&["regression", "run", "--task", TASK], &[("KEEP_ME", "kept"), ("PYTHONIOENCODING", "latin-1")]);
    ok(&run);
    assert!(run.out.contains("U=1 E=utf-8 K=kept"), "{run:?}");
}

// ── D6, `.git` 없는 대여 슬롯 ────────────────────────────────────────

/// D6 — 빈 `--cwd` 는 PM 홈으로 바꾸지 않고 거절한다.
#[test]
fn empty_cwd_is_refused() {
    let v = VerifyHome::new("reg-empty-cwd", Fake::Pass);
    for action in ["run", "check"] {
        let run = v.pm(&["regression", action, "--cwd", ""]);
        code(&run, 1);
        assert_eq!(run.err, "[중단] regression 의 --cwd 경로가 비어 있다. 검증할 코드 트리 경로를 지정하라.\n");
    }
    assert!(v.record("regression.json").is_none());
}

/// `.git` 이 없는 대여 슬롯을 `--cwd` 로 주면 git 을 부르기 전에 엔진 오류다 — PM 홈 HEAD 로 pass 기록을 쓰지 않는다.
#[test]
fn gitless_leased_slot_never_records_the_home_head() {
    let v = VerifyHome::new("reg-gitless", Fake::Pass);
    std::fs::remove_dir_all(v.slot.join(".git")).unwrap();
    for action in ["run", "check"] {
        let run = v.pm(&["regression", action, "--cwd", v.slot.to_str().unwrap()]);
        code(&run, 1);
        assert!(run.err.starts_with("[엔진 오류] RuntimeError: "), "{run:?}");
        assert!(!run.out.contains("pass") && !run.out.contains("green"), "{run:?}");
    }
    assert!(v.record("regression.json").is_none());
    let run = v.pm(&["regression", "run", "--task", TASK]);
    code(&run, 1);
    assert!(v.record("regression.json").is_none(), "{run:?}");
}

/// 순회에서도 `.git` 없는 슬롯은 엔진 오류이고 어떤 pass 기록도 남기지 않는다.
#[test]
fn gitless_slot_in_the_walk_is_an_engine_error() {
    let (v, second) = two_slots("reg-gitless-walk", Fake::Pass);
    std::fs::remove_dir_all(second.join(".git")).unwrap();
    for action in ["run", "check"] {
        let run = v.pm(&["regression", action]);
        code(&run, 1);
        assert!(run.err.contains("[엔진 오류] RuntimeError: "), "{run:?}");
    }
    assert!(workspace_record_for(&v, &second).is_none());
}

// ── T-0929 고른 작업공간, 인자 섞임(Python `test_task_workspace_wiring.py`) ──

#[test]
fn t0929_consumers_selected_workspace() {
    let v = VerifyHome::new("t0929-consumers", Fake::Pass);
    v.conf(&format!("qa.live.cmd={}", v.fake(Fake::Pass)));
    let fifth = v.add_slot("app", 5, "main");
    v.add_slot("app", 6, "main");
    let run = v.pm(&["regression", "run", "--task", "main", "--repo", "app", "--slot", "5"]);
    ok(&run);
    assert!(run.out.contains(&format!("(cwd={})", fifth.display())), "{run:?}");
    let run = v.pm(&["live-test", "record", "--task", "main", "--repo", "app", "--slot", "5"]);
    ok(&run);
    assert!(run.out.contains(&format!("(cwd={})", fifth.display())), "{run:?}");
}

#[test]
fn t0929_consumers_readonly_write_refused() {
    let v = VerifyHome::new("t0929-readonly", Fake::Pass);
    v.conf(&format!("qa.live.cmd={}", v.fake(Fake::Pass)));
    v.add_slot("app", 5, "main");
    v.leases(r#"{"leases": [{"slot": "work/app_1", "repo": "app", "session": "t1", "state": "leased", "role": "work"}, {"slot": "work/app_5", "repo": "app", "session": "main", "state": "leased", "role": "readonly"}], "tasks": [{"name": "t1"}, {"name": "main"}]}"#);
    for command in ["regression", "live-test"] {
        let action = if command == "regression" { "run" } else { "record" };
        let run = v.pm(&[command, action, "--task", "main", "--repo", "app", "--slot", "5"]);
        code(&run, 1);
        assert!(run.err.contains("readonly"), "{run:?}");
        assert!(!run.out.contains("$ "), "{run:?}");
    }
    assert!(v.record("regression.json").is_none() && v.record("live-test.json").is_none());
}

/// 세션을 쓰는 명령(reid)은 위치 인자 `--slot` 을 받지 않는다(인자 오류 rc 2). init·migrate-identity 는 Rust 판에 없다.
#[test]
fn t0929_consumers_session_commands_keep_mix_refusal() {
    let v = VerifyHome::new("t0929-mix", Fake::Pass);
    let run = v.pm(&["reid", "T-0001", "T-0002", "--task", "main", "--repo", "A", "--slot", "5"]);
    code(&run, 2);
}

#[test]
fn board_provenance_commands_reject_task_repo_mix_at_ingress() {
    let v = VerifyHome::new("provenance-mix", Fake::Pass);
    code(&v.pm(&["reid", "T-0001", "T-0002", "--task", "job", "--repo", "A", "--slot", "1"]), 2);
}

#[test]
fn actor_session_override_task_mode_returns_task() {
    let v = VerifyHome::new("actor-override", Fake::Pass);
    code(&v.pm(&["complete", "T-0001", "--task", "myjob", "--repo", "A", "--slot", "1"]), 2);
}

// ── 슬롯 기록 상태(Python `test_handoff_bootstrap_verify.py` 의 `slot_record_state` 몫) ──

use pm_core::verify_rules::SlotRecord;

fn slot_state(v: &VerifyHome, slot: &str, command: &str) -> Result<SlotRecord, pm_core::exit::EngineError> {
    let env = common::engine_env(&v.home.tmp);
    let git = pm_infra::git::RealGit::new(&env).unwrap();
    let out = common::null_out();
    let ctx = pm_infra::ctx::Ctx {
        home: v.home.engine_home(),
        cwd: &v.home.root,
        env: &env,
        git: &git,
        out: &out,
        clock: &pm_infra::clock::SystemClock,
    };
    let workspace = pm_core::identity_args::Workspace { slot: slot.to_string(), repo: Some("app".into()), session: None, readonly: false };
    pm_infra::regression::slot_record_state(&ctx, &workspace, command)
}

#[test]
fn slot_record_state_reads_single_records_of_this_slot() {
    let v = VerifyHome::new("srs-single", Fake::Pass);
    let pass = v.fake(Fake::Pass);
    assert_eq!(slot_state(&v, SLOT, &pass).unwrap(), SlotRecord::Missing);
    ok(&v.pm(&["regression", "run", "--cwd", v.slot.to_str().unwrap()]));
    let head = v.head(&v.slot);
    assert_eq!(slot_state(&v, SLOT, &pass).unwrap(), SlotRecord::Green { rc: pm_pycompat::pyjson::JValue::Int(0), head: head.clone() });
    v.commit(&v.slot);
    let SlotRecord::Stale { reason, .. } = slot_state(&v, SLOT, &pass).unwrap() else { panic!() };
    assert_eq!(reason, format!("기록 {} ≠ HEAD {}", &head[..8], &v.head(&v.slot)[..8]));
    let fail = v.fake(Fake::Fail);
    v.areas(None, Some(&fail));
    code(&v.pm(&["regression", "run", "--cwd", v.slot.to_str().unwrap()]), 1);
    assert_eq!(slot_state(&v, SLOT, &fail).unwrap(), SlotRecord::Red { rc: pm_pycompat::pyjson::JValue::Int(3), head: v.head(&v.slot) });
    let SlotRecord::Stale { reason, .. } = slot_state(&v, SLOT, &pass).unwrap() else { panic!() };
    assert_eq!(reason, "검증 명령이 바뀌었다");
}

/// 바꿔 옮김(D2·D3) — 옛 키 기록과 읽을 수 없는 기록은 stale 이 아니라 엔진 오류다.
#[test]
fn slot_record_state_old_keys_and_unreadable_record_are_stale() {
    let v = VerifyHome::new("srs-old", Fake::Pass);
    ok(&v.pm(&["regression", "run", "--cwd", v.slot.to_str().unwrap()]));
    let record = v.record("regression.json").unwrap();
    std::fs::write(v.local().join("regression.json"), record.replacen("\"ts\"", "\"scope\": \"full\", \"collected\": 3, \"ts\"", 1)).unwrap();
    assert_eq!(slot_state(&v, SLOT, &v.fake(Fake::Pass)).unwrap_err().kind, "회귀 기록");
    std::fs::write(v.local().join("regression.json"), "{broken").unwrap();
    assert_eq!(slot_state(&v, SLOT, &v.fake(Fake::Pass)).unwrap_err().kind, "회귀 기록");
}

#[test]
fn slot_record_state_ignores_another_slots_single_record() {
    let (v, second) = two_slots("srs-other", Fake::Pass);
    ok(&v.pm(&["regression", "run", "--cwd", second.to_str().unwrap()]));
    let pass = v.fake(Fake::Pass);
    assert!(matches!(slot_state(&v, "work/app_2", &pass).unwrap(), SlotRecord::Green { .. }));
    assert_eq!(slot_state(&v, SLOT, &pass).unwrap(), SlotRecord::Missing);
}

#[test]
fn slot_record_state_reads_walk_records_and_the_later_one_wins() {
    let (v, _second) = two_slots("srs-walk", Fake::Pass);
    ok(&v.pm(&["regression", "run"]));
    assert!(v.record("regression.json").is_none());
    let pass = v.fake(Fake::Pass);
    assert!(matches!(slot_state(&v, SLOT, &pass).unwrap(), SlotRecord::Green { .. }));
    assert!(matches!(slot_state(&v, "work/app_2", &pass).unwrap(), SlotRecord::Green { .. }));
    let fail = v.fake(Fake::Fail);
    v.leases(&format!(
        r#"{{"leases": [{{"slot": "{SLOT}", "repo": "app", "session": "{TASK}", "state": "leased", "role": "work", "verify": "command: {fail}"}}, {{"slot": "work/app_2", "repo": "app", "session": "t2", "state": "leased", "role": "work"}}], "tasks": [{{"name": "{TASK}"}}, {{"name": "t2"}}]}}"#
    ));
    std::thread::sleep(std::time::Duration::from_millis(1100));
    code(&v.pm(&["regression", "run", "--cwd", v.slot.to_str().unwrap()]), 1);
    assert!(matches!(slot_state(&v, SLOT, &fail).unwrap(), SlotRecord::Red { .. }));
}

#[test]
fn slot_record_state_walk_record_newer_than_single_wins() {
    let (v, _second) = two_slots("srs-newer", Fake::Pass);
    let fail = v.fake(Fake::Fail);
    v.leases(&format!(
        r#"{{"leases": [{{"slot": "{SLOT}", "repo": "app", "session": "{TASK}", "state": "leased", "role": "work", "verify": "command: {fail}"}}, {{"slot": "work/app_2", "repo": "app", "session": "t2", "state": "leased", "role": "work"}}], "tasks": [{{"name": "{TASK}"}}, {{"name": "t2"}}]}}"#
    ));
    code(&v.pm(&["regression", "run", "--cwd", v.slot.to_str().unwrap()]), 1);
    let record = v.record("regression.json").unwrap();
    let ts = pm_pycompat::pyjson::py_str_value(Some(&field(&record, "ts")));
    std::fs::write(v.local().join("regression.json"), record.replace(&ts, "2000-01-01T00:00:00+00:00")).unwrap();
    v.leases(&format!(
        r#"{{"leases": [{{"slot": "{SLOT}", "repo": "app", "session": "{TASK}", "state": "leased", "role": "work"}}, {{"slot": "work/app_2", "repo": "app", "session": "t2", "state": "leased", "role": "work"}}], "tasks": [{{"name": "{TASK}"}}, {{"name": "t2"}}]}}"#
    ));
    ok(&v.pm(&["regression", "run"]));
    assert!(matches!(slot_state(&v, SLOT, &v.fake(Fake::Pass)).unwrap(), SlotRecord::Green { .. }));
}

#[test]
fn slot_record_state_folder_gone_is_stale_head() {
    let v = VerifyHome::new("srs-gone", Fake::Pass);
    ok(&v.pm(&["regression", "run", "--cwd", v.slot.to_str().unwrap()]));
    std::fs::rename(&v.slot, v.home.root.join("work/gone_1")).unwrap();
    assert_eq!(
        slot_state(&v, SLOT, &v.fake(Fake::Pass)).unwrap(),
        SlotRecord::Stale { rc: pm_pycompat::pyjson::JValue::Int(0), reason: format!("{} 의 HEAD 해소 실패", v.slot.display()), head: None }
    );
}

/// `.git` 없는 대여 슬롯의 상태 판정은 git 을 부르기 전에 엔진 오류다(PM 홈 HEAD 로 green 을 내지 않는다).
#[test]
fn slot_record_state_refuses_a_gitless_slot() {
    let v = VerifyHome::new("srs-gitless", Fake::Pass);
    ok(&v.pm(&["regression", "run", "--cwd", v.slot.to_str().unwrap()]));
    std::fs::remove_dir_all(v.slot.join(".git")).unwrap();
    assert_eq!(slot_state(&v, SLOT, &v.fake(Fake::Pass)).unwrap_err().kind, "RuntimeError");
}
