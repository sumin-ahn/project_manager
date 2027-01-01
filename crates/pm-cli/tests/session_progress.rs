//! `pm session list --json` 의 `progress` — 내가 할 것, 일마다의 단계와 차례.

use crate::session_support::{write, SessionLab, CLUSTER, PM_SESSION, SLOT, TASK};
use pm_core::worktree_records::Waiting;
use pm_infra::pool_store::edit_records;
use pm_infra::session_store::write_seen;
use pm_pycompat::pyjson::{loads, JValue};

/// 앞 세션이 다 하지 않고 쉴 때 지켜보는 프로세스가 적는 표시.
const IDLE_NOTICE: &str = "idle";
const APPROVAL_NOTICE: &str = "approval";
const PM_RESTS: &str = "PM 이 쉬고 있고 도는 일이 없다";
const WINDOW: &str = "99990000-0000-4000-8000-00000000000b";

pub fn progress(lab: &SessionLab, session: Option<&str>) -> JValue {
    loads(&lab.pm(session, &["session", "list", "--json"]).ok()).unwrap().get("progress").unwrap().clone()
}

fn string(row: &JValue, key: &str) -> String {
    row.get(key).and_then(JValue::as_str).unwrap_or_default().to_string()
}

fn rows<'v>(value: &'v JValue, key: &str) -> &'v [JValue] {
    match value.get(key) {
        Some(JValue::Arr(rows)) => rows,
        other => panic!("{key} {other:?}"),
    }
}

/// 일 하나. `now` 는 분을 뺀 글이고 `step` 은 지금 단계의 글이다.
#[derive(Debug)]
pub struct Work {
    pub id: String,
    pub title: String,
    pub turn: String,
    pub now: String,
    pub step: String,
    pub begun: bool,
}

/// ` (3분)` 을 뺀다.
fn without_minutes(text: &str) -> String {
    let Some((head, tail)) = text.split_once("분)") else { return text.to_string() };
    format!("{}{tail}", head.trim_end_matches(|ch: char| ch.is_ascii_digit()).trim_end_matches(" ("))
}

pub fn works(progress: &JValue) -> Vec<Work> {
    let work = |row: &JValue| Work {
        id: string(row, "id"),
        title: string(row, "title"),
        turn: string(row, "turn"),
        now: without_minutes(&string(row, "now")),
        step: rows(row, "steps").iter().find(|step| string(step, "state") == "now").map(|step| string(step, "text")).unwrap_or_default(),
        begun: row.get("begun") == Some(&JValue::Bool(true)),
    };
    rows(progress, "works").iter().map(work).collect()
}

/// (제목, 글, 여는 명령이 있는가).
fn todo(progress: &JValue) -> Vec<(String, String, bool)> {
    rows(progress, "todo").iter().map(|row| (string(row, "title"), string(row, "text"), row.get("command") != Some(&JValue::Null))).collect()
}

/// 내가 할 것이 쉬는 PM 하나인가.
fn rests_only(lab: &SessionLab, session: &str) -> bool {
    let todo = todo(&progress(lab, Some(session)));
    assert!(todo.len() <= 1, "{todo:?}");
    todo.first().is_some_and(|(title, text, _)| title == "PM" && text.starts_with(PM_RESTS))
}

fn mark(lab: &SessionLab, name: &str, notice: &str) {
    edit_records(&lab.engine_home(), |records| {
        records.named_mut(TASK, name).unwrap().work.iter_mut().for_each(|work| work.notice = Some(notice.into()));
        Ok(())
    })
    .unwrap();
}

fn notes(progress: &JValue) -> Vec<String> {
    rows(progress, "notes").iter().map(|note| note.as_str().unwrap().to_string()).collect()
}

