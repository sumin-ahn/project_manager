//! 받는 세션이 편지로 깨어나는 길과, 깨우지 못할 때의 답(AT-011).

use crate::session_support::{SessionLab, PM_SESSION};

const USER_SESSION: &str = "88880000-0000-4000-8000-000000000001";

/// PM 과 `developer` 가 등록된 홈. 개발자는 가짜 하네스의 목록에 있다.
fn opened(tag: &str) -> (SessionLab, String) {
    let lab = SessionLab::new(tag);
    lab.open_pm();
    let session = lab.assigned("developer", "T-0001");
    (lab, session)
}

/// 기다리는 PM 의 훅이 제출을 받아 종료 2 와 깨우는 줄로 끝난다.
#[test]
fn a_waiting_pm_is_woken_by_a_submission() {
    let (lab, session) = opened("wake-pm");
    let hook = lab.waiting(PM_SESSION);
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    let out = lab.shell(&session, "pm session submit").ok();
    assert!(!out.contains("깨우지 못함"), "{out}");
    let (code, line) = hook.end();
    assert_eq!(code, 2, "{line}");
    assert!(line.starts_with("[pm 메시지 2] main 의 developer 가 pm 에게 (T-0001)."), "{line}");
    assert_eq!(line.trim_end().lines().count(), 1, "{line}");
    assert!(lab.shell(PM_SESSION, "pm session inbox").ok().contains("구현 제출. 커밋 없음"));
}

