//! 상태 명령 시험 — Python `test_board_ownership_and_disposition.py`(26), `test_board_lifecycle_rejections.py`(4),
//! `test_board_scoping_isolation.py`(10) 를 실제 실행 파일로 옮겼다.
//!
//! Python 시험은 `cmd_*` 를 인자 묶음으로 직접 부르지만 여기서는 같은 인자를 명령 줄로 준다. 매개변수 시험(`parametrize`)은
//! 시험 함수 하나 안에서 매개변수마다 돈다. 준비 단계에서 뒤 티켓 명령(`new`)을 쓰던 시험은 같은 머리말을 파일로 쓴다.

use crate::common;

use common::{git, has_key, load, map, opt, s, seq, set, Home, Run, STATUS_DIRS};
use pm_pycompat::pyyaml::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

// ── test_board_ownership_and_disposition.py ──────────────────────────────

const SESSION: (&str, &str) = ("PM_SESSION_NAME", "pm_1");
const TASK: &str = "pm_1";
const DOD_DONE: &str = "## 완료 조건 (Definition of Done)\n- [x] 구현\n";
const DOD_ALL_DEFERRED: &str = "## 완료 조건 (Definition of Done)\n- [>] 구현 (이월: T-0002 로 병합 — PM 2단계 분할 판정)\n- [>] 테스트 (이월: T-0002 로 병합 — PM 2단계 분할 판정)\n";

/// 명령마다 (출발 상태, 인자, 통과 때 도착 상태).
const COMMANDS: [(&str, &str, &[&str], &str); 4] = [
    ("block", "claimed", &["--reason", "차단 사유"], "blocked"),
    ("complete", "claimed", &["--tests-pass", "--allow-missing-log"], "done"),
    ("unblock", "blocked", &[], "claimed"),
    ("unclaim", "claimed", &[], "open"),
];

fn owner_home() -> Home {
    Home::inline("own", Some("alice"))
}

/// `_seed` — 엔진 dump 꼴의 머리말과 `# <tid> — t` 본문.
fn seed_with(h: &Home, tid: &str, status: &str, claimed_by: Option<&str>, created_by: &str, body: &str, extra: &[(&str, Value)]) -> PathBuf {
    let mut fm = map(vec![
        ("id", s(tid)),
        ("title", s("t")),
        ("status", s(status)),
        ("created", s("2026-08-20")),
        ("created_by", s(created_by)),
        ("claimed_by", opt(claimed_by)),
        ("claimed_at", opt(claimed_by.map(|_| "2026-08-20T00:00:00+00:00"))),
        ("completed_at", Value::Null),
        ("depends_on", seq(&[])),
        ("touches", seq(&[])),
        ("estimate", s("small")),
        ("tags", seq(&[])),
    ]);
    for (key, value) in extra {
        set(&mut fm, key, value.clone());
    }
    h.put(tid, status, &fm, &format!("# {tid} — t\n\n## 목표\nx\n\n{body}"))
}

fn seed(h: &Home, status: &str) -> PathBuf {
    seed_with(h, "T-0001", status, Some("alice/pm_1"), "alice/pm_1", DOD_DONE, &[])
}

fn call(h: &Home, command: &str, env: &[(&str, &str)]) -> Run {
    let (_, _, args, _) = COMMANDS.iter().find(|(name, ..)| *name == command).unwrap();
    let mut argv = vec![command, "T-0001"];
    argv.extend_from_slice(args);
    h.pm_env(&argv, env)
}

fn claim_with_task(h: &Home, tid: &str) -> Run {
    h.product_slot("binding", 1, TASK);
    h.pm_env(&["claim", tid, "--task", TASK, "--user", "alice"], &[SESSION])
}

#[test]
fn owner_session_passes() {
    for (command, source, _, dest) in COMMANDS {
        let h = owner_home();
        seed(&h, source);
        let run = call(&h, command, &[SESSION]);
        assert_eq!(run.code, 0, "{command}: {run:?}");
        assert!(h.find("T-0001", dest).is_some(), "{command}: 소유자 실행인데 {dest}/ 로 안 옮겨졌다");
    }
}

#[test]
fn other_slot_is_rejected_without_touching_the_ticket() {
    for (command, source, _, dest) in COMMANDS {
        let h = owner_home();
        let path = seed_with(&h, "T-0001", source, Some("alice/pm_2"), "alice/pm_1", DOD_DONE, &[]);
        let before = std::fs::read(&path).unwrap();
        let run = call(&h, command, &[SESSION]);
        assert_eq!(run.code, 1, "{command}: 타 슬롯 claim 을 그대로 실행했다");
        assert_eq!(std::fs::read(&path).unwrap(), before, "{command}");
        assert!(h.find("T-0001", dest).is_none() || dest == source);
        assert!(run.err.contains("alice/pm_2"), "{}", run.err);
        assert!(run.err.contains("unclaim") && run.err.contains("claim"), "{}", run.err);
        assert!(run.err.contains("--takeover"), "{}", run.err);
    }
}

