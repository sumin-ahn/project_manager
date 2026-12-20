//! 세션 기본 뷰(무인자 `board list`)와 `--all` (T-1160 R9-04, Python `tests/test_board_default_view.py`).
//!
//! 기본 뷰는 현재 사용자가 그 세션에서 만든 open 과 그 세션의 claim 만 보이고, 다른 사용자·세션 것은 행도 세는 줄도 없다. 세션이
//! 풀리지 않으면 사용자 단위 뷰다. `--all` 은 거르지 않은 전체 보드다. 세션은 `PM_SESSION_NAME` 으로 정한다.

use crate::common;

use common::{map, s, seq, Home, Run};
use pm_pycompat::pyyaml::Value;

/// 시험 파일의 기본 세션.
const SESSION: &str = "project_manager_1";
/// 기본 뷰에 다시 생기면 안 되는 접힘 꼬리 줄의 머리.
const FOLD_MARK: &str = "그 외 open";

fn board(tag: &str, user: Option<&str>) -> Home {
    Home::inline(tag, user)
}

fn seed(h: &Home, tid: &str, status: &str, created_by: Option<&str>, claimed_by: Option<&str>) {
    let opt = |value: Option<&str>| value.map_or(Value::Null, s);
    let fm = map(vec![
        ("id", s(tid)), ("title", s("t")), ("status", s(status)), ("claimed_by", opt(claimed_by)),
        ("created_by", opt(created_by)), ("depends_on", seq(&[])), ("tags", seq(&[])),
    ]);
    common::dump(&h.tickets().join(status).join(format!("{tid}-seed.md")), &fm, "# seed\n");
}

/// `list <args>` 를 세션 `session`(None 이면 풀리지 않은 세션)으로 돌린다. 종료 코드는 0 이어야 한다.
fn list(h: &Home, args: &[&str], session: Option<&str>) -> Run {
    let mut argv = vec!["list"];
    argv.extend_from_slice(args);
    let env: Vec<(&str, &str)> = session.map(|name| ("PM_SESSION_NAME", name)).into_iter().collect();
    let run = h.pm_env(&argv, &env);
    assert_eq!(run.code, 0, "{run:?}");
    run
}

fn ids(run: &Run) -> Vec<String> {
    let mut found: Vec<String> = run
        .out
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with('[') && line.contains(']'))
        .map(|line| line.split_once(']').unwrap().1.split_whitespace().next().unwrap().to_string())
        .collect();
    found.sort();
    found
}

fn shown(h: &Home, session: Option<&str>) -> (Vec<String>, Run) {
    let run = list(h, &[], session);
    assert!(!run.out.contains(FOLD_MARK), "{run:?}");
    (ids(&run), run)
}

/// Python `test_default_view_stream_open_by_created_session` — open 은 지금 세션에서 만든 것만(같은 사용자의 다른 슬롯도 아님).
#[test]
fn stream_open_by_created_session() {
    let h = board("dv-stream", Some("alice"));
    seed(&h, "T-0001", "open", Some("alice/project_manager_1"), None);
    seed(&h, "T-0002", "open", Some("bob/project_manager_2"), None);
    seed(&h, "T-0003", "open", Some("alice/project_manager_2"), None);
    assert_eq!(shown(&h, Some(SESSION)).0, ["T-0001"]);
}

/// Python `test_default_view_created_session_matches_task_session` — 세션이 task 이름이어도 같다(접두는 상관없다).
#[test]
fn created_session_matches_task_session() {
    let h = board("dv-task", Some("alice"));
    seed(&h, "T-PAY-001", "open", Some("alice/refactor"), None);
    seed(&h, "T-PAY-002", "open", Some("bob/other"), None);
    seed(&h, "T-ACC-001", "open", Some("alice/refactor"), None);
    assert_eq!(shown(&h, Some("refactor")).0, ["T-ACC-001", "T-PAY-001"]);
}

