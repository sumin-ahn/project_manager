//! 세션의 상태 보이기, 끝내기, 새 대화, 지켜보는 프로세스 띄우기(AT-012).

use crate::session_support::{SessionLab, PM_SESSION, SLOT};
use pm_core::session_rules::MailKind;
use pm_infra::session_store::{post, NewMail};
use pm_pycompat::pyjson::{loads, JValue};

const USER_SESSION: &str = "88880000-0000-4000-8000-000000000001";

fn opened(tag: &str) -> (SessionLab, String) {
    SessionLab::developing("claude", tag)
}

fn listed(lab: &SessionLab, session: Option<&str>) -> Vec<JValue> {
    let document = loads(&lab.pm(session, &["session", "list", "--json"]).ok()).unwrap();
    assert_eq!(document.get("schema"), Some(&JValue::Int(1)));
    match document.get("sessions") {
        Some(JValue::Arr(rows)) => rows.clone(),
        other => panic!("{other:?}"),
    }
}

fn text<'v>(row: &'v JValue, key: &str) -> Option<&'v str> {
    row.get(key).and_then(JValue::as_str)
}

fn sample() -> JValue {
    loads(include_str!("../../../manager-rs/crates/pm-manager-model/tests/fixtures/session-list.sample.json")).unwrap()
}

/// 관리자 앱의 시험 자료에서 그 이름의 줄.
fn sample_row(name: &str) -> JValue {
    let document = sample();
    let Some(JValue::Arr(rows)) = document.get("sessions") else { panic!("{document:?}") };
    rows.iter().find(|row| text(row, "name") == Some(name)).unwrap().clone()
}

/// 칸의 이름. 안에 객체가 든 칸은 그 이름까지다.
fn shape(value: &JValue) -> Vec<String> {
    match value {
        JValue::Obj(pairs) => pairs.iter().flat_map(|(key, value)| std::iter::once(key.clone()).chain(shape(value).into_iter().map(move |inner| format!("{key}.{inner}")))).collect(),
        JValue::Arr(items) => items.first().map(shape).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// 표와 JSON 이 같은 것을 보인다. 설정을 바꾸면 도는 값과 다르다고 알린다.
#[test]
fn the_list_shows_state_work_and_files() {
    // 맡긴 지 0분인 것을 보므로 맡긴 뒤의 사본에서 시작하지 않는다.
    let lab = SessionLab::opened("claude", "state-list");
    let session = lab.assigned("developer", "T-0001");
    lab.edit(&session, &lab.slot().join("a/x.txt"), "고침\n").ok();
    let conf = lab.home.join(".project_manager/local.conf");
    let changed = std::fs::read_to_string(&conf).unwrap().replace("delegate.developer.model=sonnet", "delegate.developer.model=opus");
    std::fs::write(conf, changed).unwrap();
    let out = lab.shell(PM_SESSION, "pm session list").ok();
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].starts_with("이름 ") && lines[0].contains("하네스와 모델") && lines[0].ends_with("마지막 움직임"), "{out}");
    assert!(lines[2].starts_with("developer  claude sonnet high  일하는 중  모름  T-0001 구현 (0분)  방금"), "{out}");
    assert!(out.contains(&format!("고치는 중인 파일 ({SLOT})\n  developer  a/x.txt\n")), "{out}");
    assert!(out.contains("설정과 다른 값으로 도는 세션: developer (설정은 claude opus high). 새로 띄울 때부터 쓴다."), "{out}");

    let rows = listed(&lab, None);
    assert_eq!(rows.iter().map(|row| text(row, "name").unwrap()).collect::<Vec<_>>(), ["pm", "developer"]);
    let developer = &rows[1];
    // 앱의 시험 자료와 칸의 이름과 차례가 같다. 자료를 고칠 때는 `pm-manager-model` 의 자료형도 함께 본다.
    assert_eq!(shape(developer), shape(&sample_row("developer-order")));
    assert_eq!((developer.get("is_pm"), text(developer, "state_text"), text(developer, "state_reason")), (Some(&JValue::Bool(false)), Some("일하는 중"), None));
    assert_eq!((developer.get("differs"), text(developer, "moved")), (Some(&JValue::Bool(true)), Some("방금")));
    let Some(JValue::Arr(work)) = developer.get("work") else { panic!("{developer:?}") };
    assert_eq!(text(&work[0], "text"), Some("T-0001 구현 (0분)"));
    assert_eq!((text(developer, "state"), text(developer, "opened_by"), text(developer, "attention")), (Some("working"), Some("pm"), None));
    assert_eq!(text(developer, "open_command"), Some(format!("claude attach {}", &session[..8]).as_str()));
    assert_eq!(developer.get("running").and_then(|values| text(values, "model")), Some("sonnet"));
    assert_eq!(developer.get("configured").and_then(|values| text(values, "model")), Some("opus"));
    assert_eq!(developer.get("editing"), Some(&JValue::Arr(vec![JValue::Str(format!("{SLOT}/a/x.txt"))])));
    assert!(text(developer, "last_move").unwrap().starts_with("20"));
    // 멈춘 세션은 하네스의 목록에 `status` 없이 남는다. 닫힌 것으로 읽는다.
    lab.stop_outside(&session);
    let stopped = listed(&lab, None);
    assert_eq!(text(&stopped[1], "state"), Some("closed"));
    assert!(text(&stopped[1], "attention").is_some(), "{stopped:?}");
    // PM 은 사용자가 띄웠고 하네스의 목록에 없다.
    assert_eq!((rows[0].get("is_pm"), rows[0].get("differs")), (Some(&JValue::Bool(true)), Some(&JValue::Bool(false))));
    assert_eq!((text(&rows[0], "state"), rows[0].get("configured")), (Some("closed"), Some(&JValue::Null)));
    assert!(text(&rows[0], "attention").is_none());
}

