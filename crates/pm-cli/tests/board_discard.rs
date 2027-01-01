//! 티켓을 버리고 다시 여는 명령(T-1210).

use crate::board_edit::{commands, done, lab, place, put, refused, state, ticket, typed};
use crate::session_support::{PM_SESSION, TASK};

/// S6. 이어받은 티켓이 있으면 기다리던 티켓이 그것을 기다린다. 버린 티켓을 적은 글은 그대로 두고 수를 보인다.
#[test]
fn a_merged_ticket_hands_over_the_tickets_that_wait_for_it() {
    let lab = lab("discard-into");
    let out = done(&lab, &["board", "discard", "T-0004", "--into", "T-0006", "--reason", "같은 일"]);
    for line in ["T-0004 상태: open → discarded", "T-0004 버린 까닭: 없음 → 같은 일 (T-0006 에 합침)", "T-0005 먼저 끝낼 티켓: -T-0004, +T-0006"] {
        assert!(out.contains(&format!("  {line}\n")), "{line}\n{out}");
    }
    // 선행으로만 적은 T-0005 는 방금 고쳐 남은 곳이 아니다.
    assert!(!out.contains("적은 글"), "{out}");
    let text = ticket(&lab, "T-0004");
    assert!(place(&lab, "T-0004").starts_with("discarded/") && text.contains("disposition: merged\n") && text.contains("discarded_from: open\n") && text.contains("\n## Discarded\nmerged — 같은 일"), "{text}");
    assert!(ticket(&lab, "T-0005").contains("depends_on:\n- T-0006\n"));
    let shown = lab.pm(None, &["board", "show", "T-0004"]).ok();
    assert!(shown.contains("-- T-0004 (discarded/) --\n버린 티켓이다. 같은 일 (T-0006 에 합침)\n까닭에 적힌 티켓: T-0006 (open) 여섯째\n"), "{shown}");
}

