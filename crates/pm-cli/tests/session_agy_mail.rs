//! 사용자가 터미널에서 연 agy 창이 등록 한 번으로 메시지를 계속 받는다. 창에 넣는 프로세스는 진짜이고 agy 만 가짜다.

use crate::session_codex_turn::local;
use crate::session_support::{object, text, SessionLab, ToolRun, AGY_ROLE, CLUSTER, TASK};
use pm_infra::session_wake::waiter_present;
use std::path::PathBuf;

const JOIN: &str = "pm session join developer --task main";
const OTHER: &str = "a9100000-bbbb-4000-8000-000000000002";
const WINDOW_NAMES: [&str; 3] = ["ANTIGRAVITY_LS_ADDRESS", "ANTIGRAVITY_CSRF_TOKEN", "ANTIGRAVITY_AGENTAPI_EXE"];

/// PM 까지 연 홈에서 사용자가 연 창이 `developer` 로 등록했다.
fn joined(tag: &str) -> (SessionLab, String) {
    let lab = SessionLab::opened("agy", tag);
    lab.shell(AGY_ROLE, JOIN).ok();
    let pm = lab.pm_session.to_string();
    (lab, pm)
}

fn send(lab: &SessionLab, from: &str, to: &str, words: &str) -> ToolRun {
    lab.shell(from, &format!("pm session send {to} '{words}'"))
}

fn mark(lab: &SessionLab) -> String {
    std::fs::read_to_string(local(lab, lab.row("developer").id, "wait")).unwrap()
}

fn listed(lab: &SessionLab, pm: &str) -> String {
    lab.shell(pm, "pm session list").ok().lines().find(|line| line.starts_with("developer")).unwrap().to_string()
}

#[test]
fn one_join_receives_every_mail() {
    let (lab, pm) = joined("agy-mail-cycle");
    for (at, words) in ["첫째 글", "둘째 글", "셋째 글"].into_iter().enumerate() {
        if at == 1 {
            // 일하는 중에도 넣는다. agy 가 도구 명령이 끝난 뒤에 읽는다.
            lab.agy_turn(AGY_ROLE, AGY_ROLE, 0, "x");
            assert!(listed(&lab, &pm).contains("일하는 중"));
        }
        let out = send(&lab, &pm, "developer", words).ok();
        assert!(out.starts_with(&format!("보냄: 메시지 {} → developer\n", at + 1)), "{out}");
        assert_eq!(lab.woken(AGY_ROLE).len(), at + 1);
    }
    for (at, (to, args)) in lab.sent().into_iter().enumerate() {
        assert_eq!((to.as_str(), args.len(), args[0].as_str()), (AGY_ROLE, 2, AGY_ROLE), "{args:?}");
        assert!(args[1].starts_with(&format!("[pm 메시지 {}] main 의 pm 이 developer 에게. `pm session inbox` 를 실행해 읽는다.", at + 1)) && !args[1].contains("글"), "{args:?}");
    }
    let read = lab.shell(AGY_ROLE, "pm session inbox").ok();
    assert!(["첫째 글", "둘째 글", "셋째 글"].iter().all(|words| read.contains(words)), "{read}");

    // PM 의 창은 `pm bootstrap` 이 같은 일을 한다.
    let lab = SessionLab::opened("agy", "agy-mail-pm");
    lab.allow_deliveries();
    let pm = lab.pm_session.to_string();
    assert!(!lab.delivering(&pm));
    lab.shell(&pm, &format!("pm bootstrap --task {TASK}")).ok();
    assert!(lab.delivering(&pm));
    lab.shell(AGY_ROLE, JOIN).ok();
    for count in 1..3 {
        assert!(send(&lab, AGY_ROLE, "pm", "물음").ok().starts_with("보냄: "));
        assert_eq!(lab.woken(&pm).len(), count);
    }
}