#[test]
fn other_user_on_the_same_slot_is_rejected() {
    for (command, source, ..) in COMMANDS {
        let h = owner_home();
        let path = seed_with(&h, "T-0001", source, Some("bob/pm_1"), "bob/pm_1", DOD_DONE, &[]);
        let before = std::fs::read(&path).unwrap();
        assert_eq!(call(&h, command, &[SESSION]).code, 1, "{command}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "{command}");
    }
}

#[test]
fn legacy_slot_only_claim_passes_on_a_solo_board() {
    for (command, source, _, dest) in COMMANDS {
        let h = owner_home();
        seed_with(&h, "T-0001", source, Some("pm_1"), "pm_1", DOD_DONE, &[]);
        let run = call(&h, command, &[SESSION]);
        assert_eq!(run.code, 0, "{command}: {run:?}");
        assert!(h.find("T-0001", dest).is_some(), "{command}");
    }
}

#[test]
fn legacy_slot_only_claim_is_rejected_on_a_multi_user_board() {
    for (command, source, ..) in COMMANDS {
        let h = owner_home();
        let path = seed_with(&h, "T-0001", source, Some("pm_1"), "pm_1", DOD_DONE, &[]);
        seed_with(&h, "T-0002", "open", None, "bob/pm_9", DOD_DONE, &[]);
        let before = std::fs::read(&path).unwrap();
        assert_eq!(call(&h, command, &[SESSION]).code, 1, "{command}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "{command}");
    }
}

#[test]
fn unresolved_session_is_rejected_and_names_the_explicit_flags() {
    for (command, source, ..) in COMMANDS {
        let h = owner_home();
        h.write_leases(r#"{"leases": [{"repo": "pm", "slot": "work/pm_1", "session": "pm_1", "state": "leased"}, {"repo": "pm", "slot": "work/pm_2", "session": "pm_2", "state": "leased"}]}"#);
        let path = seed(&h, source);
        let before = std::fs::read(&path).unwrap();
        let run = call(&h, command, &[]);
        assert_eq!(run.code, 1, "{command}: {run:?}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "{command}");
        assert!(run.err.contains("세션 미해소") && run.err.contains("--task"), "{}", run.err);
    }
}

#[test]
fn ticket_without_an_owner_is_not_a_target() {
    for (command, source, ..) in COMMANDS {
        let h = owner_home();
        seed_with(&h, "T-0001", source, None, "alice/pm_1", DOD_DONE, &[]);
        let run = call(&h, command, &[SESSION]);
        assert_eq!(run.code, 0, "{command}: {run:?}");
    }
}

#[test]
fn open_ticket_block_and_claim_are_unaffected() {
    let h = owner_home();
    seed_with(&h, "T-0001", "open", None, "alice/pm_1", DOD_DONE, &[]);
    assert_eq!(h.pm_env(&["block", "T-0001", "--reason", "r"], &[SESSION]).code, 0);
    assert!(h.find("T-0001", "blocked").is_some());
}

/// 두 길(claim 에서 시작, open 에서 시작)의 block·unblock 끝에 open 폴더인데 `claimed_by` 가 남은 티켓이 없다(Python
/// `test_board_identity.py::test_no_transition_leaves_open_with_claimed_by_residue`).
#[test]
fn no_transition_leaves_open_with_claimed_by_residue() {
    let h = owner_home();
    seed_with(&h, "T-0001", "open", None, "alice/pm_1", DOD_DONE, &[]);
    assert_eq!(claim_with_task(&h, "T-0001").code, 0);
    assert_eq!(h.pm_env(&["block", "T-0001", "--reason", "r"], &[SESSION]).code, 0);
    assert_eq!(h.pm_env(&["unblock", "T-0001"], &[SESSION]).code, 0);
    seed_with(&h, "T-0002", "open", None, "alice/pm_1", DOD_DONE, &[]);
    assert_eq!(h.pm_env(&["block", "T-0002", "--reason", "r"], &[SESSION]).code, 0);
    assert_eq!(h.pm_env(&["unblock", "T-0002"], &[SESSION]).code, 0);
    let (claimed, _) = load(&h.at("T-0001", "claimed"));
    assert_eq!(claimed.get("claimed_by"), Some(&s("alice/pm_1")));
    assert!(h.find("T-0002", "open").is_some());
    let mut open_seen = 0;
    for tid in ["T-0001", "T-0002"] {
        for status in STATUS_DIRS {
            if let Some(path) = h.find(tid, status) {
                let (fm, _) = load(&path);
                if status == "open" {
                    open_seen += 1;
                    assert!(matches!(fm.get("claimed_by"), None | Some(Value::Null)), "{tid} 가 open 인데 claimed_by 가 남았다: {fm:?}");
                }
            }
        }
    }
    assert_eq!(open_seen, 1);
}

#[test]
fn takeover_releases_a_foreign_claim_and_records_the_reason() {
    let h = owner_home();
    seed_with(&h, "T-0001", "claimed", Some("bob/other_1"), "bob/other_1", DOD_DONE, &[]);
    let run = h.pm_env(&["unclaim", "T-0001", "--takeover", "--reason", "소유 세션 종료 — PM 43 인계", "--task", TASK], &[SESSION]);
    assert_eq!(run.code, 0, "{run:?}");
    let (fm, body) = load(&h.at("T-0001", "open"));
    assert_eq!(fm.get("claimed_by"), Some(&Value::Null));
    assert_eq!(fm.get("claimed_at"), Some(&Value::Null));
    assert!(!has_key(&fm, "claimed_rev"));
    assert!(body.contains("## Takeover") && body.contains("소유 세션 종료 — PM 43 인계"));
    assert!(body.contains("bob/other_1"), "이전된 소유자가 이력에 안 남았다");
}

#[test]
fn takeover_without_a_reason_is_rejected() {
    let h = owner_home();
    let path = seed_with(&h, "T-0001", "claimed", Some("bob/other_1"), "bob/other_1", DOD_DONE, &[]);
    let before = std::fs::read(&path).unwrap();
    let run = h.pm_env(&["unclaim", "T-0001", "--takeover", "--task", TASK], &[SESSION]);
    assert_eq!(run.code, 1);
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn takeover_accepts_a_blocked_ticket_and_keeps_it_blocked() {
    let h = owner_home();
    seed_with(&h, "T-0001", "blocked", Some("bob/other_1"), "bob/other_1", DOD_DONE, &[]);
    let run = h.pm_env(&["unclaim", "T-0001", "--takeover", "--reason", "소유 슬롯 반납됨", "--task", TASK], &[SESSION]);
    assert_eq!(run.code, 0, "{run:?}");
    let (fm, _) = load(&h.at("T-0001", "blocked"));
    assert_eq!(fm.get("status"), Some(&s("blocked")), "unclaim 이 차단까지 풀었다");
    assert_eq!(fm.get("claimed_by"), Some(&Value::Null));
    assert!(h.find("T-0001", "open").is_none());
}

#[test]
fn owner_unclaim_is_unchanged_by_the_takeover_flag() {
    let h = owner_home();
    seed_with(&h, "T-0001", "claimed", Some("alice/pm_1"), "alice/pm_1", DOD_DONE, &[("claimed_rev", s(&"a".repeat(40)))]);
    assert_eq!(h.pm_env(&["unclaim", "T-0001"], &[SESSION]).code, 0);
    let (fm, body) = load(&h.at("T-0001", "open"));
    assert_eq!(fm.get("status"), Some(&s("open")));
    assert_eq!(fm.get("claimed_by"), Some(&Value::Null));
    assert!(!has_key(&fm, "claimed_rev"));
    assert!(!body.contains("## Takeover"));
}

#[test]
fn blocked_owner_can_unclaim_without_takeover() {
    let h = owner_home();
    seed(&h, "blocked");
    assert_eq!(h.pm_env(&["unclaim", "T-0001"], &[SESSION]).code, 0);
    let (fm, _) = load(&h.at("T-0001", "blocked"));
    assert_eq!(fm.get("claimed_by"), Some(&Value::Null));
    assert_eq!(fm.get("status"), Some(&s("blocked")));
}

#[test]
fn discard_closes_from_every_active_status() {
    for source in ["open", "claimed", "blocked"] {
        let h = owner_home();
        h.product_slot("binding", 1, TASK);
        let owner = if source == "open" { None } else { Some("alice/pm_1") };
        seed_with(&h, "T-0001", source, owner, "alice/pm_1", DOD_DONE, &[]);
        let run = h.pm_env(&["discard", "T-0001", "--reason", "T-0002 로 병합 — 2단계 분할"], &[SESSION]);
        assert_eq!(run.code, 0, "{source}: {run:?}");
        let (fm, body) = load(&h.at("T-0001", "discarded"));
        assert_eq!(fm.get("status"), Some(&s("discarded")));
        assert_eq!(fm.get("disposition"), Some(&s("dropped")));
        assert_eq!(fm.get("disposition_reason"), Some(&s("T-0002 로 병합 — 2단계 분할")));
        assert!(body.contains("## Discarded"));
    }
}

/// 다른 사용자나 이 PC 에 없는 task 가 잡은 티켓은 버리지 못한다. 잡은 이가 없으면 된다.
#[test]
fn discard_keeps_a_ticket_someone_else_holds() {
    for (owner, code) in [(Some("bob/pm_1"), 1), (Some("alice/pm_9"), 1), (None, 0)] {
        let h = owner_home();
        h.product_slot("binding", 1, TASK);
        let path = seed_with(&h, "T-0001", "claimed", owner, "alice/pm_1", DOD_DONE, &[]);
        let run = h.pm_env(&["discard", "T-0001", "--reason", "폐기"], &[SESSION]);
        assert_eq!((run.code, path.exists()), (code, code == 1), "{owner:?} {run:?}");
        assert!(owner.is_none_or(|owner| run.err.contains(&format!("{owner} 이 잡았다"))), "{run:?}");
    }
}

#[test]
fn discard_rejects_an_already_terminal_ticket() {
    let h = owner_home();
    seed(&h, "done");
    let run = h.pm_env(&["discard", "T-0001", "--reason", "폐기"], &[SESSION]);
    assert_eq!(run.code, 1);
    assert!(h.find("T-0001", "done").is_some());
}

#[test]
fn discard_requires_a_reason() {
    let h = owner_home();
    let path = seed(&h, "claimed");
    let before = std::fs::read(&path).unwrap();
    assert_eq!(h.pm_env(&["discard", "T-0001", "--reason=   "], &[SESSION]).code, 2);
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

fn list_ids(run: &Run) -> Vec<String> {
    assert_eq!(run.code, 0, "{run:?}");
    run.out
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with('[') && line.contains(']'))
        .map(|line| line.split_once(']').unwrap().1.split_whitespace().next().unwrap().to_string())
        .collect()
}

#[test]
fn discarded_is_hidden_from_the_default_view_and_shown_by_selector() {
    let h = owner_home();
    seed_with(&h, "T-0001", "discarded", Some("alice/pm_1"), "alice/pm_1", DOD_DONE,
        &[("disposition", s("dropped")), ("disposition_reason", s("취소"))]);
    seed_with(&h, "T-0002", "open", None, "alice/pm_1", DOD_DONE, &[]);
    let default_ids = list_ids(&h.pm_env(&["list", "--all"], &[SESSION]));
    assert!(default_ids.contains(&"T-0002".into()) && !default_ids.contains(&"T-0001".into()), "{default_ids:?}");
    let discarded = list_ids(&h.pm_env(&["list", "--all", "--status", "discarded"], &[SESSION]));
    assert!(discarded.contains(&"T-0001".into()), "{discarded:?}");
}

#[test]
fn board_md_renders_a_discarded_section_without_a_key_error() {
    // Python 은 `refresh_board` 를 직접 부른다. 여기서는 그 다시 쓰기를 부르는 쓰는 명령(`block`)을 다른 티켓에 돌린다.
    let h = owner_home();
    seed_with(&h, "T-0001", "discarded", Some("alice/pm_1"), "alice/pm_1", DOD_DONE,
        &[("disposition", s("merged")), ("disposition_reason", s("T-0002 로 병합"))]);
    seed_with(&h, "T-0003", "done", Some("alice/pm_1"), "alice/pm_1", DOD_DONE, &[]);
    seed_with(&h, "T-0004", "open", None, "alice/pm_1", DOD_DONE, &[]);
    assert_eq!(h.pm_env(&["block", "T-0004", "--reason", "r"], &[SESSION]).code, 0);
    let text = h.board_md();
    assert!(text.contains("DISCARDED (1)") && text.contains("DONE (1)"), "{text}");
    assert!(text.contains("T-0002 로 병합"));
    let done_section = text.split("DONE (1)").nth(1).unwrap().split("## ").next().unwrap();
    assert!(!done_section.contains("T-0001"), "처분 티켓이 done 섹션에 섞였다");
}

#[test]
fn reopen_resets_every_terminal_field() {
    let h = owner_home();
    seed_with(&h, "T-0001", "discarded", Some("alice/pm_1"), "alice/pm_1", DOD_DONE, &[
        ("claimed_rev", s(&"b".repeat(40))),
        ("completed_at", s("2026-08-20T01:00:00+00:00")),
        ("disposition", s("merged")),
        ("disposition_reason", s("T-0002 로 병합")),
    ]);
    let run = h.pm_env(&["reopen", "T-0001", "--reason", "병합 판정 철회"], &[SESSION]);
    assert_eq!(run.code, 0, "{run:?}");
    let (fm, body) = load(&h.at("T-0001", "open"));
    assert_eq!(fm.get("status"), Some(&s("open")));
    for key in ["completed_at", "claimed_by", "claimed_at"] {
        assert_eq!(fm.get(key), Some(&Value::Null), "{key}");
    }
    for key in ["claimed_rev", "disposition", "disposition_reason"] {
        assert!(!has_key(&fm, key), "{key}");
    }
    assert!(body.contains("## Reopened") && body.contains("병합 판정 철회"));
}

#[test]
fn reopen_without_discarded_from_goes_to_open() {
    let h = owner_home();
    seed_with(&h, "T-0001", "discarded", Some("alice/pm_1"), "alice/pm_1", DOD_DONE,
        &[("disposition", s("dropped")), ("disposition_reason", s("취소"))]);
    assert_eq!(h.pm_env(&["reopen", "T-0001", "--reason", "오판정 철회"], &[SESSION]).code, 0);
    assert!(h.find("T-0001", "open").is_some());
    assert!(h.find("T-0001", "draft").is_none());
    let (fm, _) = load(&h.at("T-0001", "open"));
    assert_eq!(fm.get("status"), Some(&s("open")));
    assert!(!has_key(&fm, "discarded_from"));
}

#[test]
fn reopen_rejects_a_non_terminal_ticket() {
    let h = owner_home();
    let path = seed(&h, "claimed");
    let before = std::fs::read(&path).unwrap();
    assert_eq!(h.pm_env(&["reopen", "T-0001", "--reason", "아무거나"], &[SESSION]).code, 1);
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn reopened_ticket_runs_the_normal_cycle_again() {
    let h = owner_home();
    seed_with(&h, "T-0001", "done", Some("alice/pm_1"), "alice/pm_1", DOD_DONE, &[("completed_at", s("2026-08-20T01:00:00+00:00"))]);
    assert_eq!(h.pm_env(&["reopen", "T-0001", "--reason", "오처리 복구"], &[SESSION]).code, 0);
    let record = h.cluster("C-T-0001").expect("크기 1 묶음 기록");
    assert_eq!(record.get("tickets"), Some(&seq(&["T-0001"])));
    let run = claim_with_task(&h, "T-0001");
    assert_eq!(run.code, 0, "{run:?}");
    let (fm, _) = load(&h.at("T-0001", "claimed"));
    assert_eq!(fm.get("claimed_by"), Some(&s("alice/pm_1")));
    // 끝내는 것은 묶음의 종결이다.
    let run = h.pm_env(&["complete", "T-0001", "--tests-pass", "--allow-missing-log"], &[SESSION]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.contains("direct complete") && h.find("T-0001", "claimed").is_some(), "{}", run.err);
}

#[test]
fn all_deferred_completion_is_refused_but_the_discard_path_works() {
    let h = owner_home();
    seed_with(&h, "T-0001", "done", Some("alice/pm_1"), "alice/pm_1", DOD_ALL_DEFERRED,
        &[("completed_at", s("2026-08-20T01:00:00+00:00"))]);
    assert_eq!(h.pm_env(&["reopen", "T-0001", "--reason", "처분 종결로 재분류(T-0781 backfill)"], &[SESSION]).code, 0);
    assert_eq!(claim_with_task(&h, "T-0001").code, 0);
    assert_eq!(h.pm_env(&["unclaim", "T-0001"], &[SESSION]).code, 0);
    let run = h.pm_env(&["discard", "T-0001", "--reason", "T-0002 로 병합 — 구현분 없음(T-0781 backfill)"], &[SESSION]);
    assert_eq!(run.code, 0, "{run:?}");
    let (fm, _) = load(&h.at("T-0001", "discarded"));
    assert_eq!(fm.get("disposition"), Some(&s("dropped")));
    assert!(h.find("T-0001", "done").is_none());
}

/// `_make_board_git` — 인라인 홈 위에 board git(+원격)과 티켓 하나.
fn board_git_home(status: &str) -> Home {
    let h = Home::inline("own-git", Some("alice"));
    let board = h.root.join(".project_manager/board");
    for name in STATUS_DIRS {
        std::fs::create_dir_all(board.join("tickets").join(name)).unwrap();
    }
    let fm = map(vec![
        ("id", s("T-0001")), ("title", s("t")), ("status", s(status)), ("created", s("2026-08-20")),
        ("created_by", s("bob/other_1")), ("claimed_by", s("bob/other_1")), ("claimed_at", s("2026-08-20T00:00:00+00:00")),
        ("completed_at", Value::Null), ("depends_on", seq(&[])), ("touches", seq(&[])),
        ("estimate", s("small")), ("tags", seq(&[])),
    ]);
    common::dump(&board.join("tickets").join(status).join("T-0001-t.md"), &fm, &format!("# T-0001 — t\n\n## 목표\nx\n\n{DOD_DONE}"));
    std::fs::write(board.join("areas.md"), "# Area Registry\n").unwrap();
    let bare = h.remote();
    git(&h.tmp, &h.tmp.0, &["init", "--bare", "-q", bare.to_str().unwrap()]);
    git(&h.tmp, &h.tmp.0, &["--git-dir", bare.to_str().unwrap(), "symbolic-ref", "HEAD", "refs/heads/main"]);
    git(&h.tmp, &board, &["init", "-q"]);
    git(&h.tmp, &board, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    git(&h.tmp, &board, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&h.tmp, &board, &["add", "-A"]);
    git(&h.tmp, &board, &["commit", "-qm", "board init"]);
    git(&h.tmp, &board, &["push", "-q", "-u", "origin", "main"]);
    Home { board_root: board, ..h }
}

#[test]
fn takeover_reason_lands_in_the_board_git_commit() {
    let h = board_git_home("claimed");
    let run = h.pm_env(&["unclaim", "T-0001", "--takeover", "--reason", "소유 슬롯 반납 — PM 인계", "--task", TASK], &[SESSION]);
    assert_eq!(run.code, 0, "{run:?}");
    let subject = h.git(&h.board_root, &["log", "-1", "--format=%s"]);
    assert!(subject.contains("takeover") && subject.contains("소유 슬롯 반납 — PM 인계"), "{subject}");
}

/// 다른 PC 가 먼저 버린 티켓은 이 PC 에 아직 open 이어도 잡지 못한다.
#[test]
fn a_ticket_discarded_on_another_pc_is_not_claimed() {
    let h = board_git_home("open");
    let other = h.tmp.0.join("other");
    h.git(&h.tmp.0, &["clone", "-q", h.remote().to_str().unwrap(), other.to_str().unwrap()]);
    std::fs::create_dir_all(other.join("tickets/discarded")).unwrap();
    h.git(&other, &["mv", "tickets/open/T-0001-t.md", "tickets/discarded/T-0001-t.md"]);
    h.git(&other, &["commit", "-qm", "discard"]);
    h.git(&other, &["push", "-q"]);
    let run = claim_with_task(&h, "T-0001");
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.contains("cannot claim T-0001: currently in discarded/"), "{}", run.err);
}

#[test]
fn t0962_takeover_requires_task_and_records_it() {
    let h = owner_home();
    let path = seed_with(&h, "T-0001", "claimed", Some("bob/other"), "bob/other", DOD_DONE, &[]);
    let before = std::fs::read(&path).unwrap();
    let env = [("PM_SESSION_NAME", "proj_1")];
    let run = h.pm_env(&["unclaim", "T-0001", "--takeover", "--reason", "gone"], &env);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("--task"), "{}", run.err);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let run = h.pm_env(&["unclaim", "T-0001", "--takeover", "--reason", "gone", "--task", "mytask"], &env);
    assert_eq!(run.code, 0, "{run:?}");
    let (_, body) = load(&h.at("T-0001", "open"));
    let takeover = body.split_once("## Takeover").unwrap().1;
    assert!(takeover.contains("mytask"));
    assert!(!takeover.contains("proj_1"));
}

// ── test_board_lifecycle_rejections.py ───────────────────────────────────
// `promote` 는 R2-10 의 하위 명령이라 행렬에서 뺐다(이 티켓의 하위 명령 일곱만).

const UNCLAIM_SOURCES: [&str; 2] = ["claimed", "blocked"];

fn valid_statuses(command: &str) -> Vec<&'static str> {
    match command {
        "claim" => vec!["open"],
        "complete" => vec!["claimed"],
        "block" => vec!["open", "claimed"],
        "unclaim" => UNCLAIM_SOURCES.to_vec(),
        "unblock" => vec!["blocked"],
        "discard" => pm_core::ticket_rules::ACTIVE_STATUS_DIRS.to_vec(),
        "reopen" => pm_core::ticket_rules::TERMINAL_STATUS_DIRS.to_vec(),
        other => panic!("{other}"),
    }
}

const LIFECYCLE_COMMANDS: [&str; 7] = ["claim", "complete", "block", "unclaim", "unblock", "discard", "reopen"];

fn wrong_state_cases() -> Vec<(&'static str, &'static str)> {
    let mut cases = Vec::new();
    for command in LIFECYCLE_COMMANDS {
        let valid = valid_statuses(command);
        for status in pm_core::ticket_rules::STATUS_DIRS {
            if !valid.contains(&status) {
                cases.push((command, status));
            }
        }
    }
    cases
}

fn expected_rejection_text(command: &str, tid: &str, status: &str) -> String {
    match command {
        "claim" => format!("cannot claim {tid}: currently in {status}/"),
        "complete" => format!("cannot complete {tid}: in {status}/, must be claimed"),
        "block" => format!("cannot block from {status}/"),
        "unclaim" => format!("cannot unclaim {tid}: in {status}/, must be {}", UNCLAIM_SOURCES.join("/")),
        "unblock" => format!("cannot unblock {tid}: in {status}/, must be blocked"),
        "discard" => format!("  {tid}: 이미 끝난 티켓이다 ({status})"),
        "reopen" => format!("  {tid}: 끝나지 않은 티켓이라 다시 열 것이 없다 ({status})"),
        other => panic!("{other}"),
    }
}

fn lifecycle_home() -> Home {
    Home::inline("life", Some("me"))
}

fn lifecycle_seed(h: &Home, tid: &str, status: &str) -> PathBuf {
    let fm = map(vec![
        ("id", s(tid)), ("title", s("t")), ("status", s(status)), ("created", s("2026-08-20")),
        ("claimed_by", Value::Null), ("claimed_at", Value::Null), ("completed_at", Value::Null),
        ("depends_on", seq(&[])), ("touches", seq(&[])), ("estimate", s("small")), ("tags", seq(&[])),
    ]);
    h.put(tid, status, &fm, &format!("# {tid} — t\n\n## 목표\nx\n\n## 완료 조건 (Definition of Done)\n- [x] 구현\n"))
}

fn lifecycle_args(h: &Home, command: &str, tid: &str) -> Vec<String> {
    if command == "claim" {
        h.product_slot("binding", 1, "me");
    }
    let extra: &[&str] = match command {
        "claim" => &["--task", "me", "--user", "me"],
        "complete" => &["--tests-pass", "--allow-missing-log"],
        "block" => &["--reason", "사유"],
        "unclaim" | "unblock" => &[],
        "discard" => &["--reason", "사유"],
        "reopen" => &["--reason", "사유"],
        other => panic!("{other}"),
    };
    [command, tid].iter().chain(extra).map(|part| part.to_string()).collect()
}

fn tree_snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in std::fs::read_dir(&current).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                found.insert(path.strip_prefix(dir).unwrap().to_string_lossy().into_owned(), std::fs::read(&path).unwrap());
            }
        }
    }
    found
}

