//! 접두 발행·접두 목록 — Python `test_board_multipm.py` 의 명령 시험(이름 그대로)과 `test_user_ack_creation_checks.py` 의 발행 몫.
//!
//! 인라인 홈, task `t1` 이 제품 폴더를 보유한다(Python `_publish` 의 `ensure_product_slot`).

use crate::common;

use common::{dump, load, map, s, Home};
use std::path::PathBuf;

const TASK: &str = "t1";
const TEMPLATE: &str = "---\nid: T-NNNN\ntitle: <한 줄 제목>\nstatus: open\ncreated: YYYY-MM-DD\ncreated_by: null\nclaimed_by: null\ndepends_on: []\nblocks: []\ntouches: []\nestimate: small\ndesign: n/a\ncluster: null\ntags: []\n---\n\n# T-NNNN — 채운 제목\n\n## 목표\n채웠다.\n\n## 인터페이스\n채웠다.\n\n## 결정\n채웠다.\n\n## 완료 조건 (Definition of Done)\n- [ ] 채웠다\n\n## 참고\n- 채웠다\n";
const AREAS_HEAD: &str = "# Area Registry\n\n| repo | prefix | git | verify | owner | base | protected | area_owner | ci | ask | release |\n|---|---|---|---|---|---|---|---|---|---|---|\n";

fn board() -> Home {
    let home = Home::inline("newprefix", Some("alice"));
    std::fs::write(home.tickets().join("_template.md"), TEMPLATE).unwrap();
    home.product_slot("code", 1, TASK);
    home
}

fn areas(home: &Home, rows: &[(&str, &str)]) {
    let body: String = rows.iter().map(|(repo, prefix)| format!("| {repo} | {prefix} |  |  | alice |  |  |  |\n")).collect();
    std::fs::write(home.pm_dir().join("areas.md"), format!("{AREAS_HEAD}{body}")).unwrap();
}

fn publish(home: &Home, extra: &[&str]) -> common::Run {
    let mut args = vec!["new", "t", "--task", TASK, "--touches", "none"];
    args.extend_from_slice(extra);
    home.pm(&args)
}