/// Python `test_default_view_created_session_requires_same_user` — 세션 이름이 같아도 다른 사용자 open 은 뺀다.
#[test]
fn created_session_requires_same_user() {
    let h = board("dv-sameuser", Some("alice"));
    seed(&h, "T-PAY-001", "open", Some("bob/refactor"), None);
    seed(&h, "T-PAY-002", "open", Some("alice/refactor"), None);
    seed(&h, "T-ACC-001", "open", Some("alice/other"), None);
    assert_eq!(shown(&h, Some("refactor")).0, ["T-PAY-002"]);
}

/// Python `test_default_view_shows_my_session_claim` — 내 세션 claim 만 보인다.
#[test]
fn shows_my_session_claim() {
    let h = board("dv-claim", Some("alice"));
    seed(&h, "T-0001", "claimed", None, Some("alice/project_manager_1"));
    seed(&h, "T-0002", "claimed", None, Some("bob/project_manager_2"));
    assert_eq!(shown(&h, Some(SESSION)).0, ["T-0001"]);
}

/// Python `test_default_view_solo_legacy_slot_claim_shown`·`test_default_view_solo_resolved_user_legacy_slot_claim_shown` — 한 사용자
/// 보드에서 사용자 칸 없는 슬롯 claim 은 내 세션이면 보인다(사용자가 풀렸든 아니든).
#[test]
fn solo_legacy_slot_claim_shown() {
    for user in [None, Some("alice")] {
        let h = board("dv-solo-legacy", user);
        seed(&h, "T-0003", "claimed", None, Some("project_manager_1"));
        assert_eq!(shown(&h, Some(SESSION)).0, ["T-0003"], "{user:?}");
    }
}

/// Python `test_default_view_claim_filter_requires_same_user` — 사용자 칸 있는 claim 은 사용자와 세션이 모두 맞아야 하고, 여러 사용자
/// 보드의 사용자 칸 없는 claim 은 뺀다.
#[test]
fn claim_filter_requires_same_user() {
    let h = board("dv-claimuser", Some("alice"));
    seed(&h, "T-0001", "claimed", None, Some("alice/project_manager_1"));
    seed(&h, "T-0002", "claimed", None, Some("bob/project_manager_1"));
    seed(&h, "T-0003", "claimed", None, Some("project_manager_1"));
    seed(&h, "T-0004", "claimed", None, Some("alice/project_manager_2"));
    assert_eq!(shown(&h, Some(SESSION)).0, ["T-0001"]);
}

/// Python `test_default_view_same_named_task_isolated_by_user` — 두 사용자가 같은 task 이름을 써도 내 것만.
#[test]
fn same_named_task_isolated_by_user() {
    let h = board("dv-samename", Some("alice"));
    seed(&h, "T-0001", "open", Some("alice/main"), None);
    seed(&h, "T-0002", "open", Some("bob/main"), None);
    seed(&h, "T-0003", "claimed", None, Some("alice/main"));
    seed(&h, "T-0004", "claimed", None, Some("bob/main"));
    assert_eq!(shown(&h, Some("main")).0, ["T-0001", "T-0003"]);
}

/// Python `test_default_view_released_slot_hides_previous_holder_open` — 같은 슬롯을 다시 빌린 사용자에게 앞 보유자의 open 은 안 보인다.
#[test]
fn released_slot_hides_previous_holder_open() {
    let h = board("dv-released", Some("bob"));
    seed(&h, "T-0001", "open", Some("alice/project_manager_1"), None);
    seed(&h, "T-0002", "open", Some("bob/project_manager_1"), None);
    assert_eq!(shown(&h, Some(SESSION)).0, ["T-0002"]);
}

/// Python `test_default_view_unresolved_user_keeps_solo_qualified_claim` — 사용자가 풀리지 않아도 한 사용자 보드의 내 세션 claim 은 보인다.
#[test]
fn unresolved_user_keeps_solo_qualified_claim() {
    let h = board("dv-unres-solo", None);
    seed(&h, "T-0001", "claimed", None, Some("alice/project_manager_1"));
    assert_eq!(shown(&h, Some(SESSION)).0, ["T-0001"]);
}

