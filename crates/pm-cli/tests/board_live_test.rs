//! `live-test record|check` 명령 시험 (Python `test_board_live_test.py`, `test_live_test_record_location.py`,
//! `test_release_must_fix_check.py`, `test_board_regression.py` 의 플랫폼 칸 몫, `test_task_workspace_wiring.py` 의 라이브 몫).
//!
//! 라이브 시험 명령·검증 명령·플랫폼 칸은 임시 폴더의 가짜 스크립트다(`common::verify_home`). 실제 하네스·cargo·pytest 는 띄우지
//! 않는다.
mod common;

use common::verify_home::{json_str, Fake, VerifyHome, TASK};
use common::Run;
use pm_pycompat::pyjson::{loads, JValue};
use std::path::{Path, PathBuf};

fn ok(run: &Run) {
    assert_eq!(run.code, 0, "{run:?}");
}

fn code(run: &Run, expected: i32) {
    assert_eq!(run.code, expected, "{run:?}");
}

fn fields(text: &str) -> Vec<(String, JValue)> {
    let JValue::Obj(fields) = loads(text).unwrap() else { panic!("객체 아님: {text}") };
    fields
}

fn field(text: &str, key: &str) -> JValue {
    fields(text).into_iter().find(|(name, _)| name == key).map(|(_, value)| value).unwrap_or(JValue::Null)
}

fn text_field(text: &str, key: &str) -> String {
    field(text, key).as_str().unwrap_or_default().to_string()
}

fn keys(text: &str) -> Vec<String> {
    fields(text).into_iter().map(|(name, _)| name).collect()
}

/// 라이브 시험 명령(실행 홈 local.conf `qa.live.cmd`)을 정한 홈.
fn live_home(tag: &str, live: Fake) -> VerifyHome {
    let v = VerifyHome::new(tag, Fake::Pass);
    let command = v.fake(live);
    v.conf(&format!("qa.live.cmd={command}"));
    v
}

/// 플랫폼 두 칸(arm, windows)을 선언하고 core 를 green 으로 잰 홈(대상 트리 = 슬롯).
fn release_home(tag: &str) -> VerifyHome {
    let v = live_home(tag, Fake::Pass);
    let platform = v.fake(Fake::Platform);
    v.platforms(&[("arm", &platform), ("windows", &platform)]);
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    v
}

fn slot_text(v: &VerifyHome) -> String {
    v.slot.to_str().unwrap().to_string()
}

fn record_at(v: &VerifyHome, cwd: &Path) -> Run {
    v.pm(&["live-test", "record", "--cwd", cwd.to_str().unwrap()])
}

fn check_at(v: &VerifyHome, rev: &str, cwd: &Path) -> Run {
    v.pm(&["live-test", "check", "--rev", rev, "--cwd", cwd.to_str().unwrap()])
}

fn live_record(v: &VerifyHome) -> String {
    v.record("live-test.json").expect("라이브 시험 기록")
}

fn write_live(v: &VerifyHome, text: &str) {
    std::fs::write(v.local().join("live-test.json"), text).unwrap();
}

fn platform_names(record: &str) -> Vec<String> {
    match field(record, "platforms") {
        JValue::Arr(cells) => cells.iter().map(|cell| match cell {
            JValue::Obj(fields) => fields.iter().find(|(k, _)| k == "name").unwrap().1.as_str().unwrap().to_string(),
            _ => panic!(),
        }).collect(),
        other => panic!("platforms 아님: {other:?}"),
    }
}

fn cell_value(record: &str, index: usize, key: &str) -> JValue {
    let JValue::Arr(cells) = field(record, "platforms") else { panic!() };
    let JValue::Obj(cell) = &cells[index] else { panic!() };
    cell.iter().find(|(k, _)| k == key).unwrap().1.clone()
}

// ── 기본 record·check ──────────────────────────────────────────────────

#[test]
fn record_rc0_records_pass() {
    let v = live_home("lt-rc0", Fake::Pass);
    let run = record_at(&v, &v.slot);
    ok(&run);
    let record = live_record(&v);
    assert_eq!(keys(&record), ["head", "status", "rc", "ts"]);
    assert_eq!(text_field(&record, "status"), "pass");
    assert_eq!(field(&record, "rc"), JValue::Int(0));
    assert!(run.out.contains("live-test: pass @ ") && run.out.contains("(rc=0) ✓"), "{run:?}");
}

#[test]
fn record_without_command_runs_and_writes_nothing() {
    for (index, line) in [None, Some("qa.live.cmd="), Some("qa.live.cmd=   ")].into_iter().enumerate() {
        let v = VerifyHome::new(&format!("lt-nocmd-{index}"), Fake::Pass);
        if let Some(line) = line {
            v.conf(line);
        }
        let run = record_at(&v, &v.slot);
        code(&run, 1);
        assert_eq!(
            run.err,
            "live-test: 릴리즈 라이브 시험 명령을 정하지 않았다(local.conf `qa.live.cmd`). 실행·기록하지 않는다. 정하는 명령: `pm-config apply --set \"qa.live.cmd=<명령>\"`.\n"
        );
        assert!(v.record("live-test.json").is_none());
    }
}

#[test]
fn record_rc_nonzero_records_fail() {
    let v = live_home("lt-rc3", Fake::Fail);
    let run = record_at(&v, &v.slot);
    code(&run, 1);
    let record = live_record(&v);
    assert_eq!(text_field(&record, "status"), "fail");
    assert_eq!(field(&record, "rc"), JValue::Int(3));
    assert!(run.err.contains("— release red (rc=3). 릴리즈 차단."), "{run:?}");
}

#[test]
fn real_record_without_command_writes_nothing() {
    let v = VerifyHome::new("lt-real-nocmd", Fake::Pass);
    code(&record_at(&v, &v.slot), 1);
    assert!(v.record("live-test.json").is_none() && v.record("release-must-fix").is_none());
}

#[test]
fn real_record_judges_a_non_pytest_command_by_rc_and_check_follows() {
    for (fake, rc, status) in [(Fake::Echo, 0, "pass"), (Fake::Fail, 1, "fail")] {
        let v = live_home(&format!("lt-real-{status}"), fake);
        code(&record_at(&v, &v.slot), rc);
        assert_eq!(text_field(&live_record(&v), "status"), status);
        code(&check_at(&v, &v.head(&v.slot), &v.slot), rc);
    }
}

