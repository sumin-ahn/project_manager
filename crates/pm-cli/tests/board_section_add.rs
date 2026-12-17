//! `section-add` 명령 시험 (Python `tests/test_board_ticket_growth.py` 의 section-add 몫, `test_review_round_dev_evidence.py` 의
//! section-add 세 시험).
//!
//! 홈은 board git(원격 있음)이다. 시험 티켓은 묶음 기록이 없는 티켓으로 둔다(라운드 예약 명령이 `section-add` 하나뿐인 자리).
use crate::common;

use common::{map, s, Home, Run};
use std::path::{Path, PathBuf};

const BODY: &str = "\n# 성장 테스트\n\n## 목표\n위임 라운드 기록을 누적한다.\n\n## 인터페이스\nboard.py CLI 두 개를 쓴다.\n\n## 결정\n라운드 파일 하나로 왕복한다.\n\n## 설계\n- **경계 실측**: 성장 테스트 픽스처\n- **불변식**: 이 파일의 범위 밖\n- **표면 상한**: 픽스처 1건\n- **테스트 전략**: 정상·실패 경로\n\n## 완료 조건 (Definition of Done)\n- [ ] 실제 동작 검증\n\n## 참고\n- T-0675\n\n## 메모\n원본 메모.\n";
const WARNING_MARK: &str = "산출 없는 developer 라운드 위에서 준비합니다";

fn ok(run: &Run) {
    assert_eq!(run.code, 0, "{run:?}");
}

fn code(run: &Run, expected: i32) {
    assert_eq!(run.code, expected, "{run:?}");
}

fn board_env(tag: &str) -> Home {
    Home::board_git(tag, None, true)
}

/// `<상태>/<tid>-growth.md` 에 명세를 쓰고 board git 에 커밋한다(draft 는 `.drafts`, 커밋하지 않는다).
fn seed(home: &Home, tid: &str, status: &str) -> PathBuf {
    let fm = map(vec![("id", s(tid)), ("title", s("성장")), ("status", s(if status == "draft" { "open" } else { status })), ("claimed_by", pm_pycompat::pyyaml::Value::Null), ("estimate", s("medium")), ("design", s("done"))]);
    let folder = if status == "draft" { ".drafts" } else { status };
    let path = home.tickets().join(folder).join(format!("{tid}-growth.md"));
    common::dump(&path, &fm, BODY);
    if status != "draft" {
        home.git(&home.board_root, &["add", "-A"]);
        home.git(&home.board_root, &["commit", "-qm", &format!("seed {tid}")]);
    }
    path
}

/// 묶음 기록 `tickets/clusters/<id>.md`(멤버 목록).
fn cluster_record(home: &Home, id: &str, members: &[&str]) {
    let fm = map(vec![("id", s(id)), ("tickets", common::seq(members)), ("status", s("open"))]);
    common::dump(&home.tickets().join("clusters").join(format!("{id}.md")), &fm, "");
}

fn rounds_dir(home: &Home, tid: &str) -> PathBuf {
    home.tickets().join("rounds").join(tid)
}