fn derived_snapshot(h: &Home) -> Vec<Option<Vec<u8>>> {
    ["wiki/board.md", "wiki/status.md", "wiki/log/current.md"]
        .iter()
        .map(|rel| std::fs::read(h.pm_dir().join(rel)).ok())
        .collect()
}

#[test]
fn wrong_state_matrix_is_non_empty() {
    let cases = wrong_state_cases();
    assert!(cases.len() >= LIFECYCLE_COMMANDS.len() * 2, "{cases:?}");
    assert_eq!(cases.len(), 29, "명령 일곱 × 무효 상태(초안 포함, promote 제외)");
}

#[test]
fn wrong_state_rejects_without_moving_the_ticket() {
    for (command, status) in wrong_state_cases() {
        let h = lifecycle_home();
        lifecycle_seed(&h, "T-0001", status);
        let args = lifecycle_args(&h, command, "T-0001");
        let before_tickets = tree_snapshot(&h.tickets());
        let before_derived = derived_snapshot(&h);
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        let run = h.pm(&argv);
        assert_ne!(run.code, 0, "{command} on {status}/ 가 통과함");
        assert_eq!(tree_snapshot(&h.tickets()), before_tickets, "{command} {status}: tickets 트리 부작용");
        assert_eq!(derived_snapshot(&h), before_derived, "{command} {status}: 파생 파일이 바뀜");
        let expected = expected_rejection_text(command, "T-0001", status);
        assert!(run.err.contains(&expected), "{command} {status}: {:?} (기대 {expected:?})", run.err);
    }
}