/// 보기만 하는 명령이라, 맞춘 판 기록이 옛 판이어도 파일을 고치거나 커밋하지 않는다. 앱이 되풀이해 부르는 나머지도 같다.
#[test]
fn listing_leaves_a_home_of_an_older_version_alone() {
    let (lab, _) = opened("state-older");
    let pin = lab.home.join(".project_manager/engine.pin");
    let now = std::fs::read_to_string(&pin).unwrap();
    let older = now.replace(&format!("version={}", pm_core::ENGINE_REV), "version=v1.9.0");
    assert_ne!(older, now);
    std::fs::write(&pin, &older).unwrap();
    std::fs::write(lab.home.join(".project_manager/install.json"), "{\"harnesses\": [\"claude\"]}").unwrap();
    let state = || (lab.slots.git(&lab.home, &["rev-parse", "HEAD"]), lab.slots.git(&lab.home, &["status", "--porcelain"]), std::fs::read_to_string(&pin).unwrap());
    let before = state();
    assert_eq!(listed(&lab, None).len(), 2);
    lab.pm(None, &["config", "status", "--json"]).ok();
    lab.pm(None, &["config", "delegate", "models", "--harness=claude", "--json"]).ok();
    lab.pm(None, &["local-conf", "--keys", "--json"]).ok();
    assert_eq!(state(), before);
}

