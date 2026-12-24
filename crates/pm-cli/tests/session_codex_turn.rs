//! 진짜로 뜬 지켜보는 프로세스가 돌리는 Codex 의 턴(AT-012). 하네스만 가짜다.

use crate::session_support::{Launched, SessionLab, TASK};
use std::path::PathBuf;

/// 지켜보는 프로세스가 뜨는 홈.
pub(crate) fn lab(harness: &str, tag: &str) -> (SessionLab, String) {
    let mut lab = SessionLab::of(harness, tag);
    lab.allow_watchers();
    let pm = lab.open_pm();
    (lab, pm)
}

/// `launches` 의 차례(1부터)와 함께 본 턴들. 창에 보낸 줄(`queue`)은 턴이 아니다.
pub(crate) fn turns(lab: &SessionLab) -> Vec<(usize, Launched)> {
    lab.launches().into_iter().enumerate().map(|(at, launch)| (at + 1, launch)).filter(|(_, launch)| launch.how != "queue").collect()
}

/// `count` 번째 턴이 돌 때까지 기다린다.
pub(crate) fn turn(lab: &SessionLab, count: usize) -> (usize, Launched) {
    lab.until("턴", || turns(lab).len() >= count);
    turns(lab)[count - 1].clone()
}

pub(crate) fn end_turn(lab: &SessionLab, number: usize, code: i32, error: &str) {
    std::fs::write(lab.state.join(format!("turn-{number}.end")), format!("{code}\n{error}\n")).unwrap();
}

pub(crate) fn local(lab: &SessionLab, id: u64, tail: &str) -> PathBuf {
    lab.home.join(format!(".project_manager/.local/sessions/{id}.{tail}"))
}

pub(crate) fn held(path: &std::path::Path) -> bool {
    pm_infra::fs::lock_is_held(path).unwrap()
}

/// 도는 가짜 하네스의 수.
pub(crate) fn running(lab: &SessionLab) -> usize {
    let entries = std::fs::read_dir(&lab.state).unwrap().map(|entry| entry.unwrap().path());
    entries.filter(|path| path.file_name().unwrap().to_string_lossy().starts_with("alive-") && held(path)).count()
}

pub(crate) fn told(lab: &SessionLab) -> Vec<String> {
    let pm = lab.row("pm").id;
    lab.mails().into_iter().filter(|mail| mail.to == pm).map(|mail| mail.text).collect()
}

