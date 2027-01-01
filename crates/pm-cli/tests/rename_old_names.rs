//! 옛 이름으로 부른 명령(AT-014).

use crate::session_support::{write, SessionLab, CLUSTER, PM_SESSION, TASK};

/// 새 티켓 하나를 만들고 출력을 돌려준다.
fn new_ticket(lab: &SessionLab, task: &str) -> String {
    write(&lab.board().join("tickets/_template.md"), "---\nid: T-NNNN\ntitle: <한 줄 제목>\nstatus: open\ncreated: YYYY-MM-DD\nclaimed_by: null\ndepends_on: []\nblocks: []\ntouches: []\nestimate: small\ndesign: n/a\ncluster: null\ntags: []\n---\n\n# T-NNNN — <제목>\n\n## 목표\n<무엇을>\n");
    lab.pm(Some(PM_SESSION), &["board", "new", "새 티켓", "--task", task, "--touches", "none"]).ok()
}

/// 지난 이름으로 부른 조회의 표준 출력. 안내 `told` 는 표준 오류의 첫 줄이다.
fn read(lab: &SessionLab, args: &[&str], told: &str) -> String {
    let run = lab.pm(None, args).run.unwrap();
    assert!(run.code == 0 && run.err.starts_with(told), "{args:?} {run:?}");
    run.out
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
    // 읽는 명령은 표준 오류에 알리고 이어 간다.
    let shown = read(&lab, &["board", "show", "T-0001"], "T-0001 는 T-0101 로 바뀌었다\n");
    assert!(shown.contains("# T-0101"), "{shown}");
    read(&lab, &["domain", "affected", "--ticket=T-0001"], "T-0001 는 T-0101 로 바뀌었다\n");
    read(&lab, &["board", "list", "--task", TASK], "main 는 coupon 로 바뀌었다\n");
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
    let lab = SessionLab::opened("claude", "old-next");
    assert_eq!(lab.rename(&["board", "reid", "T-0002=T-0009"]).code, 0);
    assert_eq!(lab.rename(&["board", "reid", "T-0009=T-0003"]).code, 0);
    let created = new_ticket(&lab, TASK);
    assert!(created.contains("created T-0010 "), "{created}");
}

/// 그 번호의 티켓 파일에 적힌 지난 번호.
fn former(lab: &SessionLab, id: &str) -> String {
    let text = std::fs::read_to_string(lab.board().join(format!("tickets/claimed/{id}-x.md"))).unwrap();
    text.lines().find_map(|line| line.strip_prefix("formerly: ")).unwrap_or_default().to_string()
}

/// 밀거나 맞바꾼 뒤 하나를 더 옮겨도, 옛 번호는 그 번호를 마지막에 쓴 티켓을 가리킨다.
#[test]
fn a_number_names_the_last_ticket_that_had_it() {
    for (tag, first, then, moved, other) in [
        ("old-shift", &["T-0001..T-0002=T-0002"][..], "T-0002=T-0009", "[T-0001, T-0002]", ("T-0003", "")),
        ("old-swap", &["T-0001=T-0002", "T-0002=T-0001"], "T-0002=T-0009", "[T-0001, T-0002]", ("T-0001", "")),
    ] {
        let lab = SessionLab::opened("claude", tag);
        assert_eq!(lab.rename(&[&["board", "reid"], first].concat()).code, 0);
        assert_eq!(lab.rename(&["board", "reid", then]).code, 0);
        assert_eq!((former(&lab, "T-0009").as_str(), former(&lab, other.0).as_str()), (moved, other.1), "{tag}");
        let shown = read(&lab, &["board", "show", "T-0002"], "T-0002 는 T-0009 로 바뀌었다\n");
        assert!(shown.contains("# T-0009"), "{tag}: {shown}");
        let refused = lab.pm(Some(PM_SESSION), &["board", "claim", "T-0002", "--task", TASK]).exits(1);
        assert!(refused.contains("pm board claim T-0009") || refused.contains(" board claim T-0009 "), "{tag}: {refused}");
    }
}

/// 이 PC 의 세션이 맡은 일의 (티켓, 라운드)와 편지의 티켓.
#[cfg(unix)]
fn work_at(home: &std::path::Path) -> (Vec<(String, String)>, Vec<Vec<String>>) {
    let engine = pm_infra::paths::home_at(home, None, None).unwrap();
    let row = pm_infra::pool_store::read_records(&engine).unwrap().named(TASK, "developer").unwrap().clone();
    let mails = std::fs::read_to_string(home.join(".project_manager/.local/mail.jsonl")).unwrap();
    let mails = mails.lines().map(|line| pm_core::session_rules::Mail::from_line(line).unwrap().tickets).collect();
    (row.work.into_iter().map(|work| (work.ticket.unwrap(), work.round.unwrap())).collect(), mails)
}