#[test]
fn a_closed_window_ends_the_delivery() {
    let (lab, pm) = joined("agy-mail-closed");
    lab.close_window(AGY_ROLE);
    lab.until("배달 프로세스의 끝", || !lab.delivering(AGY_ROLE));
    assert!(listed(&lab, &pm).contains("닫힘"), "{}", listed(&lab, &pm));
    let out = send(&lab, &pm, "developer", "첫째").exits(1);
    assert!(out.contains("저장: 메시지 1 → developer") && out.contains(&format!("developer 세션이 닫혀 있다. 사용자가 다시 열어 `{JOIN}` 을 실행하면 읽는다")), "{out}");
    let row = lab.row("developer");
    assert_eq!((row.mail_to, row.read_to, row.woke_to, lab.woken(AGY_ROLE).len()), (1, 0, 0, 0));

    // 같은 대화를 다시 연 창에서는 `pm session` 한 번이면 안 읽은 것부터 들어온다. 새 주소와 새 열쇠다.
    lab.reopen_window(AGY_ROLE);
    assert!(lab.shell(AGY_ROLE, "pm session").ok().contains("안 읽은 메시지 1통"));
    lab.until("다시 연 창의 메시지", || lab.woken(AGY_ROLE).len() == 1);
    lab.until("넣은 것의 기록", || lab.row("developer").woke_to == 1);
    send(&lab, &pm, "developer", "둘째").ok();
    assert_eq!(lab.woken(AGY_ROLE).len(), 2);

    // 닫힌 창의 이름은 끝내지 않아도 다른 대화가 이어받고, 안 읽은 것을 함께 받는다.
    lab.close_window(AGY_ROLE);
    lab.until("배달 프로세스의 끝", || !lab.delivering(AGY_ROLE));
    let taken = lab.shell(OTHER, JOIN).ok();
    assert!(taken.contains("첫째") && taken.contains("둘째"), "{taken}");
    send(&lab, &pm, "developer", "셋째").ok();
    assert_eq!((lab.woken(AGY_ROLE).len(), lab.woken(OTHER).len()), (2, 1));
}

#[test]
fn joining_again_leaves_one() {
    let (lab, pm) = joined("agy-mail-again");
    let mut before = mark(&lab);
    for (count, reopened) in [(1, false), (2, true)] {
        if reopened {
            lab.reopen_window(AGY_ROLE);
        }
        lab.shell(AGY_ROLE, JOIN).ok();
        let now = mark(&lab);
        assert_ne!(now, before);
        send(&lab, &pm, "developer", "글").ok();
        #[cfg(unix)]
        lab.until("앞 프로세스의 끝", || {
            let pid = before.split('-').next().unwrap();
            !std::process::Command::new("kill").args(["-0", pid]).stderr(std::process::Stdio::null()).status().unwrap().success()
        });
        assert_eq!(lab.woken(AGY_ROLE).len(), count);
        before = now;
    }
    // 도는 것이 있으면 다른 명령은 새로 띄우지 않는다.
    lab.shell(AGY_ROLE, "pm session").ok();
    assert_eq!(mark(&lab), before);
}

#[test]
fn ending_the_session_ends_the_delivery() {
    let (lab, pm) = joined("agy-mail-end");
    let id = lab.row("developer").id;
    lab.shell(&pm, "pm session end developer").ok();
    lab.until("배달 프로세스의 끝", || !waiter_present(&lab.engine_home(), id).unwrap());
    assert!(!local(&lab, id, "log").exists(), "끝낸 것은 실패가 아니다");
    send(&lab, &pm, "developer", "글").exits(1);
    assert_eq!(lab.woken(AGY_ROLE).len(), 0);
}

