//! 옛 이름으로 부른 명령(AT-014).

use crate::session_support::{write, SessionLab, CLUSTER, PM_SESSION, TASK};

/// 새 티켓 하나를 만들고 출력을 돌려준다.
fn new_ticket(lab: &SessionLab, task: &str) -> String {
    write(&lab.board().join("tickets/_template.md"), "---\nid: T-NNNN\ntitle: <한 줄 제목>\nstatus: open\ncreated: YYYY-MM-DD\nclaimed_by: null\ndepends_on: []\nblocks: []\ntouches: []\nestimate: small\ndesign: n/a\ncluster: null\ntags: []\n---\n\n# T-NNNN — <제목>\n\n## 목표\n<무엇을>\n");
    lab.pm(Some(PM_SESSION), &["board", "new", "새 티켓", "--task", task, "--touches", "none"]).ok()
}

#[test]
fn old_names_are_corrected_or_refused() {
    let lab = SessionLab::new("old-names");
    lab.module("order", &["a/**"], &[], "");
    lab.open_pm();
    let developer = lab.assigned("developer-order", "T-0001");
    for args in [&["config", "task", "rename", TASK, "coupon"][..], &["session", "rename", "developer-order", "developer-sales"], &["board", "reid", "T-0001=T-0101"]] {
        assert_eq!(lab.rename(args).code, 0, "{args:?}");
    }
    let board = lab.slots.board_commits();
    // 읽는 명령은 첫 줄에 알리고 이어 간다.
    let shown = lab.pm(None, &["board", "show", "T-0001"]).ok();
    assert!(shown.starts_with("T-0001 는 T-0101 로 바뀌었다\n") && shown.contains("# T-0101"), "{shown}");
    assert!(lab.pm(None, &["domain", "affected", "--ticket=T-0001"]).ok().starts_with("T-0001 는 T-0101 로 바뀌었다\n"));
    assert!(lab.pm(None, &["board", "list", "--task", TASK]).ok().starts_with("main 는 coupon 로 바뀌었다\n"));
    // 쓰는 명령은 돌지 않고 고친 명령을 보인다.
    let long = "가".repeat(100);
    for (session, args, wanted) in [
        (developer.as_str(), &["session", "submit", "T-0001", &long][..], "pm session submit T-0101 '<같은 글>'`"),
        (PM_SESSION, &["session", "assign", "developer-order", "T-0001", "글 하나"], "pm session assign developer-sales T-0101 '글 하나'`"),
        (PM_SESSION, &["session", "send", "developer-order", "글"], "pm session send developer-sales '글'`"),
        (PM_SESSION, &["session", "end", "developer-order", "--task", TASK], "pm session end developer-sales --task coupon`"),
        (PM_SESSION, &["board", "claim", "T-0001", "--task", TASK], "pm board claim T-0101 --task coupon`"),
        (PM_SESSION, &["board", "new", "새것", "--task=main", "--depends", "T-0002,T-0001"], "pm board new '새것' --task=coupon --depends T-0002,T-0101`"),
        (PM_SESSION, &["finish", "--cluster", CLUSTER, "--task", TASK], "pm finish --cluster C-coupon --task coupon`"),
        (PM_SESSION, &["handoff", "--task", TASK, "--user-ack", TASK, "글"], "pm handoff --task coupon --user-ack coupon '글'`"),
        (PM_SESSION, &["config", "task", "todo", "add", TASK, "할 일"], "pm config task todo add coupon '할 일'`"),
        (PM_SESSION, &["bootstrap", "--task", TASK], "pm bootstrap --task coupon`"),
    ] {
        let run = lab.pm(Some(session), args).run.unwrap();
        assert!(run.code == 1 && run.err.contains("이 명령은 돌지 않았다\n다시 부른다: `pm --home "), "{args:?} {run:?}");
        let fixed = run.err.replacen(&format!("pm --home {} ", pm_core::shell_render::shlex_quote(&lab.home.display().to_string())), "pm ", 1);
        assert!(fixed.contains(&format!("`{wanted}")), "{wanted}\n{}", run.err);
    }
    assert_eq!(lab.slots.board_commits(), board);
    // 지난 이름은 다시 쓰이지 않는다.
    assert!(lab.pm(None, &["config", "task", "new", TASK]).run.unwrap().code == 1);
    let created = new_ticket(&lab, "coupon");
    assert!(created.contains("created T-0102 "), "{created}");
    // 있는 이름의 명령은 그대로 돈다.
    lab.pm(None, &["board", "show", "T-0002"]).ok();
    assert!(lab.pm(Some(PM_SESSION), &["session", "send", "developer-sales", "T-0001 이라는 글"]).ok().contains("developer-sales"));
}

/// 작은 번호로 옮긴 뒤에도 새 티켓은 지난 번호를 쓰지 않는다. 새 티켓이 그 번호를 쓰면 옛 번호로 부른 명령이 다른 티켓을 고친다.
#[test]
fn a_new_ticket_skips_former_numbers() {
    let lab = SessionLab::new("old-next");
    lab.open_pm();
    assert_eq!(lab.rename(&["board", "reid", "T-0002=T-0009"]).code, 0);
    assert_eq!(lab.rename(&["board", "reid", "T-0009=T-0003"]).code, 0);
    let created = new_ticket(&lab, TASK);
    assert!(created.contains("created T-0010 "), "{created}");
}
