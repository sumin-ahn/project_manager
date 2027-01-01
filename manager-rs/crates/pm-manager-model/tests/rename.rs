//! 이름 바꾸기 창의 명령과 성공 한 줄, 고치는 명령의 미리보기와 답.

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

/// `--json` 은 고치는 명령의 낱말 바로 뒤에 든다. 이름 바꾸기는 그대로다.
#[test]
fn only_fix_commands_answer_in_json() {
    let run = |words: &[&str]| run_words(&words.iter().map(|word| word.to_string()).collect::<Vec<_>>()).join("|");
    assert_eq!(run(&["board", "edit", "T-0421", "--move-to=coupon"]), "board|edit|--json|T-0421|--move-to=coupon");
    assert_eq!(run(&["board", "discard", "T-0421", "--reason=board edit"]), "board|discard|--json|T-0421|--reason=board edit");
    assert_eq!(run(&["board", "reopen", "T-0421"]), "board|reopen|--json|T-0421");
    assert_eq!(run(&["undo", "1a2b3c4"]), "undo|--json|1a2b3c4");
    for other in [&["board", "reid", "T-1=T-2"][..], &["config", "task", "rename", "a", "b"], &["board"], &[]] {
        assert_eq!(run(other), other.join("|"));
    }
}

/// 답은 종료 0 과 1 에서 같은 꼴이다. 다른 글이면 읽지 않고, 미리보기의 수는 티켓의 수다.
#[test]
fn the_answer_of_a_fix_is_read_or_left_as_text() {
    let answer = |rc: i64, stdout: &str| fix_done(&CommandResult { rc, stdout: stdout.into(), stderr: String::new() });
    let done = answer(0, "{\"changes\":[[\"T-1\",\"task a → b\"]],\"lines\":[\"바꾼 것\"],\"undo\":[\"undo\",\"1a2b3c4\"],\"blocked\":[]}\n").expect("답");
    assert_eq!(done.undo, Some(vec!["undo".to_string(), "1a2b3c4".to_string()]));
    let refused = answer(1, "{\"changes\":[],\"lines\":[\"못 하는 것\"],\"undo\":null,\"blocked\":[[\"T-2\",\"끝난 티켓이다\"]]}").expect("거절");
    assert_eq!((refused.undo, refused.blocked.len()), (None, 1));
    assert_eq!((answer(1, ""), answer(0, "바꾼 것\n"), answer(0, "{\"changes\":[],\"lines\":[],\"blocked\":[]}")), (None, None, None));
    let preview: Preview = serde_json::from_str("{\"changes\":[[\"T-1\",\"a\"],[\"T-1\",\"b\"],[\"T-2\",\"a\"]],\"lines\":[],\"argv\":[]}").expect("미리보기");
    assert_eq!((preview.changed_count(), preview.blocked.len()), (2, 0));
}