fn round_names(home: &Home, tid: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(rounds_dir(home, tid))
        .map(|entries| entries.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    names.sort();
    names
}

fn head(home: &Home) -> String {
    home.git(&home.board_root, &["rev-parse", "HEAD"])
}

fn today() -> String {
    common::today_utc()
}

#[test]
fn section_add_reserves_one_round_file_per_call_and_keeps_the_spec_bytes() {
    let home = board_env("sa-reserve");
    let path = seed(&home, "T-1001", "open");
    let spec_before = std::fs::read(&path).unwrap();
    let count_before: u32 = home.git(&home.board_root, &["rev-list", "--count", "HEAD"]).trim().parse().unwrap();
    let calls = [("architect", None, "설계"), ("developer", None, "구현 보충"), ("code-reviewer", None, "리뷰"), ("developer", Some("재구현"), "재구현")];
    for (role, label, _) in calls {
        let mut args = vec!["section-add", "T-1001", "--role", role];
        if let Some(label) = label {
            args.extend(["--label", label]);
        }
        let run = home.pm(&args);
        ok(&run);
    }
    assert_eq!(round_names(&home, "T-1001"), ["01-architect.md", "02-developer.md", "03-code-reviewer.md", "04-developer.md"]);
    for (ordinal, (role, _, label)) in calls.iter().enumerate() {
        let text = std::fs::read_to_string(rounds_dir(&home, "T-1001").join(format!("{:02}-{role}.md", ordinal + 1))).unwrap();
        assert_eq!(text.lines().next().unwrap(), format!("## {label} ({role} · {})", today()));
        assert!(text.lines().count() > 1);
    }
    assert_eq!(std::fs::read(&path).unwrap(), spec_before);
    let count_after: u32 = home.git(&home.board_root, &["rev-list", "--count", "HEAD"]).trim().parse().unwrap();
    assert_eq!(count_after, count_before + 4);
    assert_eq!(home.git(&home.board_root, &["log", "-4", "--format=%s"]).matches("section-add T-1001").count(), 4);
    let remote = home.git(&home.remote(), &["show", "main:tickets/rounds/T-1001/04-developer.md"]);
    assert_eq!(remote, std::fs::read_to_string(rounds_dir(&home, "T-1001").join("04-developer.md")).unwrap());
}

/// 빈 양식은 공용 렌더 함수가 만든 바이트 그대로이고, 예약 직후 라운드는 산출 없음이다.
#[test]
fn section_add_form_is_the_shared_render() {
    let home = board_env("sa-render");
    let path = seed(&home, "T-1014", "open");
    let run = home.pm(&["section-add", "T-1014", "--role", "developer"]);
    ok(&run);
    let spec = std::fs::read_to_string(&path).unwrap();
    let expected = pm_core::round_form::render_round_form("developer", &spec, &today(), None, &[], None).unwrap().text;
    let written = std::fs::read_to_string(rounds_dir(&home, "T-1014").join("01-developer.md")).unwrap();
    assert_eq!(written, expected);
    let shown = Path::new(".project_manager").join("board").join("tickets").join("rounds").join("T-1014").join("01-developer.md");
    assert_eq!(run.out, format!("section added T-1014: 구현 보충 (developer · {}) → {}\n", today(), pm_infra::paths::display(&shown)));
}

#[test]
fn section_add_refuses_a_developer_round_until_the_pm_judgment_is_written() {
    let home = board_env("sa-judgment");
    seed(&home, "T-1020", "claimed");
    let review = r#"{"version": 3, "findings": [{"id": "F-001", "class": "implementation-defect", "severity": "must-fix", "authority": "[[T-0805]]", "evidence": "probe", "recommendation": "fix", "fix_contract": {"location": ".project_manager/tools/board.py:cmd_section_add", "failure": "PM disposition 없이 developer 라운드가 열린다.", "design": "수락한 지적만 담은 목록이 확정될 때까지 준비를 거부한다.", "test": "tests/test_board_ticket_growth.py의 판정 미기입 회귀", "command": "python3 -m pytest tests/test_board_ticket_growth.py -q", "expected": "passed"}, "design_change": false}], "confirmations": []}"#;
    let round = rounds_dir(&home, "T-1020").join("01-code-reviewer.md");
    std::fs::create_dir_all(round.parent().unwrap()).unwrap();
    std::fs::write(&round, format!("## 리뷰 (code-reviewer · 2026-08-22)\n\n## must-fix\n- F-001\n\n## 판정\n판정: 반려 · finding 1건(must-fix 1건)\n\n```pm-review-v1\n{review}\n```\n")).unwrap();
    let before = head(&home);
    let run = home.pm(&["section-add", "T-1020", "--role", "developer"]);
    code(&run, 1);
    assert!(run.err.starts_with("cannot section-add: ") && run.err.contains("[pending]") && run.err.contains("disposition-template"), "{run:?}");
    assert_eq!(round_names(&home, "T-1020"), ["01-code-reviewer.md"]);
    assert_eq!(head(&home), before);
}

#[test]
fn growth_commands_allow_each_active_state() {
    for status in ["open", "claimed"] {
        let home = board_env(&format!("sa-active-{status}"));
        seed(&home, "T-1003", status);
        ok(&home.pm(&["section-add", "T-1003", "--role", "developer"]));
        assert_eq!(round_names(&home, "T-1003"), ["01-developer.md"]);
    }
}

#[test]
fn growth_commands_reject_non_active_states_without_writes() {
    for status in ["blocked", "done"] {
        let home = board_env(&format!("sa-inactive-{status}"));
        let path = seed(&home, "T-1004", status);
        let before_text = std::fs::read(&path).unwrap();
        let before = head(&home);
        let run = home.pm(&["section-add", "T-1004", "--role", "architect"]);
        code(&run, 1);
        assert_eq!(run.err, format!("cannot section-add T-1004: currently in {status}/ (open/claimed 티켓 또는 draft×architect만 허용)\n"));
        assert_eq!(std::fs::read(&path).unwrap(), before_text);
        assert!(round_names(&home, "T-1004").is_empty());
        assert_eq!(head(&home), before);
    }
}

#[test]
fn draft_section_add_allows_only_architect_and_never_syncs() {
    let home = board_env("sa-draft");
    let path = seed(&home, "T-1011", "draft");
    let before_spec = std::fs::read(&path).unwrap();
    let before = head(&home);
    let run = home.pm(&["section-add", "T-1011", "--role", "architect"]);
    ok(&run);
    assert_eq!(round_names(&home, "T-1011"), ["01-architect.md"]);
    assert_eq!(std::fs::read(&path).unwrap(), before_spec);
    assert_eq!(head(&home), before);
    assert!(run.out.contains("local draft; promote가 출하 소유"), "{run:?}");
}

#[test]
fn draft_section_add_rejects_non_architect_before_write() {
    for role in ["developer", "code-reviewer"] {
        let home = board_env(&format!("sa-draft-{role}"));
        let path = seed(&home, "T-1012", "draft");
        let before = std::fs::read(&path).unwrap();
        let run = home.pm(&["section-add", "T-1012", "--role", role]);
        code(&run, 1);
        assert!(run.err.contains("draft×architect"), "{run:?}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(round_names(&home, "T-1012").is_empty());
    }
}

/// 묶음 기록이 있는 티켓 — rc 1, 첫 쓰기 앞 거절, 해결 명령 안내.
fn assert_refuses_record_ticket(tag: &str, status: &str, role: &str, tid: &str) {
    let home = board_env(tag);
    let path = seed(&home, tid, status);
    cluster_record(&home, &format!("C-{tid}"), &[tid]);
    let before_spec = std::fs::read(&path).unwrap();
    let before = head(&home);
    let run = home.pm(&["section-add", tid, "--role", role]);
    code(&run, 1);
    assert!(round_names(&home, tid).is_empty());
    assert_eq!(std::fs::read(&path).unwrap(), before_spec);
    assert_eq!(head(&home), before);
    assert!(run.err.starts_with(&format!("cannot section-add {tid}: 묶음 기록 C-{tid} 가 이 티켓의 라운드 수열을 소유한다")), "{run:?}");
    assert!(run.err.contains(&format!("pm_delegate.py ticket prepare --ticket {tid} --role {role} --cwd <작업공간 절대경로>")), "{run:?}");
}

#[test]
fn section_add_refuses_a_ticket_that_has_a_cluster_records() {
    assert_refuses_record_ticket("sa-record-open", "open", "developer", "T-1015");
}

#[test]
fn section_add_refuses_a_claimed_ticket_that_has_a_cluster_records() {
    assert_refuses_record_ticket("sa-record-claimed", "claimed", "architect", "T-1016");
}

#[test]
fn section_add_refuses_a_recorded_draft_even_for_architect() {
    assert_refuses_record_ticket("sa-record-draft", "draft", "architect", "T-1017");
}

#[test]
fn section_add_on_a_recorded_ticket_refuses_before_the_loud_spec_read() {
    let home = board_env("sa-loud");
    let tid = "T-1020";
    let path = home.tickets().join("open").join(format!("{tid}-growth.md"));
    std::fs::write(&path, format!("---\nid: {tid}\ntitle: 손상: 인용 없는 콜론\nstatus: open\n---\n\n# {tid}\n")).unwrap();
    cluster_record(&home, &format!("C-{tid}"), &[tid]);
    let before = head(&home);
    let run = home.pm(&["section-add", tid, "--role", "developer"]);
    code(&run, 1);
    assert!(run.err.contains("티켓을 읽지 못해 건너뜁니다"), "{run:?}");
    assert!(run.err.contains(&format!("묶음 기록 C-{tid}")) && run.err.contains("ticket prepare"), "{run:?}");
    assert!(round_names(&home, tid).is_empty());
    assert_eq!(head(&home), before);
}

#[test]
fn section_add_still_opens_a_ledgerless_draft_architect_round() {
    let home = board_env("sa-ledgerless");
    seed(&home, "T-1018", "draft");
    cluster_record(&home, "C-other", &["T-1019"]);
    let before = head(&home);
    let run = home.pm(&["section-add", "T-1018", "--role", "architect"]);
    ok(&run);
    assert_eq!(round_names(&home, "T-1018"), ["01-architect.md"]);
    assert_eq!(head(&home), before);
    assert!(run.out.contains("local draft; promote가 출하 소유"), "{run:?}");
}

#[test]
fn growth_commands_missing_ticket_are_rc2() {
    let home = board_env("sa-missing");
    let run = home.pm(&["section-add", "T-9999", "--role", "developer"]);
    code(&run, 2);
    assert!(run.err.contains("ticket not found"), "{run:?}");
    assert!(round_names(&home, "T-9999").is_empty());
}

#[cfg(unix)]
#[test]
fn growth_commands_commit_failure_preserves_local_mutation() {
    let home = board_env("sa-hook");
    seed(&home, "T-1006", "open");
    let hook = home.board_root.join(".git/hooks/pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    common::fake_exec::write_executable(&hook, "#!/bin/sh\nexit 1\n");
    let before = head(&home);
    let run = home.pm(&["section-add", "T-1006", "--role", "code-reviewer"]);
    ok(&run);
    assert_eq!(head(&home), before);
    assert_eq!(round_names(&home, "T-1006"), ["01-code-reviewer.md"]);
    assert!(run.err.contains("board local commit 실패"), "{run:?}");
    assert!(run.out.contains("local-only/uncommitted"), "{run:?}");
}

/// 빈 이름표와 줄바꿈 이름표는 거절이다.
#[test]
fn section_add_rejects_an_empty_label() {
    let home = board_env("sa-label");
    seed(&home, "T-1030", "open");
    for label in ["", "  ", "a\nb"] {
        let run = home.pm(&["section-add", "T-1030", "--role", "architect", "--label", label]);
        code(&run, 1);
        assert_eq!(run.err, "cannot section-add: --label 은 비어 있거나 개행을 포함할 수 없다\n");
    }
    assert!(round_names(&home, "T-1030").is_empty());
}

// ── 산출 없는 developer 라운드(Python `test_review_round_dev_evidence.py`) ─

#[test]
fn board_section_add_applies_the_same_rule() {
    let home = board_env("sa-dev-evidence");
    seed(&home, "T-7808", "open");
    ok(&home.pm(&["section-add", "T-7808", "--role", "developer"]));
    let run = home.pm(&["section-add", "T-7808", "--role", "code-reviewer"]);
    ok(&run);
    assert!(run.err.contains(WARNING_MARK) && run.err.contains("01-developer.md"), "{run:?}");
}

#[test]
fn both_review_channels_get_the_same_rule() {
    for (tid, role) in [("T-7814", "code-reviewer"), ("T-7815", "additional-reviewer")] {
        let home = board_env(&format!("sa-channel-{role}"));
        seed(&home, tid, "open");
        ok(&home.pm(&["section-add", tid, "--role", "developer"]));
        let run = home.pm(&["section-add", tid, "--role", role]);
        ok(&run);
        assert!(run.err.contains(WARNING_MARK) && run.err.contains("01-developer.md"), "{role}: {run:?}");
    }
}

#[test]
fn board_section_add_is_silent_on_the_normal_path() {
    let home = board_env("sa-silent");
    seed(&home, "T-7809", "open");
    ok(&home.pm(&["section-add", "T-7809", "--role", "developer"]));
    let landed = rounds_dir(&home, "T-7809").join("01-developer.md");
    let text = std::fs::read_to_string(&landed).unwrap();
    std::fs::write(&landed, format!("{text}\n## 실 산출\n- 값\n")).unwrap();
    let run = home.pm(&["section-add", "T-7809", "--role", "code-reviewer"]);
    ok(&run);
    assert!(!run.err.contains(WARNING_MARK), "{run:?}");
    seed(&home, "T-7810", "open");
    let run = home.pm(&["section-add", "T-7810", "--role", "code-reviewer"]);
    ok(&run);
    assert!(!run.err.contains(WARNING_MARK), "{run:?}");
}