/// 허용 대기, 닫혔는데 남은 일, 깨울 수 없는 메시지는 확인할 것으로 나온다. 하네스가 없으면 모름과 까닭이다.
#[test]
fn attention_and_unknown_states_carry_a_reason() {
    let (lab, session) = opened("state-attention");
    let attention = |state: Option<&str>| {
        lab.set_status(&session, state);
        let row = listed(&lab, None).remove(1);
        (text(&row, "state").unwrap().to_string(), text(&row, "attention").map(str::to_string))
    };
    let (state, why) = attention(Some("waiting"));
    assert!(state == "waiting" && why.unwrap().contains("허용을 기다린다"));
    assert_eq!(listed(&lab, None)[1].get("differs"), Some(&JValue::Bool(false)), "설정과 같은 값으로 돈다");
    // 할 것과 일이 하나씩 있을 때의 칸이 앱의 시험 자료와 같다. 표에는 나오지 않는다.
    let whole = loads(&lab.pm(None, &["session", "list", "--json"]).ok()).unwrap();
    assert_eq!(shape(&whole).iter().filter(|key| !key.contains('.')).collect::<Vec<_>>(), ["schema", "sessions", "progress"]);
    assert_eq!(shape(whole.get("progress").unwrap()), shape(sample().get("progress").unwrap()));
    assert!(!lab.pm(None, &["session", "list"]).ok().contains("내 차례"));
    let (state, why) = attention(None);
    assert!(state == "closed" && why.unwrap().contains("맡은 일이 있다"));
    assert_eq!(attention(Some("idle")), ("idle".to_string(), None));
    lab.shell(PM_SESSION, "pm session end developer --force").ok();
    lab.shell(USER_SESSION, "pm session join developer --task main").ok();
    lab.set_status(USER_SESSION, Some("waiting"));
    assert_eq!(text(&listed(&lab, None)[1], "attention"), Some("허용이나 답을 기다린다. 그 창에서 정한다"));
    lab.set_status(USER_SESSION, Some("idle"));
    lab.shell(PM_SESSION, "pm session send developer '글'").exits(1);
    let row = listed(&lab, None).remove(1);
    assert!(text(&row, "attention").unwrap().contains("깨울 수 없다"), "{row:?}");
    assert_eq!(text(&row, "open_command"), None, "도는 사용자의 세션을 한 번 더 열면 복사본이 생긴다");
    std::fs::remove_file(lab.harness()).unwrap();
    let row = listed(&lab, None).remove(1);
    assert_eq!((text(&row, "state"), text(&row, "state_text")), (Some("unknown"), Some("모름")));
    assert!(text(&row, "state_reason").unwrap().starts_with("`claude` 를 띄우지 못했다"), "{row:?}");
    assert!(lab.shell(PM_SESSION, "pm session list").ok().contains("상태를 모르는 세션: developer. `claude` 를 띄우지 못했다"));
}

/// 열린 일이 있으면 끝내지 않는다. `--force` 는 일을 취소하고 표시를 지우고 하네스를 끈다.
#[test]
fn ending_a_session_with_work_needs_force() {
    let (lab, session) = opened("state-end");
    lab.edit(&session, &lab.slot().join("a/x.txt"), "고침\n").ok();
    let text = lab.shell(PM_SESSION, "pm session end developer").exits(1);
    assert!(text.contains("developer 에 열린 일이 있다 (T-0001)") && text.contains("--force"), "{text}");
    assert_eq!(lab.row("developer").work.len(), 1);
    lab.shell(PM_SESSION, "pm session end pm").exits(1);
    lab.shell(PM_SESSION, "pm session end qa").exits(1);
    assert!(lab.pm(None, &["session", "end", "developer"]).exits(1).contains("--task <task>"));

    // 끄지 못하면 등록을 지우지 않는다. `--force` 면 지우고 직접 끄는 길을 보인다.
    lab.fail_harness("stop", Some("busy\n"));
    let id = lab.row("developer").id;
    let out = lab.pm(None, &["session", "end", "developer", "--task", "main", "--force"]).ok();
    assert!(out.starts_with(&format!("끝냄: developer (등록 번호 {id})\n취소한 일: T-0001. 라운드와 고치던 변경은 남아 있다\n끄지 못함: ")), "{out}");
    assert!(out.contains(&format!("claude attach {}", &session[..8])), "{out}");
    assert!(lab.records().named("main", "developer").is_none() && lab.editing().is_empty());
    assert_eq!(std::fs::read_to_string(lab.slot().join("a/x.txt")).unwrap(), "고침\n");
    assert_eq!(lab.mails().last().unwrap().kind, MailKind::Drop);
    assert!(lab.shell(PM_SESSION, "pm session inbox").ok().contains("맡은 일을 취소했다: T-0001"));

    lab.shell(USER_SESSION, "pm session join developer --task main").ok();
    lab.set_status(USER_SESSION, Some("idle"));
    assert!(lab.shell(PM_SESSION, "pm session end developer").ok().contains("창은 그대로다"), "사용자가 띄운 창은 끄지 않는다");
    assert!(lab.state.join("sessions").join(USER_SESSION).exists());
    assert!(lab.shell(USER_SESSION, "pm session inbox").exits(1).contains("등록하지 않았다"));
}