#[test]
fn a_refused_mail_tells_why() {
    let (lab, pm) = joined("agy-mail-refused");
    lab.fail_harness("send", Some("rpc error: code = NotFound desc = not_found: recipient conversation\n둘째 줄"));
    let out = send(&lab, &pm, "developer", "글").exits(1);
    let reason = "agy 가 메시지를 받지 않았다: rpc error: code = NotFound desc = not_found: recipient conversation";
    assert!(out.contains("저장: 메시지 1 → developer"), "{out}");
    assert!(out.contains(&format!("멈춤: developer 를 깨우지 못했다. {reason}. 그 창에서 `pm session` 을 실행하면 다시 받는다")), "{out}");
    let row = lab.row("developer");
    assert_eq!((row.mail_to, row.read_to, row.woke_to), (1, 0, 0));
    assert_eq!(std::fs::read_to_string(local(&lab, row.id, "log")).unwrap(), format!("메시지 배달을 멈췄다. {reason}\n"));
    assert!(!lab.delivering(AGY_ROLE));

    lab.fail_harness("send", None);
    lab.shell(AGY_ROLE, "pm session").ok();
    lab.until("다시 받은 메시지", || lab.row("developer").woke_to == 1);
    assert_eq!(lab.woken(AGY_ROLE).len(), 1);
    assert!(!std::fs::read_to_string(local(&lab, row.id, "turn")).unwrap().contains("받지 않았다"));
}

