//! 진짜로 뜬 지켜보는 프로세스가 돌리는 agy 의 턴과, 사용자가 터미널에서 연 agy 의 기다리기. 하네스만 가짜다.

use crate::session_codex_turn::{end_turn, held, lab, local, running, told, turn, turns};
use crate::session_support::{SessionLab, AGY_ROLE, TASK};
use pm_infra::session_store::read_fill;
use std::io::Write;

/// `number` 번째 턴의 표준 출력에 줄을 더한다.
fn say(lab: &SessionLab, number: usize, lines: &str) {
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(lab.state.join(format!("turn-{number}.out"))).unwrap();
    writeln!(file, "{lines}").unwrap();
}

fn used(session: &str, tokens: u64) -> String {
    format!(r#"{{"event":"step_update","step_update":{{"conversation_id":"{session}","step_type":"agent_response","usage":{{"input_tokens":{tokens},"cache_read_tokens":0}}}}}}"#)
}

fn result(fields: &str) -> String {
    format!(r#"{{"event":"result","result":{{{fields}}}}}"#)
}

/// 메시지마다 프로세스 하나가 같은 대화를 잇고, 다 내면 지켜보기가 끝난다. 글은 표준 입력으로, 권한은 홈의 설정 파일로 간다.
#[test]
fn mails_become_turns_of_one_conversation() {
    let (lab, pm) = lab("agy", "agy-cycle");
    lab.shell(&pm, "pm session assign developer T-0001 '쿠폰 칸을 더한다'").ok();
    let (number, first) = turn(&lab, 1);
    assert_eq!((first.how.as_str(), first.line()), ("new", "[pm] 이 세션은 main 의 developer 다. `pm session join developer --task main` 을 실행하고 그 출력의 일을 한다."));
    let settings = pm_infra::paths::agy_settings_file(&lab.engine_home());
    let head = format!("--input-format stream-json --output-format stream-json --settings {} --model gemini-a", pm_core::bootstrap_report::posix_path_text(&settings));
    assert_eq!(first.args[..first.args.len() - 1].join(" "), head);
    let home = pm_infra::paths::resolve_lenient(&lab.home).unwrap().display().to_string();
    let expected = pm_core::agy_session_rules::settings_text(pm_core::platform::Os::CURRENT, &home);
    assert_eq!(std::fs::read_to_string(lab.state.join("settings-1.json")).unwrap(), expected);
    let names = std::fs::read_to_string(lab.state.join("launch-env")).unwrap();
    assert!(names.lines().any(|name| name == "AGY_CLI_AUTO_COMPACT_OVERRIDE") && !names.contains("ANTIGRAVITY_"), "{names}");
    let session = first.session;
    let id = lab.row("developer").id;
    let joined = lab.join(&session);
    assert!(!joined.contains("inbox --wait"), "`pm` 이 띄운 세션은 기다리는 명령을 띄우지 않는다: {joined}");

    lab.shell(&pm, "pm session send developer '빈 칸도 본다'").ok();
    lab.edit(&session, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    assert_eq!(turns(&lab).len(), 1, "턴 하나가 도는 동안 또 띄웠다");
    end_turn(&lab, number, 0, "");
    let (number, second) = turn(&lab, 2);
    assert_eq!((second.how.as_str(), second.session.as_str()), ("resume", session.as_str()));
    assert!(second.line().starts_with("[pm 메시지 2] main 의 pm 이 developer 에게. `pm session inbox` 를 실행해 읽는다."), "{second:?}");
    assert_eq!(second.args[..second.args.len() - 1].join(" "), format!("{head} --conversation {session}"));

    lab.shell(&session, "pm session inbox").ok();
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    lab.shell(&session, "pm session submit").ok();
    end_turn(&lab, number, 0, "");
    lab.until("지켜보기의 끝", || !held(&local(&lab, id, "watch.lock")));
    assert_eq!((turns(&lab).len(), running(&lab)), (2, 0));
    let log = std::fs::read_to_string(local(&lab, id, "log")).unwrap();
    assert_eq!(log.matches("→ 종료 0").count(), 2, "{log}");
    assert!(!log.contains("빈 칸도 본다"), "{log}");

    // 도는 턴은 끝내기가 끊는다.
    lab.shell(&pm, "pm session assign developer T-0002 '둘째'").ok();
    turn(&lab, 3);
    lab.shell(&pm, "pm session end developer --force").ok();
    lab.until("끊은 턴", || running(&lab) == 0);
    assert!(lab.records().named(TASK, "developer").is_none());
}

/// 실패한 턴은 까닭과 할 일을 알리고 스스로 다시 돌리지 않는다. 새 메시지가 같은 대화를 잇는다.
#[test]
fn failed_turns_name_the_reason_and_the_next_step() {
    let (lab, pm) = lab("agy", "agy-failed");
    lab.shell(&pm, "pm session assign developer T-0001 '글'").ok();
    let session = turn(&lab, 1).1.session;
    lab.join(&session);
    let cases = [
        (1, result(r#""status":"ERROR","error":"invalid model selection (--model \"gemini-a\")\nAvailable models:""#), "", "종료 1. invalid model selection (--model \"gemini-a\"). 쓸 수 있는 이름은 `pm config delegate models --harness agy --json` 이 보인다"),
        (0, result(r#""status":"SUCCESS","response":"","denied_actions":[{"action":"custom","display_name":"Subagent"}]"#), "jetski: Add an allow-rule", "허용하지 않은 동작이라 턴이 취소됐다: Subagent. 그 동작 없이 하라고 메시지를 보내면 같은 대화로 이어진다"),
        (0, r#"{"event":"init"}"#.to_string(), "", "결과 없이 끝났다"),
        (3, String::new(), "AGY_ERROR: {\"short_error\":\"out of quota\",\"status\":\"RESOURCE_EXHAUSTED\"}", "종료 3. out of quota. agy 의 사용 한도에 걸렸다"),
        (1, String::new(), "error: authentication required", "종료 1. error: authentication required. 사용자가 터미널에서 `agy` 를 한 번 열어 로그인한 뒤 메시지를 보낸다"),
    ];
    for (index, (code, out, error, reason)) in cases.iter().enumerate() {
        let number = index + 1;
        say(&lab, number, out);
        end_turn(&lab, number, *code, error);
        lab.until("알림", || told(&lab).len() == number);
        let text = told(&lab).pop().unwrap();
        assert!(text.starts_with(&format!("developer (T-0001): 턴이 오류로 끝났다. {reason}")), "{text}");
        assert!(text.contains("이어 가게 하려면 `pm session send developer '<글>'`") && !text.contains("jetski"), "{text}");
        assert_eq!(turns(&lab).len(), number, "스스로 다시 돌렸다");
        lab.shell(&pm, "pm session send developer '이어서'").ok();
        let (_, next) = turn(&lab, number + 1);
        assert_eq!((next.how.as_str(), next.session.as_str()), ("resume", session.as_str()));
    }
}

/// 도는 턴의 사용량이 찬 정도가 된다. 턴 도중에 압축되면 다음 모델 호출에 맡은 일이 들어가고, 상태줄 안내는 나오지 않는다.
#[test]
fn a_running_turn_reports_how_full_the_conversation_is() {
    let (lab, pm) = lab("agy", "agy-fill");
    lab.shell(&pm, "pm session assign developer T-0001 '쿠폰 칸을 더한다'").ok();
    let (number, first) = turn(&lab, 1);
    let session = first.session;
    say(&lab, number, &used(&session, 20_000));
    let fill = || read_fill(&lab.engine_home(), &session).unwrap();
    assert_eq!(fill(), None, "등록하지 않은 대화");
    lab.join(&session);
    say(&lab, number, &used("a9100000-cccc-4000-8000-000000000001", 100_000));
    say(&lab, number, &used(&session, 180_000));
    lab.until("찬 정도", || fill() == Some(90));
    let mut heard = lab.next_text(&session);
    assert!(!heard.contains("압축으로"), "{heard}");
    say(&lab, number, &used(&session, 60_000));
    lab.until("압축 뒤의 찬 정도", || fill() == Some(30));
    let after = lab.next_text(&session);
    assert!(after.contains("압축으로 앞 대화가 줄었다") && after.contains("  T-0001 구현"), "{after}");
    heard.push_str(&after);
    // 끝난 턴의 마지막 사용량도 적는다.
    say(&lab, number, &format!("{}\n{}", used(&session, 80_000), result(r#""status":"SUCCESS","usage":{"input_tokens":190000,"cache_read_tokens":0}"#)));
    end_turn(&lab, number, 0, "");
    lab.until("끝난 턴의 찬 정도", || fill() == Some(40));
    lab.shell(&pm, "pm session send developer '이어서'").ok();
    turn(&lab, 2);
    for invocation in 0..4 {
        heard.push_str(&lab.agy_turn(&session, &session, invocation, "").model);
    }
    assert!(!heard.contains("[ctx-budget]"), "{heard}");
}

/// 추론 값의 거절은 그 난이도와 모듈의 설정 키를 비우는 명령을 낸다. 그대로 실행하면 맡길 수 있다.
#[test]
fn a_refused_reasoning_value_is_cleared_by_the_printed_command() {
    let lab = SessionLab::of("agy", "agy-reasoning");
    lab.module("order", &["a/**"], &[], "");
    lab.ticket("T-0003", "hard", "n/a");
    lab.cluster(&["T-0001", "T-0003"]);
    lab.commit_board("어려운 티켓");
    lab.open_pm();
    crate::session_support::write(&lab.home.join(".project_manager/install.json"), "{\"harnesses\": [\"agy\"]}\n");
    let conf = lab.home.join(".project_manager/local.conf");
    let written = std::fs::read_to_string(&conf).unwrap();
    let unit = |name: &str| format!("delegate.{name}.harness=agy\ndelegate.{name}.model=gemini-a\ndelegate.{name}.reasoning=high\n");
    std::fs::write(&conf, format!("{written}delegate.developer.hard.reasoning=high\n{}{}", unit("developer.order"), unit("developer.order.hard"))).unwrap();
    for (name, ticket, key) in [("developer-hard", "T-0003", "developer.hard"), ("developer-order", "T-0001", "developer.order"), ("developer-order-hard", "T-0003", "developer.order.hard")] {
        let assign = format!("pm session assign {name} {ticket} '글'");
        let refused = lab.shell(lab.pm_session, &assign).exits(1);
        let clear = format!("pm config apply --set delegate.{key}.reasoning=");
        assert!(refused.contains("(지금 high)") && refused.contains(&format!("`{clear}` 로 비운다")), "{refused}");
        lab.shell(lab.pm_session, &clear).ok();
        lab.shell(lab.pm_session, &assign).ok();
        lab.shell(lab.pm_session, &format!("pm session end {name} --force")).ok();
    }
}

/// 사용자가 연 세션은 뒤에서 기다리는 명령이 메시지를 받는다. 기다리지 않으면 보낸 쪽이 안다.
#[test]
fn a_terminal_session_waits_with_a_command() {
    let lab = SessionLab::opened("agy", "agy-terminal");
    let pm = lab.pm_session.to_string();
    let joined = lab.shell(AGY_ROLE, "pm session join developer --task main").ok();
    assert_eq!(joined.lines().nth(1), Some("메시지를 받으려면 `pm session inbox --wait` 를 기다리지 않고 뒤에서 띄워 둔다(데몬으로 띄우지 않는다). 끝나면 그 출력대로 한다."), "{joined}");
    let send = |text: &str| lab.shell(&pm, &format!("pm session send developer '{text}'"));
    let ended = |child: std::process::Child| {
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    };

    let waiter = lab.agy_waiter(AGY_ROLE);
    assert_eq!(lab.agy_stop(AGY_ROLE, AGY_ROLE, false, false), None);
    send("첫째").ok();
    let heard = ended(waiter);
    assert!(heard.starts_with("먼저 `pm session inbox --wait` 를 뒤에서 다시 띄운다.\n") && heard.contains("첫째"), "{heard}");

    // 쉬는데 기다리지 않는다. 메시지는 남아 다음에 읽는다.
    let out = send("둘째").exits(1);
    assert!(out.contains("developer 가 쉬는데 메시지를 기다리지 않는다") && out.contains("창을 닫았으면 그 대화를 다시 연 뒤에 한다"), "{out}");
    let heard = ended(lab.spawn_pm(AGY_ROLE, &["session", "inbox", "--wait"]));
    assert!(heard.contains("둘째"), "{heard}");

    // Esc 로 끊은 턴에는 끝을 알리는 훅이 없다. 일하는 중으로 남았다가, 뜬 기다리는 명령이 메시지를 받고 다음 턴의 끝에서 쉰다.
    let state = || lab.shell(&pm, "pm session list").ok().lines().find(|line| line.starts_with("developer")).unwrap().to_string();
    lab.agy_turn(AGY_ROLE, AGY_ROLE, 0, "x");
    assert!(state().contains("일하는 중"), "{}", state());
    let waiter = lab.agy_waiter(AGY_ROLE);
    send("셋째").ok();
    assert!(ended(waiter).contains("셋째"));
    lab.agy_turn(AGY_ROLE, AGY_ROLE, 0, "x");
    let _waiter = lab.agy_waiter(AGY_ROLE);
    assert_eq!(lab.agy_stop(AGY_ROLE, AGY_ROLE, false, false), None);
    assert!(state().contains("쉼"), "{}", state());

    // 여는 명령은 두 줄이라 문장에서는 줄마다 감싼다. 나누기와 추론 값은 받지 않는다.
    lab.shell(&pm, "pm session end developer").ok();
    let conf = lab.home.join(".project_manager/local.conf");
    let before = std::fs::read_to_string(&conf).unwrap();
    std::fs::write(&conf, format!("{before}delegate.developer.reasoning=high\n")).unwrap();
    let leases = lab.slots.leases();
    let refused = lab.shell(&pm, "pm session assign developer T-0001 '글'").exits(1);
    assert!(refused.contains("agy 는 추론 값을 받지 않는다(지금 high)"), "{refused}");
    assert_eq!(lab.slots.leases(), leases);
}
