//! 티켓에 프리픽스를 붙이고 떼고 바꾸는 `pm board prefix set`, `rename` 과 그것을 되돌리는 `pm undo`(T-1213).

use crate::board_edit::{commands, done, lab, place, put, refused, state, ticket, typed};
use crate::session_support::{write, SessionLab, PM_SESSION, TASK};
use crate::undo::undo_of;
use pm_pycompat::pyjson::loads;

/// 커밋된 글 전부. 지난 번호의 줄은 뺀다.
pub fn texts(lab: &SessionLab) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for folder in [lab.board(), lab.home.clone()] {
        for path in lab.slots.git(&folder, &["-c", "core.quotepath=false", "ls-files"]).lines().filter(|path| path.ends_with(".md")) {
            let text = std::fs::read_to_string(folder.join(path)).unwrap();
            found.push((path.to_string(), text.lines().filter(|line| !line.starts_with("formerly:")).collect::<Vec<_>>().join("\n")));
        }
    }
    found.sort();
    found
}

fn undo(lab: &SessionLab, out: &str) -> String {
    done(lab, &["undo", &undo_of(out)])
}

/// 붙이고, 떼고, 되돌려도 번호, 파일 이름, 라운드, 적힌 곳이 처음과 같다. 다시 붙이면 쓰던 번호다.
#[test]
fn tickets_come_back_to_their_own_numbers() {
    let lab = lab("prefix-set");
    put(&lab, "done", "T-pay-012-x", "앞의 것", "depends_on: []\nformerly: [T-pay-014]\n");
    lab.commit_board("앞의 것");
    let before = texts(&lab);
    let out = done(&lab, &["board", "prefix", "set", "PAY", "T-0004", "T-0003", "T-pay-012", "T-0004"]);
    assert!(out.starts_with("바꾼 것\n  T-0003 → T-pay-015, T-0004 → T-pay-016\n  티켓 2, 라운드 폴더 1, 다른 티켓과 문서의 글 "), "{out}");
    assert!(out.contains("  T-pay-012 는 이미 PAY 다\n") && !out.contains("새 프리픽스"), "{out}");
    assert_eq!(place(&lab, "T-pay-015"), "open/T-pay-015-정산-내려받끼.md");
    assert!(ticket(&lab, "T-0005").contains("depends_on:\n- T-pay-016\n"));
    assert!(lab.read(".project_manager/wiki/domain/guide.md").ends_with("[정산](../../board/tickets/open/T-pay-015-정산-내려받끼.md) 과 T-pay-015 을 본다\n"));
    // 옛 번호로도 찾는다.
    assert!(lab.pm(None, &["board", "show", "T-0003"]).run.unwrap().out.contains("-- T-pay-015 (open/) --\n"));
    let given = texts(&lab);
    done(&lab, &["board", "prefix", "set", "none", "T-pay-015", "T-pay-016"]);
    assert_eq!(texts(&lab), before);
    let again = done(&lab, &["board", "prefix", "set", "pay", "T-0003", "T-0004"]);
    assert_eq!(texts(&lab), given);
    let back = undo(&lab, &again);
    assert!(back.starts_with("바꾼 것\n  T-pay-015 → T-0003, T-pay-016 → T-0004\n"), "{back}");
    assert_eq!(texts(&lab), before);
    let same = done(&lab, &["undo", &undo_of(&again)]);
    assert_eq!(same, "T-pay-015 는 이미 T-0003 로 바뀌었다\nT-pay-016 는 이미 T-0004 로 바뀌었다\n바꿀 것이 없다\n");
    // 되돌린 것도 되돌린다.
    undo(&lab, &back);
    assert_eq!(texts(&lab), given);
}