/// 기다릴 것이 없는 세션의 훅은 바로 끝난다: 등록하지 않은 세션, 한 번 답하고 끝나는 실행.
#[test]
fn hooks_without_a_reason_to_wait_end_at_once() {
    let (lab, session) = opened("wake-none");
    assert_eq!(lab.stop_hook(USER_SESSION).end().0, 0);
    assert_eq!(lab.stop_hook_from(&session, "sdk-cli").end().0, 0);
    // 등록된 세션이 `claude -p` 로 답해도 끝난다. 기다리는 훅이 돌면 이 명령은 끝나지 않는다.
    let mut one_shot = lab.command(lab.bin.join("claude").to_str().unwrap(), Some(&session));
    one_shot.args(["-p", "--session-id", &session]);
    let mut child = one_shot.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
    let started = std::time::Instant::now();
    while child.try_wait().unwrap().is_none() {
        if started.elapsed() > std::time::Duration::from_secs(30) {
            child.kill().unwrap();
            panic!("claude -p 가 끝나지 않는다");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // 읽지 못하는 기록은 조용히 지나가지 않는다.
    let leases = lab.slots.leases();
    std::fs::write(lab.leases_path(), "{").unwrap();
    let (code, text) = lab.stop_hook(&session).end();
    assert!(code == 1 && text.contains("worktree-leases.json"), "{code} {text}");
    std::fs::write(lab.leases_path(), leases).unwrap();
}

/// 훅을 띄운 하네스가 사라지면(표준 오류를 읽는 쪽이 닫힘) 훅이 스스로 끝난다.
#[cfg(unix)]
#[test]
fn a_hook_ends_when_its_harness_is_gone() {
    let (lab, session) = opened("wake-gone");
    let id = lab.row("developer").id;
    let mut hook = lab.waiting(&session);
    hook.close_stderr();
    assert_eq!(hook.end_code(), 0);
    assert!(!pm_infra::session_wake::waiter_present(&lab.engine_home(), id).unwrap());
}

/// 쉬는데 기다리는 쪽이 없는 PM 의 세션은 멈춘 뒤 같은 번호로 이어 연다. 하네스의 `state` 가 `working` 이어도 `status` 를 본다.
#[test]
fn an_idle_session_without_a_waiter_is_resumed_with_its_number() {
    let (lab, session) = opened("wake-resume");
    lab.set_status(&session, Some("idle"));
    let out = lab.shell(PM_SESSION, "pm session send developer '지금 어디까지 했나'").ok();
    assert_eq!(out.lines().next(), Some("보냄: 메시지 2 → developer (멈춘 세션을 이어 열었다)"), "{out}");
    let last = lab.launches().pop().unwrap();
    assert_eq!((last.how.as_str(), last.session.as_str()), ("resume", session.as_str()), "{last:?}");
    assert_eq!(last.args.len(), 4, "옵션을 주면 새 번호의 복사본이 된다: {last:?}");
    assert!(last.line().starts_with("[pm 메시지 2] main 의 pm 이 developer 에게"), "{last:?}");
    assert_eq!(lab.row("developer").session, session);
    // 닫힌 세션도 이어 연다.
    lab.shell(&session, "pm session inbox").ok();
    lab.set_status(&session, None);
    lab.shell(PM_SESSION, "pm session send developer '하나 더'").ok();
    assert_eq!(lab.launches().pop().unwrap().how, "resume");
}

/// 하네스가 새 번호로 이으면 행이 그 번호를 따른다. 새 대화의 명령이 등록되지 않은 세션으로 보이지 않는다.
#[test]
fn a_copied_conversation_keeps_its_registration() {
    let (lab, session) = opened("wake-copy");
    // 다른 쪽이 방금 멈춘 세션이다. 엔진은 자기가 멈춘 것이 아니라 닫힌 것으로 본다.
    let mut stop = lab.command(lab.bin.join("claude").to_str().unwrap(), None);
    stop.args(["stop", &session]);
    assert_eq!(lab.run_with(stop, "").code, 0);
    lab.shell(PM_SESSION, "pm session send developer '이어서 하라'").ok();
    let last = lab.launches().pop().unwrap();
    let row = lab.row("developer");
    assert_eq!(row.session, last.session, "{last:?}");
    assert!(lab.shell(&row.session, "pm session inbox").ok().contains("이어서 하라"));
}

/// 일하는 중인 세션에는 묻지 않고 두고, 도구 사이의 훅이 알린다.
#[test]
fn a_working_session_is_told_between_tools() {
    let (lab, session) = opened("wake-busy");
    lab.set_status(&session, Some("busy"));
    let before = lab.launches().len();
    assert!(lab.shell(PM_SESSION, "pm session send developer '참고'").ok().starts_with("보냄: 메시지 2 → developer\n"));
    assert_eq!(lab.launches().len(), before);
    let tool = lab.shell(&session, "pm board list");
    assert!(tool.context.contains("읽지 않은 메시지가 있다. `pm session inbox` 를 실행한다"), "{tool:?}");
    lab.shell(&session, "pm session inbox").ok();
    assert!(!lab.shell(&session, "pm board list").context.contains("읽지 않은"));
    // PM 에게도 같다.
    lab.shell(&session, "pm session send pm '물음'").exits(1);
    assert!(lab.shell(PM_SESSION, "pm board list").context.contains("읽지 않은 메시지가 있다"));
}

/// 깨울 수 없으면 글은 남고 종료 1 과 할 일이다.
#[test]
fn missed_mails_are_kept_and_explained() {
    let (lab, session) = opened("wake-missed");
    // 닫힌 PM.
    let text = lab.shell(&session, "pm session send pm '막혔다'").exits(1);
    assert!(text.contains("저장: 메시지 2 → pm") && text.contains("PM 세션이 닫혀 있다. 다음 `pm bootstrap --task main` 가 보인다"), "{text}");
    // 허용 대기.
    lab.set_status(&session, Some("waiting"));
    let text = lab.shell(PM_SESSION, "pm session send developer '글'").exits(1);
    assert!(text.contains("허용을 기다린다 (permission prompt)") && text.contains("claude attach "), "{text}");
    // 하네스에 묻지 못함.
    lab.fail_harness("agents", Some("not logged in\n"));
    let text = lab.shell(PM_SESSION, "pm session send developer '글'").exits(1);
    assert!(text.contains("상태를 모른다") && text.contains("not logged in"), "{text}");
    lab.fail_harness("agents", None);
    // 이어 열기가 실패하면 그 편지는 다음에 다시 깨우는 데 쓴다.
    lab.set_status(&session, Some("idle"));
    lab.fail_harness("bg", Some("usage limit\n"));
    let text = lab.shell(PM_SESSION, "pm session send developer '글'").exits(1);
    assert!(text.contains("이어 열지 못했다") && text.contains("usage limit"), "{text}");
    assert_eq!(lab.row("developer").woke_to, 0);
    lab.fail_harness("bg", None);
    lab.shell(PM_SESSION, "pm session send developer '글'").ok();
    let row = lab.row("developer");
    assert_eq!((row.woke_to, row.mail_to), (6, 6));
    // 없는 이름과 규칙에 어긋난 글은 저장하지 않는다.
    lab.shell(PM_SESSION, "pm session send qa '글'").exits(1);
    lab.shell_with(PM_SESSION, "pm session send developer -", &"가".repeat(2_001)).exits(1);
    assert_eq!(lab.mails().len(), 6);
}

/// 사용자가 띄운 세션은 멈추거나 이어 열지 않는다.
#[test]
fn a_user_opened_session_is_never_resumed() {
    let lab = SessionLab::new("wake-user");
    lab.open_pm();
    lab.shell(USER_SESSION, "pm session join developer --task main").ok();
    lab.set_status(USER_SESSION, Some("idle"));
    let text = lab.shell(PM_SESSION, "pm session send developer '글'").exits(1);
    assert!(text.contains("메시지를 기다리지 않는다"), "{text}");
    lab.set_status(USER_SESSION, None);
    let text = lab.shell(PM_SESSION, "pm session send developer '글'").exits(1);
    assert!(text.contains("developer 세션이 닫혀 있다"), "{text}");
    assert!(lab.launches().is_empty());
    assert_eq!(lab.stop_hook(USER_SESSION).end().0, 2, "이미 온 편지로 깬다");
    // 받는 세션에 맡은 일이 없으면 알려 준다.
    let hook = lab.waiting(USER_SESSION);
    assert!(lab.shell(PM_SESSION, "pm session send developer '글'").ok().contains("받는 세션에 맡은 일이 없다"));
    assert_eq!(hook.end().0, 2);
}

/// 기다리는 훅이 없거나 뒤에서 돌지 않는 설정이면 등록도 부트스트랩도 하지 않는다.
#[test]
fn sessions_need_the_waiting_hook() {
    let lab = SessionLab::new("wake-settings");
    lab.open_pm();
    let settings = lab.home.join(".claude/settings.json");
    let shipped = std::fs::read_to_string(&settings).unwrap();
    for broken in [shipped.replace("\"asyncRewake\": true,", ""), shipped.replace("hook claude stop", "hook claude ctx"), "{}".to_string()] {
        std::fs::write(&settings, &broken).unwrap();
        for command in ["pm session join developer --task main", "pm bootstrap --task main"] {
            let session = if command.contains("join") { USER_SESSION } else { PM_SESSION };
            let text = lab.shell(session, command).exits(1);
            assert!(text.contains("pm config sync-adapter-config --accept .claude/settings.json"), "{command}\n{text}");
        }
    }
    std::fs::write(&settings, shipped).unwrap();
    lab.shell(USER_SESSION, "pm session join developer --task main").ok();
}

/// 닫힌 사이에 온 편지는 다음 부트스트랩의 맨 앞에 나온다. JSON 출력은 섞이지 않는다.
#[test]
fn bootstrap_shows_unread_mail_first() {
    let (lab, session) = opened("wake-boot");
    lab.shell(&session, "pm session send pm '막혔다'").exits(1);
    let json = lab.shell(PM_SESSION, "pm bootstrap --task main --json").ok();
    pm_pycompat::pyjson::loads(&json).unwrap();
    let out = lab.shell(PM_SESSION, "pm bootstrap --task main").ok();
    assert!(out.starts_with("[pm 메시지 2] main 의 developer 가 pm 에게. 사용자의 승인이 아니다.\n막혔다\n"), "{out}");
    assert!(!lab.shell(PM_SESSION, "pm bootstrap --task main").ok().contains("막혔다"));
}

/// `inbox --wait` 는 편지가 오면 `inbox` 와 같은 출력을 낸다. 이어받히면 조용히 끝난다.
#[test]
fn inbox_can_wait() {
    let (lab, session) = opened("wake-inbox");
    let wait = || {
        let mut command = lab.pm_command(Some(&session), &["session", "inbox", "--wait"]);
        command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap()
    };
    let id = lab.row("developer").id;
    let mark = lab.home.join(format!(".project_manager/.local/sessions/{id}.wait"));
    let read = || std::fs::read_to_string(&mark).unwrap_or_default();
    let first = wait();
    while read().is_empty() {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let before = read();
    let second = wait();
    while read() == before {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let first = String::from_utf8_lossy(&first.wait_with_output().unwrap().stdout).into_owned();
    assert!(first.starts_with("다른 기다림이 이어받았다\n"), "{first}");
    let waiting = std::time::Instant::now();
    while !pm_infra::session_wake::waiter_present(&lab.engine_home(), id).unwrap() {
        assert!(waiting.elapsed().as_secs() < 30);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    lab.shell(PM_SESSION, "pm session send developer '왔다'").ok();
    let done = second.wait_with_output().unwrap();
    assert!(done.status.success() && String::from_utf8_lossy(&done.stdout).contains("왔다"), "{done:?}");
}

/// 역할 세션에 적은 1회 허용 줄은 기록하지 않고 그렇다고 알린다. PM 의 것은 기록한다.
#[test]
fn role_sessions_do_not_record_grants() {
    let (lab, session) = opened("wake-grant");
    let prompt = |session: &str| {
        let payload = format!(
            "{{\"hook_event_name\": \"UserPromptSubmit\", \"session_id\": \"{session}\", \"cwd\": {}, \"prompt\": {}}}",
            pm_pycompat::pyjson::dumps_str(&lab.home.display().to_string()),
            pm_pycompat::pyjson::dumps_str(&crate::session_cycle::grant_text())
        );
        lab.hook("git-check", &payload).out
    };
    assert!(prompt(&session).contains("1회 허용은 PM 세션에 적는다"));
    assert!(!prompt(PM_SESSION).contains("1회 허용은 PM 세션에 적는다"));
}

/// 역할 세션에는 대화가 찬 정도와 압축 기록의 안내가 가지 않는다.
#[test]
fn context_guidance_is_only_for_the_pm() {
    let (lab, session) = opened("wake-ctx");
    std::fs::write(lab.home.join(".project_manager/.local/ctx-budget.json"), crate::hook_cli::BUDGET_RECORD).unwrap();
    let usage = |session: &str| {
        let line = "{\"type\": \"assistant\", \"message\": {\"model\": \"fixture-model\", \"usage\": {\"input_tokens\": 150000, \"output_tokens\": 1}}}\n";
        std::fs::write(lab.state.join(format!("transcript-{session}.jsonl")), line).unwrap();
        lab.shell(session, "pm board list").context
    };
    assert!(!usage(PM_SESSION).is_empty(), "PM 에게는 안내가 간다");
    assert_eq!(usage(&session), "");
    let seen = pm_infra::session_store::read_seen(&lab.engine_home(), &session).unwrap().unwrap();
    assert_eq!((seen.model.as_deref(), seen.permission.as_deref()), (Some("fixture-model"), Some("auto")));
    assert!(seen.pct.is_some_and(|pct| pct > 50), "{seen:?}");
}

/// 쉬는 것으로 읽은 세션이 기다리는 동안 일을 시작하면 멈추지 않는다.
#[test]
fn a_turn_started_while_waiting_is_not_stopped() {
    let (lab, session) = opened("wake-started");
    lab.set_status(&session, Some("idle"));
    let known = lab.harness_calls("answered", "agents");
    let send = lab.spawn_pm(PM_SESSION, &["session", "send", "developer", "글"]);
    lab.until("첫 물음의 답", || lab.harness_calls("answered", "agents") > known);
    lab.set_status(&session, Some("busy"));
    let done = send.wait_with_output().unwrap();
    let out = String::from_utf8_lossy(&done.stdout).into_owned();
    assert!(done.status.success() && out.starts_with("보냄: 메시지 2 → developer\n"), "{out}");
    assert_eq!((lab.launches().len(), lab.harness_calls("began", "stop")), (1, 0), "{:?}", lab.launches());
    assert_eq!(lab.row("developer").woke_to, 0, "턴 끝의 훅이 이 편지로 깨운다");
}

/// 턴이 끝난 뒤 훅이 뜨기까지의 틈에 온 편지는 늦게 뜬 훅이 읽게 한다. 그 세션을 다시 열지 않는다.
#[test]
fn a_waiter_that_starts_late_gets_the_mail() {
    let (lab, session) = opened("wake-late");
    lab.set_status(&session, Some("idle"));
    let known = lab.harness_calls("answered", "agents");
    let send = lab.spawn_pm(PM_SESSION, &["session", "send", "developer", "글"]);
    lab.until("첫 물음의 답", || lab.harness_calls("answered", "agents") > known);
    // 훅은 기다리는 3초 안에서 늦게 뜬다. 기다리지 않는 판이면 그 전에 세션을 멈춘다.
    std::thread::sleep(std::time::Duration::from_secs(1));
    assert_eq!(lab.harness_calls("began", "stop"), 0);
    assert_eq!(lab.stop_hook(&session).end().0, 2);
    assert!(send.wait_with_output().unwrap().status.success());
    assert_eq!((lab.launches().len(), lab.harness_calls("began", "stop")), (1, 0));
}

/// 기다리는 동안 맡은 일의 슬롯과 라운드가 나온다.
#[test]
fn waiting_inbox_shows_the_new_work() {
    let lab = SessionLab::new("wake-new-work");
    lab.open_pm();
    lab.shell(USER_SESSION, "pm session join developer --task main").ok();
    let wait = lab.spawn_pm(USER_SESSION, &["session", "inbox", "--wait"]);
    let id = lab.row("developer").id;
    lab.until("기다리는 inbox", || pm_infra::session_wake::waiter_present(&lab.engine_home(), id).unwrap());
    lab.shell(PM_SESSION, "pm session assign developer T-0001 '쿠폰 칸을 더한다'").ok();
    let out = String::from_utf8_lossy(&wait.wait_with_output().unwrap().stdout).into_owned();
    assert!(out.contains("쿠폰 칸을 더한다") && out.contains("  T-0001 구현, 슬롯 work/shop_1\n") && out.contains("rounds/T-0001/01-developer.md"), "{out}");
}

/// 하네스에 묻는 동안과 기다리는 쪽을 기다리는 동안의 Ctrl+C 는 종료 130 이다. 편지와 맡은 일은 남고 다음 부름이 깨운다.
#[cfg(unix)]
#[test]
fn ctrl_c_while_asking_the_harness_ends_130() {
    let (lab, session) = opened("wake-interrupt");
    let interrupted = |args: &[&str], log: &str| {
        let known = lab.harness_calls(log, "agents");
        let child = lab.spawn_pm(PM_SESSION, args);
        lab.until("하네스 물음", || lab.harness_calls(log, "agents") > known);
        assert!(std::process::Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap().success());
        let done = child.wait_with_output().unwrap();
        (done.status.code(), String::from_utf8_lossy(&done.stdout).into_owned() + &String::from_utf8_lossy(&done.stderr))
    };
    lab.set_status(&session, Some("idle"));
    let (code, text) = interrupted(&["session", "send", "developer", "글"], "answered");
    assert_eq!(code, Some(130), "3초 기다리는 동안: {text}");
    lab.slow_harness("agents", "20");
    let (code, text) = interrupted(&["session", "send", "developer", "글"], "began");
    assert_eq!(code, Some(130), "send: {text}");
    assert!(text.contains("저장: 메시지 3 → developer"), "{text}");
    let (code, text) = interrupted(&["session", "assign", "developer", "T-0002", "글"], "began");
    assert_eq!(code, Some(130), "assign: {text}");
    let row = lab.row("developer");
    assert_eq!((row.mail_to, row.woke_to, row.work.len()), (4, 0, 2));
    assert_eq!(lab.launches().len(), 1);
}