/// 쉬는 PM 은 시작한 일이 남고 도는 것이 없을 때만 내가 할 것이다. 일하는 PM 은 아무것도 내지 않는다.
#[test]
fn an_idle_pm_is_mine_only_with_work_left() {
    let lab = SessionLab::opened("claude", "progress-pm");
    lab.set_status(PM_SESSION, Some("idle"));
    write_seen(&lab.engine_home(), PM_SESSION, None, None, None).unwrap();
    let now = progress(&lab, Some(PM_SESSION));
    assert!(todo(&now).is_empty() && notes(&now) == ["PM 이 쉬고 있다(마지막 움직임 방금). PM 이 물은 것이 있으면 그 창에 있다"], "{now:?}");
    assert!(works(&now).iter().all(|work| !work.begun && work.turn == "pm"), "{now:?}");

    let developer = lab.assigned("developer", "T-0001");
    lab.fill_round(&developer, "T-0001/01-developer.md", "한 일");
    let now = progress(&lab, Some(PM_SESSION));
    assert!(todo(&now).is_empty() && notes(&now).is_empty(), "맡긴 일이 돈다: {now:?}");
    let work = works(&now).remove(0);
    assert_eq!((work.step.as_str(), work.now.as_str(), work.turn.as_str(), work.begun), ("구현 중", "developer 가 하는 중, PM 차례: 구현 맡기기", "working", true));

    // 맡긴 일이 멈췄고 PM 이 알림까지 읽은 뒤에 쉰다. 멈춘 세션은 PM 의 일이라 내가 할 것이 아니다.
    lab.set_status(&developer, None);
    let now = progress(&lab, Some(PM_SESSION));
    assert_eq!(todo(&now).iter().map(|(title, _, _)| title.as_str()).collect::<Vec<_>>(), ["PM"]);
    let (_, text, command) = todo(&now).remove(0);
    assert!(text.starts_with("PM 이 쉬고 있고 도는 일이 없다(마지막 움직임 ") && text.ends_with("). PM 창에서 답하거나 이어 가라고 한다") && !command, "{text}");
    let work = works(&now).remove(0);
    assert_eq!((work.step.as_str(), work.now.as_str(), work.turn.as_str()), ("구현 멈춤", "멈춤: developer. 세션이 닫혔다", "stuck"));

    lab.set_status(PM_SESSION, Some("busy"));
    assert!(todo(&progress(&lab, Some(PM_SESSION))).is_empty(), "일하는 PM");
    lab.set_status(PM_SESSION, None);
    let now = progress(&lab, None);
    assert_eq!(todo(&now), [("PM".to_string(), "PM 창이 닫혔다. 다시 열고 이어 가라고 한다".to_string(), true)]);
    assert!(works(&now)[0].now.ends_with("세션이 닫혔다 (PM 창이 닫혀 있음)"), "{now:?}");
    // 넘기고 닫은 PM 은 남은 일이 있어도 세지 않는다.
    lab.shell(PM_SESSION, &format!("pm handoff --task {TASK} --user-ack {TASK} '다음'")).ok();
    let now = progress(&lab, None);
    assert!(todo(&now).is_empty(), "{now:?}");
    let _ = lab.shell(&developer, "pm session send pm '막혔다'");
    assert_eq!(todo(&progress(&lab, None)), [("PM".to_string(), "PM 에게 온 메시지가 있다. PM 을 새로 연다".to_string(), false)]);
}