/// Python `test_default_view_unresolved_user_multi_user_strict_excludes` — 사용자가 풀리지 않은 여러 사용자 보드는 같은 세션이어도 다 뺀다.
#[test]
fn unresolved_user_multi_user_strict_excludes() {
    let h = board("dv-unres-multi", None);
    seed(&h, "T-0001", "open", Some("alice/main"), None);
    seed(&h, "T-0002", "open", Some("bob/main"), None);
    seed(&h, "T-0003", "claimed", None, Some("alice/main"));
    seed(&h, "T-0004", "claimed", None, Some("bob/main"));
    let (found, run) = shown(&h, Some("main"));
    assert!(found.is_empty() && run.out.contains("(no tickets)"), "{run:?}");
}

/// Python `test_default_view_created_by_without_session_hidden` — 세션 부분 없는 `created_by` open 은 세션 뷰에 들지 않는다.
#[test]
fn created_by_without_session_hidden() {
    let h = board("dv-nosession", Some("alice"));
    seed(&h, "T-0001", "open", Some("alice/project_manager_1"), None);
    seed(&h, "T-0005", "open", Some("alice"), None);
    assert_eq!(shown(&h, Some(SESSION)).0, ["T-0001"]);
}

/// Python `test_default_view_unbound_falls_back_to_user_stream` — 세션이 풀리지 않으면 사용자 단위 뷰(다른 사용자 open 은 뺀다).
#[test]
fn unbound_falls_back_to_user_stream() {
    let h = board("dv-unbound", Some("alice"));
    seed(&h, "T-0001", "open", Some("alice/whatever"), None);
    seed(&h, "T-0002", "open", Some("bob/x"), None);
    assert_eq!(shown(&h, None).0, ["T-0001"]);
}

/// Python `test_default_view_solo_no_identity_degrades_to_all_open` — 사용자도 세션도 없으면 소유 없는 open 도 보인다.
#[test]
fn solo_no_identity_degrades_to_all_open() {
    let h = board("dv-noident", None);
    seed(&h, "T-0002", "open", None, None);
    assert_eq!(shown(&h, None).0, ["T-0002"]);
}

/// Python `test_default_view_no_stream_shows_no_tickets`·`test_default_view_truly_empty_shows_no_tickets` — 내 스트림이 비면
/// `(no tickets)` 이고 다른 세션 것을 세는 줄이 없다.
#[test]
fn empty_stream_shows_no_tickets() {
    let other = board("dv-nostream", Some("alice"));
    seed(&other, "T-0002", "open", Some("bob/project_manager_2"), None);
    let empty = board("dv-empty", None);
    seed(&empty, "T-0009", "done", None, Some("bob/project_manager_2"));
    for h in [&other, &empty] {
        let (found, run) = shown(h, Some(SESSION));
        assert!(found.is_empty() && run.out.contains("(no tickets)"), "{run:?}");
    }
}

/// Python `test_all_flag_shows_full_board` — `--all` 은 모든 세션·사용자의 티켓을 보인다.
#[test]
fn all_flag_shows_full_board() {
    let h = board("dv-all", Some("alice"));
    seed(&h, "T-0001", "claimed", None, Some("alice/project_manager_1"));
    seed(&h, "T-0002", "claimed", None, Some("bob/project_manager_2"));
    seed(&h, "T-0003", "open", Some("bob/project_manager_2"), None);
    let run = list(&h, &["--all"], Some(SESSION));
    assert_eq!(ids(&run), ["T-0001", "T-0002", "T-0003"]);
    assert!(!run.out.contains(FOLD_MARK));
}

/// Python `test_all_mutually_exclusive_with_mine`·`test_all_mutually_exclusive_with_task` — `--all` 과 `--mine`·`--task` 는 함께 쓸 수 없다.
#[test]
fn all_is_exclusive_with_mine_and_task() {
    let h = board("dv-excl", Some("alice"));
    h.add_lease("work/code_1", "code", "refactor", Some("leased"), Some("work"));
    for lens in [vec!["--mine"], vec!["--task", "refactor"]] {
        let mut argv = vec!["list", "--all"];
        argv.extend(lens.iter().copied());
        let run = h.pm(&argv);
        assert_ne!(run.code, 0, "{lens:?}");
        assert!(run.err.contains("--all"), "{lens:?}: {run:?}");
    }
}
