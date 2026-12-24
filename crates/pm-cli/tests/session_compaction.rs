//! 압축 뒤에 넣는 글(AT-013) — 네 하네스의 역할 세션이 다시 등록하지 않고 맡은 일을 안다.

use crate::hook_agy::{Agy, OTHER};
use crate::session_support::{harness_of, object, text, SessionLab, TASK};

const HARNESSES: [&str; 3] = ["claude", "codex", "opencode"];

/// 고치던 파일과 안 읽은 메시지가 있는 역할 세션.
fn working(harness: &str, tag: &str, letter: &str) -> (SessionLab, String) {
    let lab = SessionLab::of(harness, &format!("{tag}-{harness}"));
    let pm = lab.open_pm();
    lab.shell_with(&pm, "pm session assign developer T-0001 -", letter).ok();
    let session = lab.launched();
    lab.join(&session);
    lab.edit(&session, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.shell(&pm, "pm session send developer '빈 칸도 본다'").ok();
    lab.next_text(&session);
    (lab, session)
}

/// 압축하고 그 뒤에 모델이 받는 글.
fn after_compaction(lab: &SessionLab, session: &str) -> String {
    let at_once = lab.compact(session);
    if at_once.is_empty() { lab.next_text(session) } else { at_once }
}

fn log_of(lab: &SessionLab) -> String {
    std::fs::read_to_string(lab.home.join(".project_manager/wiki/log/current.md")).unwrap()
}

/// `working` 의 세션이 압축 뒤에 받아야 할 것.
fn assert_role_text(harness: &str, told: &str, id: u64) {
    for part in [
        format!("{TASK} 의 developer 다 (등록 번호 {id}). 압축으로 앞 대화가 줄었다. 등록은 그대로라 다시 하지 않는다.\n역할 카드 .project_manager/wiki/roles/developer.md\n"),
        "맡은 일 1건\n  T-0001 구현, 슬롯 work/shop_1\n  티켓 .project_manager/board/tickets/claimed/T-0001-x.md\n  고치던 파일: a/x.txt\n  라운드 .project_manager/board/tickets/rounds/T-0001/01-developer.md\n  글: 쿠폰 칸을 더한다\n".to_string(),
        "안 읽은 메시지 1통. `pm session inbox` 로 읽는다\n".to_string(),
        "`pm session submit T-0001`".to_string(),
    ] {
        assert!(told.contains(&part), "{harness}\n--- 있어야 할 것\n{part}\n--- 받은 것\n{told}");
    }
}

/// 이름, 맡은 일, 글, 경로, 고치던 파일, 메시지, 다음 명령이 한 번 들어가고, 압축이 log 를 만들지 않는다.
#[test]
fn a_role_session_keeps_its_work() {
    for harness in HARNESSES {
        let (lab, session) = working(harness, "compact", "쿠폰 칸을 더한다");
        let log = log_of(&lab);
        let told = after_compaction(&lab, &session);
        assert_role_text(harness, &told, lab.row("developer").id);
        assert!(!lab.next_text(&session).contains("압축으로"), "{harness}: 두 번 들어갔다");
        assert_eq!(log_of(&lab), log, "{harness}: 역할 세션의 압축이 log 를 남겼다");
        assert!(!lab.home.join(".project_manager/wiki/log").read_dir().unwrap().any(|entry| entry.unwrap().file_name().to_string_lossy().contains("checkpoint")));
    }
}

/// 상한을 넘는 글은 다시 볼 명령으로 바뀌고, 맡은 일의 줄은 남는다.
#[test]
fn a_long_letter_becomes_a_command() {
    let (lab, session) = working("codex", "compact-long", &"가".repeat(2_000));
    let pm = lab.pm_session;
    for (number, id) in ["T-0002", "T-0003", "T-0004"].into_iter().enumerate() {
        lab.ticket(id, "normal", "n/a");
        lab.cluster(&["T-0001", "T-0002", "T-0003", "T-0004"][..number + 2]);
        lab.shell_with(pm, &format!("pm session assign developer {id} -"), &"나".repeat(2_000)).ok();
    }
    let told = after_compaction(&lab, &session);
    assert!(told.chars().count() < 8_200, "{}", told.chars().count());
    assert!(told.contains("글이 길어 싣지 않음. `pm session join developer --task main` 을 부르면 다시 나온다"), "{told}");
    for id in ["T-0001", "T-0004"] {
        assert!(told.contains(&format!("  {id} 구현, 슬롯 work/shop_1\n")), "{told}");
    }
    assert!(told.contains("pm session submit T-0001 T-0002 T-0003 T-0004"), "{told}");
}

/// 서브에이전트의 호출과 막힌 호출은 담아 둔 글을 꺼내지 않는다. 사용자가 띄운 Codex 도 같다.
#[test]
fn codex_keeps_the_text_for_the_conversation() {
    let lab = SessionLab::of("codex", "compact-kept");
    lab.open_pm();
    let session = "019c0de0-bbbb-7000-8000-000000000001";
    lab.shell(session, "pm session join developer --task main").ok();
    // 구간 안내와 압축 기록은 PM 의 것이라 역할 세션에서는 아무 답도 없다.
    for event in ["PreCompact", "PostCompact"] {
        assert_eq!(lab.codex_hook(event, session, &[("trigger", text("auto"))]), object(&[]), "{event}");
    }
    let input = |command: &str| object(&[("command", text(command))]);
    let child = lab.codex_hook("PreToolUse", session, &[("tool_name", text("Bash")), ("tool_input", input("git status")), ("agent_id", text("sa-1"))]);
    assert!(child.get("hookSpecificOutput").is_none(), "{child:?}");
    let blocked = lab.edit(session, &lab.slot().join("a/x.txt"), "막힘\n");
    assert!(blocked.context.is_empty() && blocked.denied.is_some(), "{blocked:?}");
    let told = lab.next_text(session);
    assert!(told.contains("main 의 developer 다") && told.contains("맡은 일 없음"), "{told}");
}

/// PM 의 압축 뒤 글은 역할의 것이 아니다. 기록을 읽지 못하면 까닭과 볼 명령이 들어가고 도구 호출은 막히지 않는다.
#[test]
fn the_pm_text_and_failures() {
    for harness in HARNESSES {
        let lab = SessionLab::of(harness, &format!("compact-pm-{harness}"));
        let pm = lab.open_pm();
        let told = after_compaction(&lab, &pm);
        assert!(!told.is_empty() && !told.contains("압축으로 앞 대화가 줄었다"), "{harness}: {told}");
    }
    let (lab, session) = working("claude", "compact-broken", "글");
    lab.compact(&session);
    std::fs::write(lab.home.join(".project_manager/.local/mail.jsonl"), "{\n").unwrap();
    let told = lab.shell(&session, "pm session list");
    assert_eq!(told.denied, None);
    assert!(told.context.contains("[pm-snapshot] 압축 뒤 안내를 만들지 못했다(") && told.context.contains("pm session"), "{}", told.context);
    assert_eq!(harness_of(&session).0, "claude");
}

/// agy 의 역할 세션도 같은 글을 받는다. 압축은 상태줄이 적은 찬 정도가 크게 내려간 것으로 안다.
#[test]
fn an_agy_role_session_gets_the_same_text() {
    let agy = Agy::new("compact-agy");
    let pm = agy.lab.open_pm();
    agy.open_developer();
    // 사용자가 띄운 agy 를 깨우는 방법은 없다. 일과 편지는 남는다.
    agy.lab.shell(&pm, "pm session assign developer T-0001 '쿠폰 칸을 더한다'").exits(1);
    let path = agy.lab.slot().join("a/x.txt").display().to_string();
    assert_eq!(agy.tool_in(OTHER, OTHER, "write_file", object(&[("Path", text(&path)), ("Content", text("쿠폰"))])), None);
    let said = |used: f64, invocation: i128| {
        agy.status_in(OTHER, used);
        agy.turn_in(OTHER, OTHER, invocation, "x").model
    };
    assert!(!said(90.0, 1).contains("압축으로"));
    assert_role_text("agy", &said(30.0, 2), agy.lab.row("developer").id);
    assert!(!said(31.0, 3).contains("압축으로"));
}