/// 다른 PC 가 밀거나 맞바꾼 번호를 받은 뒤 같은 명령을 부르면 이 PC 의 기록만 따라간다. 티켓은 다시 바뀌지 않는다.
#[cfg(unix)]
#[test]
fn another_pc_follows_a_shift_and_a_swap() {
    for (tag, pairs, now) in [
        ("follow-shift", &["T-0001=T-0002", "T-0002=T-0003"][..], ["T-0002", "T-0003"]),
        ("follow-swap", &["T-0001=T-0002", "T-0002=T-0001"], ["T-0002", "T-0001"]),
    ] {
        for pulled in [false, true] {
            let case = format!("{tag} pulled={pulled}");
            let lab = SessionLab::new(&format!("{tag}-{pulled}"));
            let second = lab.board().join("tickets/claimed/T-0002-x.md");
            write(&second, &std::fs::read_to_string(&second).unwrap().replace("created: '2026-12-01'", "created: '2026-12-02'"));
            lab.commit_board("둘째의 날짜");
            lab.add_remote();
            lab.open_pm();
            let developer = lab.assigned("developer", "T-0001");
            lab.shell(PM_SESSION, "pm session assign developer T-0002 '둘째'").ok();
            let other = lab.other_pc();
            let args = [&["board", "reid"], pairs].concat();
            assert_eq!(lab.rename(&args).code, 0, "{case}");
            let expected = (now.map(|id| (id.to_string(), format!("{id}/01-developer.md"))).to_vec(), vec![vec![now[0].to_string()], vec![now[1].to_string()]]);
            assert_eq!(work_at(&lab.home), expected, "{case}");
            let commits = lab.slots.git(&lab.board_remote(), &["rev-list", "--count", "main"]);
            if pulled {
                lab.slots.git(&other.join(".project_manager/board"), &["pull", "-q", "--ff-only"]);
                let shown = lab.pm_at(&other, PM_SESSION, &[&args[..], &["--dry-run"]].concat());
                assert!(shown.code == 0 && shown.out.ends_with("이 PC 의 기록만 맞춘다\n"), "{case}: {shown:?}");
            }
            let followed = lab.pm_at(&other, PM_SESSION, &args);
            assert!(followed.code == 0 && followed.out.ends_with("이 PC 의 기록을 맞췄다\n"), "{case}: {followed:?}");
            assert_eq!(work_at(&other), expected, "{case}");
            assert_eq!(lab.slots.git(&lab.board_remote(), &["rev-list", "--count", "main"]), commits, "{case}: 공유 기록은 그대로다");
            // 그 PC 에서 그 세션이 새 번호로 이어 간다.
            assert_eq!(lab.pm_at(&other, &developer, &["session", "inbox"]).code, 0, "{case}");
            if tag == "follow-shift" {
                for home in [&lab.home, &other] {
                    let again = lab.pm_at(home, PM_SESSION, &args);
                    assert!(again.code == 0 && again.out.ends_with("바꿀 것이 없다\n"), "{case}: {again:?}");
                    assert_eq!(work_at(home), expected, "{case}");
                }
            } else {
                // 맞춘 PC 에서 다시 부르면 되돌리는 맞바꾸기다. 다른 PC 는 같은 명령으로 또 따라간다.
                let back = lab.pm_at(&lab.home, PM_SESSION, &args);
                assert!(back.code == 0 && back.out.starts_with("바꾼 것\n"), "{case}: {back:?}");
                let followed = lab.pm_at(&other, PM_SESSION, &args);
                assert!(followed.code == 0 && followed.out.ends_with("이 PC 의 기록을 맞췄다\n"), "{case}: {followed:?}");
                for home in [&lab.home, &other] {
                    assert_eq!(work_at(home).0, [("T-0001".to_string(), "T-0001/01-developer.md".to_string()), ("T-0002".to_string(), "T-0002/01-developer.md".to_string())], "{case}");
                }
            }
        }
    }
}

/// task 의 이름이 옵션의 이름과 같아도 값의 자리만 고친다.
#[test]
fn only_the_value_of_an_option_is_corrected() {
    let lab = SessionLab::new("old-value");
    lab.pm(None, &["config", "task", "new", "task"]).ok();
    lab.open_pm();
    assert_eq!(lab.rename(&["config", "task", "rename", "task", "doc"]).code, 0);
    read(&lab, &["board", "list", "--task=task"], "task 는 doc 로 바뀌었다\n");
    let refused = lab.pm(Some(PM_SESSION), &["board", "claim", "T-0001", "--task=task"]).exits(1);
    assert!(refused.contains("board claim T-0001 --task=doc`"), "{refused}");
}