#[test]
fn wrong_state_matrix_covers_t0781_disposal_terminal_states() {
    let cases = wrong_state_cases();
    let commands: BTreeSet<&str> = cases.iter().map(|(command, _)| *command).collect();
    assert!(commands.contains("discard") && commands.contains("reopen"));
    let discard_invalid: BTreeSet<&str> = cases.iter().filter(|(c, _)| *c == "discard").map(|(_, st)| *st).collect();
    let reopen_invalid: BTreeSet<&str> = cases.iter().filter(|(c, _)| *c == "reopen").map(|(_, st)| *st).collect();
    assert!(discard_invalid.contains("discarded") && discard_invalid.contains("done"));
    assert!(["open", "claimed", "blocked"].iter().all(|status| reopen_invalid.contains(status)));
}

#[test]
fn valid_state_still_passes() {
    let cases = [
        ("claim", "open"), ("complete", "claimed"), ("block", "open"), ("unclaim", "claimed"),
        ("unblock", "blocked"), ("discard", "open"), ("reopen", "done"),
    ];
    for (command, status) in cases {
        let h = lifecycle_home();
        lifecycle_seed(&h, "T-0001", status);
        let args = lifecycle_args(&h, command, "T-0001");
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        let run = h.pm(&argv);
        assert_eq!(run.code, 0, "{command} on {status}/: {run:?}");
    }
}