/// 일이 없는 세션의 하네스를 끄지 못하거나 상태를 모르면 행이 남는다.
#[test]
fn an_unstoppable_session_keeps_its_row() {
    let (lab, session) = opened("state-stuck");
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    lab.shell(&session, "pm session submit").ok();
    for command in ["agents", "stop"] {
        lab.fail_harness(command, Some("no daemon\n"));
        let text = lab.shell(PM_SESSION, "pm session end developer").exits(1);
        assert!(text.contains("끄지 못해") && text.contains("no daemon"), "{command}\n{text}");
        lab.row("developer");
        lab.fail_harness(command, None);
    }
    lab.shell(PM_SESSION, "pm session end developer").ok();
    assert!(std::fs::read_to_string(lab.state.join("sessions").join(&session)).unwrap().contains("stopped_at"));
}

/// 새 대화로 바꿔도 등록 번호와 편지가 이어진다. 열린 일이 있거나 사용자가 띄운 세션이면 바꾸지 않는다.
#[test]
fn a_new_conversation_keeps_the_registration() {
    let (lab, session) = opened("state-new");
    let text = lab.shell(PM_SESSION, "pm session assign developer T-0002 --new '글'").exits(1);
    assert!(text.contains("열린 일이 있다 (T-0001)"), "{text}");
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    lab.shell(&session, "pm session submit").ok();
    let before = lab.row("developer");
    let text = lab.shell(PM_SESSION, "pm session assign developer T-0002 --harness claude --model opus '글'").exits(1);
    assert!(text.contains("`--new` 를 함께 준다"), "{text}");
    let out = lab.shell(PM_SESSION, "pm session assign developer T-0002 --new '글'").ok();
    assert!(out.contains("세션 새 대화로 바꿈 (claude sonnet high, 앞 대화 모름)"), "{out}");
    let launched = lab.launches().pop().unwrap();
    assert!(launched.how == "new" && launched.session != session);
    lab.join(&launched.session);
    let after = lab.row("developer");
    assert_eq!((after.id, after.session.as_str()), (before.id, launched.session.as_str()));
    assert!(after.mail_to > before.mail_to);
    assert!(lab.shell(&session, "pm session inbox").exits(1).contains("등록하지 않았다"), "앞 대화는 더 이상 developer 가 아니다");

    lab.shell(PM_SESSION, "pm session end developer --force").ok();
    lab.shell(USER_SESSION, "pm session join developer --task main").ok();
    assert!(lab.shell(PM_SESSION, "pm session assign developer T-0002 --new '글'").exits(1).contains("사용자가 띄운 세션"));
}

/// 다른 티켓이고 대화가 많이 찼으면 새 대화로 바꾼다. 같은 티켓이면 이어 쓴다.
#[test]
fn a_full_conversation_is_replaced_for_another_ticket() {
    let (lab, session) = opened("state-full");
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    lab.shell(&session, "pm session submit").ok();
    lab.set_status(&session, Some("busy"));
    pm_infra::session_store::write_seen(&lab.engine_home(), &session, Some(95), None, None).unwrap();
    let out = lab.shell(PM_SESSION, "pm session assign developer T-0001 '더 하라'").ok();
    assert!(out.contains("세션 이어 씀 (claude sonnet high, 대화 95%)"), "{out}");
    lab.shell(&session, "pm session inbox").ok();
    pm_infra::session_store::write_seen(&lab.engine_home(), &session, Some(95), None, None).unwrap();
    lab.fill_round(&session, "T-0001/02-developer.md", "더 한 일");
    lab.shell(&session, "pm session submit").ok();
    pm_infra::session_store::write_seen(&lab.engine_home(), &session, Some(95), None, None).unwrap();
    let out = lab.shell(PM_SESSION, "pm session assign developer T-0002 '다른 일'").ok();
    assert!(out.contains("세션 새 대화로 바꿈 (claude sonnet high, 앞 대화 95%)"), "{out}");
}

/// 역할 세션이 남은 task 는 끝내지 않는다.
#[test]
fn a_task_with_role_sessions_does_not_end() {
    let (lab, _) = opened("state-task");
    for id in ["T-0001", "T-0002"] {
        std::fs::remove_file(lab.board().join(format!("tickets/claimed/{id}-x.md"))).unwrap();
    }
    lab.pm(None, &["config", "task", "close", "main"]).ok();
    let text = lab.pm(None, &["config", "task", "end", "main"]).exits(1);
    assert!(text.contains("developer") && text.contains("pm session end"), "{text}");
}