/// 못 바꾸는 것이 하나라도 있으면 아무것도 바꾸지 않고, 보인 명령을 그대로 치면 나머지가 바뀐다.
#[test]
fn nothing_changes_when_one_cannot() {
    let lab = lab("prefix-blocked");
    done(&lab, &["board", "prefix", "set", "ops", "T-0004", "--user-ack", "ops"]);
    done(&lab, &["board", "prefix", "set", "pay", "T-0005", "--user-ack", "pay"]);
    put(&lab, "claimed", "T-0008-x", "남의 것", "");
    let held = lab.board().join("tickets/claimed/T-0008-x.md");
    write(&held, &std::fs::read_to_string(&held).unwrap().replace("claimed_by: null", "claimed_by: bob/main"));
    lab.commit_board("남의 것");
    let said = refused(&lab, &["board", "prefix", "set", "pay", "T-0003", "T-0099", "T-0004", "T-0005", "T-0008"]);
    for line in [
        "바꿀 것\n  T-ops-0001 → T-pay-0002, T-0003 → T-pay-0003\n",
        "  T-0099: 그런 티켓이 없다. 번호 보기: `pm board list`\n",
        "  T-0004: 지금 번호는 T-ops-0001 다\n",
        "  T-0005: 이미 T-pay-0001 로 바뀌었다. 이 PC 의 기록을 맞추려면: `pm board prefix set pay T-0005`\n",
        "  T-0008: bob/main 이 잡았다. 그쪽이 놓거나 끝낸 뒤에 바꾼다\n",
        "할 수 있는 것만: `pm board prefix set pay T-0003 T-ops-0001`\n바뀐 것 없음\n",
    ] {
        assert!(said.contains(line), "{line}\n{said}");
    }
    let commands = commands(&said);
    assert!(typed(&lab, &commands[1]).out.ends_with("바꿀 것이 없다\n"));
    assert_eq!(typed(&lab, commands.last().unwrap()).code, 0);
    assert_eq!((place(&lab, "T-pay-0002"), place(&lab, "T-pay-0003")), ("open/T-pay-0002-x.md".to_string(), "open/T-pay-0003-정산-내려받끼.md".to_string()));
    assert!(refused(&lab, &["board", "prefix", "set", "pay", "T-0099"]).starts_with("못 하는 것\n  T-0099: "));
}

#[test]
fn misused_arguments_show_the_line_to_type() {
    let lab = lab("prefix-misused");
    let before = state(&lab);
    for (args, said) in [
        (&["T-0003", "pay", "T-0004"][..], "`pm board prefix set pay T-0003 T-0004`"),
        (&["T-0003", "T-0004"], "`pm board prefix set pay T-0003 T-0004`"),
        (&["a-b", "T-0003"], "프리픽스로 쓸 수 없다: 'a-b'"),
    ] {
        let run = lab.pm(None, &[&["board", "prefix", "set"], args].concat()).run.unwrap();
        assert!(run.code == 2 && run.out.is_empty() && run.err.contains(said) && run.err.ends_with("바뀐 것 없음\n"), "{run:?}");
    }
    assert_eq!(state(&lab), before);
}