// ── test_board_scoping_isolation.py ──────────────────────────────────────
// 준비의 `cmd_new` 는 R2-10 이라 같은 머리말(`created_by: <user>/<task>`)을 파일로 쓴다. claim 은 실제 `pm board claim` 이다.

const COMPOSITE_AREAS: &str = "# Area Registry\n\n| repo | prefix | git | verify | owner | base | protected | area_owner | ci | ask | release |\n|---|---|---|---|---|---|---|---|---|---|---|\n| alpha | al | g:a | command: pytest -q | reg | develop | main | alice |\n| beta | be | g:b | command: pytest -q | reg | develop | main | bob |\n";

struct Scope {
    h: Home,
    next: std::cell::Cell<u32>,
}

impl Scope {
    fn new() -> Scope {
        let h = Home::inline("scope", None);
        Scope { h, next: std::cell::Cell::new(1) }
    }

    fn write_conf(&self, user: &str) {
        std::fs::write(self.h.pm_dir().join("local.conf"), format!("identity.user={user}\n")).unwrap();
    }

    /// `_new` — `work/<repo>_<N>` 을 task `<repo>-t<N>` 가 대여하고, 그 task 가 만든 open 티켓을 쓴다.
    fn new_ticket(&self, prefix: Option<&str>, session: &str, user: &str, title: &str) -> String {
        let (repo, number) = session.rsplit_once('_').unwrap();
        let task = task_of(session);
        self.h.product_slot(repo, number.parse().unwrap(), &task);
        let n = self.next.get();
        self.next.set(n + 1);
        let tid = match prefix {
            Some(prefix) => format!("T-{prefix}-{n:03}"),
            None => format!("T-{n:04}"),
        };
        let fm = map(vec![
            ("id", s(&tid)), ("title", s(title)), ("status", s("open")), ("created", s("2026-08-20")),
            ("created_by", s(&format!("{user}/{task}"))), ("claimed_by", Value::Null), ("claimed_at", Value::Null),
            ("completed_at", Value::Null), ("depends_on", seq(&[])), ("touches", seq(&[])),
            ("estimate", s("small")), ("tags", seq(&[])),
        ]);
        let path = self.h.tickets().join("open").join(format!("{tid}-x.md"));
        common::dump(&path, &fm, &format!("# {tid} — {title}\n\n## 목표\n채운 목표.\n"));
        tid
    }

    fn claim(&self, tid: &str, session: &str, user: &str) {
        let (repo, number) = session.rsplit_once('_').unwrap();
        let run = self.h.pm(&["claim", tid, "--task", &task_of(session), "--repo", repo, "--slot", number, "--user", user]);
        assert_eq!(run.code, 0, "{run:?}");
    }