/// 맡기면 턴이 돌고, 일하는 중에 온 메시지는 그 턴이 끝난 뒤의 턴이 되고, 다 내면 지켜보기가 끝난다. 글은 표준 입력으로 간다.
#[test]
fn mails_become_turns_until_the_work_is_done() {
    let (lab, pm) = lab("codex", "turn-cycle");
    lab.shell(&pm, "pm session assign developer T-0001 '쿠폰 칸을 더한다'").ok();
    let (number, first) = turn(&lab, 1);
    assert_eq!((first.how.as_str(), first.line()), ("new", "[pm] 이 세션은 main 의 developer 다. `pm session join developer --task main` 을 실행하고 그 출력의 일을 한다."));
    let given = first.args[..first.args.len() - 1].join(" ");
    let home = lab.home.display().to_string();
    assert_eq!(given, format!("-a never -s workspace-write -c sandbox_workspace_write.network_access=true -c model_reasoning_effort=high -C {home} exec --json --skip-git-repo-check -m gpt-5.5 -"));
    let session = first.session;
    let id = lab.row("developer").id;
    lab.join(&session);

    assert!(lab.shell(&pm, "pm session send developer '빈 칸도 본다'").ok().starts_with("보냄: 메시지 2 → developer\n"));
    lab.edit(&session, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    assert_eq!(turns(&lab).len(), 1, "턴 하나가 도는 동안 또 띄웠다");
    end_turn(&lab, number, 0, "");
    let (number, second) = turn(&lab, 2);
    assert_eq!((second.how.as_str(), second.session.as_str()), ("resume", session.as_str()));
    assert!(second.line().starts_with("[pm 메시지 2] main 의 pm 이 developer 에게. `pm session inbox` 를 실행해 읽는다."), "{second:?}");
    assert!(second.args.join(" ").contains(&format!("-C {home} exec resume --json --skip-git-repo-check -m gpt-5.5 {session} -")), "{second:?}");

    lab.shell(&session, "pm session inbox").ok();
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    lab.shell(&session, "pm session submit").ok();
    assert!(held(&local(&lab, id, "watch.lock")), "턴이 도는 동안에는 지켜본다");
    end_turn(&lab, number, 0, "");
    lab.until("지켜보기의 끝", || !held(&local(&lab, id, "watch.lock")));
    assert_eq!((turns(&lab).len(), running(&lab)), (2, 0));
    let log = std::fs::read_to_string(local(&lab, id, "log")).unwrap();
    assert_eq!(log.matches("→ 종료 0").count(), 2, "{log}");
    assert!(log.contains("thread.started") && !log.contains("빈 칸도 본다"), "{log}");

    // 다음 티켓을 새 대화로 맡기면 다시 떠서 새로 시작한다.
    lab.shell(&pm, "pm session assign developer T-0002 '둘째' --new").ok();
    let (_, third) = turn(&lab, 3);
    assert_eq!((third.how.as_str(), lab.row("developer").id), ("new", id));
    // 도는 턴은 끝내기가 끊는다. 창이 아니라 이 프로세스가 돌리는 턴이다.
    lab.shell(&pm, "pm session end developer --force").ok();
    lab.until("끊은 턴", || running(&lab) == 0);
    assert!(lab.records().named(TASK, "developer").is_none());
    lab.until("지켜보기의 끝", || !held(&local(&lab, id, "watch.lock")));
}

/// 실패한 턴은 까닭과 함께 알리고, 등록하지 않고 끝난 턴도 바로 알린다. 다시 맡기거나 새 글을 보내면 이어진다.
#[test]
fn failed_and_unregistered_turns_are_reported() {
    let (lab, pm) = lab("codex", "turn-failed");
    lab.shell(&pm, "pm session assign developer T-0001 '글'").ok();
    let (number, first) = turn(&lab, 1);
    lab.join(&first.session);
    end_turn(&lab, number, 1, "한도 초과");
    lab.until("알림", || told(&lab).len() == 1);
    assert!(told(&lab)[0].starts_with("developer (T-0001): 턴이 오류로 끝났다. 종료 1. 한도 초과. 이어 가게 하려면 `pm session send developer '<글>'`"), "{:?}", told(&lab));
    let list = lab.shell(&pm, "pm session list").ok();
    assert!(list.contains("턴이 오류로 끝났다: 종료 1. 한도 초과"), "{list}");
    assert_eq!(turns(&lab).len(), 1, "스스로 다시 돌렸다");
    lab.shell(&pm, "pm session send developer '이어서'").ok();
    assert_eq!(turn(&lab, 2).1.how, "resume");

    lab.module("order", &["b/**"], &[], "");
    lab.shell(&pm, "pm session assign developer-order T-0002 '글'").ok();
    let (number, launched) = turn(&lab, 3);
    assert_eq!(launched.how, "new");
    end_turn(&lab, number, 0, "");
    lab.until("등록하지 않은 턴의 알림", || told(&lab).len() == 2);
    assert!(told(&lab)[1].contains("developer-order (T-0002): 띄웠으나 등록하지 않았다. 하네스가 이 폴더와 훅을 믿는지(Codex 는 `/hooks`)"), "{:?}", told(&lab));
}

/// 사용자가 그 대화를 창으로 열어 두었으면 실패로 알리지 않고 그 창에 보낸다. 상태는 모름이라 나누거나 넘기지 않는다.
#[test]
fn a_window_that_holds_the_conversation_gets_the_line() {
    let (lab, pm) = lab("codex", "turn-window");
    lab.shell(&pm, "pm session assign developer T-0001 '글'").ok();
    let (number, first) = turn(&lab, 1);
    lab.join(&first.session);
    lab.shell(&pm, "pm session send developer '둘째'").ok();
    end_turn(&lab, number, 0, "");
    let (number, second) = turn(&lab, 2);
    end_turn(&lab, number, 1, "Error: thread already has an active writer");
    let queued = || lab.launches().into_iter().find(|launch| launch.how == "queue" && launch.session == first.session);
    lab.until("창에 보낸 줄", || queued().is_some());
    assert_eq!(queued().unwrap().line(), second.line());
    let id = lab.row("developer").id;
    lab.until("턴의 끝", || !held(&local(&lab, id, "turn.lock")));
    let list = lab.shell(&pm, "pm session list").ok();
    assert!(list.contains("상태를 모르는 세션: developer. 사용자가 연 창이 이 대화를 쥐고 있다"), "{list}");
    assert!(told(&lab).is_empty(), "{:?}", told(&lab));
}