/// 앱이 읽는 꼴. 새 프리픽스면 미리보기의 명령에 확인이 들어 있고, 그대로 치면 결과도 한 줄이다.
#[test]
fn the_app_reads_one_line() {
    let lab = lab("prefix-json");
    let read = |args: &[&str], code: i32| {
        let run = lab.pm(None, args).run.unwrap();
        assert_eq!((run.code, run.err.as_str(), run.out.lines().count()), (code, "", 1), "{run:?}");
        loads(run.out.trim_end()).unwrap()
    };
    let shown = read(&["board", "prefix", "set", "--dry-run", "--json", "--", "pay", "T-0003", "T-0099"], 0);
    let command = shown.get("command").unwrap().as_str().unwrap();
    assert_eq!(command, "pm board prefix set pay T-0003 --user-ack pay");
    assert_eq!(shown.get("blocked").unwrap(), &loads(r#"[["T-0099", "그런 티켓이 없다. 번호 보기: `pm board list`"]]"#).unwrap());
    let refused = read(&["board", "prefix", "set", "--json", "pay", "T-0003", "T-0099"], 1);
    assert_eq!(refused.get("undo").unwrap(), &pm_pycompat::pyjson::JValue::Null);
    let words: Vec<&str> = command.split(' ').skip(1).chain(["--json"]).collect();
    let set = read(&words, 0);
    assert_eq!(set.get("changes").unwrap(), &loads(r#"[["T-0003", "T-pay-0001"]]"#).unwrap());
    let pm_pycompat::pyjson::JValue::Arr(undo) = set.get("undo").unwrap() else { panic!("{set:?}") };
    let undo: Vec<&str> = undo.iter().map(|word| word.as_str().unwrap()).chain(["--json"]).collect();
    assert_eq!(read(&undo, 0).get("changes").unwrap(), &loads(r#"[["T-pay-0001", "T-0003"]]"#).unwrap());
}

/// 번호를 바꾼 뒤에 잡고, 고치고, 쓰는 중이어도 번호만 돌아간다. 또 바뀐 것이 있으면 아무것도 바꾸지 않고 칠 명령을 보인다.
#[test]
fn undo_returns_only_the_numbers() {
    let lab = lab("prefix-undo");
    lab.assigned("developer", "T-0001");
    let out = done(&lab, &["board", "prefix", "set", "pay", "T-0001", "T-0003", "--user-ack", "pay"]);
    assert!(out.contains("  도는 세션의 이름이나 맡은 일: developer (T-0001)\n") && out.contains("  새 프리픽스 pay 가 생겼다\n"), "{out}");
    assert_eq!(lab.records().named(TASK, "developer").unwrap().work[0].ticket.as_deref(), Some("T-pay-0001"));
    done(&lab, &["board", "edit", "T-pay-0002", "--title", "새 제목", "--tier", "hard"]);
    lab.pm(Some(PM_SESSION), &["board", "claim", "T-pay-0002", "--task", TASK]).ok();
    let path = lab.board().join("tickets/claimed/T-pay-0002-새-제목.md");
    write(&path, &(std::fs::read_to_string(&path).unwrap() + "\n쓰는 중인 글\n"));
    undo(&lab, &out);
    let text = ticket(&lab, "T-0003");
    assert!(place(&lab, "T-0003") == "claimed/T-0003-새-제목.md" && text.contains("tier: hard\n") && text.contains("claimed_by: t@t/main\n") && text.ends_with("쓰는 중인 글\n"), "{text}");
    assert_eq!(lab.records().named(TASK, "developer").unwrap().work[0].ticket.as_deref(), Some("T-0001"));

    let out = done(&lab, &["board", "prefix", "set", "pay", "T-0004", "T-0005", "--user-ack", "pay"]);
    done(&lab, &["board", "prefix", "set", "ops", "T-pay-0004", "--user-ack", "ops"]);
    let said = refused(&lab, &["undo", &undo_of(&out)]);
    assert!(said.contains("못 하는 것\n  T-0005: 그 뒤에 번호가 T-ops-0001 로 또 바뀌었다. 옛 프리픽스로 돌리려면: `pm board prefix set none T-ops-0001`\n바뀐 것 없음\n"), "{said}");
    assert_eq!(typed(&lab, &commands(&said)[0]).code, 0);
    undo(&lab, &out);
    assert_eq!((place(&lab, "T-0004"), place(&lab, "T-0005")), ("open/T-0004-x.md".to_string(), "open/T-0005-x.md".to_string()));

    let out = done(&lab, &["board", "prefix", "set", "pay", "T-0006", "T-0007", "--user-ack", "pay"]);
    let path = lab.board().join("tickets/open/T-pay-0006-x.md");
    write(&path, &std::fs::read_to_string(&path).unwrap().replace("claimed_by: null", "claimed_by: bob/main"));
    lab.slots.git(&lab.board(), &["mv", "tickets/open/T-pay-0006-x.md", "tickets/claimed/T-pay-0006-x.md"]);
    lab.commit_board("남이 잡음");
    let said = refused(&lab, &["undo", &undo_of(&out)]);
    assert!(said.contains("바꿀 것\n  T-pay-0005 → T-0006\n") && said.ends_with("못 하는 것\n  T-pay-0006: bob/main 이 잡았다. 그쪽이 놓거나 끝낸 뒤에 바꾼다\n바뀐 것 없음\n"), "{said}");
}

/// 통째로 바꾼 것을 되돌리면 저장소와 task 의 기본 프리픽스도 돌아온다. 어느 칸이었는지 알 수 없으면 다시 정하는 명령을 보인다.
#[test]
fn undo_returns_the_default_prefix() {
    let lab = lab("prefix-undo-cells");
    let areas = lab.board().join("areas.md");
    write(&areas, "| repo | prefix |\n|---|---|\n| shop | pay |\n| mall | mall |\n");
    lab.commit_board("areas");
    lab.pm(None, &["config", "task", "prefix", TASK, "pay"]).ok();
    done(&lab, &["board", "prefix", "set", "pay", "T-0003"]);
    let cells = || {
        let task = lab.records().tasks.iter().find(|task| task.name == TASK).unwrap().prefix.clone();
        (std::fs::read_to_string(&areas).unwrap().lines().nth(2).unwrap().to_string(), task)
    };
    let before = (cells(), texts(&lab));
    let out = done(&lab, &["board", "prefix", "rename", "pay", "order", "--user-ack", "order"]);
    assert_eq!(cells(), ("| shop | order |".to_string(), Some("order".to_string())));
    undo(&lab, &out);
    assert_eq!((cells(), texts(&lab)), before);
    for into in ["none", "mall"] {
        let out = done(&lab, &["board", "prefix", "rename", "pay", into]);
        let back = undo(&lab, &out);
        assert!(back.contains("  pay 를 쓰던 task 나 저장소의 기본 프리픽스는 돌아가지 않는다. 다시 정하려면: task 는 `pm config task prefix <task> pay`, 저장소는 `pm board init --repo <저장소> --prefix pay`\n"), "{back}");
        assert_eq!(place(&lab, "T-pay-0001"), "open/T-pay-0001-정산-내려받끼.md");
        assert!(std::fs::read_to_string(&areas).unwrap().contains("| mall | mall |"));
        assert_eq!(typed(&lab, &commands(&back)[0].replace("<task>", TASK)).code, 0);
        write(&areas, "| repo | prefix |\n|---|---|\n| shop | pay |\n| mall | mall |\n");
        lab.commit_board("areas");
        lab.slots.git(&lab.board(), &["push", "-q"]);
    }
}

/// 쓰는 티켓이 없으면 친 표기가 그 프리픽스의 표기다. 티켓, 등록부, task 가 같은 글로 바뀌고 그 뒤의 명령이 돈다.
#[test]
fn a_prefix_used_again_takes_the_typed_spelling() {
    let lab = lab("prefix-again");
    let areas = lab.board().join("areas.md");
    write(&areas, "| repo | prefix |\n|---|---|\n| shop | order |\n");
    lab.commit_board("areas");
    done(&lab, &["board", "prefix", "set", "PAY", "T-0003", "--user-ack", "PAY"]);
    done(&lab, &["board", "prefix", "set", "none", "T-PAY-0001"]);
    lab.pm(None, &["config", "task", "prefix", TASK, "order"]).ok();
    done(&lab, &["board", "prefix", "set", "order", "T-0004"]);
    let shown = lab.pm(None, &["board", "prefix", "rename", "order", "pay", "--dry-run"]).run.unwrap();
    assert!(shown.code == 0 && shown.out.contains("  전에 쓰던 프리픽스 pay 를 다시 쓴다. 사용자가 확인하면 실행한다\n") && !shown.out.contains("새 프리픽스"), "{shown:?}");
    let out = done(&lab, &["board", "prefix", "rename", "order", "pay", "--user-ack", "pay"]);
    assert!(out.contains("  T-order-0001 → T-pay-0002\n") && out.contains("  전에 쓰던 프리픽스 pay 를 다시 쓴다\n"), "{out}");
    assert!(std::fs::read_to_string(&areas).unwrap().contains("| shop | pay |"));
    assert_eq!(lab.records().tasks.iter().find(|task| task.name == TASK).unwrap().prefix.as_deref(), Some("pay"));
    done(&lab, &["board", "prefix", "set", "pay", "T-0005"]);
    assert_eq!(place(&lab, "T-pay-0003"), "open/T-pay-0003-x.md");
    write(&lab.board().join("tickets/_template.md"), &crate::session_support::shipped(".project_manager/wiki/tickets/_template.md"));
    lab.commit_board("양식");
    let made = lab.pm(Some(PM_SESSION), &["board", "new", "다음", "--task", TASK, "--touches", "none"]).run.unwrap();
    assert!(made.code == 0 && made.out.contains("T-pay-0004"), "{made:?}");
}

/// 숫자로만 된 프리픽스의 티켓은 프리픽스 없는 번호로 세지 않는다.
#[test]
fn a_prefix_of_digits_does_not_move_plain_numbers() {
    let lab = lab("prefix-digits");
    done(&lab, &["board", "prefix", "set", "2027", "T-0003", "--user-ack", "2027"]);
    done(&lab, &["board", "prefix", "set", "pay", "T-0004", "--user-ack", "pay"]);
    put(&lab, "done", "T-pay-0009-x", "처음부터 pay", "depends_on: []\n");
    lab.commit_board("처음부터 pay");
    let out = done(&lab, &["board", "prefix", "set", "none", "T-pay-0009"]);
    assert!(out.contains("  T-pay-0009 → T-0008\n"), "{out}");
}

/// 맞바꾼 번호도 되돌린다. 되돌린 뒤 다시 부르면 또 바뀌지 않는다.
#[test]
fn undo_returns_a_swap() {
    let lab = lab("prefix-undo-swap");
    let before = texts(&lab);
    let out = done(&lab, &["board", "reid", "T-0003=T-0004", "T-0004=T-0003"]);
    undo(&lab, &out);
    assert_eq!(texts(&lab), before);
    assert_eq!(done(&lab, &["undo", &undo_of(&out)]), "이미 되돌아가 있다\n");
}

/// 다른 PC 가 먼저 그 번호를 만들었으면 받아서 다음 번호를 준다. 그 사이 남이 잡았으면 멈춘다.
#[test]
fn a_number_taken_on_another_pc_moves_on() {
    let lab = lab("prefix-race");
    done(&lab, &["board", "prefix", "set", "pay", "T-0003", "--user-ack", "pay"]);
    let other = lab.slots.tmp.0.join("other-board");
    lab.slots.git(&lab.slots.tmp.0, &["clone", "-q", "-b", "main", lab.board_remote().to_str().unwrap(), other.to_str().unwrap()]);
    write(&other.join("tickets/open/T-pay-0002-x.md"), "---\nid: T-pay-0002\ntitle: 다른 PC\nstatus: open\n---\n");
    let push = || [&["add", "-A"][..], &["commit", "-qm", "other"], &["push", "-q"]].iter().for_each(|args| drop(lab.slots.git(&other, args)));
    push();
    let run = lab.pm(None, &["board", "prefix", "set", "pay", "T-0004"]).run.unwrap();
    assert!(run.code == 0 && run.out.starts_with("바꾼 것\n  T-0004 → T-pay-0003\n"), "{run:?}");

    lab.slots.git(&other, &["pull", "-q"]);
    let path = other.join("tickets/open/T-0006-x.md");
    write(&other.join("tickets/claimed/T-0006-x.md"), &std::fs::read_to_string(&path).unwrap().replace("claimed_by: null", "claimed_by: bob/main"));
    std::fs::remove_file(&path).unwrap();
    push();
    let tip = || lab.slots.git(&lab.board_remote(), &["rev-parse", "main"]);
    let before = tip();
    let run = lab.pm(None, &["board", "prefix", "set", "pay", "T-0006", "T-0007"]).run.unwrap();
    assert!(run.code == 1 && run.out.is_empty() && run.err.contains("  T-0006: bob/main 이 잡았다") && run.err.ends_with("할 수 있는 것만: `pm board prefix set pay T-0007`\n바뀐 것 없음\n"), "{run:?}");
    assert_eq!((tip(), place(&lab, "T-0007")), (before, "open/T-0007-x.md".to_string()));
}