    /// `_claim_task` — `work/<repo>_3` 을 task 가 대여하고 `--task` 만으로 claim 한다. claimed_rev 는 그 폴더 HEAD.
    fn claim_task(&self, tid: &str, task: &str, user: &str) {
        let repo = if task == "refactor" { "alpha" } else { "beta" };
        let tree = self.h.product_slot(repo, 3, task);
        let head = self.h.git(&tree, &["rev-parse", "HEAD"]).trim().to_string();
        let run = self.h.pm(&["claim", tid, "--task", task, "--user", user]);
        assert_eq!(run.code, 0, "{run:?}");
        let found = std::fs::read_dir(self.h.tickets().join("claimed"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.file_name().unwrap().to_string_lossy().starts_with(&format!("{tid}-")))
            .unwrap();
        let (fm, _) = load(&found);
        assert_eq!(fm.get("claimed_by"), Some(&s(&format!("{user}/{task}"))));
        assert_eq!(fm.get("claimed_rev"), Some(&s(&head)));
    }

    fn view(&self, args: &[&str], session: Option<&str>) -> BTreeSet<String> {
        let mut argv = vec!["list"];
        argv.extend_from_slice(args);
        let task = session.map(task_of);
        let env: Vec<(&str, &str)> = task.iter().map(|task| ("PM_SESSION_NAME", task.as_str())).collect();
        list_ids(&self.h.pm_env(&argv, &env)).into_iter().collect()
    }
}

fn task_of(session: &str) -> String {
    let (repo, number) = session.rsplit_once('_').unwrap();
    format!("{repo}-t{number}")
}

struct Composite {
    al1_open: String,
    al1_claim: String,
    al2_open: String,
    al2_claim: String,
    be1_open: String,
    be1_claim: String,
    be2_open: String,
    be2_claim: String,
}

impl Composite {
    fn alice_all(&self) -> BTreeSet<String> {
        [&self.al1_open, &self.al1_claim, &self.al2_open, &self.al2_claim].into_iter().cloned().collect()
    }
    fn bob_all(&self) -> BTreeSet<String> {
        [&self.be1_open, &self.be1_claim, &self.be2_open, &self.be2_claim].into_iter().cloned().collect()
    }
    fn bob_open(&self) -> BTreeSet<String> {
        [&self.be1_open, &self.be2_open].into_iter().cloned().collect()
    }
}

fn seed_composite(sc: &Scope, areas: bool) -> Composite {
    if areas {
        std::fs::write(sc.h.pm_dir().join("areas.md"), COMPOSITE_AREAS).unwrap();
    }
    let (al, be) = if areas { (Some("al"), Some("be")) } else { (None, None) };
    let slot = |prefix, session: &str, user: &str, tag: &str| {
        let opened = sc.new_ticket(prefix, session, user, &format!("{tag} open"));
        let wip = sc.new_ticket(prefix, session, user, &format!("{tag} wip"));
        sc.claim(&wip, session, user);
        (opened, wip)
    };
    let (al1_open, al1_claim) = slot(al, "alpha_1", "alice", "alice s1");
    let (al2_open, al2_claim) = slot(al, "alpha_2", "alice", "alice s2");
    let (be1_open, be1_claim) = slot(be, "beta_1", "bob", "bob s1");
    let (be2_open, be2_claim) = slot(be, "beta_2", "bob", "bob s2");
    Composite { al1_open, al1_claim, al2_open, al2_claim, be1_open, be1_claim, be2_open, be2_claim }
}

fn set_of(items: &[&String]) -> BTreeSet<String> {
    items.iter().map(|item| item.to_string()).collect()
}

#[test]
fn session_view_isolates_users_real_create_to_view() {
    let sc = Scope::new();
    let comp = seed_composite(&sc, true);
    sc.write_conf("alice");
    let alice_s1 = sc.view(&[], Some("alpha_1"));
    assert!(comp.bob_all().is_disjoint(&alice_s1), "alice 세션에 bob 티켓 유출");
    assert_eq!(alice_s1, set_of(&[&comp.al1_open, &comp.al1_claim]));
    let alice_mine = sc.view(&["--mine"], None);
    assert!(comp.bob_all().is_disjoint(&alice_mine));
    assert_eq!(alice_mine, comp.alice_all());
    sc.write_conf("bob");
    let bob_s2 = sc.view(&[], Some("beta_2"));
    assert!(comp.alice_all().is_disjoint(&bob_s2));
    assert_eq!(bob_s2, set_of(&[&comp.be2_open, &comp.be2_claim]));
}

#[test]
fn mine_view_isolates_users_real_create_to_view() {
    let sc = Scope::new();
    let comp = seed_composite(&sc, true);
    sc.write_conf("alice");
    let alice_ids = sc.view(&["--mine"], None);
    assert!(comp.bob_all().is_disjoint(&alice_ids));
    assert_eq!(alice_ids, comp.alice_all());
}

fn seed_task_composite(sc: &Scope) -> (Composite, String, String) {
    let comp = seed_composite(sc, true);
    let al_task = sc.new_ticket(Some("al"), "alpha_1", "alice", "alice refactor wip");
    sc.claim_task(&al_task, "refactor", "alice");
    let be_task = sc.new_ticket(Some("be"), "beta_1", "bob", "bob docs wip");
    sc.claim_task(&be_task, "docs", "bob");
    (comp, al_task, be_task)
}

#[test]
fn task_lens_isolates_by_binding() {
    let sc = Scope::new();
    let (comp, al_refactor, be_docs) = seed_task_composite(&sc);
    sc.write_conf("alice");
    let ids = sc.view(&["--task", "refactor"], None);
    assert!(ids.contains(&al_refactor));
    assert!(!ids.contains(&comp.al1_claim) && !ids.contains(&comp.al2_claim));
    assert!(!ids.contains(&be_docs));
    assert!(comp.bob_all().is_disjoint(&ids));
    // 같은 사용자의 다른 task 가 낸 열린 티켓은 들지 않는다.
    assert_eq!(ids, set_of(&[&al_refactor]));
}

#[test]
fn list_task_flag_is_consumed_not_silent_noop() {
    let sc = Scope::new();
    let (comp, al_refactor, _) = seed_task_composite(&sc);
    sc.write_conf("alice");
    let task_ids = sc.view(&["--task", "refactor"], None);
    let whole = sc.view(&["--all"], None);
    assert!(task_ids.is_subset(&whole) && task_ids != whole, "--task 가 silent no-op");
    assert!(comp.bob_all().is_disjoint(&task_ids));
    let none_ids = sc.view(&["--task", "nonexistent"], None);
    assert!(!none_ids.contains(&al_refactor) && !none_ids.contains(&comp.al1_claim));
    assert_eq!(none_ids, set_of(&[]));
}

#[test]
fn task_lens_rejects_reserved_slot_pattern() {
    let sc = Scope::new();
    seed_composite(&sc, true);
    sc.write_conf("alice");
    let run = sc.h.pm(&["list", "--task", "alpha_1"]);
    assert_ne!(run.code, 0);
    assert!(run.err.contains("예약") || run.err.contains("--task"), "{}", run.err);
}

#[test]
fn task_lens_mutually_exclusive_with_other_scopes() {
    let sc = Scope::new();
    seed_composite(&sc, true);
    sc.write_conf("alice");
    let run = sc.h.pm(&["list", "--task", "refactor", "--mine"]);
    assert_ne!(run.code, 0);
    assert!(run.err.contains("--task"), "{}", run.err);
    for extra in [&["--repo", "alpha"][..], &["--repo", "alpha", "--slot", "1"][..]] {
        let mut argv = vec!["list", "--task", "refactor"];
        argv.extend_from_slice(extra);
        assert_eq!(sc.h.pm(&argv).code, 2, "{extra:?}");
    }
}

#[test]
fn bootstrap_collect_board_inherits_isolation() {
    // 부트스트랩 `_collect_board` 가 부르는 두 조회(`list --mine`, `list --status done --mine`)를 실행 파일로 돌려 같은 수를 본다.
    let sc = Scope::new();
    let comp = seed_composite(&sc, true);
    sc.write_conf("alice");
    let mine = sc.h.pm(&["list", "--mine"]);
    assert_eq!(mine.code, 0);
    let rows: Vec<(String, String)> = mine
        .out
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with('['))
        .map(|line| {
            let (status, rest) = line[1..].split_once(']').unwrap();
            (status.trim().to_string(), rest.split_whitespace().next().unwrap().to_string())
        })
        .collect();
    let open: BTreeSet<String> = rows.iter().filter(|(status, _)| status == "open").map(|(_, id)| id.clone()).collect();
    assert!(comp.bob_open().is_disjoint(&open));
    assert_eq!(open, set_of(&[&comp.al1_open, &comp.al2_open]));
    assert_eq!(rows.iter().filter(|(status, _)| status == "claimed").count(), 2);
    let done = sc.view(&["--status", "done", "--mine"], None);
    assert!(done.is_empty(), "{done:?}");
}

#[test]
fn pre_fix_mine_unmigrated_leaks_red_proof() {
    // Python 은 옛 판정 함수를 갈아 끼워 같은 자료에서 유출이 재현됨을 보인다. 실행 파일은 판정을 갈아 끼울 수 없어, 같은 자료에서
    // 옛 판정이 내놓았을 bob open 이 실제로 보드에 있고(`--all`) 지금 판정의 `--mine` 에서만 빠짐을 본다.
    let sc = Scope::new();
    let comp = seed_composite(&sc, false);
    sc.write_conf("alice");
    let mine = sc.view(&["--mine"], None);
    assert!(comp.bob_open().is_disjoint(&mine));
    let whole = sc.view(&["--all"], None);
    assert!(comp.bob_open().is_subset(&whole), "유출될 자료가 보드에 없다 — 증명 무효");
}

#[test]
fn solo_single_user_fallback_preserves_all_open() {
    let sc = Scope::new();
    let o1 = sc.new_ticket(None, "home_1", "alice", "o1");
    let o2 = sc.new_ticket(None, "home_1", "alice", "o2");
    let c1 = sc.new_ticket(None, "home_1", "alice", "c1");
    sc.claim(&c1, "home_1", "alice");
    sc.write_conf("alice");
    assert_eq!(sc.view(&["--mine"], None), set_of(&[&o1, &o2, &c1]));
}

#[test]
fn real_root_areas_md_untouched() {
    let real = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.project_manager/areas.md");
    assert!(!real.exists(), "작업공간 뿌리에 areas.md 가 생겼다 — 시험이 임시 홈 밖에 썼다");
}