#[test]
fn real_check_refuses_an_old_record_of_another_head() {
    let v = live_home("lt-real-old", Fake::Pass);
    write_live(&v, r#"{"head": "0123456789abcdef0123456789abcdef01234567", "status": "pass", "rc": 0, "n": 22, "ts": "x"}"#);
    let check = check_at(&v, &v.head(&v.slot), &v.slot);
    code(&check, 1);
    assert!(check.err.contains("live-test: rev 불일치 (기록 0123456789abcdef0123456789abcdef01234567 ≠ --rev "), "{check:?}");
}

#[test]
fn record_uses_regression_cwd_override() {
    let v = live_home("lt-active", Fake::Echo);
    let run = v.pm(&["live-test", "record", "--task", TASK]);
    ok(&run);
    assert!(run.out.contains(&format!("live-test: $ {}  (cwd={})", v.fake(Fake::Echo), v.slot.display())), "{run:?}");
    assert_eq!(text_field(&live_record(&v), "head"), v.head(&v.slot));
}

#[test]
fn record_explicit_cwd_skips_actor_slot_resolution() {
    let v = live_home("lt-cwd-only", Fake::Pass);
    v.add_slot("app", 2, TASK);
    let run = record_at(&v, &v.slot);
    ok(&run);
    assert!(run.out.contains(&format!("(cwd={})", v.slot.display())), "{run:?}");
}

#[test]
fn record_explicit_cwd_override() {
    let v = live_home("lt-cwd-override", Fake::Pass);
    let other = v.add_slot("app", 2, "t2");
    let run = record_at(&v, &other);
    ok(&run);
    assert_eq!(text_field(&live_record(&v), "head"), v.head(&other));
}

#[test]
fn record_multilease_no_session_fails_loud() {
    let v = live_home("lt-multi", Fake::Pass);
    v.add_slot("app", 2, "t2");
    let run = v.pm(&["live-test", "record"]);
    code(&run, 1);
    assert!(run.err.starts_with("[중단] live-test cwd 미해소 — 이 세션의 활성 슬롯을 특정할 수 없다"), "{run:?}");
    assert!(run.err.contains("`--cwd <worktree 절대경로>`"));
    assert!(v.record("live-test.json").is_none());
}

#[test]
fn record_write_is_atomic_no_tmp_left() {
    let v = live_home("lt-atomic", Fake::Pass);
    ok(&record_at(&v, &v.slot));
    let leftovers: Vec<String> = std::fs::read_dir(v.local())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn check_absent_record_blocks() {
    let v = live_home("lt-absent", Fake::Pass);
    let check = check_at(&v, "abcdef0", &v.slot);
    code(&check, 1);
    assert_eq!(check.err, "live-test: 기록 없음 — `board.py live-test record` 필요 (릴리즈 차단).\n");
}

#[test]
fn check_red_record_blocks() {
    let v = live_home("lt-red", Fake::Pass);
    write_live(&v, r#"{"head": "abc", "status": "fail", "rc": 3, "ts": "x"}"#);
    let check = check_at(&v, "abc", &v.slot);
    code(&check, 1);
    assert_eq!(check.err, "live-test: RED (status=fail, rc=3) — 릴리즈 차단.\n");
}

#[test]
fn check_rev_mismatch_blocks() {
    let v = live_home("lt-mismatch", Fake::Pass);
    ok(&record_at(&v, &v.slot));
    let check = check_at(&v, "0000000000000000000000000000000000000000", &v.slot);
    code(&check, 1);
    assert!(check.err.contains("live-test: rev 불일치 (기록 ") && check.err.contains("앞 7자 이상이어야 한다."), "{check:?}");
}

#[test]
fn check_pass_matching_rev_green() {
    let v = live_home("lt-green", Fake::Pass);
    ok(&record_at(&v, &v.slot));
    let head = v.head(&v.slot);
    let check = check_at(&v, &head, &v.slot);
    ok(&check);
    assert_eq!(check.out, format!("live-test: green @ {head} ✓\n"));
}

#[test]
fn check_requires_rev() {
    let v = live_home("lt-norev", Fake::Pass);
    for args in [vec!["live-test", "check"], vec!["live-test", "check", "--rev", ""]] {
        let check = v.pm(&args);
        code(&check, 1);
        assert_eq!(check.err, "live-test check: --rev <sha> 필요 (push 대상 커밋).\n");
    }
}

#[test]
fn check_seven_or_more_leading_chars_of_recorded_head_is_green() {
    let v = live_home("lt-seven", Fake::Pass);
    ok(&record_at(&v, &v.slot));
    let head = v.head(&v.slot);
    for length in [7, 8, 40] {
        let check = check_at(&v, &head[..length], &v.slot);
        ok(&check);
        assert_eq!(check.out, format!("live-test: green @ {head} ✓\n"));
    }
}

#[test]
fn check_rev_shorter_than_seven_chars_blocks_with_full_values() {
    let v = live_home("lt-six", Fake::Pass);
    ok(&record_at(&v, &v.slot));
    let head = v.head(&v.slot);
    let check = check_at(&v, &head[..6], &v.slot);
    code(&check, 1);
    assert!(check.err.contains(&format!("(기록 {head} ≠ --rev {})", &head[..6])) && check.err.contains("앞 7자 이상"), "{check:?}");
}

#[test]
fn check_other_commit_or_bad_head_blocks_with_one_message() {
    let v = live_home("lt-badhead", Fake::Pass);
    for (head, shown) in [(r#""head": "ffffffffff","#, "ffffffffff"), ("", "None"), (r#""head": "","#, ""), (r#""head": 5,"#, "5")] {
        write_live(&v, &format!(r#"{{{head} "status": "pass", "rc": 0, "ts": "x"}}"#));
        let check = check_at(&v, "abcdef0", &v.slot);
        code(&check, 1);
        assert!(check.err.starts_with(&format!("live-test: rev 불일치 (기록 {shown} ≠ --rev abcdef0).")), "{check:?}");
    }
}

#[test]
fn check_short_rev_with_platform_record_compares_full_head_downstream() {
    let v = release_home("lt-short-platform");
    ok(&record_at(&v, &v.slot));
    let head = v.head(&v.slot);
    ok(&check_at(&v, &head[..8], &v.slot));
}

#[test]
fn record_pass_then_check_green_roundtrip() {
    let v = live_home("lt-roundtrip", Fake::Pass);
    ok(&record_at(&v, &v.slot));
    ok(&check_at(&v, &text_field(&live_record(&v), "head"), &v.slot));
}

/// D5 — 손상된 라이브 시험 기록은 엔진 오류이고 그 파일을 말한다.
#[test]
fn check_on_a_damaged_record_names_the_file() {
    let v = live_home("lt-damaged", Fake::Pass);
    for (text, detail) in [("{broken", "Expecting property name"), ("[1]", "최상위가 list 다")] {
        write_live(&v, text);
        let check = check_at(&v, "abcdef0", &v.slot);
        code(&check, 1);
        let path = v.local().join("live-test.json");
        assert!(check.err.starts_with(&format!("[엔진 오류] 라이브 시험 기록: 라이브 시험 기록 형식 오류: {}: ", path.display())), "{check:?}");
        assert!(check.err.contains(detail), "{check:?}");
    }
}

/// D6 — 빈 `--cwd` 는 거절이다(PM 홈으로 바꾸지 않는다).
#[test]
fn check_empty_cwd_is_refused() {
    let v = live_home("lt-chk-empty", Fake::Pass);
    let check = v.pm(&["live-test", "check", "--rev", "abcdef0", "--cwd", ""]);
    code(&check, 1);
    assert_eq!(check.err, "[중단] live-test check 의 --cwd 경로가 비어 있다. 검증할 코드 트리 경로를 지정하라.\n");
}

/// D10 — 없는 `--cwd` 는 진행 중 표시를 쓰기 전에 엔진 오류다.
#[test]
fn missing_cwd_stops_before_the_pending_record() {
    let v = live_home("lt-missing-cwd", Fake::Pass);
    let gone = v.home.tmp.0.join("gone");
    let run = record_at(&v, &gone);
    code(&run, 1);
    assert!(run.err.starts_with("[엔진 오류] "), "{run:?}");
    assert!(v.record("live-test.json").is_none());
}

/// `.git` 없는 대여 슬롯을 `--cwd` 로 주면 git 을 부르기 전에 엔진 오류다 — PM 홈 HEAD 로 pass 기록을 쓰지 않는다.
#[test]
fn gitless_leased_slot_never_records_the_home_head() {
    let v = live_home("lt-gitless", Fake::Pass);
    std::fs::remove_dir_all(v.slot.join(".git")).unwrap();
    for run in [record_at(&v, &v.slot), check_at(&v, &v.head(&v.home.root), &v.slot)] {
        code(&run, 1);
        assert!(run.err.contains("[엔진 오류] RuntimeError: "), "{run:?}");
        assert!(!run.out.contains("green") && !run.out.contains("pass"), "{run:?}");
    }
    assert!(v.record("live-test.json").is_none());
    for run in [v.pm(&["live-test", "record"]), v.pm(&["live-test", "record", "--task", TASK])] {
        code(&run, 1);
        assert!(v.record("live-test.json").is_none(), "{run:?}");
    }
}

// ── 선언 플랫폼과 core 증거 ─────────────────────────────────────────────

#[test]
fn declared_platform_missing_regression_evidence_blocks_before_release() {
    let v = live_home("lt-p-missing", Fake::Echo);
    v.platforms(&[("arm", &v.fake(Fake::Platform))]);
    let run = record_at(&v, &v.slot);
    code(&run, 1);
    assert_eq!(run.err, "live-test: fail — core evidence missing. 릴리즈 차단.\n");
    assert!(!run.out.contains("out-line"));
    assert_eq!(text_field(&live_record(&v), "rc"), "core evidence missing");
}

#[test]
fn declared_platform_red_or_stale_regression_blocks_before_release() {
    let v = live_home("lt-p-red", Fake::Echo);
    v.platforms(&[("arm", &v.fake(Fake::Platform))]);
    v.areas(None, Some(&v.fake(Fake::Fail)));
    code(&v.pm(&["regression", "run", "--task", TASK]), 1);
    let run = record_at(&v, &v.slot);
    code(&run, 1);
    assert!(run.err.starts_with("live-test: fail — "), "{run:?}");
    v.areas(None, Some(&v.fake(Fake::Pass)));
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    v.commit(&v.slot);
    let run = record_at(&v, &v.slot);
    code(&run, 1);
    assert!(!run.out.contains("out-line"), "{run:?}");
}

/// 바꿔 옮김(D3) — 옛 키 core 기록은 엔진 오류다.
#[test]
fn declared_platform_old_key_core_record_blocks_before_release() {
    let v = release_home("lt-p-oldkey");
    let core = v.record("regression.json").unwrap();
    for broken in [core.replacen("\"ts\"", "\"collected\": 3, \"ts\"", 1), core.replacen("\"ts\"", "\"n\": 3, \"ts\"", 1)] {
        std::fs::write(v.local().join("regression.json"), broken).unwrap();
        let run = record_at(&v, &v.slot);
        code(&run, 1);
        assert!(run.err.starts_with("[엔진 오류] 회귀 기록: 회귀 기록 형식 오류: "), "{run:?}");
    }
}

#[test]
fn declared_platform_core_without_command_value_blocks_before_release() {
    let v = release_home("lt-p-none");
    v.areas(None, Some("none"));
    let run = record_at(&v, &v.slot);
    code(&run, 1);
    assert_eq!(run.err, "live-test: fail — core command evidence missing. 릴리즈 차단.\n");
}

#[test]
fn declared_platform_valid_same_head_core_executes_platform_and_snapshots() {
    let v = release_home("lt-p-valid");
    let run = record_at(&v, &v.slot);
    ok(&run);
    let record = live_record(&v);
    assert_eq!(keys(&record), ["head", "status", "rc", "ts", "command", "conf_anchor", "cwd", "platforms"]);
    assert_eq!(platform_names(&record), ["arm", "windows"]);
    assert_eq!(text_field(&record, "conf_anchor"), slot_text(&v));
    assert_eq!(text_field(&record, "command"), v.fake(Fake::Pass));
    assert_eq!(cell_value(&record, 0, "collected"), JValue::Int(3));
    ok(&check_at(&v, &v.head(&v.slot), &v.slot));
}

#[test]
fn declared_platform_live_test_check_rejects_current_command_change() {
    let v = release_home("lt-p-cmdchange");
    ok(&record_at(&v, &v.slot));
    v.platforms(&[("arm", &v.fake(Fake::Platform)), ("windows", &v.fake(Fake::Echo))]);
    let check = check_at(&v, &v.head(&v.slot), &v.slot);
    code(&check, 1);
    assert!(check.err.starts_with("live-test: platform snapshot 불일치("), "{check:?}");
}

#[test]
fn platform_live_test_check_translates_legacy_conf_key_without_traceback() {
    let v = release_home("lt-p-legacy");
    ok(&record_at(&v, &v.slot));
    std::fs::write(v.slot.join(".project_manager/local.conf"), "delegate_enabled=true\nqa.platforms=windows\ntest.windows.cmd=run-windows\n").unwrap();
    let check = check_at(&v, &v.head(&v.slot), &v.slot);
    code(&check, 1);
    assert!(check.err.contains("platform 설정 오류: "), "{check:?}");
    assert!(!check.err.contains("[엔진 오류]"), "{check:?}");
}

/// 바꿔 옮김(D2) — 깨진 core 기록은 record·check 모두 엔진 오류다.
#[test]
fn declared_platform_corrupt_core_evidence_blocks_record_and_check() {
    let v = release_home("lt-p-corrupt");
    ok(&record_at(&v, &v.slot));
    let green = live_record(&v);
    for text in ["{broken", "[1]", "\"text\"", "null", "{}"] {
        std::fs::write(v.local().join("regression.json"), text).unwrap();
        write_live(&v, &green);
        let check = check_at(&v, &v.head(&v.slot), &v.slot);
        code(&check, 1);
        assert!(check.err.starts_with("[엔진 오류] 회귀 기록: 회귀 기록 형식 오류: "), "{text}: {check:?}");
        let run = record_at(&v, &v.slot);
        code(&run, 1);
        assert!(run.err.starts_with("[엔진 오류] 회귀 기록: 회귀 기록 형식 오류: "), "{text}: {run:?}");
        assert_eq!(text_field(&live_record(&v), "rc"), "pending", "진행 중 표시가 지난 green 을 지운다");
        code(&check_at(&v, &v.head(&v.slot), &v.slot), 1);
    }
}

#[test]
fn declared_platform_release_head_drift_records_red() {
    let v = live_home("lt-p-drift", Fake::Commit);
    v.platforms(&[("arm", &v.fake(Fake::Platform))]);
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    let start = v.head(&v.slot);
    let run = record_at(&v, &v.slot);
    code(&run, 1);
    let record = live_record(&v);
    assert_eq!(text_field(&record, "rc"), "head-drift");
    assert_eq!(text_field(&record, "head"), start);
    assert!(run.err.contains("— HEAD drift ("), "{run:?}");
}

// ── 플랫폼 칸 결과(Python `test_board_regression.py` 몫) ────────────────

#[test]
fn declared_platforms_run_after_core_in_order_with_exact_env_and_record() {
    let v = release_home("lt-order");
    let run = record_at(&v, &v.slot);
    ok(&run);
    let record = live_record(&v);
    let head = v.head(&v.slot);
    assert_eq!(platform_names(&record), ["arm", "windows"]);
    for index in 0..2 {
        assert_eq!(cell_value(&record, index, "head"), JValue::Str(head.clone()));
        assert_eq!(cell_value(&record, index, "status"), JValue::Str("pass".into()));
    }
}

#[test]
fn platform_record_validator_owns_top_level_status_check() {
    let v = release_home("lt-status");
    ok(&record_at(&v, &v.slot));
    let record = live_record(&v);
    write_live(&v, &record.replacen("\"status\": \"pass\"", "\"status\": \"fail\"", 1));
    code(&check_at(&v, &v.head(&v.slot), &v.slot), 1);
}

#[test]
fn platform_live_test_record_has_no_run_count() {
    let v = release_home("lt-no-n");
    ok(&record_at(&v, &v.slot));
    assert!(!keys(&live_record(&v)).contains(&"n".to_string()));
}

/// 바꿔 옮김 — 옛 엔진 기록(`n`)은 다시 재라고 막는다.
#[test]
fn platform_live_test_record_from_the_old_engine_must_be_measured_again() {
    let v = release_home("lt-old-n");
    ok(&record_at(&v, &v.slot));
    let record = live_record(&v);
    write_live(&v, &record.replacen("\"ts\"", "\"n\": 22, \"ts\"", 1));
    let check = check_at(&v, &v.head(&v.slot), &v.slot);
    code(&check, 1);
    assert!(check.err.contains("platform snapshot 불일치(aggregate schema mismatch)"), "{check:?}");
}

/// core 가 red 면 플랫폼 칸을 하나도 돌리지 않고 core 사유를 남긴다(record·check).
#[test]
fn platform_core_red_preserves_core_reason_in_run_and_check() {
    let v = live_home("lt-core-red", Fake::Pass);
    v.platforms(&[("arm", &v.fake(Fake::Echo))]);
    v.areas(None, Some(&v.fake(Fake::Fail)));
    code(&v.pm(&["regression", "run", "--task", TASK]), 1);
    let run = record_at(&v, &v.slot);
    code(&run, 1);
    assert!(!run.out.contains("out-line"), "{run:?}");
    assert_eq!(text_field(&live_record(&v), "rc"), "RED (rc=3)");
    code(&check_at(&v, &v.head(&v.slot), &v.slot), 1);
}

#[test]
fn core_red_skips_every_declared_platform_and_records_not_run() {
    let v = live_home("lt-core-red-skip", Fake::Pass);
    v.platforms(&[("arm", &v.fake(Fake::Echo)), ("windows", &v.fake(Fake::Echo))]);
    v.areas(None, Some(&v.fake(Fake::Fail)));
    code(&v.pm(&["regression", "run", "--task", TASK]), 1);
    let run = record_at(&v, &v.slot);
    code(&run, 1);
    assert_eq!(run.out.matches("out-line").count(), 0, "{run:?}");
    assert_eq!(keys(&live_record(&v)), ["head", "status", "rc", "ts"]);
}

#[test]
fn any_platform_result_defect_turns_the_aggregate_red() {
    for (index, fake) in [Fake::PlatformEmpty, Fake::PlatformTwice, Fake::PlatformBroken, Fake::Fail, Fake::Pass].into_iter().enumerate() {
        let v = live_home(&format!("lt-defect-{index}"), Fake::Echo);
        let bad = v.fake(fake);
        v.platforms(&[("arm", &bad), ("windows", &v.fake(Fake::Platform))]);
        ok(&v.pm(&["regression", "run", "--task", TASK]));
        let run = record_at(&v, &v.slot);
        code(&run, 1);
        assert!(!run.out.contains("out-line"), "라이브 명령이 돌면 안 된다: {run:?}");
        let record = live_record(&v);
        assert_eq!(text_field(&record, "status"), "fail");
        assert_eq!(cell_value(&record, 0, "status"), JValue::Str("fail".into()));
        assert_eq!(cell_value(&record, 1, "status"), JValue::Str("not-run".into()));
        assert_eq!(cell_value(&record, 1, "rc"), JValue::Str("previous-platform-red".into()));
        assert!(run.err.starts_with("live-test: fail — platform red: "), "{run:?}");
        code(&check_at(&v, &v.head(&v.slot), &v.slot), 1);
    }
}

#[test]
fn duplicate_platform_marker_member_is_invalid_for_run_and_check() {
    let v = live_home("lt-dup", Fake::Pass);
    v.platforms(&[("arm", &v.fake(Fake::PlatformDuplicate))]);
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    let run = record_at(&v, &v.slot);
    code(&run, 1);
    let record = live_record(&v);
    assert_eq!(cell_value(&record, 0, "rc"), JValue::Str("invalid-result".into()));
    assert!(run.err.contains("platform red: invalid-result"), "{run:?}");
    code(&check_at(&v, &v.head(&v.slot), &v.slot), 1);
}

/// core 실행 중 HEAD 가 바뀌면 그 core 기록은 red 이고 릴리즈는 그 기록을 쓰지 않는다.
#[test]
fn head_drift_during_the_core_run_is_red() {
    let v = live_home("lt-core-drift", Fake::Pass);
    v.platforms(&[("arm", &v.fake(Fake::Platform))]);
    v.areas(None, Some(&v.fake(Fake::Commit)));
    code(&v.pm(&["regression", "run", "--task", TASK]), 1);
    code(&record_at(&v, &v.slot), 1);
}

#[test]
fn platform_declaration_preflight_is_fail_closed_before_core() {
    let v = live_home("lt-preflight", Fake::Echo);
    std::fs::create_dir_all(v.slot.join(".project_manager")).unwrap();
    std::fs::write(v.slot.join(".project_manager/local.conf"), "qa.platforms=core\n").unwrap();
    let run = record_at(&v, &v.slot);
    code(&run, 1);
    assert!(run.err.contains("platform 설정 오류: qa.platforms 이름은"), "{run:?}");
    assert!(!run.out.contains("out-line"));
}

/// 결과 줄을 읽는 칸 실행은 줄마다 바로 되비춘다(되비춘 출력 = 칸 출력).
#[test]
fn platform_cells_echo_each_result_line() {
    let v = release_home("lt-tee");
    let run = record_at(&v, &v.slot);
    ok(&run);
    assert_eq!(run.out.matches("PM_QA_RESULT_V1=").count(), 2, "{run:?}");
}

// ── T-0936 릴리즈 판정 ─────────────────────────────────────────────────

#[test]
fn t0936_record_executes_platforms_before_live() {
    let v = release_home("t0936-order");
    let core = v.record("regression.json").unwrap();
    let run = record_at(&v, &v.slot);
    ok(&run);
    let first_marker = run.out.find("PM_QA_RESULT_V1=").unwrap();
    let live = run.out.find("live-test: $ ").unwrap();
    assert!(first_marker < live, "{run:?}");
    ok(&check_at(&v, &v.head(&v.slot), &v.slot));
    assert_eq!(v.record("regression.json").unwrap(), core, "check 는 core 기록을 바꾸지 않는다");
}

#[test]
fn t0936_record_rejects_unusable_core_before_children() {
    let base = release_home("t0936-unusable");
    let core = base.record("regression.json").unwrap();
    for (label, edited) in [
        ("red", Some(core.replacen("\"status\": \"pass\"", "\"status\": \"fail\"", 1))),
        ("stale", Some(core.replacen(&format!("\"head\": \"{}\"", base.head(&base.slot)), "\"head\": \"old\"", 1))),
        ("command", Some(core.replacen("\"command\": \"", "\"command\": \"old-", 1))),
        ("anchor", Some(core.replacen(&format!("\"conf_anchor\": {}", json_str(&slot_text(&base))), "\"conf_anchor\": \"relative\"", 1))),
        ("missing", None),
    ] {
        match &edited {
            Some(text) => std::fs::write(base.local().join("regression.json"), text).unwrap(),
            None => std::fs::remove_file(base.local().join("regression.json")).unwrap(),
        }
        let run = record_at(&base, &base.slot);
        code(&run, 1);
        assert!(!run.out.contains("PM_QA_RESULT_V1") && !run.out.contains("live-test: $ "), "{label}: {run:?}");
        code(&check_at(&base, &base.head(&base.slot), &base.slot), 1);
        std::fs::write(base.local().join("regression.json"), &core).unwrap();
    }
    base.areas(None, Some("none"));
    code(&record_at(&base, &base.slot), 1);
}

#[test]
fn t0936_platform_defects_block_live() {
    for (index, fake) in [Fake::Fail, Fake::Pass, Fake::PlatformTwice, Fake::PlatformDuplicate, Fake::PlatformEmpty, Fake::PlatformBroken]
        .into_iter()
        .enumerate()
    {
        let v = live_home(&format!("t0936-defect-{index}"), Fake::Echo);
        v.platforms(&[("arm", &v.fake(fake)), ("windows", &v.fake(Fake::Platform))]);
        ok(&v.pm(&["regression", "run", "--task", TASK]));
        code(&record_at(&v, &v.slot), 1);
        let record = live_record(&v);
        assert_eq!(text_field(&record, "status"), "fail");
        assert_eq!(cell_value(&record, 1, "status"), JValue::Str("not-run".into()));
        code(&check_at(&v, &v.head(&v.slot), &v.slot), 1);
    }
}

#[test]
fn t0936_check_revalidates_complete_release_evidence() {
    let v = release_home("t0936-revalidate");
    ok(&record_at(&v, &v.slot));
    let record = live_record(&v);
    let core = v.record("regression.json").unwrap();
    let platform = v.fake(Fake::Platform);
    let head = v.head(&v.slot);
    let declarations: [&[(&str, &str)]; 3] = [&[("windows", &platform), ("arm", &platform)], &[("arm", &platform)], &[("arm", &platform), ("windows", &platform), ("extra", &platform)]];
    for cells in declarations {
        v.platforms(cells);
        code(&check_at(&v, &head, &v.slot), 1);
    }
    v.platforms(&[("arm", &platform), ("windows", &platform)]);
    ok(&check_at(&v, &head, &v.slot));
    for edited in [
        record.replacen("\"status\": \"pass\", \"rc\": 0, \"collected\"", "\"status\": \"fail\", \"rc\": 0, \"collected\"", 1),
        record.replacen("\"rc\": 0, \"ts\"", "\"rc\": true, \"ts\"", 1),
        record.replacen(", \"command\": ", ", \"x\": 1, \"command\": ", 1),
        record.replacen("\"cwd\": ", "\"cwd\": \"x\", \"y\": ", 1),
    ] {
        write_live(&v, &edited);
        code(&check_at(&v, &head, &v.slot), 1);
    }
    write_live(&v, &record);
    std::fs::write(v.local().join("regression.json"), core.replacen("\"status\": \"pass\"", "\"status\": \"fail\"", 1)).unwrap();
    code(&check_at(&v, &head, &v.slot), 1);
    std::fs::write(v.local().join("regression.json"), &core).unwrap();
    v.areas(None, Some(&v.fake(Fake::Echo)));
    code(&check_at(&v, &head, &v.slot), 1);
}

/// 라이브 실행 중 HEAD 가 바뀌면 red 이고 core 기록은 그대로다.
#[test]
fn t0936_release_midrun_drift_stays_red() {
    let v = live_home("t0936-midrun", Fake::Commit);
    v.platforms(&[("arm", &v.fake(Fake::Platform))]);
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    let core = v.record("regression.json").unwrap();
    code(&record_at(&v, &v.slot), 1);
    assert_eq!(text_field(&live_record(&v), "status"), "fail");
    assert_eq!(v.record("regression.json").unwrap(), core);
}

/// 대상 저장소(core conf_anchor)와 다른 실행 폴더(같은 HEAD 의 복제, 선언 없음)도 core 좌표의 선언으로 판정한다.
#[test]
fn t0936_readonly_and_engine_root_coordinates() {
    let v = release_home("t0936-readonly");
    let release = v.home.tmp.0.join("release");
    v.home.git(&v.home.tmp.0, &["clone", "-q", v.slot.to_str().unwrap(), release.to_str().unwrap()]);
    let run = record_at(&v, &release);
    ok(&run);
    let record = live_record(&v);
    assert_eq!(text_field(&record, "cwd"), release.display().to_string());
    assert_eq!(text_field(&record, "conf_anchor"), slot_text(&v));
    ok(&check_at(&v, &v.head(&v.slot), &release));
    v.commit(&release);
    let run = record_at(&v, &release);
    code(&run, 1);
    assert!(run.err.starts_with("live-test: fail — 기록 ") && run.err.contains(" ≠ HEAD "), "{run:?}");
    assert_eq!(text_field(&live_record(&v), "status"), "fail");
}

#[test]
fn t0936_legacy_and_old_aggregate_disposition() {
    let v = release_home("t0936-legacy");
    let core = v.record("regression.json").unwrap();
    let aggregate = core.replacen("\"command\": ", "\"platforms\": [], \"x\": ", 1);
    std::fs::write(v.local().join("regression.json"), &aggregate).unwrap();
    code(&record_at(&v, &v.slot), 1);
    std::fs::write(v.local().join("regression.json"), &core).unwrap();
    ok(&record_at(&v, &v.slot));
    std::fs::write(v.slot.join(".project_manager/local.conf"), "").unwrap();
    code(&check_at(&v, &v.head(&v.slot), &v.slot), 1);
    write_live(&v, &format!(r#"{{"head": "{}", "status": "pass", "rc": 0, "n": 22, "ts": "now"}}"#, v.head(&v.slot)));
    v.platforms(&[("arm", &v.fake(Fake::Platform))]);
    code(&check_at(&v, &v.head(&v.slot), &v.slot), 1);
}

#[test]
fn t0936_failed_record_invalidates_previous_green() {
    let v = release_home("t0936-invalidate");
    ok(&record_at(&v, &v.slot));
    std::fs::remove_file(v.local().join("regression.json")).unwrap();
    code(&record_at(&v, &v.slot), 1);
    assert_eq!(text_field(&live_record(&v), "status"), "fail");
    code(&check_at(&v, &v.head(&v.slot), &v.slot), 1);
}

#[test]
fn t0936_existing_release_guards_precede_platforms() {
    let v = release_home("t0936-guards");
    std::fs::write(v.home.pm_dir().join("local.conf"), "").unwrap();
    let run = record_at(&v, &v.slot);
    code(&run, 1);
    assert!(!run.out.contains("PM_QA_RESULT_V1") && v.record("live-test.json").is_none(), "{run:?}");
    v.conf(&format!("qa.live.cmd={}", v.fake(Fake::Fail)));
    let run = record_at(&v, &v.slot);
    code(&run, 1);
    assert!(run.err.contains("release red (rc=3)"), "{run:?}");
}

#[test]
fn t0936_readonly_and_engine_root_coordinates_cold_no_platform() {
    let v = live_home("t0936-cold", Fake::Pass);
    let engine = engine_root(&v);
    hooks_to(&v, &v.slot, &engine);
    let run = record_at(&v, &v.slot);
    ok(&run);
    assert_eq!(text_field(&std::fs::read_to_string(engine.join(".project_manager/.local/live-test.json")).unwrap(), "status"), "pass");
}

/// 바꿔 옮김 — 대상 트리에 선언 파일이 없으면 선언 읽기 없이 옛 꼴(4키) 기록으로 record·check 가 통과한다.
#[test]
fn t0936_legacy_and_old_aggregate_disposition_partial_engine_absent_conf() {
    let v = live_home("t0936-absent", Fake::Pass);
    ok(&record_at(&v, &v.slot));
    ok(&check_at(&v, &v.head(&v.slot), &v.slot));
}

/// 바꿔 옮김 — 실행 폴더의 선언 파일이 있거나(선언·빈 파일) 폴더면 플랫폼 확인이 막는다.
#[test]
fn t0936_legacy_and_old_aggregate_disposition_partial_engine_present_or_damaged_conf() {
    for (index, shape) in ["declaration", "directory"].into_iter().enumerate() {
        let v = live_home(&format!("t0936-present-{index}"), Fake::Echo);
        let conf = v.slot.join(".project_manager/local.conf");
        std::fs::create_dir_all(conf.parent().unwrap()).unwrap();
        if shape == "directory" {
            std::fs::create_dir_all(&conf).unwrap();
        } else {
            std::fs::write(&conf, "qa.platforms=windows\n").unwrap();
        }
        let run = record_at(&v, &v.slot);
        code(&run, 1);
        assert!(!run.out.contains("out-line"), "{shape}: {run:?}");
        code(&check_at(&v, &v.head(&v.slot), &v.slot), 1);
    }
}

// ── T-0982 `--cwd` 와 고르는 인자 ───────────────────────────────────────

#[test]
fn t0982_cwd_rejects_each_selector_combination_before_effects() {
    let v = live_home("t0982-combo", Fake::Pass);
    write_live(&v, "{\"head\":\"prior-head\",\"status\":\"pass\"}\n");
    let selectors: [&[&str]; 7] = [
        &["--task", "t1"],
        &["--repo", "app"],
        &["--slot", "1"],
        &["--task", "t1", "--repo", "app"],
        &["--task", "t1", "--slot", "1"],
        &["--repo", "app", "--slot", "1"],
        &["--task", "t1", "--repo", "app", "--slot", "1"],
    ];
    for selector in selectors {
        let mut args = vec!["live-test", "record", "--cwd", "readonly"];
        args.extend_from_slice(selector);
        let run = v.pm(&args);
        code(&run, 1);
        assert!(run.err.starts_with("[중단] live-test record의 --cwd는 --task/--repo/--slot과 함께 쓸 수 없다."), "{run:?}");
        assert_eq!(live_record(&v), "{\"head\":\"prior-head\",\"status\":\"pass\"}\n");
    }
}

#[test]
fn t0982_supplied_falsey_selectors_are_not_ignored() {
    let v = live_home("t0982-falsey", Fake::Pass);
    for selector in [["--repo", ""], ["--task", ""]] {
        let mut args = vec!["live-test", "record", "--cwd", "readonly"];
        args.extend_from_slice(&selector);
        code(&v.pm(&args), 1);
    }
    let run = v.pm(&["live-test", "record", "--cwd", "readonly", "--slot", "0"]);
    assert_ne!(run.code, 0, "{run:?}");
    assert!(v.record("live-test.json").is_none());
}

#[test]
fn t0982_empty_cwd_is_not_an_implicit_workspace() {
    let v = live_home("t0982-empty", Fake::Pass);
    let run = v.pm(&["live-test", "record", "--cwd", ""]);
    code(&run, 1);
    assert_eq!(run.err, "[중단] live-test record의 --cwd 경로가 비어 있다. 검증할 코드 트리 경로를 지정하라.\n");
    assert!(v.record("live-test.json").is_none());
}

#[test]
fn t0982_cwd_only_preserves_unleased_readonly_pin() {
    for leased in [false, true] {
        let v = live_home(&format!("t0982-pin-{leased}"), Fake::Echo);
        if leased {
            v.add_slot("app", 2, TASK);
        }
        let selected = v.home.root.join("read only");
        std::fs::create_dir_all(&selected).unwrap();
        let run = record_at(&v, &selected);
        ok(&run);
        assert!(run.out.contains(&format!("(cwd={})", selected.display())), "{run:?}");
        assert_eq!(text_field(&live_record(&v), "status"), "pass");
    }
}

#[test]
fn t0982_task_workspace_injection_is_not_explicit_cwd() {
    let v = live_home("t0982-task", Fake::Pass);
    let second = v.add_slot("app", 2, "t2");
    for args in [vec!["live-test", "record", "--task", "t2"], vec!["live-test", "record", "--task", "t2", "--repo", "app", "--slot", "2"]] {
        let run = v.pm(&args);
        ok(&run);
        assert!(run.out.starts_with(&format!("live-test: 작업공간(task t2) → {}\n", second.display())), "{run:?}");
    }
}

#[test]
fn t0982_selectors_without_task_keep_existing_rejection() {
    let v = live_home("t0982-notask", Fake::Pass);
    for selector in [vec!["--repo", "app"], vec!["--slot", "1"], vec!["--repo", "app", "--slot", "1"]] {
        let mut args = vec!["live-test", "record"];
        args.extend_from_slice(&selector);
        let run = v.pm(&args);
        assert_ne!(run.code, 0, "{run:?}");
        assert!(v.record("live-test.json").is_none());
    }
}

// ── T-0929 고른 작업공간 ─────────────────────────────────────────────────

#[test]
fn t0929_selected_workspace_live_test_head_and_cwd() {
    let v = live_home("t0929-ws", Fake::Pass);
    let fifth = v.add_slot("app", 5, "main");
    let run = v.pm(&["live-test", "record", "--task", "main", "--repo", "app", "--slot", "5"]);
    ok(&run);
    assert_eq!(text_field(&live_record(&v), "head"), v.head(&fifth));
}

#[test]
fn t0929_selected_workspace_readonly_cwd_reference_preserved() {
    let v = live_home("t0929-readonly", Fake::Pass);
    let fifth = v.add_slot("app", 5, "main");
    v.leases(r#"{"leases": [{"slot": "work/app_1", "repo": "app", "session": "t1", "state": "leased", "role": "work"}, {"slot": "work/app_5", "repo": "app", "session": "", "state": "leased", "role": "readonly"}], "tasks": [{"name": "t1"}]}"#);
    let run = record_at(&v, &fifth);
    ok(&run);
    assert_eq!(text_field(&live_record(&v), "head"), v.head(&fifth));
}

// ── 라이브 시험 기록 자리(engine-root) ───────────────────────────────────

/// 엔진 뿌리(표지 `board.py` 와 `.local`) 폴더.
fn engine_root(v: &VerifyHome) -> PathBuf {
    let engine = v.home.tmp.0.join("engine");
    std::fs::create_dir_all(engine.join(".project_manager/tools")).unwrap();
    std::fs::create_dir_all(engine.join(".project_manager/.local")).unwrap();
    std::fs::write(engine.join(".project_manager/tools/board.py"), "").unwrap();
    engine
}

/// 트리의 `core.hooksPath` 를 훅 폴더로 두고 그 옆 `engine-root` 에 엔진 뿌리 한 줄을 쓴다.
fn hooks_to(v: &VerifyHome, tree: &Path, engine: &Path) {
    let hooks = v.home.tmp.0.join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    std::fs::write(hooks.join("engine-root"), format!("{}\n", engine.display())).unwrap();
    v.home.git(tree, &["config", "core.hooksPath", hooks.to_str().unwrap()]);
}

fn engine_live(engine: &Path) -> Option<String> {
    std::fs::read_to_string(engine.join(".project_manager/.local/live-test.json")).ok()
}

#[test]
fn resolve_live_test_flag_engine_root_matches_hook_read() {
    let v = live_home("loc-resolve", Fake::Pass);
    let engine = engine_root(&v);
    hooks_to(&v, &v.slot, &engine);
    ok(&record_at(&v, &v.slot));
    assert!(engine_live(&engine).is_some());
}

#[test]
fn record_writes_to_hook_read_location_not_called_copy() {
    let v = live_home("loc-record", Fake::Pass);
    let engine = engine_root(&v);
    hooks_to(&v, &v.slot, &engine);
    ok(&record_at(&v, &v.slot));
    assert_eq!(text_field(&engine_live(&engine).unwrap(), "status"), "pass");
    assert!(v.record("live-test.json").is_none());
}

#[test]
fn platform_record_uses_engine_root_evidence_and_recorded_anchor_with_readonly_cwd() {
    let v = live_home("loc-platform", Fake::Pass);
    let engine = engine_root(&v);
    hooks_to(&v, &v.slot, &engine);
    v.platforms(&[("arm", &v.fake(Fake::Platform))]);
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    assert!(engine.join(".project_manager/.local/regression.json").exists());
    let release = v.home.tmp.0.join("release");
    v.home.git(&v.home.tmp.0, &["clone", "-q", v.slot.to_str().unwrap(), release.to_str().unwrap()]);
    hooks_to(&v, &release, &engine);
    ok(&record_at(&v, &release));
    ok(&check_at(&v, &v.head(&v.slot), &release));
}

/// 라이브 명령으로 쓸 스크립트(Unix `sh`, Windows `.cmd`) — 슬롯에서 `body` 의 git 명령을 하고 rc 0.
fn live_script(v: &VerifyHome, name: &str, git_args: &str) -> String {
    let folder = v.home.tmp.0.join("fake");
    std::fs::create_dir_all(&folder).unwrap();
    #[cfg(unix)]
    let path = {
        let path = folder.join(name);
        common::fake_exec::write_executable(&path, &format!("#!/bin/sh\ngit {git_args}\nexit 0\n"));
        path
    };
    #[cfg(windows)]
    let path = {
        let path = folder.join(format!("{name}.cmd"));
        common::fake_exec::write_executable(&path, &format!("@echo off\r\ngit {git_args}\r\nexit /b 0\r\n"));
        path
    };
    path.to_str().unwrap().to_string()
}

/// F-001: 라이브 명령이 실행 중 슬롯 `core.hooksPath` 를 지우거나 다른 훅 폴더로 바꾸면 증거 다시 확인이 그 뒤 값을 읽어
/// `evidence-drift` 로 닫는다(rc 1, engine-root 기록 status fail). 자식이 끝난 뒤 git 읽기 기억을 버리는 규칙(`shell_run`)이 지킨다.
#[test]
fn live_command_that_changes_hooks_path_is_evidence_drift() {
    for (tag, change) in [("drift-unset", "unset"), ("drift-other", "other")] {
        let v = live_home(tag, Fake::Pass);
        let engine = engine_root(&v);
        hooks_to(&v, &v.slot, &engine);
        v.platforms(&[("arm", &v.fake(Fake::Platform))]);
        ok(&v.pm(&["regression", "run", "--task", TASK]));
        let git_args = if change == "unset" {
            "config --unset core.hooksPath".to_string()
        } else {
            let other = v.home.tmp.0.join("other-hooks");
            std::fs::create_dir_all(&other).unwrap();
            std::fs::write(other.join("engine-root"), format!("{}\n", engine_root_other(&v).display())).unwrap();
            format!("config core.hooksPath {}", other.display())
        };
        v.conf(&format!("qa.live.cmd={}", live_script(&v, &format!("live-{change}"), &git_args)));
        let run = record_at(&v, &v.slot);
        code(&run, 1);
        assert!(run.err.contains("release red (rc=0). 릴리즈 차단."), "{change}: {run:?}");
        let record = engine_live(&engine).expect("engine-root 라이브 시험 기록");
        assert_eq!(text_field(&record, "status"), "fail", "{change}");
        assert_eq!(text_field(&record, "rc"), "evidence-drift", "{change}");
    }
}

/// F-004: core 를 잰 뒤 core `conf_anchor` 슬롯에서 `.git` 을 지우고 같은 HEAD 의 복제 트리를 `--cwd` 로 준 record 는 그 슬롯에서
/// git 을 부르기 전에 엔진 오류(RuntimeError)로 끝난다. 기록은 진행 중 표시(pending fail) 그대로다(PM 홈 HEAD 를 읽어 다른 판정으로
/// 넘어가지 않는다).
#[test]
fn core_anchor_on_gitless_slot_is_an_engine_error() {
    let v = live_home("gitless-anchor", Fake::Pass);
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    let release = v.home.tmp.0.join("release");
    v.home.git(&v.home.tmp.0, &["clone", "-q", v.slot.to_str().unwrap(), release.to_str().unwrap()]);
    let marker = v.slot.join(".git");
    if marker.is_dir() {
        std::fs::remove_dir_all(&marker).unwrap();
    } else {
        std::fs::remove_file(&marker).unwrap();
    }
    let run = record_at(&v, &release);
    code(&run, 1);
    assert!(run.err.starts_with("[엔진 오류] RuntimeError: 슬롯 'work/app_1' 의 폴더 "), "{run:?}");
    assert!(run.err.contains("에 `.git` 이 없다"), "{run:?}");
    assert!(!run.out.contains("live-test: pass") && !run.err.contains("live-test: fail"), "{run:?}");
    let record = live_record(&v);
    assert_eq!((text_field(&record, "status"), text_field(&record, "rc"), text_field(&record, "head")), ("fail".into(), "pending".into(), String::new()));
}

/// 다른 엔진 뿌리(표지를 갖춘 두 번째 폴더).
fn engine_root_other(v: &VerifyHome) -> PathBuf {
    let engine = v.home.tmp.0.join("engine-other");
    std::fs::create_dir_all(engine.join(".project_manager/tools")).unwrap();
    std::fs::create_dir_all(engine.join(".project_manager/.local")).unwrap();
    std::fs::write(engine.join(".project_manager/tools/board.py"), "").unwrap();
    engine
}

#[test]
fn platform_evidence_in_called_copy_only_blocks_readonly_record() {
    let v = live_home("loc-copy-only", Fake::Pass);
    v.platforms(&[("arm", &v.fake(Fake::Platform))]);
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    let engine = engine_root(&v);
    hooks_to(&v, &v.slot, &engine);
    let run = record_at(&v, &v.slot);
    code(&run, 1);
    assert!(run.err.contains("core 증거가 호출 사본에만 있어 engine-root 좌표와 불일치"), "{run:?}");
}

#[test]
fn record_solo_records_at_repo_local() {
    let v = live_home("loc-solo", Fake::Pass);
    ok(&record_at(&v, &v.slot));
    assert!(v.record("live-test.json").is_some());
}

#[test]
fn record_broken_engine_root_fails_loud_no_write() {
    let v = live_home("loc-broken", Fake::Pass);
    for content in ["\n", "/nowhere/engine\n"] {
        let hooks = v.home.tmp.0.join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::write(hooks.join("engine-root"), content).unwrap();
        v.home.git(&v.slot, &["config", "core.hooksPath", hooks.to_str().unwrap()]);
        let run = record_at(&v, &v.slot);
        code(&run, 1);
        assert!(run.err.starts_with("live-test: fail — 보호훅 engine-root sidecar 무효"), "{run:?}");
        assert!(v.record("live-test.json").is_none());
    }
}

#[test]
fn record_without_command_writes_nothing_at_hook_read_location() {
    let v = VerifyHome::new("loc-nocmd", Fake::Pass);
    let engine = engine_root(&v);
    hooks_to(&v, &v.slot, &engine);
    code(&record_at(&v, &v.slot), 1);
    assert!(engine_live(&engine).is_none() && v.record("live-test.json").is_none());
}

#[test]
fn check_worktree_cwd_reads_engine_root_record() {
    let v = live_home("loc-check", Fake::Pass);
    let engine = engine_root(&v);
    hooks_to(&v, &v.slot, &engine);
    ok(&record_at(&v, &v.slot));
    ok(&check_at(&v, &v.head(&v.slot), &v.slot));
}

/// `--cwd` 없는 check 는 실행 홈 뿌리로 기록 자리를 해소한다.
#[test]
fn check_default_cwd_resolves_engine_root_not_module_const() {
    let v = live_home("loc-default", Fake::Pass);
    let engine = engine_root(&v);
    hooks_to(&v, &v.home.root, &engine);
    ok(&record_at(&v, &v.home.root));
    ok(&v.pm(&["live-test", "check", "--rev", &v.head(&v.home.root)]));
}

#[test]
fn check_rev_mismatch_against_engine_root() {
    let v = live_home("loc-mismatch", Fake::Pass);
    let engine = engine_root(&v);
    hooks_to(&v, &v.slot, &engine);
    ok(&record_at(&v, &v.slot));
    let check = check_at(&v, "0000000", &v.slot);
    code(&check, 1);
    assert!(check.err.contains("rev 불일치"), "{check:?}");
}

#[test]
fn check_broken_engine_root_fails_loud() {
    let v = live_home("loc-chk-broken", Fake::Pass);
    let hooks = v.home.tmp.0.join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    std::fs::write(hooks.join("engine-root"), "\n").unwrap();
    v.home.git(&v.slot, &["config", "core.hooksPath", hooks.to_str().unwrap()]);
    let check = check_at(&v, "abcdef0", &v.slot);
    code(&check, 1);
    assert!(check.err.starts_with("live-test: fail — 보호훅 engine-root sidecar 무효"), "{check:?}");
}

#[test]
fn check_solo_no_hookspath_reads_repo_local() {
    let v = live_home("loc-chk-solo", Fake::Pass);
    ok(&record_at(&v, &v.slot));
    ok(&check_at(&v, &v.head(&v.slot), &v.slot));
}

#[test]
fn check_absent_record_at_engine_root_blocks() {
    let v = live_home("loc-chk-absent", Fake::Pass);
    ok(&record_at(&v, &v.slot));
    let engine = engine_root(&v);
    hooks_to(&v, &v.slot, &engine);
    let check = check_at(&v, &v.head(&v.slot), &v.slot);
    code(&check, 1);
    assert!(check.err.contains("기록 없음"), "{check:?}");
}

/// D9 — 여러 세션 홈에서도 core 기록은 기록 자리의 `regression.json` 하나만 읽는다(세션 이름 기록을 보지 않는다).
#[test]
fn multi_session_home_reads_the_core_record() {
    let v = release_home("lt-d9");
    v.add_slot("app", 2, "t2");
    std::fs::write(v.local().join("regression-t2.json"), "{broken").unwrap();
    ok(&record_at(&v, &v.slot));
    ok(&check_at(&v, &v.head(&v.slot), &v.slot));
}

// ── task 작업공간(Python `test_task_workspace_wiring.py`) ──────────────

#[test]
fn live_test_record_task_threads_absolute_cwd() {
    let v = live_home("tw-live", Fake::Pass);
    let run = v.pm(&["live-test", "record", "--task", TASK]);
    ok(&run);
    assert!(run.out.starts_with(&format!("live-test: 작업공간(task t1) → {}\n", v.slot.display())), "{run:?}");
}

#[test]
fn live_test_record_rejects_task_slot_mix_before_subprocess() {
    let v = live_home("tw-live-slot", Fake::Pass);
    let run = v.pm(&["live-test", "record", "--task", TASK, "--slot", "1"]);
    assert_ne!(run.code, 0, "{run:?}");
    assert!(v.record("live-test.json").is_none());
}

#[test]
fn live_test_record_rejects_task_cwd_before_subprocess() {
    let v = live_home("tw-live-cwd", Fake::Pass);
    let run = v.pm(&["live-test", "record", "--task", TASK, "--cwd", &slot_text(&v)]);
    code(&run, 1);
    assert!(v.record("live-test.json").is_none());
}

#[test]
fn live_test_record_non_task_cwd_remains_override() {
    let v = live_home("tw-live-override", Fake::Pass);
    ok(&record_at(&v, &v.slot));
    assert_eq!(text_field(&live_record(&v), "head"), v.head(&v.slot));
}

// ── 남은 must-fix(Python `test_release_must_fix_check.py`, pm-verified 시험) ──

const ADDITIONAL: &str = "additional-reviewer";
const INTERNAL: &str = "code-reviewer";

fn finding(id: &str) -> String {
    format!(
        r#"{{"id": "{id}", "class": "implementation-defect", "severity": "must-fix", "authority": "[[ADR-0001]] §경계", "evidence": "{id} probe rc=1", "recommendation": "{id}만 수정", "fix_contract": {{"location": "src/example.py:1", "failure": "{id} probe rc=1", "design": "{id} 수정", "test": "{id} 회귀", "command": "python3 --version", "expected": "Python"}}, "design_change": false}}"#
    )
}

fn review_block(findings: &[String]) -> String {
    let verdict = if findings.is_empty() { "판정: 통과\n\n## must-fix\n- 없음\n\n" } else { "판정: 반려\n\n## must-fix\n- 구조화 finding 참조\n\n" };
    format!("{verdict}```pm-review-v1\n{{\"version\": 3, \"findings\": [{}], \"confirmations\": []}}\n```\n", findings.join(", "))
}

fn confirmation_only_block(id: &str) -> String {
    format!(
        "판정: 통과\n\n## must-fix\n- 없음\n\n```pm-review-v1\n{{\"version\": 3, \"findings\": [], \"confirmations\": [{{\"id\": \"{id}\", \"status\": \"resolved\", \"evidence\": \"재검토 결과 해소 확인\"}}]}}\n```\n"
    )
}

fn decision(id: &str, kind: &str, reason: Option<&str>) -> String {
    let reason = reason.map_or_else(|| format!("PM {kind} 근거"), str::to_string);
    let scope = if kind == "accepted" { format!("{id} 허용 범위") } else { String::new() };
    format!(r#"{{"id": "{id}", "decision": "{kind}", "reason": "{reason}", "scope": "{scope}", "prerequisite": ""}}"#)
}

fn disposition_block(ordinal: u32, rows: &[String], role: &str) -> String {
    format!(
        "```pm-review-disposition-v1\n{{\"version\": 1, \"reviewer_ordinal\": {ordinal}, \"reviewer_role\": \"{role}\", \"dispositions\": [{}]}}\n```\n",
        rows.join(", ")
    )
}

fn developer_round_block(ids: &[&str]) -> String {
    let rows: Vec<String> = ids
        .iter()
        .map(|id| format!(r#"{{"id": "{id}", "machine_verifiable": true, "command": "echo hi", "expected": "hi", "before": "bye", "reason": ""}}"#))
        .collect();
    format!("```pm-review-verify-v1\n{{\"version\": 1, \"verifications\": [{}]}}\n```\n", rows.join(", "))
}

fn machine_confirmation_block(round: u32, ids: &[&str]) -> String {
    let rows: Vec<String> =
        ids.iter().map(|id| format!(r#"{{"id": "{id}", "status": "resolved", "command": "echo hi", "observed": "hi"}}"#)).collect();
    format!("```pm-review-confirmation-v1\n{{\"version\": 1, \"round\": {round}, \"confirmations\": [{}]}}\n```\n", rows.join(", "))
}

fn round_outcome(sequence: u32, must_fix: u32) -> String {
    format!(
        r#"{{"sequence": {sequence}, "verdict": 1, "must_fix": {must_fix}, "suggestions": 0, "started_at": "2026-08-01T00:00:0{sequence}+00:00", "target_rev": "sha256:{}{sequence}", "ts": "2026-08-01T01:00:0{sequence}+00:00"}}"#,
        "a".repeat(63)
    )
}

const PM_VERIFIED: &str = r#""resolution": {"kind": "pm-verified", "ts": "2026-08-01T02:00:00+00:00", "must_fix": 1, "round_sequence": 1, "rounds": 1}"#;

fn entry(rounds: &[String], extra: &str) -> String {
    let extra = if extra.is_empty() { String::new() } else { format!(", {extra}") };
    format!(r#"{{"count": {}, "confirm_fix": 0, "rounds": [{}]{extra}}}"#, rounds.len(), rounds.join(", "))
}

fn write_ticket(v: &VerifyHome, tid: &str, body: &str) -> PathBuf {
    let path = v.home.root.join(format!(".project_manager/board/tickets/claimed/{tid}-fixture.md"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        format!("---\nid: {tid}\ntitle: 픽스처\ntouches:\n- x.py\n---\n\n# {tid}\n\n{body}\n## 완료 조건 (Definition of Done)\n- [x] 픽스처\n"),
    )
    .unwrap();
    path
}

fn write_round(v: &VerifyHome, tid: &str, ordinal: u32, role: &str, body: &str) {
    let path = v.home.root.join(format!(".project_manager/board/tickets/rounds/{tid}/{ordinal:02}-{role}.md"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("## 라운드 ({role} · 2026-08-01)\n\n{body}")).unwrap();
}

fn write_records(v: &VerifyHome, records: &str) {
    std::fs::write(v.local().join("review_rounds.json"), records).unwrap();
}

/// v1.7.8 구성 — 남은 지적 1, X-001 rejected(사유 있음), 기계 확인 0.
fn seed_v178(v: &VerifyHome, tid: &str) {
    write_ticket(v, tid, &disposition_block(1, &[decision("X-001", "rejected", None)], ADDITIONAL));
    write_round(v, tid, 1, ADDITIONAL, &review_block(&[finding("X-001")]));
}

/// 혼합 채널 구성 — 두 채널 모두 accepted, 기계 확인은 한 채널(`machine_internal` 이면 리뷰 라운드 채널 F-001).
fn seed_mixed(v: &VerifyHome, tid: &str, machine_internal: bool) {
    let machine: &[&str] = if machine_internal { &["F-001"] } else { &["X-001"] };
    write_round(v, tid, 1, INTERNAL, &review_block(&[finding("F-001")]));
    write_round(v, tid, 2, ADDITIONAL, &review_block(&[finding("X-001")]));
    write_round(v, tid, 3, "developer", &developer_round_block(machine));
    let (role, id) = if machine_internal { (ADDITIONAL, "X-001") } else { (INTERNAL, "F-001") };
    write_round(v, tid, 4, role, &confirmation_only_block(id));
    write_ticket(
        v,
        tid,
        &format!(
            "{}{}{}",
            disposition_block(1, &[decision("F-001", "accepted", None)], INTERNAL),
            disposition_block(2, &[decision("X-001", "accepted", None)], ADDITIONAL),
            machine_confirmation_block(3, machine)
        ),
    );
}

fn release_record(v: &VerifyHome) -> Run {
    record_at(v, &v.home.root)
}

fn marker(v: &VerifyHome) -> String {
    v.record("release-must-fix").unwrap_or_default()
}

#[test]
fn pm_verified_resolution_opens_the_v178_release_shape() {
    let v = live_home("pv-v178", Fake::Echo);
    seed_v178(&v, "T-9764");
    write_records(&v, &format!(r#"{{"T-9764": {}}}"#, entry(&[round_outcome(1, 1)], PM_VERIFIED)));
    let run = release_record(&v);
    ok(&run);
    assert!(run.out.contains("out-line"), "라이브 실행이 돌아야 한다: {run:?}");
    assert_eq!(text_field(&live_record(&v), "status"), "pass");
    assert_eq!(marker(&v), "clear\n");
}

#[test]
fn pm_fixed_resolution_is_still_rejected_on_the_release_records() {
    let v = live_home("pv-fixed", Fake::Echo);
    seed_v178(&v, "T-9765");
    let fixed = r#""pm_fixed": 1, "resolution": {"kind": "pm-fixed", "pm_fixed_evidence": {"change": "x.py:1", "regression": "r", "result": "rc=0"}, "round_sequence": 1, "rounds": 1}"#;
    write_records(&v, &format!(r#"{{"T-9765": {}}}"#, entry(&[round_outcome(1, 1)], fixed).replace("\"confirm_fix\": 0", "\"confirm_fix\": 1")));
    let run = release_record(&v);
    code(&run, 1);
    assert!(!run.out.contains("out-line"), "{run:?}");
    assert!(run.err.contains("처분 선언 없음"), "{run:?}");
    assert_eq!(marker(&v), "blocked\n");
}

/// 처분 목록·라운드 꼴의 실패 갈래 — 릴리즈 기록이 사유 글로 막는다(Python 은 판정 함수를 직접 부른다).
fn pv_blocked(tag: &str, tid: &str, setup: impl Fn(&VerifyHome), must_fix: u32, needle: &str) {
    let v = live_home(tag, Fake::Echo);
    setup(&v);
    write_records(&v, &format!(r#"{{"{tid}": {}}}"#, entry(&[round_outcome(1, must_fix)], &PM_VERIFIED.replace("\"must_fix\": 1", &format!("\"must_fix\": {must_fix}")))));
    let run = release_record(&v);
    code(&run, 1);
    assert!(!run.out.contains("out-line"), "{run:?}");
    assert!(run.err.contains(needle), "{needle}: {run:?}");
}

#[test]
fn pm_verified_declaration_blocks_when_surface_finding_count_is_short() {
    pv_blocked(
        "pv-short",
        "T-9770",
        |v| {
            let rows: Vec<String> = (1..=3).map(|i| decision(&format!("X-00{i}"), "rejected", None)).collect();
            write_ticket(v, "T-9770", &disposition_block(1, &rows, ADDITIONAL));
            let findings: Vec<String> = (1..=3).map(|i| finding(&format!("X-00{i}"))).collect();
            write_round(v, "T-9770", 1, ADDITIONAL, &review_block(&findings));
        },
        5,
        "5건",
    );
}

#[test]
fn pm_verified_declaration_blocks_on_undisposed_finding() {
    pv_blocked(
        "pv-undisposed",
        "T-9771",
        |v| {
            write_ticket(v, "T-9771", &disposition_block(1, &[decision("X-001", "rejected", None)], ADDITIONAL));
            write_round(v, "T-9771", 1, ADDITIONAL, &review_block(&[finding("X-001"), finding("X-002")]));
        },
        2,
        "pending",
    );
}

#[test]
fn pm_verified_declaration_blocks_on_blank_rejection_reason() {
    pv_blocked(
        "pv-blank",
        "T-9772",
        |v| {
            write_ticket(v, "T-9772", &disposition_block(1, &[decision("X-001", "rejected", Some(""))], ADDITIONAL));
            write_round(v, "T-9772", 1, ADDITIONAL, &review_block(&[finding("X-001")]));
        },
        1,
        "malformed",
    );
}

#[test]
fn pm_verified_declaration_blocks_on_open_accepted_finding() {
    pv_blocked(
        "pv-open",
        "T-9773",
        |v| {
            write_ticket(v, "T-9773", &disposition_block(1, &[decision("X-001", "accepted", None)], ADDITIONAL));
            write_round(v, "T-9773", 1, ADDITIONAL, &review_block(&[finding("X-001")]));
        },
        1,
        "accepted 남은 지적이 있습니다",
    );
}

#[test]
fn pm_verified_declaration_blocks_when_accepted_lacks_machine_confirmation() {
    pv_blocked(
        "pv-nomachine",
        "T-9774",
        |v| {
            write_ticket(v, "T-9774", &disposition_block(1, &[decision("X-001", "accepted", None)], ADDITIONAL));
            write_round(v, "T-9774", 1, ADDITIONAL, &review_block(&[finding("X-001")]));
            write_round(v, "T-9774", 2, ADDITIONAL, &confirmation_only_block("X-001"));
        },
        1,
        "기계 확인",
    );
}

#[test]
fn pm_verified_declaration_is_re_blocked_by_a_new_round() {
    let v = live_home("pv-newround", Fake::Echo);
    seed_v178(&v, "T-9775");
    let stale = entry(&[round_outcome(1, 1), round_outcome(2, 1)], PM_VERIFIED);
    write_records(&v, &format!(r#"{{"T-9775": {stale}}}"#));
    let run = release_record(&v);
    code(&run, 1);
    assert!(!run.out.contains("out-line"), "{run:?}");
}

#[test]
fn pm_verified_re_verification_uses_the_live_surface_not_the_stored_declaration() {
    let v = live_home("pv-surface", Fake::Echo);
    seed_v178(&v, "T-9776");
    write_records(&v, &format!(r#"{{"T-9776": {}}}"#, entry(&[round_outcome(1, 1)], PM_VERIFIED)));
    ok(&release_record(&v));
    let path = v.home.root.join(".project_manager/board/tickets/claimed/T-9776-fixture.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("PM rejected 근거", "")).unwrap();
    code(&release_record(&v), 1);
}

/// 민감도 — pm-verified 를 허용하지 않는 판정(처분 없음)이면 같은 구성이 막힌다. Rust 는 릴리즈 판정이 허용 값을 늘 참으로 넘기므로
/// 처분 종류를 바꿔 같은 갈래를 본다.
#[test]
fn sensitivity_allow_pm_verified_reverted_reblocks_the_v178_shape() {
    let v = live_home("pv-sensitivity", Fake::Echo);
    seed_v178(&v, "T-9777");
    write_records(&v, &format!(r#"{{"T-9777": {}}}"#, entry(&[round_outcome(1, 1)], PM_VERIFIED)));
    ok(&release_record(&v));
    write_records(&v, &format!(r#"{{"T-9777": {}}}"#, entry(&[round_outcome(1, 1)], &PM_VERIFIED.replace("pm-verified", "pm-other"))));
    code(&release_record(&v), 1);
}

#[test]
fn additional_source_opens_on_the_mixed_channel_shape() {
    let v = live_home("pv-mixed", Fake::Echo);
    seed_mixed(&v, "T-9792", false);
    write_records(&v, &format!(r#"{{"T-9792": {}}}"#, entry(&[round_outcome(1, 1)], PM_VERIFIED)));
    let run = release_record(&v);
    ok(&run);
    assert_eq!(text_field(&live_record(&v), "status"), "pass");
}

/// 리뷰 라운드 채널 기계 확인이 있으면 완료 통과 조건이 열린다(완료 판정 `complete`).
#[test]
fn review_completion_opens_with_review_channel_machine_evidence() {
    let v = live_home("pv-complete", Fake::Echo);
    seed_mixed(&v, "T-9793", true);
    let run = v.pm(&["complete", "T-9793", "--allow-missing-log", "--tests-pass"]);
    assert!(!run.err.contains("리뷰"), "{run:?}");
}

#[test]
fn release_check_stays_closed_when_only_the_internal_channel_is_confirmed() {
    let v = live_home("pv-internal", Fake::Echo);
    seed_mixed(&v, "T-9794", true);
    write_records(&v, &format!(r#"{{"T-9794": {}}}"#, entry(&[round_outcome(1, 1)], PM_VERIFIED)));
    let run = release_record(&v);
    code(&run, 1);
    assert!(run.err.contains("additional-reviewer 채널의 기계 확인"), "{run:?}");
}

#[test]
fn unresolved_must_fix_blocks_before_live_run() {
    let v = live_home("mf-block", Fake::Echo);
    write_records(&v, &format!(r#"{{"T-0001": {}}}"#, entry(&[round_outcome(1, 2)], "")));
    let run = release_record(&v);
    code(&run, 1);
    assert!(!run.out.contains("out-line"), "{run:?}");
    assert!(run.err.starts_with("live-test: fail — 미해소로 남은 must-fix 1건 (릴리즈 차단 · 우회 플래그 없음).\n  · T-0001: "), "{run:?}");
    let record = live_record(&v);
    assert_eq!(keys(&record), ["head", "status", "rc", "ts", "reason"]);
    assert_eq!(field(&record, "rc"), JValue::Null);
    assert_eq!(text_field(&record, "reason"), "unresolved-must-fix");
    assert_eq!(marker(&v), "blocked\n");
    let check = check_at(&v, &v.head(&v.home.root), &v.home.root);
    code(&check, 1);
    assert!(check.err.starts_with("live-test: fail — 미해소로 남은 must-fix 1건"), "{check:?}");
}

#[test]
fn legacy_record_resolution_does_not_open_release() {
    let v = live_home("mf-legacy", Fake::Echo);
    write_records(&v, &format!(r#"{{"T-0002": {}}}"#, entry(&[round_outcome(1, 1)], r#""resolution": {"kind": "legacy", "rounds": 1}"#)));
    code(&release_record(&v), 1);
}

#[test]
fn suggestion_only_and_reserved_session_budget_section_do_not_block() {
    let v = live_home("mf-suggest", Fake::Echo);
    write_records(&v, &format!(r#"{{"wave": {{"spent": 3}}, "T-0003": {}}}"#, entry(&[round_outcome(1, 0)], "")));
    ok(&release_record(&v));
    assert_eq!(marker(&v), "clear\n");
}

/// 손상된 리뷰 집계 항목은 라이브 실행 전에 엔진 오류이고 표시는 `blocked` 다(D7).
#[test]
fn corrupt_review_ticket_entry_fails_closed_before_live_run() {
    let v = live_home("mf-corrupt", Fake::Echo);
    write_records(&v, "{broken");
    let run = release_record(&v);
    code(&run, 1);
    assert!(run.err.starts_with("[엔진 오류] "), "{run:?}");
    assert!(!run.out.contains("out-line"));
    assert_eq!(marker(&v), "blocked\n");
}

// ── 세션 이름과 활성 슬롯(Python `test_board_per_repo.py` 의 끝까지 시험) ──

/// 환경의 세션 이름(`PM_SESSION_NAME`)이 대여 행 session 과 같으면 그 슬롯에서 돈다.
#[test]
fn default_session_e2e_env_binding_match() {
    let v = live_home("ps-env", Fake::Pass);
    let second = v.add_slot("app", 2, "t2");
    let run = v.home.pm_env(&["live-test", "record"], &[("PM_SESSION_NAME", "t2")]);
    ok(&run);
    assert!(run.out.contains(&format!("(cwd={})", second.display())), "{run:?}");
}

/// 대여 행이 하나면 세션을 그 행에서 유도한다(local.conf 의 옛 `session` 줄은 읽지 않는다).
#[test]
fn default_session_e2e_single_lease_derives_over_stale_conf() {
    let v = live_home("ps-single", Fake::Pass);
    v.conf("session=foo");
    let run = v.pm(&["live-test", "record"]);
    ok(&run);
    assert!(run.out.contains(&format!("(cwd={})", v.slot.display())), "{run:?}");
}