/// 일하는 중에 거절된 까닭은 그 턴의 훅이 지우지 않아 다음에 보낸 쪽도 듣는다. 다시 받으면 까닭만 없어진다.
#[test]
fn a_mail_refused_during_a_turn_keeps_its_reason() {
    let (lab, pm) = joined("agy-mail-busy");
    let turn = || std::fs::read_to_string(local(&lab, lab.row("developer").id, "turn")).unwrap();
    lab.agy_turn(AGY_ROLE, AGY_ROLE, 0, "x");
    lab.fail_harness("send", Some("거절한 까닭"));
    for invocation in 1..3 {
        let out = send(&lab, &pm, "developer", "글").exits(1);
        assert!(out.contains("agy 가 메시지를 받지 않았다: 거절한 까닭. 그 창에서 `pm session` 을 실행하면 다시 받는다"), "{out}");
        lab.agy_turn(AGY_ROLE, AGY_ROLE, invocation, "x");
        assert!(turn().contains(r#""running": true"#) && turn().contains("거절한 까닭"), "{}", turn());
    }
    lab.fail_harness("send", None);
    lab.shell(AGY_ROLE, "pm session").ok();
    lab.until("다시 받은 메시지", || lab.row("developer").woke_to == 2);
    assert_eq!((turn().as_str(), lab.woken(AGY_ROLE).len()), (r#"{"running": true, "error": null}"#, 1));
}

/// 닿지 않는 창에서 부른 명령은 띄워 보지 않고 까닭을 말한다. 명령의 일은 마쳤으므로 종료 0 이다.
#[test]
fn an_unreachable_window_is_named() {
    let (lab, _) = joined("agy-mail-unreachable");
    lab.close_window(AGY_ROLE);
    lab.until("배달 프로세스의 끝", || !lab.delivering(AGY_ROLE));
    let before = mark(&lab);
    let out = lab.shell(AGY_ROLE, "pm session").exits(0);
    assert!(out.contains("멈춤: agy 의 창(127.0.0.1:") && out.contains("도구 명령이 샌드박스 안에서 돌면 밖에서 돌게 한 뒤"), "{out}");
    assert!(!out.contains("뜨지 않았다") && mark(&lab) == before, "{out}");
}

/// 뜨는 사이에 이름이 다른 대화로 넘어간 배달 프로세스는 지켜보는 프로세스가 되지 않고 끝난다.
#[test]
fn a_delivery_that_lost_its_name_ends() {
    let (mut lab, pm) = joined("agy-mail-lost");
    lab.shell(&pm, "pm session assign developer T-0001 '쿠폰 칸을 더한다'").ok();
    lab.close_window(AGY_ROLE);
    lab.until("배달 프로세스의 끝", || !lab.delivering(AGY_ROLE));
    lab.shell(OTHER, JOIN).ok();
    let id = lab.row("developer").id.to_string();
    // 잠금을 놓아야 지켜보는 프로세스가 될 수 있는 자리다.
    lab.allow_watchers();
    let mut command = lab.pm_command(Some(AGY_ROLE), &["session", "watch", &id]);
    let mut late = command.env_remove("ANTIGRAVITY_ROOT_CONVERSATION_ID").spawn().unwrap();
    let started = std::time::Instant::now();
    while late.try_wait().unwrap().is_none() && started.elapsed() < std::time::Duration::from_secs(20) {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let ended = late.try_wait().unwrap();
    let _ = late.kill();
    let _ = late.wait();
    assert_eq!(ended.and_then(|status| status.code()), Some(0), "앞 창의 열쇠를 쥔 채 남았다");
    assert!(lab.delivering(OTHER));
}

/// 시험 폴더의 파일들. 가짜 agy 가 견주는 창 목록과 `pm` 실행 파일은 뺀다.
fn files(lab: &SessionLab) -> Vec<(PathBuf, Vec<u8>)> {
    let (mut folders, mut found) = (vec![lab.slots.tmp.0.clone()], Vec::new());
    while let Some(folder) = folders.pop() {
        for path in std::fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().path()) {
            if path.is_dir() {
                folders.push(path);
            } else if path != lab.state.join("agy-windows") && path != crate::common::isolated_install(&lab.slots.tmp.0) {
                // 쥔 잠금 파일은 Windows 에서 읽지 못한다. 글이 없는 파일이다.
                let locked = path.extension().is_some_and(|extension| extension == "lock");
                let bytes = if locked { Vec::new() } else { pm_infra::fs::read_bytes(&path).unwrap() };
                found.push((path, bytes));
            }
        }
    }
    found
}

fn has(bytes: &[u8], word: &str) -> bool {
    bytes.windows(word.len()).any(|part| part == word.as_bytes())
}

#[test]
fn the_key_stays_in_the_environment() {
    let mut lab = SessionLab::one_ticket("agy", "agy-mail-key");
    lab.allow_deliveries();
    let pm = lab.pm_session.to_string();
    lab.env.push(("PROVIDER_KEY", "provider-value".into()));
    let print = if cfg!(windows) { "command: set" } else { "command: env" };
    lab.pm(None, &["config", "verify", "shop", print]).ok();
    let key = |session: &str| lab.window_env(session).into_iter().find(|(name, _)| *name == WINDOW_NAMES[1]).unwrap().1.into_string().unwrap();
    let keys = [&pm, AGY_ROLE, OTHER].map(key);
    let mut heard = lab.shell(AGY_ROLE, JOIN).ok();
    heard += &lab.shell(&pm, "pm session assign developer T-0001 '쿠폰 칸을 더한다'").ok();
    heard += &lab.shell(AGY_ROLE, "pm session inbox").ok();

    #[cfg(target_os = "linux")]
    {
        let of = mark(&lab).split('-').next().unwrap().to_string();
        let proc = |name: &str| std::fs::read(format!("/proc/{of}/{name}")).unwrap();
        assert!(has(&proc("environ"), &keys[1]), "배달 프로세스에는 열쇠가 있어야 한다");
        assert!(!keys.iter().any(|key| has(&proc("cmdline"), key)), "명령 줄에 열쇠가 있다");
        assert!(!["ANTIGRAVITY_ROOT_CONVERSATION_ID", "PROVIDER_KEY"].iter().any(|name| has(&proc("environ"), name)));
    }
    let given = std::fs::read_to_string(lab.state.join("send-env")).unwrap();
    assert!(given.lines().any(|name| name == "ANTIGRAVITY_ROOT_CONVERSATION_ID") && !given.contains("PROVIDER_KEY"), "{given}");

    // 검증 명령이 환경을 통째로 찍어 기록에 남겨도 창의 것은 없다.
    lab.edit(AGY_ROLE, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round(AGY_ROLE, "T-0001/01-developer.md", "한 일");
    heard += &lab.shell(AGY_ROLE, "pm session submit").ok();
    let printed: Vec<_> = files(&lab).into_iter().filter(|(path, bytes)| !path.starts_with(&lab.state) && has(bytes, "PROVIDER_KEY=")).collect();
    assert!(!printed.is_empty(), "검증 명령의 환경이 기록에 없다: {CLUSTER}");
    assert!(!printed.iter().any(|(_, bytes)| has(bytes, "ANTIGRAVITY_")));

    // 실패의 글에 열쇠가 섞여 와도 가린다.
    lab.change_key(AGY_ROLE);
    let refused = send(&lab, &pm, "developer", "글").exits(1);
    assert!(refused.contains("invalid CSRF token (열쇠). 그 창에서"), "까닭이 다르다");
    lab.close_window(OTHER);
    heard += &refused;
    heard += &lab.shell(OTHER, "pm session join architect --task main").exits(1);
    lab.close_window(AGY_ROLE);
    lab.until("배달 프로세스의 끝", || !lab.delivering(AGY_ROLE));
    heard += &lab.shell(AGY_ROLE, "pm session").exits(0);

    for key in &keys {
        assert!(!heard.contains(key), "출력에 열쇠가 있다");
        for (path, bytes) in files(&lab) {
            assert!(!has(&bytes, key) && !path.to_string_lossy().contains(key), "파일에 열쇠가 있다: {}", path.display());
        }
    }
}

#[test]
fn joining_needs_the_window() {
    let lab = SessionLab::opened("agy", "agy-mail-needs");
    let pm = lab.pm_session.to_string();
    let before = lab.slots.leases();
    let refused = |session: &str, command: &str, without: Option<&str>| {
        assert_eq!(lab.agy_tool(session, session, "run_command", object(&[("CommandLine", text(command))])), None);
        let args: Vec<&str> = command.split(' ').skip(1).collect();
        let mut process = lab.pm_command(Some(session), &args);
        if let Some(name) = without {
            process.env_remove(name);
        }
        let run = lab.run_with(process, "");
        assert_eq!((run.code, lab.slots.leases() == before), (1, true), "{}{}", run.out, run.err);
        run.err
    };
    let bootstrap = format!("pm bootstrap --task {TASK}");
    for (session, command) in [(AGY_ROLE, JOIN), (pm.as_str(), bootstrap.as_str())] {
        for name in WINDOW_NAMES {
            let text = refused(session, command, Some(name));
            assert!(text.contains(&format!("이 명령의 환경에 {name} 이 없어 이 창에 메시지를 넣을 수 없다")), "{text}");
        }
        lab.close_window(session);
        let text = refused(session, command, None);
        assert!(text.contains("agy 의 창(127.0.0.1:") && text.contains("에 닿지 않아 메시지를 넣을 수 없다"), "{text}");
    }
}

#[test]
fn a_window_does_not_wait_with_a_command() {
    let (lab, pm) = joined("agy-mail-wait");
    let before = mark(&lab);
    let out = lab.shell(AGY_ROLE, "pm session inbox --wait").exits(1);
    assert!(out.contains("멈춤: 이 창에는 메시지가 저절로 들어온다. 들어오지 않으면 `pm session` 을 한 번 실행한다"), "{out}");
    assert!(mark(&lab) == before && lab.delivering(AGY_ROLE));
    send(&lab, &pm, "developer", "글").ok();
}

/// 보내던 명령을 끊어도 편지는 남고, 넣던 프로세스가 마저 넣는다.
#[cfg(unix)]
#[test]
fn ctrl_c_while_delivering_ends_130() {
    let (lab, pm) = joined("agy-mail-ctrl-c");
    lab.hold_harness("send");
    let child = lab.spawn_pm(&pm, &["session", "send", "developer", "글"]);
    lab.until("넣는 중", || lab.harness_calls("began", "send") == 1);
    assert!(std::process::Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap().success());
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(130), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("저장: 메시지 1 → developer"));
    assert_eq!(lab.row("developer").woke_to, 0);
    lab.release_harness("send");
    lab.until("마저 넣은 메시지", || lab.row("developer").woke_to == 1);
    assert_eq!(lab.woken(AGY_ROLE).len(), 1);
}