// ── 설계 다른 동작 1·2 (Python 시험 대응 밖) ─────────────────────────────

/// 머리말에 `id` 가 없는 티켓이 있는 홈의 쓰는 명령 — Python 판은 이동·쓰기 뒤 대시보드에서 `KeyError: 'id'` 로 끝나 동기가 없다.
/// Rust 판은 대시보드를 파일 이름 ID 로 그리고 board git 동기까지 끝낸다.
#[test]
fn write_command_finishes_dashboard_and_sync_with_an_id_less_ticket() {
    let h = Home::board_git("noid-write", Some("alice"), true);
    seed_with(&h, "T-0001", "open", None, "alice/pm_1", DOD_DONE, &[]);
    std::fs::write(h.tickets().join("open/T-0042-noid.md"), "---\ntitle: 이름 없는 머리말\nstatus: open\n---\n본문\n").unwrap();
    git(&h.tmp, &h.board_root, &["add", "-A"]);
    git(&h.tmp, &h.board_root, &["commit", "-qm", "seed"]);
    git(&h.tmp, &h.board_root, &["push", "-q"]);
    let run = h.pm_env(&["block", "T-0001", "--reason", "r"], &[SESSION]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(!run.err.contains("키 없음"), "{}", run.err);
    assert!(h.board_md().contains("T-0042"), "{}", h.board_md());
    assert_eq!(git(&h.tmp, &h.remote(), &["log", "-1", "--format=%s", "main"]).trim(), "block T-0001");
}

/// 머리말이 매핑이 아닌 티켓 — 어느 쓰는 명령에서도 이동·쓰기 전에 엔진 오류 1 이고 트리가 그대로다(다른 동작 2, 민감도 14).
#[test]
fn non_mapping_frontmatter_stops_every_write_command_before_any_change() {
    let cases: [(&str, &[&str]); 6] = [
        ("open", &["block", "T-0002", "--reason", "r"]),
        ("open", &["edit", "T-0002", "--tier", "hard"]),
        ("open", &["discard", "T-0002", "--reason", "r"]),
        ("claimed", &["complete", "T-0002", "--tests-pass", "--allow-missing-log"]),
        ("claimed", &["unclaim", "T-0002"]),
        ("open", &["claim", "T-0002", "--task", "pm_1"]),
    ];
    for (status, argv) in cases {
        let h = owner_home();
        h.product_slot("binding", 1, TASK);
        let path = h.tickets().join(status).join("T-0002-list.md");
        std::fs::write(&path, "---\n- a\n- b\n---\n본문\n").unwrap();
        let before = tree_snapshot(&h.tickets());
        let run = h.pm_env(argv, &[SESSION]);
        assert_eq!(run.code, 1, "{argv:?}: {run:?}");
        assert!(run.err.trim_end().ends_with("(list)") && run.err.contains("[엔진 오류] 형식 오류: 티켓 frontmatter 가 매핑이 아닙니다"), "{argv:?}: {}", run.err);
        assert_eq!(tree_snapshot(&h.tickets()), before, "{argv:?}");
    }
}

// ── 설계 민감도 4·7·8·18 (구현 라운드가 더함: 옮긴 시험만으로는 그 변형이 통과했다) ─────────

/// 민감도 4 — Blocked 노트의 사유는 받은 글 그대로다(Python `f"{args.reason} — {today}"`, 다듬지 않음).
#[test]
fn block_note_keeps_the_reason_bytes() {
    let h = owner_home();
    seed(&h, "open");
    let run = h.pm_env(&["block", "T-0001", "--reason", "  앞뒤 공백 사유  "], &[SESSION]);
    assert_eq!(run.code, 0, "{run:?}");
    let (_, body) = load(&h.at("T-0001", "blocked"));
    assert!(body.contains("\n## Blocked\n  앞뒤 공백 사유   — "), "{body:?}");
}

/// 민감도 7 — `discarded_from: draft` 인 처분 티켓의 reopen 은 draft 로 돌아간다(묶음 귀속 없음).
#[test]
fn reopen_of_a_discarded_draft_returns_to_drafts() {
    let h = owner_home();
    seed_with(&h, "T-0001", "discarded", None, "alice/pm_1", DOD_DONE,
        &[("disposition", s("dropped")), ("disposition_reason", s("취소")), ("discarded_from", s("draft"))]);
    let run = h.pm_env(&["reopen", "T-0001", "--reason", "다시 다듬음"], &[SESSION]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(h.find("T-0001", "open").is_none());
    let path = h.find("T-0001", "draft").expect("draft 폴더로 돌아감");
    let (fm, _) = load(&path);
    assert_eq!(fm.get("status"), Some(&s("draft")));
    assert!(!has_key(&fm, "discarded_from") && !has_key(&fm, "cluster"));
    assert!(h.cluster("C-T-0001").is_none(), "draft 복귀는 묶음 기록을 만들지 않는다");
}

/// 민감도 8 — 그 티켓을 담은 묶음 기록이 이미 있으면 reopen 은 그 기록에 귀속하고 새 기록을 쓰지 않는다.
#[test]
fn reopen_attaches_to_the_existing_cluster_record() {
    let h = owner_home();
    seed_with(&h, "T-0001", "done", Some("alice/pm_1"), "alice/pm_1", DOD_DONE, &[("completed_at", s("2026-08-20T01:00:00+00:00"))]);
    assert_eq!(h.pm_env(&["reopen", "T-0001", "--reason", "첫 복귀"], &[SESSION]).code, 0);
    // 엔진이 만든 크기 1 기록을 다른 id 로 옮겨 둔다 — 자동 기록(C-T-0001)과 구분하려고.
    let clusters = h.tickets().join("clusters");
    let auto = clusters.join("C-T-0001.md");
    let (mut record, record_body) = load(&auto);
    set(&mut record, "id", s("C-KEEP"));
    let keep = clusters.join("C-KEEP.md");
    common::dump(&keep, &record, &record_body);
    std::fs::remove_file(&auto).unwrap();
    let kept = std::fs::read(&keep).unwrap();
    // 티켓을 다시 done 으로(머리말의 cluster 를 지워 기록 찾기 갈래를 탄다).
    let open = h.at("T-0001", "open");
    let (mut fm, body) = load(&open);
    pm_core_pop(&mut fm, "cluster");
    set(&mut fm, "status", s("done"));
    common::dump(&h.tickets().join("done").join(open.file_name().unwrap()), &fm, &body);
    std::fs::remove_file(&open).unwrap();
    let run = h.pm_env(&["reopen", "T-0001", "--reason", "둘째 복귀"], &[SESSION]);
    assert_eq!(run.code, 0, "{run:?}");
    let (fm, _) = load(&h.at("T-0001", "open"));
    assert_eq!(fm.get("cluster"), Some(&s("C-KEEP")));
    assert!(!auto.exists(), "기존 기록이 있는데 새 크기 1 기록을 썼다");
    assert_eq!(std::fs::read(&keep).unwrap(), kept);
}

fn pm_core_pop(fm: &mut Value, key: &str) {
    if let Value::Map(entries) = fm {
        entries.retain(|(name, _)| *name != s(key));
    }
}

/// 민감도 18 — discard 의 라운드 대기 안내는 이동 전이다. 라운드 폴더를 읽지 못하면(이름 문법 밖 항목) 엔진 오류 1 이고 티켓은 그대로다.
#[test]
fn discard_stops_before_moving_when_rounds_cannot_be_read() {
    let h = owner_home();
    seed(&h, "open");
    let rounds = h.tickets().join("rounds/T-0001");
    std::fs::create_dir_all(&rounds).unwrap();
    std::fs::write(rounds.join("notes.txt"), "x").unwrap();
    let before = tree_snapshot(&h.tickets());
    let run = h.pm_env(&["discard", "T-0001", "--reason", "r"], &[SESSION]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.contains("[엔진 오류] RoundsError"), "{}", run.err);
    assert_eq!(tree_snapshot(&h.tickets()), before);
}

// ── OS 갈래(설계 "Windows 확인 방법"): 잠금 자리·`board.md` 자리 폴더, 읽기 전용 티켓(다른 동작 8) ─────────
// 기대값은 Linux 와 Windows VM 에서 Python 판을 같은 입력으로 돌려 잰 것(2026-12-10). 오류 종류 이름은 같고 글은 OS 문구다.

const DIRECTORY_IN_THE_WAY: &str = if cfg!(windows) { "OS 오류" } else { "OS 오류" };

#[test]
fn board_lock_place_taken_by_a_folder_stops_before_any_change() {
    let h = owner_home();
    let path = seed(&h, "open");
    let before = std::fs::read(&path).unwrap();
    std::fs::create_dir_all(h.pm_dir().join(".local/board.lock")).unwrap();
    let run = h.pm_env(&["block", "T-0001", "--reason", "r"], &[SESSION]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.contains(&format!("[엔진 오류] {DIRECTORY_IN_THE_WAY}: ")), "{}", run.err);
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn board_md_place_taken_by_a_folder_is_a_notice() {
    let h = owner_home();
    seed(&h, "open");
    std::fs::create_dir_all(h.pm_dir().join("wiki/board.md")).unwrap();
    let run = h.pm_env(&["block", "T-0001", "--reason", "r"], &[SESSION]);
    // 티켓은 이미 올라갔으므로 다시 만들 수 있는 현황 파일의 실패는 알림이다.
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.err.contains("board 현황 파일을 다시 쓰지 못했다: "), "{}", run.err);
    let (_, body) = load(&h.at("T-0001", "blocked"));
    assert!(body.contains("## Blocked"));
}

#[test]
fn a_read_only_ticket_moves_on_every_os() {
    let h = owner_home();
    let path = seed(&h, "open");
    let mut permissions = std::fs::metadata(&path).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&path, permissions).unwrap();
    let run = h.pm_env(&["block", "T-0001", "--reason", "r"], &[SESSION]);
    let moved = h.at("T-0001", "blocked");
    let after = std::fs::read(&moved).unwrap();
    let mut permissions = std::fs::metadata(&moved).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(&moved, permissions).unwrap();
    assert_eq!(run.code, 0, "{run:?}");
    assert!(String::from_utf8(after).unwrap().contains("## Blocked"));
    // 이미 있는 읽기 전용 파일을 바꿔 끼운다.
    let areas = h.pm_dir().join("areas.md");
    std::fs::write(&areas, "| repo | prefix |\n|---|---|\n| zrepo | zzz |\n").unwrap();
    h.share(&areas);
    let mut permissions = std::fs::metadata(&areas).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&areas, permissions).unwrap();
    let run = h.pm(&["prefix", "rename", "zzz", "none"]);
    assert_eq!((run.code, run.err.as_str()), (0, ""), "{run:?}");
    assert!(!std::fs::read_to_string(&areas).unwrap().contains("zzz"));
    assert!(!pm_infra::paths::record_marker_file(&h.engine_home(), false).exists());
}