/// 맡기면 지켜보는 프로세스가 하나 뜨고, 도구 명령이 끝난 뒤에도 살며, 등록이 사라지면 끝난다.
#[test]
fn assigning_starts_one_detached_watcher() {
    let mut lab = SessionLab::opened("claude", "state-watch");
    lab.allow_watchers();
    let session = lab.assigned("developer", "T-0001");
    let id = lab.row("developer").id;
    let lock = lab.home.join(format!(".project_manager/.local/sessions/{id}.watch.lock"));
    let until = |held: bool| {
        let started = std::time::Instant::now();
        while pm_infra::fs::lock_is_held(&lock).unwrap() != held {
            assert!(started.elapsed().as_secs() < 30, "지켜보는 프로세스: 잠금이 {held} 가 되지 않는다");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    until(true);
    // 쉬는 세션에 온 편지는 보낸 명령이 깨우기 전에 끊겨도 이 프로세스가 나른다.
    lab.set_status(&session, Some("idle"));
    let home = lab.engine_home();
    pm_infra::pool_store::edit_records(&home, |records| {
        let mail = NewMail { kind: MailKind::Message, from: None, to: id, tickets: Vec::new(), rounds: Vec::new(), text: "글".into() };
        post(&home, &pm_infra::clock::SystemClock, records, mail)
    })
    .unwrap();
    let started = std::time::Instant::now();
    while lab.launches().last().unwrap().how != "resume" {
        assert!(started.elapsed().as_secs() < 60, "편지를 나르지 않는다");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    lab.shell(PM_SESSION, "pm session end developer --force").ok();
    until(false);
}

/// 등록하지 않은 세션에는 두 시작 명령만 보인다. 읽지 못하는 티켓은 까닭으로 보이고 나머지를 막지 않는다. JSON 에는 붙지 않는다.
#[test]
fn next_lines_name_what_can_be_done() {
    let lab = SessionLab::new("state-next");
    let text = lab.pm(Some("99990000-0000-4000-8000-0000000000ff"), &["session"]).ok();
    assert!(
        text.starts_with("이 세션은 등록하지 않았다.\n지금 할 수 있는 일\n  PM 으로 열기     main (닫힘): `pm bootstrap --task main`\n  역할 등록        `pm session join <이름> --task <task>`\n다른 일\n"),
        "{text}"
    );
    lab.open_pm();
    std::fs::write(lab.board().join("tickets/claimed/T-0009-broken.md"), "머리말이 없다\n").unwrap();
    std::fs::write(lab.board().join("tickets/claimed/T-0002-x.md"), std::fs::read_to_string(lab.board().join("tickets/claimed/T-0002-x.md")).unwrap().replace("tier: normal\n", "")).unwrap();
    let text = lab.shell(PM_SESSION, "pm session").ok();
    assert!(text.starts_with("main 의 pm 이다. 안 읽은 메시지 없음\n지금 할 수 있는 일\n"), "{text}");
    assert!(text.contains("T-0001 (tier: normal): `pm session assign developer T-0001 '<글>'`"), "{text}");
    assert!(text.contains("난이도") && text.contains("T-0002"), "{text}");
    assert!(text.contains("멈춘 일\n  ") && text.contains("T-0009-broken.md 를 읽을 수 없다"), "{text}");
    assert!(!lab.shell(PM_SESSION, "pm session list --json").ok().contains("할 수 있는 일"));

    // 맡긴 티켓은 다시 권하지 않고, 역할 세션에는 자기 일의 명령만 보인다.
    let session = lab.assigned("developer", "T-0001");
    let text = lab.shell(PM_SESSION, "pm session").ok();
    assert!(!text.contains("assign developer T-0001") && !text.contains("assign code-reviewer"), "{text}");
    let text = lab.shell(&session, "pm session").ok();
    assert!(text.contains("main 의 developer 다.") && text.contains("맡은 일\n  T-0001 구현") && text.contains("`pm session submit T-0001`"), "{text}");
    assert!(!text.contains("pm board") && !text.contains("pm session assign"), "{text}");
}

/// 다른 PM 홈에서 도는 같은 이름의 세션은 이 홈의 것이 아니다. 상태로 읽지도 끄지도 않는다.
#[test]
fn a_same_title_in_another_home_is_not_ours() {
    let lab = SessionLab::opened("claude", "state-title");
    lab.shell(PM_SESSION, "pm session assign developer T-0001 '글'").ok();
    let ours = lab.launches().pop().unwrap().session;
    lab.set_status(&ours, None);
    let other = "77770000-0000-4000-8000-000000000001";
    let elsewhere = lab.slots.tmp.0.join("other-home");
    std::fs::create_dir_all(&elsewhere).unwrap();
    crate::session_support::write(&lab.state.join("sessions").join(other), &format!("name\tmain developer\nstatus\tbusy\ncwd\t{}\n", elsewhere.display()));
    assert_eq!(text(&listed(&lab, None)[1], "state"), Some("closed"));
    let out = lab.shell(PM_SESSION, "pm session assign developer T-0002 '글'").ok();
    assert!(out.contains("세션 새로 띄움"), "{out}");
    assert_eq!(lab.launches().len(), 2);
    lab.shell(PM_SESSION, "pm session end developer --force").ok();
    let left = std::fs::read_to_string(lab.state.join("sessions").join(other)).unwrap();
    assert!(left.contains("status\tbusy"), "{left}");
}

/// 등록하지 않고 끝난 세션에는 거두고 다시 맡기라고 알리고, 그대로 하면 이어진다.
#[test]
fn an_unregistered_dead_session_names_end() {
    let lab = SessionLab::opened("claude", "state-dead");
    lab.shell(PM_SESSION, "pm session assign developer T-0001 '글'").ok();
    let launched = lab.launches().pop().unwrap().session;
    lab.stop_outside(&launched);
    let rows = listed(&lab, None);
    let attention = text(&rows[1], "attention").unwrap();
    assert!(attention.contains("`pm session end developer --force`") && !attention.contains("이어 연다"), "{attention}");
    let sent = lab.shell(PM_SESSION, "pm session send developer '글'").ok();
    assert!(sent.starts_with("보냄: 메시지 2 → developer (등록할 때 읽는다)\n아직 등록하지 않았다. 뜨지 않았으면 `pm session end developer --force`"), "{sent}");
    let refused = lab.shell(PM_SESSION, "pm session assign developer T-0001 '글'").exits(1);
    assert!(refused.contains("`pm session end developer --force`"), "{refused}");
    lab.shell(PM_SESSION, "pm session end developer --force").ok();
    lab.shell(PM_SESSION, "pm session assign developer T-0001 '글'").ok();
    assert_eq!(lab.launches().len(), 2);
}

/// 새 대화로 바꾸는 기준을 읽을 수 없으면 까닭을 내고 아무것도 쓰지 않는다.
#[test]
fn a_bad_checkpoint_value_is_refused() {
    let (lab, session) = opened("state-checkpoint");
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    lab.shell(&session, "pm session submit").ok();
    let conf = lab.home.join(".project_manager/local.conf");
    let good = std::fs::read_to_string(&conf).unwrap();
    std::fs::write(&conf, format!("{good}ctx.checkpoint_at_pct=많이\n")).unwrap();
    let text = lab.shell(PM_SESSION, "pm session assign developer T-0002 '다른 일'").exits(1);
    assert!(text.contains("ctx.checkpoint_at_pct") && text.contains("많이"), "{text}");
    assert!(!lab.round("T-0002/01-developer.md").exists() && lab.row("developer").work.is_empty());
    std::fs::write(&conf, good).unwrap();
    lab.shell(PM_SESSION, "pm session assign developer T-0002 '다른 일'").ok();
}

/// 사용자가 띄운 세션이 닫히면 메시지로 이어 열지 못한다. 사용자가 할 일을 말한다.
#[test]
fn a_closed_window_is_reopened_by_the_user() {
    let lab = SessionLab::opened("claude", "state-window");
    let window = "99990000-0000-4000-8000-00000000000a";
    lab.set_status(window, Some("idle"));
    lab.shell(window, "pm session join developer --task main").ok();
    let _ = lab.shell(PM_SESSION, "pm session assign developer T-0001 '글'");
    lab.set_status(window, None);
    let rows = listed(&lab, None);
    let attention = text(&rows[1], "attention").unwrap();
    assert!(attention.contains("사용자가 다시 열어 `pm session join developer --task main`") && !attention.contains("메시지를 보내면"), "{attention}");
}