/// 허용을 기다리는 세션의 일이 맨 위다. `pm` 이 띄운 세션만 여는 명령을 준다.
#[test]
fn a_session_waiting_for_the_user_comes_first() {
    let lab = SessionLab::opened("claude", "progress-ask");
    lab.set_status(PM_SESSION, Some("waiting"));
    let second = lab.board().join("tickets/claimed/T-0005-x.md");
    write(&second, &std::fs::read_to_string(lab.board().join("tickets/claimed/T-0001-x.md")).unwrap().replace("T-0001", "T-0005").replace(CLUSTER, "C-refund"));
    write(&lab.board().join("tickets/clusters/C-refund.md"), "---\nid: C-refund\ntickets:\n- T-0005\nbranch: task/refund\n---\n");
    let developer = lab.assigned("developer", "T-0002");
    lab.set_status(&developer, Some("waiting"));
    let now = progress(&lab, Some(PM_SESSION));
    let title = works(&now)[0].title.clone();
    assert_eq!(todo(&now), [
        ("PM".to_string(), "PM 이 허용이나 답을 기다린다. 그 창에서 정한다".to_string(), false),
        (title, "developer 가 허용을 기다린다. 창을 열어 정한다".to_string(), true),
    ]);
    let all = works(&now);
    assert_eq!((all.len(), all[0].id.as_str(), all[0].turn.as_str(), all[0].now.as_str()), (2, CLUSTER, "user", "내 차례: 허용 정하기 (developer)"));
    assert_eq!((all[1].id.as_str(), all[1].turn.as_str()), ("C-refund", "pm"));

    // 사용자가 연 역할 창이 닫히면 다시 여는 것도 내가 한다.
    lab.shell(PM_SESSION, "pm session end developer --force").ok();
    lab.set_status(WINDOW, Some("idle"));
    lab.shell(WINDOW, "pm session join developer --task main").ok();
    let _ = lab.shell(PM_SESSION, "pm session assign developer T-0001 '글'");
    let unread = todo(&progress(&lab, None)).pop().unwrap();
    assert!(unread.1 == "developer 가 읽지 않은 메시지가 있다. 그 창에 아무 말이나 하면 이어진다" && !unread.2, "{unread:?}");
    lab.set_status(WINDOW, None);
    let closed = todo(&progress(&lab, None)).pop().unwrap();
    assert!(closed.1 == "developer 창이 닫혔다. 다시 열고 pm session join developer --task main 을 실행한다" && closed.2, "{closed:?}");
}

/// 상태를 묻지 못하는 PM 은 모른다고 적는다. task 가 여럿이면 PM 에 task 를 붙인다. 읽지 못하는 티켓 하나는 나머지를 가리지 않는다.
#[test]
fn what_is_not_known_is_said() {
    let lab = SessionLab::opened("codex", "progress-unknown");
    write(&lab.board().join("tickets/claimed/T-0009-broken.md"), "머리말이 없다\n");
    let now = progress(&lab, None);
    let notes = notes(&now);
    assert!(notes.len() == 2 && notes[0].contains("T-0009-broken.md 를 읽을 수 없다") && notes[1].starts_with("PM 이 답을 기다리는지 알 수 없다") && notes[1].ends_with(". 사용자가 띄운 Codex 는 상태를 묻는 방법이 없다"), "{notes:?}");
    assert!(todo(&now).is_empty() && !works(&now).is_empty(), "{now:?}");

    let lab = SessionLab::opened("claude", "progress-tasks");
    lab.pm(None, &["config", "task", "new", "billing"]).ok();
    lab.set_status(PM_SESSION, Some("waiting"));
    assert_eq!(todo(&progress(&lab, None))[0].0, "PM (main)");
}