fn opened(home: &Home, prefix: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(home.tickets().join("open"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(prefix))
        .collect();
    found.sort();
    found
}

fn seed(home: &Home, tid: &str, status: &str) {
    dump(&home.tickets().join(status).join(format!("{tid}-slug.md")), &map(vec![("id", s(tid)), ("title", s("t")), ("status", s(status))]), "# t\n");
}

#[test]
fn cmd_new_allows_user_approved_unregistered_prefix() {
    let home = board();
    areas(&home, &[("pay", "pay")]);
    assert_eq!(publish(&home, &["--prefix", "acc", "--user-ack", "acc"]).code, 0);
    let created = opened(&home, "T-acc-0001-");
    assert_eq!(created.len(), 1);
    assert_eq!(load(&created[0]).0.get("id"), Some(&s("T-acc-0001")));
}

/// 등록된 프리픽스가 둘이어도 정한 것이 없으면 프리픽스 없이 만든다.
#[test]
fn two_registered_prefixes_need_no_choice() {
    let home = board();
    areas(&home, &[("PAY", "PAY"), ("ACC", "ACC")]);
    let run = publish(&home, &[]);
    assert_eq!((run.code, opened(&home, "T-0001-").len()), (0, 1), "{run:?}");
}

#[test]
fn cmd_new_guard_allows_registered_prefix() {
    let home = board();
    areas(&home, &[("pay", "pay")]);
    assert_eq!(publish(&home, &["--prefix", "pay"]).code, 0);
    let created = opened(&home, "T-pay-0001-");
    assert_eq!(created.len(), 1);
    assert_eq!(load(&created[0]).0.get("id"), Some(&s("T-pay-0001")));
}

#[test]
fn cmd_new_solo_no_registry_emits_legacy_id() {
    let home = board();
    assert_eq!(publish(&home, &[]).code, 0);
    assert_eq!(opened(&home, "T-0001-").len(), 1);
}

#[test]
fn cmd_new_single_registered_repo_derives_prefix() {
    let home = board();
    areas(&home, &[("PAY", "PAY")]);
    let run = publish(&home, &[]);
    assert_eq!(run.code, 0, "{}", run.err);
    let created = opened(&home, "T-PAY-0001-");
    assert_eq!(created.len(), 1);
    assert_eq!(load(&created[0]).0.get("id"), Some(&s("T-PAY-0001")));
}

#[test]
fn cmd_new_single_registered_repo_honors_explicit_prefix() {
    let home = board();
    areas(&home, &[("pay", "pay")]);
    assert_eq!(publish(&home, &["--prefix", "pay"]).code, 0);
    assert_eq!(opened(&home, "T-pay-0001-").len(), 1);
}

/// `--prefix none` 은 이 티켓만 프리픽스 없이 만든다.
#[test]
fn prefix_none_wins_over_the_task_and_the_registry() {
    let home = board();
    areas(&home, &[("code", "PAY")]);
    task_prefix(&home, "PAY");
    let run = publish(&home, &["--prefix", "none"]);
    assert_eq!((run.code, opened(&home, "T-0001-").len()), (0, 1), "{run:?}");
}

/// 다른 PC 가 task 의 프리픽스를 바꿨으면 멈추고 맞추는 명령을 보인다. 옛 프리픽스를 되살리지 않는다.
#[test]
fn a_moved_task_prefix_is_not_revived() {
    for (now, shown) in [("T-order-0001", "order"), ("T-0007", "none")] {
        let home = board();
        home.git(&home.root, &["init", "-q"]);
        task_prefix(&home, "pay");
        dump(&home.tickets().join(format!("open/{now}-x.md")), &map(vec![("id", s(now)), ("title", s("t")), ("status", s("open")), ("formerly", common::seq(&["T-pay-0001"]))]), "# t\n");
        home.git(&home.root, &["add", "-A"]);
        home.git(&home.root, &["commit", "-qm", "seed"]);
        let refused = publish(&home, &[]);
        let command = format!("pm board prefix rename pay {shown}");
        assert!(refused.code == 1 && refused.err.contains(&format!("`{command}`")) && refused.err.ends_with("만든 것은 없다\n"), "{refused:?}");
        assert!(opened(&home, "T-pay-").is_empty());
        let words: Vec<&str> = command.split(' ').skip(2).collect();
        assert_eq!(home.pm(&words).code, 0);
        assert_eq!(publish(&home, &[]).code, 0);
        assert_eq!(opened(&home, if shown == "order" { "T-order-0002-" } else { "T-0008-" }).len(), 1);
    }
}

/// 티켓만 모두 뗀 프리픽스는 등록부에 있으면 그대로 만든다. 없으면 보인 글자를 붙여 만들고, 그 뒤에는 묻지 않는다.
#[test]
fn a_prefix_whose_tickets_all_left_still_makes_tickets() {
    for registered in [true, false] {
        let home = board();
        if registered {
            areas(&home, &[("code", "pay")]);
        }
        task_prefix(&home, "pay");
        dump(&home.tickets().join("open/T-0007-x.md"), &map(vec![("id", s("T-0007")), ("title", s("t")), ("status", s("open")), ("formerly", common::seq(&["T-pay-0001"]))]), "# t\n");
        if !registered {
            let refused = publish(&home, &[]);
            let words = refused.err.split('`').find(|text| text.starts_with("--prefix")).unwrap_or_else(|| panic!("{refused:?}"));
            assert_eq!((refused.code, words), (1, "--prefix pay --user-ack pay"), "{refused:?}");
            let made = publish(&home, &words.split(' ').collect::<Vec<_>>());
            assert_eq!((made.code, opened(&home, "T-pay-0002-").len()), (0, 1), "{made:?}");
        }
        let run = publish(&home, &[]);
        assert_eq!((run.code, opened(&home, if registered { "T-pay-0002-" } else { "T-pay-0003-" }).len()), (0, 1), "{run:?}");
    }
}

#[test]
fn cmd_new_accepts_uppercase_prefix() {
    let home = board();
    assert_eq!(publish(&home, &["--prefix", "AAA", "--user-ack", "AAA"]).code, 0);
    let created = opened(&home, "T-AAA-0001-");
    assert_eq!(created.len(), 1);
    assert_eq!(load(&created[0]).0.get("id"), Some(&s("T-AAA-0001")));
}

#[test]
fn cmd_new_accepts_valid_lowercase_prefix() {
    let home = board();
    assert_eq!(publish(&home, &["--prefix", "pay", "--user-ack", "pay"]).code, 0);
    assert_eq!(opened(&home, "T-pay-0001-").len(), 1);
}

#[test]
fn cmd_new_lowercase_input_continues_uppercase_series() {
    let home = board();
    seed(&home, "T-AAA-001", "open");
    assert_eq!(publish(&home, &["--prefix", "aaa"]).code, 0);
    assert_eq!(opened(&home, "T-AAA-002-").len(), 1);
    assert!(opened(&home, "T-aaa-").is_empty());
}

#[test]
fn cmd_prefix_list_mixed_fixture() {
    let home = board();
    seed(&home, "T-0001", "open");
    seed(&home, "T-0005", "done");
    seed(&home, "T-pay-001", "claimed");
    seed(&home, "T-pay-003", "open");
    let run = home.pm(&["prefix", "list"]);
    assert_eq!(run.code, 0);
    let lines: Vec<&str> = run.out.lines().filter(|line| !line.trim().is_empty()).collect();
    let none_line = lines.iter().find(|line| line.split_whitespace().next() == Some("none")).unwrap();
    let pay_line = lines.iter().find(|line| line.split_whitespace().next() == Some("pay")).unwrap();
    assert_eq!(none_line.split_whitespace().nth(1), Some("2"));
    assert!(none_line.contains("T-0001") && none_line.contains("T-0005"));
    assert_eq!(pay_line.split_whitespace().nth(1), Some("2"));
    assert!(pay_line.contains("T-pay-001") && pay_line.contains("T-pay-003"));
}

#[test]
fn cmd_prefix_list_single_ticket_range_collapses() {
    let home = board();
    seed(&home, "T-pay-007", "open");
    let run = home.pm(&["prefix", "list"]);
    let pay_line = run.out.lines().find(|line| line.split_whitespace().next() == Some("pay")).unwrap();
    assert_eq!(pay_line.split_whitespace().nth(1), Some("1"));
    assert_eq!(pay_line.matches("T-pay-007").count(), 1);
    assert!(!pay_line.contains('~'));
}

#[test]
fn cmd_prefix_list_empty_board() {
    let home = board();
    let run = home.pm(&["prefix", "list"]);
    assert_eq!(run.code, 0);
    assert!(run.out.contains("(no tickets)"));
}

/// 대여 기록의 task 행에 접두를 적는다(`tasks[].prefix`).
fn task_prefix(home: &Home, prefix: &str) {
    let file = home.leases_file();
    let text = std::fs::read_to_string(&file).unwrap();
    let row = format!("{{\"name\": \"{TASK}\"}}");
    assert_eq!(text.matches(&row).count(), 1, "{text}");
    std::fs::write(&file, text.replace(&row, &format!("{{\"name\": \"{TASK}\", \"prefix\": \"{prefix}\"}}"))).unwrap();
}

/// Python `test_task_workspace_wiring.py::test_new_task_prefix_and_created_by` — `new --task` 는 `--prefix` 를 빼면 task 설정 접두로 ID 를
/// 짓고 `created_by=<사용자>/<task>` 를 적는다.
#[test]
fn new_task_prefix_and_created_by() {
    let home = board();
    areas(&home, &[("code", "PAY")]);
    task_prefix(&home, "PAY");
    let run = publish(&home, &[]);
    assert_eq!(run.code, 0, "{run:?}");
    let created = opened(&home, "T-PAY-0001-");
    assert_eq!(created.len(), 1, "{run:?}");
    let (fm, _) = load(&created[0]);
    assert_eq!(fm.get("id"), Some(&s("T-PAY-0001")));
    assert_eq!(fm.get("created_by"), Some(&s(&format!("alice/{TASK}"))));
}

/// Python `test_task_workspace_wiring.py::test_new_explicit_prefix_wins_over_task` — 명시 `--prefix` 가 task 설정 접두를 이긴다.
#[test]
fn new_explicit_prefix_wins_over_task() {
    let home = board();
    areas(&home, &[("code", "PAY"), ("acct", "ACC")]);
    task_prefix(&home, "PAY");
    let run = publish(&home, &["--prefix", "ACC"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(opened(&home, "T-ACC-0001-").len(), 1, "{run:?}");
    assert!(opened(&home, "T-PAY-").is_empty());
}