/// 이동 뒤 처음 시각을 읽는 순간 board 잠금이 잡혀 있는지 엿보는 시계. 도착 폴더에 티켓이 생긴 뒤 첫 `now` 에서 다른 스레드가
/// board 잠금을 잡으려 하고, 정한 시간 안에 잡지 못하면 "잠금 안" 으로 적는다.
struct LockPeekClock {
    home: pm_core::home::Home,
    destination: PathBuf,
    verdict: std::cell::RefCell<Option<bool>>,
    probes: std::cell::RefCell<Vec<std::thread::JoinHandle<()>>>,
}

const PEEK_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

impl pm_infra::clock::Clock for LockPeekClock {
    fn now(&self) -> pm_infra::clock::UtcInstant {
        if self.verdict.borrow().is_none() && self.destination.exists() {
            let (taken_tx, taken_rx) = std::sync::mpsc::channel();
            let home = self.home.clone();
            self.probes.borrow_mut().push(std::thread::spawn(move || {
                pm_infra::fs::board_lock(&home, || {
                    let _ = taken_tx.send(());
                    Ok(())
                })
                .unwrap();
            }));
            *self.verdict.borrow_mut() = Some(taken_rx.recv_timeout(PEEK_WAIT).is_err());
        }
        pm_infra::clock::UtcInstant { secs: 1_786_000_000, micros: 0 }
    }

    fn local_offset(&self, _at: pm_infra::clock::UtcInstant) -> Result<i32, pm_core::exit::EngineError> {
        Ok(0)
    }
}

/// 실제 git 실행기를 그대로 쓴다.
fn real_git(real: pm_infra::git::RealGit<'_>) -> Box<dyn pm_infra::git::GitRunner + '_> {
    Box::new(real)
}

/// block·complete·discard·reopen·unclaim --takeover 의 이동·쓰기가 board 잠금 안인지 — 이동 뒤 첫 시각 읽기(노트·완료 시각)에서
/// 잠금이 잡혀 있어야 한다. 시각을 읽지 않는 unblock·`--takeover` 없는 unclaim 은 이 방법으로 볼 수 없다(라운드 파일).
#[test]
fn write_commands_move_and_write_inside_the_board_lock() {
    let cases: [(&str, &str, Option<&str>, &[&str], &str); 5] = [
        ("block", "claimed", Some("alice/pm_1"), &["--reason", "r"], "blocked"),
        ("complete", "claimed", Some("alice/pm_1"), &["--tests-pass", "--allow-missing-log"], "done"),
        ("discard", "claimed", Some("alice/pm_1"), &["--reason", "r"], "discarded"),
        ("reopen", "done", Some("alice/pm_1"), &["--reason", "r"], "open"),
        ("unclaim", "claimed", Some("bob/other_1"), &["--takeover", "--reason", "r", "--task", TASK], "open"),
    ];
    for (command, source, owner, args, dest) in cases {
        let h = owner_home();
        h.product_slot("binding", 1, TASK);
        let path = seed_with(&h, "T-0001", source, owner, "alice/pm_1", DOD_DONE, &[]);
        let clock = LockPeekClock {
            home: h.engine_home(),
            destination: h.tickets().join(dest).join(path.file_name().unwrap()),
            verdict: std::cell::RefCell::new(None),
            probes: std::cell::RefCell::new(Vec::new()),
        };
        let mut argv: Vec<std::ffi::OsString> = vec!["pm".into(), "--home".into(), h.root.clone().into_os_string(), "board".into(), command.into(), "T-0001".into()];
        argv.extend(args.iter().map(std::ffi::OsString::from));
        let mut pairs: Vec<(String, std::ffi::OsString)> = common::engine_env(&h.tmp).iter().map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_os_string())).collect();
        pairs.push((SESSION.0.into(), SESSION.1.into()));
        let env = pm_infra::env::Env::from_pairs(pairs);
        let out = common::null_out();
        let code = pm_cli::main_with(argv, &h.root, &env, &out, pm_cli::Input::closed(), &clock, &real_git);
        for probe in clock.probes.take() {
            probe.join().unwrap();
        }
        assert_eq!(code, std::process::ExitCode::SUCCESS, "{command}");
        assert!(clock.destination.exists(), "{command}: {dest}/ 로 옮겨지지 않았다");
        assert_eq!(*clock.verdict.borrow(), Some(true), "{command}: 이동 뒤 시각 읽기 때 board 잠금이 풀려 있었다(None 은 이동 뒤 시각 읽기 없음)");
    }
}