/// PM 이 혼자 하는 일. 직접 고치는 티켓은 고치기 전, 고치는 중, 낸 뒤가 다르고, 티켓 없이 고치는 파일과 묶음이 없는 티켓도 보인다.
#[test]
fn work_without_a_cluster_or_a_session_is_shown() {
    let lab = SessionLab::new("progress-alone");
    lab.ticket("T-0001", "pm-direct", "n/a");
    lab.cluster(&["T-0001"]);
    let loose = lab.board().join("tickets/claimed/T-0002-x.md");
    write(&loose, &std::fs::read_to_string(&loose).unwrap().replace(&format!("cluster: {CLUSTER}\n"), ""));
    lab.commit_board("직접 고치는 티켓");
    lab.open_pm();
    lab.set_status(PM_SESSION, Some("busy"));
    let of = |id: &str| works(&progress(&lab, Some(PM_SESSION))).into_iter().find(|work| work.id == id);
    let now = of(CLUSTER).unwrap();
    assert_eq!((now.step.as_str(), now.now.as_str(), now.begun), ("구현 차례", "PM 차례: 직접 고치기", false));
    lab.edit(PM_SESSION, &lab.slot().join("a/x.txt"), "고침\n").ok();
    let now = of(CLUSTER).unwrap();
    assert_eq!((now.step.as_str(), now.now.as_str(), now.begun), ("구현 중", "PM 이 직접 고치는 중", true));
    for (status, expected) in [("idle", "PM 이 직접 고치던 중"), ("waiting", "PM 이 직접 고치는 중")] {
        lab.set_status(PM_SESSION, Some(status));
        assert_eq!(of(CLUSTER).unwrap().now, expected);
    }
    lab.set_status(PM_SESSION, None);
    let closed = of(CLUSTER).unwrap();
    assert_eq!((closed.step.as_str(), closed.now.as_str(), closed.turn.as_str()), ("구현 차례", "PM 이 직접 고치던 중 (PM 창이 닫혀 있음)", "pm"));
    lab.set_status(PM_SESSION, Some("busy"));
    assert!(of("pm-main").is_none(), "묶음의 작업 폴더에서 고치는 것은 그 일의 줄에 있다");
    lab.shell(PM_SESSION, "pm session submit T-0001 'PM 이 고침'").ok();
    assert_eq!(of(CLUSTER).unwrap().now, "PM 차례: 종결");

    let status = lab.home.join(".project_manager/wiki/status.md");
    lab.edit(PM_SESSION, &status, "고침\n").ok();
    assert_eq!(of("pm-main").map(|work| (work.title, work.now, work.step)), Some(("PM 이 티켓 없이 고치는 것".into(), "PM 이 고치는 중 (파일 1개)".into(), String::new())));
    lab.set_status(PM_SESSION, Some("idle"));
    assert_eq!(of("pm-main").map(|work| (work.now, work.turn)), Some(("PM 이 고치던 중 (파일 1개)".into(), "pm".into())));

    // 묶음이 없는 티켓은 시작하지 않은 일이다. 티켓이 하나도 없으면 비어 있다.
    let all = works(&progress(&lab, Some(PM_SESSION)));
    let alone: Vec<_> = all.iter().filter(|work| work.id.contains("T-0002")).collect();
    assert!(alone.len() == 1 && alone[0].now == "PM 차례: 묶음 만들기" && !alone[0].begun && alone[0].step.is_empty(), "{all:?}");
    for entry in std::fs::read_dir(lab.board().join("tickets/claimed")).unwrap() {
        std::fs::remove_file(entry.unwrap().path()).unwrap();
    }
    assert!(works(&progress(&lab, Some(PM_SESSION))).iter().all(|work| work.id == "pm-main"));
}

/// 배운 점을 적는 일처럼 티켓이 없는 열린 일도 한 줄이다. 물음에 답하는 앞 대화는 일도 아니고 내가 할 것도 아니다.
#[test]
fn other_open_work_is_a_line_and_a_previous_conversation_is_not() {
    let (lab, next) = SessionLab::handed("claude", "progress-other");
    lab.set_status(&next, Some("busy"));
    let before = progress(&lab, Some(&next));
    lab.shell(&next, "pm session send prev:pm '물음'").ok();
    for status in ["busy", "waiting", "idle"] {
        lab.set_status(PM_SESSION, Some(status));
        assert!(lab.pm(Some(&next), &["session", "list", "--json"]).ok().contains("\"prev:pm\""));
        assert_eq!(progress(&lab, Some(&next)), before, "{status}");
    }
    lab.shell(&next, "pm session assign developer T-0001 '글'").ok();
    let session = lab.launched();
    lab.join(&session);
    edit_records(&lab.engine_home(), |records| {
        let row = records.named_mut(TASK, "developer").unwrap();
        let first = &mut row.work[0];
        (first.ticket, first.cluster, first.doc) = (None, None, Some(".project_manager/wiki/domain/shop/order.md".into()));
        Ok(())
    })
    .unwrap();
    let id = lab.row("developer").id;
    let now = progress(&lab, Some(&next));
    let line = works(&now).pop().unwrap();
    assert!(line.id == format!("session-{id}") && works(&now).len() > 1, "{now:?}");
    assert_eq!((line.title.as_str(), line.now.as_str(), line.begun), ("문서 정리 (order.md)", "developer 가 하는 중", true));
    lab.set_status(&session, Some("waiting"));
    let now = progress(&lab, Some(&next));
    assert_eq!(todo(&now)[0].0, "문서 정리 (order.md)");
    assert_eq!(works(&now)[0].id, line.id, "내 차례인 일이 맨 위로 온다");
}

