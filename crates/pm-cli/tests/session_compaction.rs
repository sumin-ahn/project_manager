//! 압축 뒤에 넣는 글(AT-013) — 네 하네스의 역할 세션이 다시 등록하지 않고 맡은 일을 안다.

use crate::session_reviewer::Two;
use crate::session_support::{harness_of, object, text, write, SessionLab, TASK};

const HARNESSES: [&str; 4] = ["claude", "codex", "opencode", "agy"];

/// 고치던 파일과 안 읽은 메시지가 있는 역할 세션.
fn working(harness: &str, tag: &str, letter: &str) -> (SessionLab, String) {
    let lab = SessionLab::opened(harness, &format!("{tag}-{harness}"));
    let pm = lab.pm_session.to_string();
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
        if number > 0 {
            lab.commit_board(id);
        }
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

/// Reviewer 는 압축 뒤에도 지금 리뷰, 자기 문서의 자리, 기다리는 리뷰의 이름을 안다. 구현 라운드와 기다리는 리뷰의 내용은 나오지 않는다.
#[test]
fn the_reviewer_keeps_its_place() {
    for harness in HARNESSES {
        let two = Two::of(harness, &format!("compact-reviewer-{harness}"));
        let lab = &two.lab;
        write(&lab.home.join(".project_manager/wiki/roles/code-reviewer.local.md"), "돈 계산은 두 번 본다\n");
        let (reviewer, _) = two.both();
        lab.next_text(&reviewer);
        let id = lab.row("code-reviewer").id;
        let told = after_compaction(lab, &reviewer);
        for part in [
            format!("이 프로젝트의 code-reviewer 다 (등록 번호 {id}). 압축으로 앞 대화가 줄었다. 등록은 그대로라 다시 하지 않는다.\n역할 카드 .project_manager/wiki/roles/code-reviewer.md\n"),
            "Reviewer 문서 .project_manager/wiki/roles/code-reviewer.local.md\n".to_string(),
            "  C-coupon 리뷰, 슬롯 work/shop_1, task main\n".to_string(),
            "글: 쿠폰을 본다\n".to_string(),
            "`pm session submit C-coupon`".to_string(),
            "C-rate (billing)".to_string(),
        ] {
            assert!(told.contains(&part), "{harness}\n--- 있어야 할 것\n{part}\n--- 받은 것\n{told}");
        }
        for part in ["환율을 본다", "구현자의 설명", "rounds/T-0003"] {
            assert!(!told.contains(part), "{harness} {part}\n{told}");
        }
    }
}

/// 서브에이전트의 호출과 막힌 호출은 담아 둔 글을 꺼내지 않는다. 사용자가 띄운 Codex 도 같다.
#[test]
fn codex_keeps_the_text_for_the_conversation() {
    let lab = SessionLab::opened("codex", "compact-kept");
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
        let lab = SessionLab::opened(harness, &format!("compact-pm-{harness}"));
        let pm = lab.pm_session.to_string();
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
