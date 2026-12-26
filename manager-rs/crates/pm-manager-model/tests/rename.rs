//! 이름 바꾸기 창의 명령과 성공 한 줄.

use pm_manager_model::*;

fn words(argv: Option<Vec<String>>) -> String {
    argv.expect("명령").join("|")
}

#[test]
fn each_target_makes_its_own_command() {
    let task = RenameTarget::Task { name: "main".into() };
    let session = RenameTarget::Session { task: "main".into(), name: "developer-order".into() };
    let tickets = RenameTarget::Tickets { prefix: None };
    assert_eq!(words(rename_argv(&task, false, "main", " shop ")), "config|task|rename|main|shop");
    assert_eq!(words(rename_argv(&session, false, "developer-order", "developer-cart")), "session|rename|developer-order|developer-cart|--task|main");
    let shared = RenameTarget::Session { task: String::new(), name: "code-reviewer".into() };
    assert_eq!(words(rename_argv(&shared, false, "code-reviewer", "code-reviewer#2")), "session|rename|code-reviewer|code-reviewer#2");
    // 번호의 짝은 한 낱말이고 범위도 그대로 간다.
    assert_eq!(words(rename_argv(&tickets, false, "T-0012..T-0020 ", "T-0112")), "board|reid|T-0012..T-0020=T-0112");
    assert_eq!(words(rename_argv(&tickets, true, "ACME", "SHOP")), "board|prefix|rename|ACME|SHOP");
}

#[test]
fn blank_fields_make_no_command() {
    for target in [RenameTarget::Task { name: "main".into() }, RenameTarget::Tickets { prefix: None }] {
        for (old, new) in [("", "a"), ("a", ""), ("a", " \u{3000}\u{feff}"), ("  ", "a")] {
            assert_eq!(rename_argv(&target, true, old, new), None, "{old:?} {new:?}");
        }
    }
}

#[test]
fn the_success_line_names_the_first_and_counts_the_rest() {
    let pair = |old: &str, new: &str| (old.to_string(), new.to_string());
    assert_eq!(renamed_text(&[pair("T-0012", "T-0112")]), "바뀐 이름: T-0012 → T-0112");
    assert_eq!(renamed_text(&[pair("T-1", "T-2"), pair("T-2", "T-3"), pair("T-3", "T-4")]), "바뀐 이름: T-1 → T-2 등 3개");
}