/// 이어받은 티켓이 없으면 기다리지 않게 하고, 그 티켓은 바로 잡힌다. 함께 버리는 티켓끼리는 고치지 않는다.
#[test]
fn a_dropped_ticket_leaves_nobody_waiting() {
    let lab = lab("discard-drop");
    let path = lab.board().join("tickets/open/T-0006-x.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("depends_on: []", "depends_on: [T-0004, T-0005]") + "\n[[T-0004]] 의 뒤\n").unwrap();
    lab.commit_board("기다림");
    let out = done(&lab, &["board", "discard", "T-0004", "T-0005", "--reason", "필요 없음"]);
    assert!(out.contains("  T-0006 먼저 끝낼 티켓: -T-0004, -T-0005\n") && !out.contains("T-0005 먼저"), "{out}");
    assert!(out.contains("  T-0004 를 적은 글은 그대로 둔다: 티켓 1. 보기: `pm board show T-0004 --links`\n"), "{out}");
    assert!(ticket(&lab, "T-0006").contains("depends_on: []\n"));
    lab.pm(Some(PM_SESSION), &["board", "edit", "T-0006", "--cluster", "C-coupon"]).ok();
    lab.pm(Some(PM_SESSION), &["board", "claim", "T-0006", "--task", TASK]).ok();
    let shown = typed(&lab, "pm board show T-0004 --links");
    assert!(shown.out.contains("  .project_manager/board/tickets/claimed/T-0006-x.md:"), "{shown:?}");
}

/// 이어받는 티켓이 기다리던 티켓을 기다리면 빼기만 한다. 넣으면 돌고 돈다.
#[test]
fn a_taker_that_waits_for_the_waiting_one_is_not_added() {
    let lab = lab("discard-loop");
    done(&lab, &["board", "edit", "T-0006", "--depends", "T-0005"]);
    let out = done(&lab, &["board", "discard", "T-0004", "--into", "T-0006", "--reason", "같은 일"]);
    assert!(out.contains("  T-0005 먼저 끝낼 티켓: -T-0004\n") && ticket(&lab, "T-0005").contains("depends_on: []\n"), "{out}");
}

#[test]
fn what_cannot_be_discarded_says_why() {
    let lab = lab("discard-refuse");
    done(&lab, &["board", "discard", "T-0007", "--reason", "필요 없음"]);
    for (args, said) in [
        (&["T-0003", "--into", "T-0007"][..], "T-0007 는 버린 티켓이라 이어받을 수 없다"),
        (&["T-0003", "T-0004", "--into", "T-0004"], "T-0004 는 이번에 버리는 티켓이라 이어받을 수 없다"),
        (&["T-0003", "--into", "T-0099"], "T-0099 티켓이 없다"),
        (&["T-0003", "T-0007"], "  T-0007: 이미 끝난 티켓이다 (discarded). 먼저 연다: `pm board reopen T-0007 --reason '<까닭>'`\n할 수 있는 것만: `pm board discard T-0003 --reason '겹침'`\n"),
    ] {
        let run = refused(&lab, &[&["board", "discard"], args, &["--reason", "겹침"]].concat());
        assert!(run.contains(said), "{said}\n{run}");
    }
    lab.assigned("developer", "T-0001");
    assert!(refused(&lab, &["board", "discard", "T-0001", "--reason", "겹침"]).contains("  T-0001: developer 가 일하는 중이다. 먼저 거둔다: `pm session end developer --force`\n"));
    // 1.x 꼴은 새로 칠 줄을 보이고, 그 줄은 그대로 된다.
    let before = state(&lab);
    let run = lab.pm(Some(PM_SESSION), &["board", "discard", "T-0003", "dropped", "--reason", "잘못 만듦", "--task", TASK]).run.unwrap();
    assert!(run.code == 2 && run.err.contains("dropped 는 티켓 번호가 아니다. 합친 것이면 `--into <티켓>`, 아니면 그 낱말을 뺀다"), "{run:?}");
    assert_eq!(state(&lab), before);
    assert_eq!(typed(&lab, commands(&run.err).last().unwrap()).code, 0, "{run:?}");
    assert!(place(&lab, "T-0003").starts_with("discarded/"));
    let run = lab.pm(None, &["board", "tier", "T-0004", "hard"]).run.unwrap();
    assert_eq!((run.code, commands(&run.err).last().map(String::as_str)), (2, Some("pm board edit T-0004 --tier hard")), "{run:?}");
    assert_eq!(typed(&lab, "pm board edit T-0004 --tier hard").code, 0);
}

#[test]
fn reopen_takes_several_and_keeps_the_rest() {
    let lab = lab("reopen-many");
    put(&lab, "draft", "T-0008-x", "초안", "depends_on: []\ntouches: [a]\ntags: []\n");
    lab.commit_board("초안");
    done(&lab, &["board", "discard", "T-0004", "T-0008", "--reason", "필요 없음"]);
    let out = done(&lab, &["board", "reopen", "T-0004", "T-0008", "--reason", "필요함"]);
    assert!(out.contains("  T-0004 상태: discarded → open\n") && out.contains("  T-0008 상태: discarded → draft\n"), "{out}");
    assert_eq!((place(&lab, "T-0004").as_str(), place(&lab, "T-0008").as_str()), ("open/T-0004-x.md", "draft/T-0008-x.md"));
    assert!(ticket(&lab, "T-0004").contains("cluster: C-T-0004\n") && !ticket(&lab, "T-0004").contains("disposition"));
    // 버리며 뺀 선행은 그대로다. 그것까지 돌리는 것은 `pm undo` 다.
    assert!(ticket(&lab, "T-0005").contains("depends_on: []\n"));
    // 그 사이 버린 선행은 빼고 연다. 함께 여는 선행은 그대로다.
    done(&lab, &["board", "edit", "T-0005", "--depends", "T-0004,T-0006"]);
    done(&lab, &["board", "discard", "T-0005", "--reason", "필요 없음"]);
    done(&lab, &["board", "discard", "T-0004", "T-0006", "--reason", "필요 없음"]);
    let out = done(&lab, &["board", "reopen", "T-0005", "T-0006", "--reason", "필요함"]);
    assert!(out.contains("  T-0005 먼저 끝낼 티켓: -T-0004\n") && ticket(&lab, "T-0005").contains("depends_on:\n- T-0006\n"), "{out}");
    done(&lab, &["board", "reopen", "T-0004", "--reason", "필요함"]);
    assert!(refused(&lab, &["board", "reopen", "T-0004", "--reason", "또"]).contains("  T-0004: 끝나지 않은 티켓이라 다시 열 것이 없다 (open)\n"));
}