/// 넘긴 PM 이 고치던 티켓과 턴이 오류로 끝난 PM 이 고치던 파일은 고치는 중이 아니다. 사용자가 연 세션의 오류는 내가 할 것이다.
#[test]
fn a_pm_that_stopped_is_not_working() {
    let lab = SessionLab::one_ticket("claude", "progress-handed");
    lab.set_status(PM_SESSION, Some("busy"));
    lab.edit(PM_SESSION, &lab.slot().join("a/x.txt"), "고침\n").ok();
    let first = || works(&progress(&lab, None)).remove(0).now;
    assert_eq!(first(), "PM 이 직접 고치는 중");
    lab.shell(PM_SESSION, &format!("pm handoff --task {TASK} --user-ack {TASK} '다음'")).ok();
    assert_eq!(first(), "PM 이 직접 고치던 중 (PM 창이 닫혀 있음)");

    let lab = SessionLab::opened("opencode", "progress-failed");
    let pm = lab.pm_session;
    lab.edit(pm, &lab.home.join(".project_manager/wiki/status.md"), "고침\n").ok();
    for (status, expected) in [("busy", "PM 이 고치는 중 (파일 1개)"), ("failed", "PM 이 고치던 중 (파일 1개)")] {
        lab.set_status(pm, Some(status));
        let now = progress(&lab, Some(pm));
        assert_eq!(works(&now).pop().unwrap().now, expected);
        assert_eq!(todo(&now).iter().map(|(_, text, _)| text.as_str()).collect::<Vec<_>>(), if status == "failed" { vec!["PM 의 턴이 오류로 끝났다. 그 창에서 이어 간다"] } else { vec![] });
    }
}

/// 답이나 시험을 기다리는 PM 은 내가 할 것이 아니고, 기다리던 것이 끝났는데도 쉬면 그때 센다.
#[test]
fn a_pm_waiting_for_something_known_is_not_mine() {
    let (lab, next) = SessionLab::handed("claude", "progress-answer");
    lab.shell(&next, "pm session assign developer T-0001 '글'").ok();
    let developer = lab.launched();
    lab.join(&developer);
    lab.set_status(&developer, None);
    lab.set_status(&next, Some("idle"));
    assert!(rests_only(&lab, &next));
    lab.shell(&next, "pm session send prev:pm '물음'").ok();
    assert!(!rests_only(&lab, &next));
    assert!(works(&progress(&lab, Some(&next)))[0].now.ends_with(" (PM 이 앞 대화의 답을 기다림)"));
    lab.shell(&next, "pm session end prev:pm --force").ok();
    lab.shell(&next, "pm session inbox").ok();
    assert!(rests_only(&lab, &next));

    // 구현을 낸 일의 리뷰 앞에 전체 시험이 돈다.
    let (lab, developer) = SessionLab::submitted("progress-tests");
    lab.set_status(PM_SESSION, Some("idle"));
    lab.set_status(&developer, Some("idle"));
    lab.shell(PM_SESSION, "pm session inbox").ok();
    assert!(rests_only(&lab, PM_SESSION));
    edit_records(&lab.engine_home(), |records| {
        let waiting = Waiting { cluster: CLUSTER.into(), name: "code-reviewer".into(), text: "글".into(), harness: None, model: None, new: false, since: "2026-12-25T00:00:00+09:00".into() };
        records.leases.iter_mut().find(|lease| lease.slot == SLOT).unwrap().waiting.push(waiting);
        Ok(())
    })
    .unwrap();
    assert!(!rests_only(&lab, PM_SESSION));
}

