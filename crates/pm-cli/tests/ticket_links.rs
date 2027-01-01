//! 티켓이 가리키는 것과 가리켜지는 것(T-1210).

use crate::board_edit::{commands, done, lab, put, ticket, typed};
use crate::session_support::{PM_SESSION, TASK};
use pm_pycompat::pyjson::{loads, JValue};

fn texts<'a>(value: &'a JValue, key: &str) -> Vec<&'a str> {
    let JValue::Arr(items) = value else { panic!("{value:?}") };
    items.iter().map(|item| item.get(key).unwrap().as_str().unwrap()).collect()
}

/// 칸의 이름. 안에 객체가 든 칸은 그 이름까지다.
fn shape(value: &JValue) -> Vec<String> {
    match value {
        JValue::Obj(pairs) => pairs.iter().flat_map(|(key, value)| std::iter::once(key.clone()).chain(shape(value))).collect(),
        JValue::Arr(items) => items.first().map(shape).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// 한 티켓에서 두 방향을 본다. 지난 번호로 적은 곳도 든다.
#[test]
fn a_ticket_shows_both_directions() {
    let lab = lab("links-show");
    let path = lab.board().join("tickets/open/T-0004-x.md");
    std::fs::write(&path, std::fs::read_to_string(&path).unwrap() + "[[T-0006]] 과 T-0007 을 본다. T-0007 은 뒤다.\n").unwrap();
    lab.commit_board("링크");
    assert_eq!(lab.rename(&["board", "reid", "T-0006=T-0106"]).code, 0);
    // 번호를 바꾼 뒤에 지난 번호로 적은 글.
    lab.doc("later", "title: 나중\ntype: guide\n", "앞 줄\n[[T-0006]] 이 먼저다. T-0006 뒤에\n");

    let shown = lab.pm(None, &["board", "show", "T-0004"]).ok();
    assert!(shown.contains("-- T-0004 (open/) --\n이 티켓을 기다리는 티켓: T-0005 (open) 다섯째\n\n---\n") && !shown.contains("적은 파일"), "{shown}");
    assert!(lab.pm(None, &["board", "show", "T-0005"]).ok().contains("먼저 끝낼 티켓: T-0004 (open) 넷째\n"));
    assert!(lab.pm(None, &["board", "show", "T-0001"]).ok().contains("묶음 C-coupon: T-0001, T-0002\n"));
    let shown = lab.pm(None, &["board", "show", "T-0004", "--links"]).ok();
    assert!(shown.contains("이 티켓이 적은 티켓 3\n  T-0106 (open) 여섯째\n  T-0007 (open) 일곱째\n  T-0003 (open) 정산 내려받끼\n"), "{shown}");
    let shown = lab.pm(None, &["board", "show", "T-0106", "--links"]).ok();
    assert!(shown.contains("이 티켓을 적은 파일 2 (티켓 1, 그 밖의 문서 1)\n"), "{shown}");
    assert!(shown.contains("  .project_manager/wiki/domain/later.md:7 (모두 2곳)  [[T-0006]] 이 먼저다. T-0006 뒤에\n") || shown.contains("later.md:") && shown.contains("(모두 2곳)  [[T-0006]] 이 먼저다"), "{shown}");
    // 지난 번호의 링크는 끊긴 것이 아니다.
    let lint = lab.pm(None, &["board", "lint"]).run.unwrap();
    assert!(!lint.out.contains("T-0006"), "{}", lint.out);
}

/// 끊긴 선행에는 그대로 칠 명령이 있다.
#[test]
fn a_broken_link_names_its_fix() {
    let lab = lab("links-broken");
    let path = lab.board().join("tickets/open/T-0006-x.md");
    std::fs::write(&path, std::fs::read_to_string(&path).unwrap().replace("depends_on: []", "depends_on: [T-0999, T-0007]")).unwrap();
    lab.doc("bad", "title: 끊김\ntype: guide\n", "[[T-0998]]\n");
    lab.commit_board("끊김");
    let lint = lab.pm(None, &["board", "lint"]).run.unwrap();
    assert!(lint.out.contains("고치기: 끊긴 `[[ ]]` 는 적은 파일을 고친 뒤 `pm session submit '<제목>'`\n"), "{}", lint.out);
    let fix = commands(&lint.out).into_iter().find(|command| command.starts_with("pm board edit")).unwrap();
    assert_eq!(fix, "pm board edit T-0006 --depends -T-0999");
    lab.pm(Some(PM_SESSION), &["board", "edit", "T-0006", "--cluster", "C-coupon"]).ok();
    // 잡을 때의 까닭도 같은 명령이다.
    let claim = ["board", "claim", "T-0006", "--task", TASK];
    let run = lab.pm(Some(PM_SESSION), &claim).run.unwrap();
    assert!(run.code == 1 && run.err.contains(&format!("T-0999 티켓이 없다. 빼기: `{fix}`")), "{run:?}");
    assert_eq!(typed(&lab, &fix).code, 0);
    let moved = lab.board().join("tickets/discarded/T-0007-x.md");
    let text = ticket(&lab, "T-0007").replace("status: open", "status: discarded");
    std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
    std::fs::write(&moved, text).unwrap();
    std::fs::remove_file(lab.board().join("tickets/open/T-0007-x.md")).unwrap();
    lab.commit_board("손으로 버림");
    let run = lab.pm(Some(PM_SESSION), &claim).run.unwrap();
    assert!(run.err.contains("T-0007 는 버린 티켓이다. 빼기: `pm board edit T-0006 --depends -T-0007`"), "{run:?}");
    assert_eq!(typed(&lab, "pm board edit T-0006 --depends -T-0007").code, 0);
    lab.pm(Some(PM_SESSION), &claim).ok();
}

/// log 와 결정 기록의 끊긴 `[[ ]]` 는 그 글을 바로 고치는 명령이 나오고, 맞는 글을 넣어 치면 문제가 없어진다.
#[test]
fn a_broken_link_in_a_record_is_fixed_by_the_shown_command() {
    let lab = lab("links-records");
    let wiki = lab.home.join(".project_manager/wiki");
    crate::session_support::write(&wiki.join("decisions/README.md"), crate::adr_fix::INDEX);
    crate::session_support::write(&wiki.join("decisions/0001-first.md"), &crate::adr_fix::record(1, "첫 결정", "status: accepted\n", "[[T-0998]] 을 본다"));
    for args in [&["add", "-A"][..], &["commit", "-qm", "기록"], &["push", "-q"]] {
        lab.slots.git(&lab.home, args);
    }
    lab.pm(Some(PM_SESSION), &["log", "add", "note", "끊김", "[[T-0999]] 를 끝냈다"]).ok();
    let lint = lab.pm(None, &["board", "lint"]).run.unwrap().out;
    let fixes: Vec<String> = commands(&lint).into_iter().filter(|command| command.starts_with("pm adr edit") || command.starts_with("pm log edit")).collect();
    assert_eq!(fixes, ["pm adr edit 0001 '[[T-0998]]' '<맞는 글>'", "pm log edit '[[T-0999]]' '<맞는 글>'"], "{lint}");
    for fix in fixes {
        let run = typed(&lab, &fix.replace("<맞는 글>", "[[T-0003]]"));
        assert_eq!(run.code, 0, "{run:?}");
    }
    let lint = lab.pm(None, &["board", "lint"]).run.unwrap().out;
    assert!(!lint.contains("T-0998") && !lint.contains("T-0999"), "{lint}");
}

/// 앱이 읽는 JSON. 표준 출력은 그 한 줄뿐이고, 안내는 표준 오류다.
#[test]
fn json_has_one_line_and_every_field() {
    let lab = lab("links-json");
    done(&lab, &["board", "discard", "T-0006", "--into", "T-0003", "--reason", "같은 일"]);
    assert_eq!(lab.rename(&["board", "reid", "T-0004=T-0104"]).code, 0);
    let read = |args: &[&str]| {
        let run = lab.pm(None, args).run.unwrap();
        assert_eq!((run.code, run.out.lines().count()), (0, 1), "{run:?}");
        (loads(run.out.trim_end()).unwrap(), run.err)
    };
    let (list, err) = read(&["board", "list", "--all", "--json"]);
    assert_eq!(err, "");
    let tickets = list.get("tickets").unwrap();
    assert_eq!(texts(tickets, "id"), ["T-0003", "T-0005", "T-0007", "T-0104", "T-0001", "T-0002"]);
    let JValue::Arr(rows) = tickets else { panic!() };
    let keys = |value: &JValue| -> Vec<String> { let JValue::Obj(fields) = value else { panic!() }; fields.iter().map(|(key, _)| key.clone()).collect() };
    let fields = ["id", "title", "status", "task", "user", "cluster", "depends_on", "touches", "tags", "tier", "design", "estimate", "created", "formerly", "ended"];
    assert_eq!(keys(&rows[0]), fields);
    assert_eq!((rows[4].get("task").unwrap().as_str(), rows[4].get("user").unwrap().as_str(), rows[4].get("cluster").unwrap().as_str()), (Some(TASK), Some("t@t"), Some("C-coupon")));
    let sample = |text: &str| loads(text).unwrap();
    let list_sample = sample(include_str!("../../../manager-rs/crates/pm-manager-model/tests/fixtures/ticket-list.sample.json"));
    assert_eq!(shape(&list), shape(&list_sample), "관리자 앱의 시험 자료와 다르다");
    let (all, _) = read(&["board", "list", "--all", "--json", "--status", "all"]);
    assert!(texts(all.get("tickets").unwrap(), "id").contains(&"T-0006"));
    let (gone, _) = read(&["board", "list", "--all", "--status", "discarded", "--json"]);
    assert_eq!(texts(gone.get("tickets").unwrap(), "ended"), ["같은 일 (T-0003 에 합침)"]);

    let (shown, err) = read(&["board", "show", "T-0004", "--json"]);
    assert!(err.contains("T-0004 는 T-0104 로 바뀌었다"), "{err}");
    assert_eq!(keys(&shown), [&["schema"], &fields[..], &["path", "body", "waits_for", "waited_by", "taken_by", "cluster_members", "links_to", "links_from"]].concat());
    assert_eq!((texts(shown.get("waited_by").unwrap(), "id"), shown.get("links_to")), (vec!["T-0005"], Some(&JValue::Null)));
    let (shown, _) = read(&["board", "show", "T-0006", "--json", "--links"]);
    assert_eq!(texts(shown.get("taken_by").unwrap(), "id"), ["T-0003"]);
    let (shown, _) = read(&["board", "show", "T-0003", "--json", "--links"]);
    assert_eq!(texts(shown.get("links_from").unwrap(), "path"), [".project_manager/board/tickets/discarded/T-0006-x.md", ".project_manager/board/tickets/rounds/T-0104/01-developer.md", ".project_manager/wiki/domain/guide.md"]);
    let detail = sample(include_str!("../../../manager-rs/crates/pm-manager-model/tests/fixtures/ticket.sample.json"));
    assert_eq!(keys(&shown), keys(&detail), "관리자 앱의 시험 자료와 다르다");
    for key in ["links_from", "links_to", "waits_for", "waited_by", "taken_by"] {
        let want = if key == "links_from" { "links_from" } else { "waits_for" };
        let JValue::Arr(items) = shown.get(key).unwrap() else { panic!("{key}") };
        assert!(items.is_empty() || shape(shown.get(key).unwrap()) == shape(detail.get(want).unwrap()), "{key}");
    }
}

/// 숫자만 적으면 프리픽스를 가리지 않고, 전에 쓰던 번호로도 찾는다. 여럿이면 모두 보인다.
#[test]
fn a_bare_number_finds_every_ticket() {
    let lab = lab("links-number");
    done(&lab, &["board", "prefix", "set", "pay", "T-0003", "T-0004", "--user-ack", "pay"]);
    done(&lab, &["board", "prefix", "set", "ops", "T-0005", "--user-ack", "ops"]);
    let show = |args: &[&str]| lab.pm(None, &[&["board", "show"], args].concat()).run.unwrap();
    for given in ["4", "0004"] {
        let run = show(&[given]);
        assert!(run.code == 0 && run.out.contains("-- T-pay-0002 (open/) --\n"), "{run:?}");
    }
    let run = show(&["1"]);
    let rows = run.out.split_once("(PM 홈)\n").expect("읽은 저장소의 줄").1;
    assert_eq!((run.code, rows), (0, "T-ops-0001 (open) 다섯째\nT-pay-0001 (open) 정산 내려받끼\nT-0001 (claimed) 쿠폰 칸 T-0001\n하나를 보려면: `pm board show T-0001`\n"));
    assert_eq!(typed(&lab, &commands(&run.out)[0]).code, 0);
    let json = show(&["1", "--json"]);
    assert_eq!((json.code, json.out.as_str(), json.err.as_str()), (1, "", rows));
    assert!(show(&["6", "--json"]).out.contains("\"id\": \"T-0006\""));
    assert_eq!(show(&["999"]).code, 2);
    // 제목이 숫자로 끝나는 티켓도 제 번호로 찾고, 적은 곳도 그 번호로 모은다.
    put(&lab, "open", "T-0008-phase-2", "phase 2", "depends_on: []\n");
    put(&lab, "open", "T-0009-x", "T-0008 뒤에", "depends_on: []\n");
    let run = show(&["8"]);
    assert!(run.code == 0 && run.out.contains("-- T-0008 (open/) --\n"), "{run:?}");
    assert!(!show(&["2"]).out.contains("phase"));
    let run = show(&["T-0008", "--links"]);
    assert!(run.code == 0 && run.out.contains("T-0009-x.md") && !run.out.contains("T-0008-phase-2.md:"), "{run:?}");
}