/// 앞의 표시가 남아 있어도 지금 일하거나 허용을 기다리는 세션은 멈춘 것이 아니다. 오래 움직임이 없는 것은 일하는 중이어도 멈춤이다.
#[test]
fn an_old_mark_does_not_stop_a_session() {
    let (lab, developer) = SessionLab::developing("claude", "progress-marks");
    lab.fill_round(&developer, "T-0001/01-developer.md", "한 일");
    lab.set_status(PM_SESSION, Some("idle"));
    let turn = || works(&progress(&lab, Some(PM_SESSION))).remove(0).turn;
    for (notice, status, expected, pm) in [(IDLE_NOTICE, "idle", "stuck", true), (IDLE_NOTICE, "busy", "working", false), ("stalled", "busy", "stuck", true), (APPROVAL_NOTICE, "waiting", "user", false)] {
        mark(&lab, "developer", notice);
        lab.set_status(&developer, Some(status));
        assert_eq!((turn().as_str(), rests_only(&lab, PM_SESSION)), (expected, pm), "{notice} {status}");
    }
    assert_eq!(todo(&progress(&lab, Some(PM_SESSION)))[0].1, "developer 가 허용을 기다린다. 창을 열어 정한다");
}

/// 조사만 도는 티켓은 PM 도 이어서 구현을 맡길 수 있다.
#[test]
fn research_does_not_hide_the_next_work() {
    let lab = SessionLab::opened("claude", "progress-research");
    lab.assigned("researcher", "T-0001");
    let work = works(&progress(&lab, Some(PM_SESSION))).remove(0);
    assert_eq!((work.step.as_str(), work.now.as_str(), work.turn.as_str()), ("구현 차례", "researcher 가 조사하는 중, PM 차례: 구현 맡기기", "working"));
}

/// 진행하던 일의 티켓을 모두 막아도 일은 남는다. 할 일의 줄은 없다. 일의 목록을 통째로 읽지 못하면 일이 없다고 하지 않는다.
#[test]
fn held_back_and_unread_work_does_not_vanish() {
    let (lab, _) = SessionLab::submitted("progress-blocked");
    lab.set_status(PM_SESSION, Some("busy"));
    // 둘째 티켓은 묶음이 없고 시작하지 않았다.
    let loose = lab.board().join("tickets/claimed/T-0002-x.md");
    write(&loose, &std::fs::read_to_string(&loose).unwrap().replace(&format!("cluster: {CLUSTER}\n"), ""));
    for id in ["T-0001", "T-0002"] {
        lab.shell(PM_SESSION, &format!("pm board block {id} --reason '사용자의 결정을 기다림'")).ok();
    }
    let now = progress(&lab, Some(PM_SESSION));
    let work = works(&now).remove(0);
    assert_eq!((work.id.as_str(), work.now.as_str(), work.begun, notes(&now).len()), (CLUSTER, "PM 이 정할 차례", true, 0));
    let alone = works(&now).pop().unwrap();
    assert!(alone.id.contains("T-0002") && alone.now == "PM 이 정할 차례" && !alone.begun, "{alone:?}");
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    assert!(!shown.contains("T-0001") && !shown.contains("T-0002") && !shown.contains(CLUSTER), "{shown}");

    lab.shell(PM_SESSION, "pm session inbox").ok();
    lab.set_status(PM_SESSION, Some("idle"));
    std::fs::write(lab.slots.areas(), b"\xff\xfe").unwrap();
    let now = progress(&lab, Some(PM_SESSION));
    let work = works(&now).remove(0);
    assert_eq!((work.title.as_str(), work.now.as_str(), work.turn.as_str(), work.begun), ("일의 목록을 읽지 못함", "멈춤: PM 이 기록을 확인해야 함", "stuck", true));
    assert!(notes(&now)[0].contains("utf-8") && rests_only(&lab, PM_SESSION), "{now:?}");
}
