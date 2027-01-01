//! 새 세션이 앞 대화에 묻고 답을 받는다. 이어 연 대화와 `prev:` 행은 물음이 끝나면 없다. 지켜보는 프로세스는 진짜이고 하네스만 가짜다.

use crate::session_codex_turn::{end_turn, running, turn, turns};
use crate::session_support::{harness_of, write, Follower, SessionLab, CLUSTER, PM_SESSION, TASK};
use pm_core::handoff_text::{handoff_entry, HandoffFacts};
use pm_core::worktree_records::SessionRow;
use pm_infra::pool_store::edit_records;
use pm_infra::session_store::write_seen;

const ASK: &str = "pm session send prev:pm '만료를 30일로 정한 까닭'";
const BILLING_PM: &str = "bbbbbbbb-0000-4000-8000-000000000001";
const LOG: &str = ".project_manager/wiki/log/current.md";

fn open_question(lab: &SessionLab) -> Option<SessionRow> {
    lab.records().sessions.into_iter().find(SessionRow::is_previous)
}

/// 안내 줄. 없으면 None 이다.
fn offer(shown: &str) -> Option<&str> {
    shown.lines().find(|line| line.trim_start().starts_with("앞 대화에 묻기"))
}

/// 그 대화의 마지막 턴이 끝난다.
fn rest(lab: &SessionLab, session: &str) {
    match harness_of(session).0 {
        "codex" | "agy" => end_turn(lab, turns(lab).into_iter().rfind(|(_, launch)| launch.session == session).unwrap().0, 0, ""),
        _ => lab.set_status(session, Some("idle")),
    }
}

/// `asker` 가 `shown` 에 나온 명령으로 묻고, 앞 대화가 자기에게 나온 명령으로 답하고, 이어 연 것이 모두 없어진다.
fn converse(lab: &SessionLab, asker: &str, shown: &str, before: &str, name: &str) {
    let follower = Follower::new(lab);
    if harness_of(asker).0 == "claude" {
        lab.set_status(asker, Some("busy"));
    }
    assert!(shown.find("\n다른 일\n").is_some_and(|at| offer(&shown[at..]).is_some()), "{shown}");
    let (launched, mailed) = (lab.launches().len(), lab.mails().len());
    let sent = follower.run(asker, shown, &format!("pm session send prev:{name}"), &[("<물음>", "만료를 30일로 정한 까닭")]).ok();
    assert!(sent.contains(&format!("보냄: 메시지 {} → prev:{name}", mailed + 1)) && sent.contains("\n답은 메시지로 온다. 기다리지 않고 일한다."), "{sent}");
    lab.until("이어 열기", || lab.launches().len() > launched);
    let launch = lab.launches().pop().unwrap();
    assert_eq!(launch.session, before, "{launch:?}");
    assert!(launch.line().contains(&format!("prev:{name} 에게. `pm session inbox` 를 실행해 읽는다.")) && !launch.line().contains("만료"), "{launch:?}");
    let row = open_question(lab).unwrap();
    assert!(row.work.is_empty() && row.session == before, "{row:?}");
    if harness_of(before).0 == "codex" && name != "pm" {
        assert!(launch.args.join(" ").contains("-m gpt-5.5 "), "띄울 때의 모델을 잇는다: {launch:?}");
    }

    let read = lab.shell(before, "pm session inbox").ok();
    assert!(read.contains("만료를 30일로 정한 까닭") && read.contains(&format!("하던 일은 {name} ")), "{read}");
    let answered = follower.run(before, &read, &format!("pm session send {name}"), &[("<답>", "쿠폰의 법정 기한이 30일이다")]).ok();
    assert!(!answered.contains("답하기") && !answered.contains("맡은 일이 없다"), "{answered}");
    rest(lab, before);
    lab.until("물음의 끝", || open_question(lab).is_none());
    if name != "pm" && matches!(harness_of(asker).0, "codex" | "agy") {
        // `pm` 이 띄운 세션은 답이 새 턴이 된다.
        lab.until("답으로 깨어난 턴", || turns(lab).iter().any(|(_, launch)| launch.session == asker));
        rest(lab, asker);
    }
    lab.until("턴의 끝", || running(lab) == 0);
    if harness_of(before).0 == "claude" {
        let status = std::fs::read_to_string(lab.state.join("sessions").join(before)).unwrap_or_default();
        assert!(!status.contains("status\t"), "이어 연 대화가 켜져 있다: {status}");
    }

    let inbox = lab.shell(asker, "pm session inbox").ok();
    assert!(inbox.contains(&format!("의 prev:{name} ")) && inbox.contains("쿠폰의 법정 기한이 30일이다"), "{inbox}");
    let mails = lab.mails();
    let routes: Vec<(&str, &str, &str)> = mails[mailed..].iter().map(|mail| (mail.from_name.as_str(), mail.to_name.as_str(), mail.text.as_str())).collect();
    let previous = format!("prev:{name}");
    assert_eq!(routes, [(name, previous.as_str(), "만료를 30일로 정한 까닭"), (previous.as_str(), name, "쿠폰의 법정 기한이 30일이다")]);
    // 답한 뒤에 다시 물을 수 있다.
    assert!(offer(&lab.shell(asker, "pm session").ok()).is_some());
}

fn a_new_pm(harness: &str) {
    let (mut lab, next) = SessionLab::handed(harness, &format!("prev-pm-{harness}"));
    lab.allow_watchers();
    lab.allow_deliveries();
    let shown = lab.shell(&next, &format!("pm bootstrap --task {TASK}")).ok();
    assert!(offer(&shown).unwrap().contains(&format!("물음마다 앞 대화({harness}, 찬 정도 모름")), "{shown}");
    converse(&lab, &next, &shown, lab.pm_session, "pm");
}

#[test]
fn a_new_pm_asks_the_conversation_before_it_claude() {
    a_new_pm("claude");
}

#[test]
fn a_new_pm_asks_the_conversation_before_it_codex() {
    a_new_pm("codex");
}

#[test]
fn a_new_pm_asks_the_conversation_before_it_opencode() {
    a_new_pm("opencode");
}

#[test]
fn a_new_pm_asks_the_conversation_before_it_agy() {
    a_new_pm("agy");
}

/// 대화가 차서 새 대화로 바뀐 Developer. 등록의 출력이 안내한다.
fn a_renewed_role(harness: &str) {
    let (mut lab, before) = SessionLab::developing(harness, &format!("prev-role-{harness}"));
    edit_records(&lab.engine_home(), |records| {
        records.named_mut(TASK, "developer").unwrap().work.clear();
        Ok(())
    })
    .unwrap();
    lab.set_status(&before, Some("idle"));
    lab.shell(lab.pm_session, "pm session assign developer T-0002 '둘째' --new").ok();
    let renewed = lab.launched();
    assert_ne!(renewed, before);
    if harness == "claude" {
        lab.set_status(&before, None);
    }
    let joined = lab.join(&renewed);
    lab.allow_watchers();
    converse(&lab, &renewed, &joined, &before, "developer");
    assert_eq!(lab.row("developer").work.len(), 1);
}

#[test]
fn a_renewed_role_asks_the_conversation_before_it_claude() {
    a_renewed_role("claude");
}

#[test]
fn a_renewed_role_asks_the_conversation_before_it_codex() {
    a_renewed_role("codex");
}

#[test]
fn a_renewed_role_asks_the_conversation_before_it_opencode() {
    a_renewed_role("opencode");
}

#[test]
fn a_renewed_role_asks_the_conversation_before_it_agy() {
    a_renewed_role("agy");
}

/// 프로젝트에 하나인 세션도 같다.
#[test]
fn a_renewed_reviewer_asks_the_conversation_before_it() {
    let (mut lab, _) = SessionLab::submitted("prev-reviewer");
    let before = lab.assigned_review(CLUSTER);
    lab.set_status(&before, Some("idle"));
    lab.shell(PM_SESSION, &format!("pm session assign code-reviewer {CLUSTER} '새로 본다' --new")).exits(1);
    edit_records(&lab.engine_home(), |records| {
        records.named_mut("", "code-reviewer").unwrap().work.clear();
        Ok(())
    })
    .unwrap();
    lab.shell(PM_SESSION, &format!("pm session assign code-reviewer {CLUSTER} '새로 본다' --new")).ok();
    lab.set_status(&before, None);
    let renewed = lab.launched();
    let joined = lab.join(&renewed);
    lab.allow_watchers();
    converse(&lab, &renewed, &joined, &before, "code-reviewer");
}

/// 사용자가 열어 둔 Claude 창은 끄지도 잇지도 않는다. 복사본이 답하고 다음 물음도 그 복사본이 잇는다.
#[test]
fn an_open_window_is_left_alone() {
    let (mut lab, next) = SessionLab::handed("claude", "prev-window");
    lab.allow_watchers();
    lab.open_claude_window(PM_SESSION);
    let window = || std::fs::read_to_string(lab.state.join("sessions").join(PM_SESSION)).unwrap();
    let before = window();
    lab.shell(&next, ASK).ok();
    let copy = lab.launches().pop().unwrap();
    assert_eq!((copy.how.as_str(), copy.from.as_str(), copy.args[2].as_str()), ("copy", PM_SESSION, "--fork-session"), "{copy:?}");
    assert_eq!((open_question(&lab).unwrap().session, lab.row("pm").previous.unwrap().session), (copy.session.clone(), copy.session.clone()));
    lab.shell(&copy.session, "pm session inbox").ok();
    lab.shell(&copy.session, "pm session send pm '답'").exits(1);
    lab.set_status(&copy.session, Some("idle"));
    lab.until("물음의 끝", || open_question(&lab).is_none());
    assert_eq!((window(), lab.harness_calls("began", "stop")), (before, 1));
    // 멈춘 지 1초가 넘어야 같은 번호로 이어진다.
    std::thread::sleep(std::time::Duration::from_millis(1_100));
    lab.shell(&next, ASK).ok();
    let again = lab.launches().pop().unwrap();
    assert_eq!((again.how.as_str(), again.session.as_str()), ("resume", copy.session.as_str()), "{again:?}");
}

/// 답하는 동안 앞 대화는 어디에도 쓰지 못하고 PM 의 일을 하지 못하고 다른 세션에 보내지 못한다. 새 세션은 그대로 한다. `prev:` 이름은 일을 맡지 못한다.
#[test]
fn the_conversation_before_only_answers() {
    let (lab, next) = SessionLab::handed("claude", "prev-answers");
    let developer = {
        lab.shell(&next, "pm session assign developer T-0001 '글'").ok();
        let session = lab.launched();
        lab.join(&session);
        session
    };
    lab.shell(&next, ASK).ok();
    lab.shell(PM_SESSION, "pm session inbox").ok();
    let note = lab.home.join(".project_manager/wiki/roadmap.md");
    for path in [&lab.slot().join("a/x.txt"), &lab.round("T-0001/01-developer.md"), &note, &lab.slots.tmp.0.join("outside.txt")] {
        let refused = lab.edit(PM_SESSION, path, "x\n").denial();
        assert!(refused.contains("앞 대화는 답만 한다. 고치거나 시킬 것은 답에 적는다: `pm session send pm '<답>'`"), "{}: {refused}", path.display());
    }
    for command in ["pm session assign developer T-0002 '글'", "pm handoff --task main --user-ack main '글'", "pm session end developer", "pm session rename developer developer-order", "pm bootstrap --task main"] {
        assert!(lab.shell(PM_SESSION, command).denial().contains("앞 대화는 답만 한다"), "{command}");
    }
    // 훅을 거치지 않아도 같다.
    assert!(lab.pm(Some(PM_SESSION), &["session", "end", "developer", "--force"]).exits(1).contains("앞 대화는 답만 한다"));
    lab.shell(PM_SESSION, "pm session submit '제목'").exits(1);
    for to in ["developer", "prev:pm", "pm@billing"] {
        let refused = lab.shell(PM_SESSION, &format!("pm session send {to} '글'")).exits(1);
        assert!(refused.contains("앞 대화는 물은 세션에만 답한다: `pm session send pm '<답>'`"), "{refused}");
    }
    assert!(open_question(&lab).unwrap().work.is_empty() && lab.editing().is_empty());

    lab.edit(&next, &note, "x\n").ok();
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "x\n").ok();
    for command in ["pm session assign prev:pm T-0002 '글'", "pm session join prev:developer --task main", "pm session rename developer prev:developer"] {
        assert!(lab.shell(&next, command).exits(1).contains("세션 이름"), "{command}");
    }
    let missing = lab.shell(&next, "pm session send qa '글'").exits(1);
    assert!(missing.contains("있는 세션: developer\n"), "앞 대화는 보낼 수 있는 세션이 아니다: {missing}");
    let listed = lab.shell(&next, "pm session list").ok();
    assert!(listed.lines().any(|line| line.starts_with("prev:pm") && line.contains("물음에 답하는 앞 대화")) && !listed.contains("확인할 세션: prev:pm"), "{listed}");
}

/// 이어 열지 못하면 까닭을 한 번 알리고 행이 남지 않는다. 부른 자리에서 아는 하네스는 종료 1, 턴이 실패한 뒤에 아는 하네스는 메시지다.
#[test]
fn an_unreachable_conversation_is_told() {
    for harness in ["claude", "opencode"] {
        let (lab, next) = SessionLab::handed(harness, &format!("prev-missed-{harness}"));
        if harness == "claude" { lab.fail_harness("bg", Some("usage limit\n")) } else { lab.set_status(lab.pm_session, None) }
        let refused = lab.shell(&next, ASK).exits(1);
        let reason = if harness == "claude" { "usage limit" } else { "이 없다" };
        assert!(refused.contains("멈춤: 앞 대화에 물을 수 없다. prev:pm 를 깨우지 못했다.") && refused.contains(reason) && refused.contains(". 기록으로 이어 간다") && !refused.contains("다시 맡긴다"), "{refused}");
        assert!(open_question(&lab).is_none() && lab.mails().iter().all(|mail| mail.to_name == "prev:pm"), "{:?}", lab.mails());
        assert!(offer(&lab.shell(&next, "pm").ok()).is_some());
    }

    let (mut lab, next) = SessionLab::handed("codex", "prev-missed-codex");
    lab.allow_watchers();
    assert!(lab.shell(&next, ASK).ok().starts_with("보냄: 메시지 1 → prev:pm\n"));
    let (number, _) = turn(&lab, 1);
    end_turn(&lab, number, 1, "한도 초과");
    lab.until("물음의 끝", || open_question(&lab).is_none());
    let told: Vec<String> = lab.mails().into_iter().filter(|mail| mail.to_name == "pm").map(|mail| mail.text).collect();
    assert_eq!(told, ["앞 대화가 메시지 1 에 답하지 못했다. 종료 1. 한도 초과. 기록과 코드로 이어 간다"]);
    // 늦은 답은 받지 않는다. 새 세션은 다시 물을 수 있다.
    assert!(lab.shell(lab.pm_session, "pm session send pm '늦은 답'").exits(1).contains("이 세션은 등록하지 않았다"));
    lab.shell(&next, ASK).ok();
    assert_eq!(turn(&lab, 2).1.session, lab.pm_session);
}

/// 답하는 중에 온 물음은 대화를 또 열지 않는다. 읽지 않은 물음을 두고는 답하지 못해 한 답에 모인다.
#[test]
fn questions_share_one_answer() {
    let (lab, next) = SessionLab::handed("claude", "prev-together");
    lab.shell(&next, ASK).ok();
    let launched = lab.launches().len();
    lab.shell(PM_SESSION, "pm session inbox").ok();
    let shown = lab.shell(&next, "pm").ok();
    assert!(offer(&shown).unwrap().contains("메시지 1 에 답하는 중이다. 더 물을 것은 지금 함께 보낸다: `pm session send prev:pm '<물음>'`"), "{shown}");
    assert!(lab.shell(&next, "pm session send prev:pm '뺀 경우'").ok().starts_with("보냄: 메시지 2 → prev:pm\n"));
    assert_eq!(lab.launches().len(), launched);
    let refused = lab.shell(PM_SESSION, "pm session send pm '하나만'").exits(1);
    assert!(refused.contains("멈춤: 읽지 않은 물음이 있다. `pm session inbox` 로 읽고 함께 답한다"), "{refused}");
    assert!(lab.shell(PM_SESSION, "pm session inbox").ok().contains("뺀 경우"));
    lab.shell(PM_SESSION, "pm session send pm '둘 다'").exits(1);
    assert_eq!(lab.mails().len(), 3);
    // 길거나 빈 물음은 보내지 않는다.
    lab.shell(&next, "pm session send prev:pm ''").exits(1);
    assert!(lab.shell_with(&next, "pm session send prev:pm -", &"가".repeat(2_001)).exits(1).contains("글이 2001자다"));
    assert_eq!(lab.mails().len(), 3);
}

/// 한 대화가 두 task 의 PM 을 차례로 했다. 다른 task 의 PM 으로 일하는 동안에는 앞 대화가 아니고, 물음은 한 번에 한 이름의 것만 받는다.
#[test]
fn one_conversation_answers_one_name_at_a_time() {
    let (lab, next) = SessionLab::handed("claude", "prev-two-names");
    lab.pm(None, &["config", "task", "new", "billing"]).ok();
    lab.shell(PM_SESSION, "pm bootstrap --task billing").ok();
    assert_eq!(offer(&lab.shell(&next, "pm").ok()), None);
    let refused = lab.shell(&next, ASK).exits(1);
    assert!(refused.contains("멈춤: 앞 대화에 물을 수 없다. 그 대화는 지금 billing 의 pm 이다. 그 세션에 보낸다: `pm session send pm@billing '<글>'`"), "{refused}");
    lab.shell(BILLING_PM, "pm bootstrap --task billing --force").ok();
    lab.shell(&next, ASK).ok();
    assert_eq!(offer(&lab.shell(BILLING_PM, "pm").ok()), None);
    let refused = lab.shell(BILLING_PM, ASK).exits(1);
    assert!(refused.contains("그 대화는 지금 다른 물음에 답하는 중이다. 잠시 뒤에 다시 묻는다"), "{refused}");
    assert_eq!(lab.mails().len(), 1);
    // 사용자나 PM 이 물음을 거두면 나중 물음이 된다.
    lab.shell(&next, "pm session end prev:pm").ok();
    assert!(open_question(&lab).is_none());
    lab.shell(BILLING_PM, ASK).ok();
    assert_eq!(open_question(&lab).unwrap().task, "billing");
}

/// 이 PC 에서 인계를 두 번 적었거나 기록을 보관 조각으로 옮겼어도 묻는다. 다른 PC 의 인계가 뒤에 있으면 안내하지 않고 물어도 거절한다.
#[test]
fn a_handoff_from_another_pc_is_not_asked() {
    let (lab, next) = SessionLab::handed("claude", "prev-other-pc");
    let handed = lab.shell(&next, "pm handoff --task main --user-ack main '다음: 둘.'").ok();
    assert!(handed.contains("\n이 창은 닫아도 된다. 다음 세션이 물으면 이 대화를 이어 연다\n"), "{handed}");
    // 터미널에서 한 번 더 적는다. 앞 대화는 그대로이고 차수만 는다.
    let again = lab.pm(None, &["handoff", "--task", TASK, "--user-ack", TASK, "다음: 셋."]).ok();
    assert!(again.contains("3차") && !again.contains("이 창은 닫아도 된다"), "{again}");
    lab.shell(PM_SESSION, "pm bootstrap --task main").ok();
    lab.pm(None, &["log", "archive", "--keep-last", "1"]).ok();
    assert!(offer(&lab.shell(PM_SESSION, "pm").ok()).is_some());
    assert_eq!(lab.row("pm").previous.map(|previous| (previous.session, previous.handoff)), Some((next, Some(3))));

    let other = handoff_entry(TASK, 4, "2027-01-03", "다른 PC 의 글", &HandoffFacts::default());
    write(&lab.home.join(LOG), &format!("{}\n{other}\n", lab.read(LOG).trim_end()));
    assert_eq!(offer(&lab.shell(PM_SESSION, "pm").ok()), None);
    let refused = lab.shell(PM_SESSION, ASK).exits(1);
    assert!(refused.contains("멈춤: 앞 대화에 물을 수 없다. 마지막 인계(4차)는 다른 PC 에서 했다. 기록으로 이어 간다"), "{refused}");
    assert!(lab.mails().is_empty() && open_question(&lab).is_none());
}

/// 물으면 압축될 만큼 찬 대화에는 묻지 않는다. 찬 정도를 모르면 묻는다. 설정이 틀려 판정하지 못하면 까닭을 보이고 `pm` 은 그대로 끝난다.
#[test]
fn a_nearly_full_conversation_is_not_asked() {
    let (lab, next) = SessionLab::handed("claude", "prev-full");
    let full = |pct| write_seen(&lab.engine_home(), PM_SESSION, Some(pct), None, None).unwrap();
    full(87);
    assert_eq!(offer(&lab.shell(&next, "pm").ok()), None);
    let refused = lab.shell(&next, ASK).exits(1);
    assert!(refused.contains("멈춤: 앞 대화에 물을 수 없다. 87% 차서 물으면 압축된다. 기록으로 이어 간다") && lab.mails().is_empty(), "{refused}");
    full(86);
    let shown = lab.shell(&next, "pm").ok();
    assert!(offer(&shown).unwrap().contains("(claude, 86% 참, 방금까지 씀)"), "{shown}");
    let conf = lab.read(".project_manager/local.conf");
    write(&lab.home.join(".project_manager/local.conf"), &format!("{conf}ctx.compact_at_pct=많이\n"));
    let shown = lab.pm(Some(&next), &["session"]).ok();
    assert!(offer(&shown).unwrap().contains("설정 ctx.compact_at_pct 의 값 \"많이\" 가 정수가 아니다"), "{shown}");
    assert!(lab.pm(Some(&next), &["session", "send", "prev:pm", "물음"]).exits(1).contains("정수가 아니다"));
    write(&lab.home.join(".project_manager/local.conf"), &conf);
    lab.shell(&next, ASK).ok();
}

/// 그 이름을 지금 쓰는 세션만 묻는다. 앞 대화가 없는 세션에는 안내가 없다.
#[test]
fn only_the_holder_of_the_name_asks() {
    let (lab, next) = SessionLab::handed("claude", "prev-holder");
    lab.pm(None, &["config", "task", "new", "billing"]).ok();
    lab.shell(BILLING_PM, "pm bootstrap --task billing").ok();
    lab.shell(&next, "pm session assign developer T-0001 '글'").ok();
    let developer = lab.launched();
    let joined = lab.join(&developer);
    assert!(offer(&joined).is_none() && !joined.contains("다른 일"), "{joined}");
    let refused = lab.shell(&developer, ASK).exits(1);
    assert!(refused.contains("멈춤: 앞 대화에는 그 이름을 지금 쓰는 세션만 묻는다. 이 세션은 `pm session send prev:developer '<물음>'` 로 묻는다"), "{refused}");
    for (session, name) in [(developer.as_str(), "developer"), (BILLING_PM, "pm")] {
        assert_eq!(offer(&lab.shell(session, "pm").ok()), None);
        let refused = lab.shell(session, &format!("pm session send prev:{name} '물음'")).exits(1);
        assert!(refused.contains(&format!("이 PC 에 {name} 의 앞 대화가 없다. 기록으로 이어 간다")), "{refused}");
    }
    assert!(lab.pm(None, &["session", "send", "prev:pm", "물음"]).exits(1).contains("등록하지 않았다"));
    assert_eq!(offer(&lab.pm(None, &[]).ok()), None);
    assert!(open_question(&lab).is_none());
}

/// 물은 세션의 이름을 바꿔도 답은 지금 이름으로 간다. 거둔 물음은 물은 세션에 알린다. 물은 세션이 끝나면 앞 대화도 끝난다.
#[test]
fn the_question_follows_its_asker() {
    let (mut lab, before) = SessionLab::developing("claude", "prev-follow");
    edit_records(&lab.engine_home(), |records| {
        records.named_mut(TASK, "developer").unwrap().name = "developer#2".into();
        Ok(())
    })
    .unwrap();
    edit_records(&lab.engine_home(), |records| {
        let row = records.named_mut(TASK, "developer#2").unwrap();
        row.work.clear();
        row.leave(None);
        row.session = "77770000-0000-4000-8000-000000000001".into();
        Ok(())
    })
    .unwrap();
    let asker = lab.row("developer#2").session;
    lab.set_status(&before, None);
    lab.shell(&asker, "pm session send prev:developer#2 '물음'").ok();
    lab.shell(PM_SESSION, "pm session rename 'developer#2' 'developer#refund'").ok();
    let read = lab.shell(&before, "pm session inbox").ok();
    assert!(read.contains("`pm session send developer#refund '<답>'`"), "{read}");
    lab.shell(PM_SESSION, "pm session end prev:developer#refund").ok();
    assert_eq!(lab.mails().last().map(|mail| (mail.to_name.as_str().to_string(), mail.text.clone())), Some(("developer#refund".into(), "앞 대화가 메시지 2 에 답하지 못했다. 물음을 거뒀다. 기록과 코드로 이어 간다".into())));

    lab.set_status(&before, None);
    lab.allow_watchers();
    lab.shell(&asker, "pm session send prev:developer#refund '물음'").ok();
    lab.shell(PM_SESSION, "pm session end 'developer#refund'").ok();
    let mailed = lab.mails().len();
    assert!(lab.shell(&before, "pm session send pm '글'").exits(1).contains("물은 세션이 끝났다. 더 할 일이 없다"));
    lab.set_status(&before, Some("idle"));
    lab.until("물음의 끝", || open_question(&lab).is_none());
    assert_eq!(lab.mails().len(), mailed);
}

/// 지켜보는 프로세스가 죽으면 도는 턴도 끝나고, 다음 명령이 다시 띄운 것이 까닭을 알리고 정리한다.
#[cfg(unix)]
#[test]
fn a_question_survives_a_killed_engine() {
    let (mut lab, next) = SessionLab::handed("codex", "prev-killed");
    lab.shell(&next, ASK).ok();
    let id = open_question(&lab).unwrap().id;
    lab.allow_watchers();
    let mut watcher = lab.pm_command(None, &["session", "watch", &id.to_string()]).stdin(std::process::Stdio::null()).spawn().unwrap();
    turn(&lab, 1);
    watcher.kill().unwrap();
    watcher.wait().unwrap();
    lab.until("턴의 끝", || running(&lab) == 0);
    assert!(open_question(&lab).is_some());
    lab.shell(&next, "pm bootstrap --task main").ok();
    lab.until("물음의 끝", || open_question(&lab).is_none());
    let told = lab.mails().pop().unwrap();
    assert!(told.to_name == "pm" && told.text.contains("턴이 끝나기 전에 지켜보는 프로세스가 사라졌다"), "{told:?}");
    assert_eq!(lab.launches().iter().filter(|launch| launch.how != "queue").count(), 1);
    lab.until("알림을 받은 창", || running(&lab) == 0);
}

/// 묻다가 끊으면 130 이고 물음은 남는다. 지켜보는 프로세스가 마저 이어 연다.
#[cfg(unix)]
#[test]
fn an_interrupted_question_ends_130() {
    let (mut lab, next) = SessionLab::handed("claude", "prev-ctrl-c");
    lab.allow_watchers();
    lab.hold_harness("bg");
    let child = lab.spawn_pm(&next, &["session", "send", "prev:pm", "물음"]);
    lab.until("이어 여는 중", || lab.harness_calls("began", "bg") == 1);
    assert!(std::process::Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap().success());
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(130), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("저장: 메시지 1 → prev:pm"));
    lab.release_harness("bg");
    lab.until("마저 이어 연 대화", || open_question(&lab).is_some_and(|row| row.woke_to == 1));
    lab.shell(PM_SESSION, "pm session inbox").ok();
    lab.shell(PM_SESSION, "pm session send pm '답'").exits(1);
    lab.set_status(PM_SESSION, Some("idle"));
    lab.until("물음의 끝", || open_question(&lab).is_none());
}

/// 등록하지 않은 채 켜진 대화. `known` 은 사용자의 창과 물은 세션이다.
fn left_on(lab: &SessionLab, known: &[&str]) -> Vec<String> {
    let files = std::fs::read_dir(lab.state.join("sessions")).unwrap().map(|entry| entry.unwrap());
    let on = files.filter(|entry| std::fs::read_to_string(entry.path()).unwrap().contains("status\t")).map(|entry| entry.file_name().into_string().unwrap());
    on.filter(|session| !known.contains(&session.as_str())).collect()
}

/// 이어 연 대화가 물음을 모두 읽고 답한 뒤 쉰다. 읽은 글이다.
fn answer_all(lab: &SessionLab, session: &str) -> String {
    let read = lab.shell(session, "pm session inbox").ok();
    lab.shell(session, "pm session send pm '답'").ok();
    lab.set_status(session, Some("idle"));
    read
}

/// 나란히 보낸 물음은 대화를 하나만 연다. 먼저 온 물음이 이어 여는 동안 뒤의 물음은 기다린다.
#[test]
fn questions_at_once_open_one_conversation() {
    for window in [false, true] {
        let (mut lab, next) = SessionLab::handed("claude", &format!("prev-at-once-{window}"));
        lab.allow_watchers();
        lab.set_status(&next, Some("busy"));
        if window {
            lab.open_claude_window(PM_SESSION);
        }
        lab.hold_harness("bg");
        let first = lab.spawn_pm(&next, &["session", "send", "prev:pm", "첫째 물음"]);
        lab.until("첫 이어 열기", || lab.harness_calls("began", "bg") == 1);
        let second = lab.spawn_pm(&next, &["session", "send", "prev:pm", "둘째 물음"]);
        lab.until("둘째 물음", || lab.mails().len() == 2);
        // 막지 못하면 이 사이에 한 번 더 연다.
        std::thread::sleep(std::time::Duration::from_millis(700));
        lab.release_harness("bg");
        for asked in [first, second] {
            let output = asked.wait_with_output().unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        }
        assert_eq!(lab.harness_calls("began", "bg"), 1);
        let opened = lab.launches().pop().unwrap();
        assert_eq!((opened.how.as_str(), open_question(&lab).unwrap().session), (if window { "copy" } else { "resume" }, opened.session.clone()));
        let read = answer_all(&lab, &opened.session);
        assert!(read.contains("첫째 물음") && read.contains("둘째 물음"), "{read}");
        lab.until("물음의 끝", || open_question(&lab).is_none());
        let known: &[&str] = if window { &[&next, PM_SESSION] } else { &[&next] };
        assert_eq!(left_on(&lab, known), [""; 0]);
    }
}

/// 앞의 물음이 이어 열지 못해도 기다리던 물음은 남아 마저 연다.
#[test]
fn a_failed_opening_keeps_the_waiting_question() {
    let (lab, next) = SessionLab::handed("claude", "prev-first-failed");
    lab.hold_harness("bg");
    write(&lab.state.join("fail-next-bg"), "한도 초과\n");
    let first = lab.spawn_pm(&next, &["session", "send", "prev:pm", "첫째 물음"]);
    lab.until("첫 이어 열기", || lab.harness_calls("began", "bg") == 1);
    let second = lab.spawn_pm(&next, &["session", "send", "prev:pm", "둘째 물음"]);
    lab.until("둘째 물음", || lab.mails().len() == 2);
    lab.release_harness("bg");
    let (first, second) = (first.wait_with_output().unwrap(), second.wait_with_output().unwrap());
    let refused = String::from_utf8_lossy(&first.stderr);
    assert!(first.status.code() == Some(1) && refused.contains("한도 초과") && String::from_utf8_lossy(&first.stdout).contains("저장: 메시지 1 → prev:pm"), "{refused}");
    assert!(second.status.success(), "{}", String::from_utf8_lossy(&second.stderr));
    assert_eq!(lab.launches().pop().unwrap().session, PM_SESSION);
    let read = lab.shell(PM_SESSION, "pm session inbox").ok();
    assert!(read.contains("첫째 물음") && read.contains("둘째 물음"), "{read}");
}

/// 깨우던 명령이 죽으면 기다리던 물음이 바로 이어받는다. 기다리다 끊으면 130 이고 물음은 남는다.
#[cfg(unix)]
#[test]
fn a_dead_sender_does_not_block_the_next() {
    let (lab, next) = SessionLab::handed("claude", "prev-dead-sender");
    lab.hold_harness("agents");
    let ask = |text: &str, known: usize| {
        let child = lab.spawn_pm(&next, &["session", "send", "prev:pm", text]);
        lab.until("물음", || lab.mails().len() > known);
        child
    };
    let mut first = ask("첫째 물음", 0);
    lab.until("목록 묻기", || lab.harness_calls("began", "agents") == 1);
    let second = ask("둘째 물음", 1);
    assert!(std::process::Command::new("kill").args(["-INT", &second.id().to_string()]).status().unwrap().success());
    let output = second.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(130), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("저장: 메시지 2 → prev:pm"));
    assert!(first.try_wait().unwrap().is_none(), "쥔 쪽이 끝나기 전에 멈춘다");
    let third = ask("셋째 물음", 2);
    assert_eq!(lab.harness_calls("began", "agents"), 1, "앞의 명령이 깨우는 동안에는 묻지 않는다");
    first.kill().unwrap();
    first.wait().unwrap();
    lab.until("이어받기", || lab.harness_calls("began", "agents") == 2);
    lab.release_harness("agents");
    let output = third.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(lab.harness_calls("began", "bg"), 1);
    let read = lab.shell(PM_SESSION, "pm session inbox").ok();
    assert!(["첫째 물음", "둘째 물음", "셋째 물음"].iter().all(|text| read.contains(text)), "{read}");
}

/// 복사본을 띄운 뒤 그 번호를 적지 못하면 복사본을 끈다. 사용자의 창은 그대로다.
#[test]
fn a_copy_without_a_number_is_stopped() {
    let opened = |tag: &str| {
        let (lab, next) = SessionLab::handed("claude", tag);
        lab.open_claude_window(PM_SESSION);
        lab.hold_harness("bg");
        let asked = lab.spawn_pm(&next, &["session", "send", "prev:pm", "물음"]);
        lab.until("이어 열기", || lab.harness_calls("began", "bg") == 1);
        (lab, asked)
    };
    for stops in [true, false] {
        let (lab, asked) = opened(&format!("prev-unrecorded-{stops}"));
        write(&lab.state.join("fail-next-agents"), "목록 없음\n");
        if !stops {
            lab.fail_harness("stop", Some("연결 끊김\n"));
        }
        lab.release_harness("bg");
        let output = asked.wait_with_output().unwrap();
        let refused = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.code() == Some(1) && refused.contains("목록 없음") && open_question(&lab).is_none(), "{refused}");
        let copy = lab.launches().pop().unwrap().session;
        assert_eq!(refused.contains(&format!("끈다: `claude stop {}`", &copy[..8])), !stops, "{refused}");
        assert_eq!(left_on(&lab, &[PM_SESSION]), if stops { vec![] } else { vec![copy] });
        assert!(std::fs::read_to_string(lab.state.join("sessions").join(PM_SESSION)).unwrap().contains("status\tidle"));
    }
    #[cfg(unix)]
    {
        let (lab, asked) = opened("prev-unrecorded-cut");
        let known = lab.harness_calls("began", "agents");
        lab.hold_harness("agents");
        lab.release_harness("bg");
        lab.until("번호 찾기", || lab.harness_calls("began", "agents") > known);
        assert!(std::process::Command::new("kill").args(["-INT", &asked.id().to_string()]).status().unwrap().success());
        let output = asked.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(130), "{}", String::from_utf8_lossy(&output.stderr));
        assert_eq!((left_on(&lab, &[PM_SESSION]), open_question(&lab).unwrap().session.as_str()), (vec![], PM_SESSION));
    }
}

/// 한 번 끄지 못하면 다시 꺼서 아무 말도 없고, 끝내 끄지 못하면 물은 세션에 켜진 채 남았다고 알린다.
#[test]
fn a_conversation_left_on_is_told() {
    let asked = |tag: &str| {
        let (mut lab, next) = SessionLab::handed("claude", tag);
        lab.allow_watchers();
        lab.set_status(&next, Some("busy"));
        lab.shell(&next, ASK).ok();
        (lab, next)
    };
    let ((once, once_asker), (always, always_asker)) = (asked("prev-stop-once"), asked("prev-stop-never"));
    write(&once.state.join("fail-next-stop"), "연결 끊김\n");
    always.fail_harness("stop", Some("연결 끊김\n"));
    for lab in [&once, &always] {
        answer_all(lab, PM_SESSION);
    }
    for lab in [&once, &always] {
        lab.until("물음의 끝", || open_question(lab).is_none());
    }
    assert_eq!((left_on(&once, &[&once_asker]), once.mails().len(), once.harness_calls("began", "stop")), (vec![], 2, 2));
    assert_eq!((left_on(&always, &[&always_asker]), always.mails().len(), always.harness_calls("began", "stop")), (vec![PM_SESSION.to_string()], 3, 3));
    let told = always.shell(&always_asker, "pm session inbox").ok();
    assert!(told.contains("앞 대화를 끄지 못해 켜진 채 남았다. ") && told.contains("연결 끊김") && told.contains(&format!(". 사용자가 `claude attach {}` 로 열어 끝낸다", &PM_SESSION[..8])), "{told}");
}

/// 물은 뒤 이름을 바꿔도 같은 대화에 더 묻고 답을 받는다. 앞 대화가 보는 글도 새 이름이다.
#[test]
fn a_renamed_asker_keeps_asking() {
    let (lab, before) = SessionLab::developing("claude", "prev-renamed");
    edit_records(&lab.engine_home(), |records| {
        records.named_mut(TASK, "developer").unwrap().work.clear();
        Ok(())
    })
    .unwrap();
    lab.set_status(&before, Some("idle"));
    lab.shell(PM_SESSION, "pm session assign developer T-0002 '둘째' --new").ok();
    let asker = lab.launched();
    lab.join(&asker);
    lab.set_status(&before, None);
    lab.shell(&asker, "pm session send prev:developer '첫째 물음'").ok();
    let asked = open_question(&lab).unwrap();
    lab.shell(PM_SESSION, "pm session rename developer 'developer#refund'").ok();
    let shown = lab.shell(&asker, "pm").ok();
    assert!(offer(&shown).unwrap().contains("메시지 3 에 답하는 중이다. 더 물을 것은 지금 함께 보낸다: `pm session send prev:developer#refund '<물음>'`"), "{shown}");
    lab.shell(&asker, "pm session send prev:developer#refund '둘째 물음'").ok();
    let now = open_question(&lab).unwrap();
    assert_eq!((now.id, now.name.as_str(), now.session), (asked.id, "prev:developer#refund", before.clone()));
    let refused = lab.edit(&before, &lab.slot().join("a/x.txt"), "x\n").denial();
    assert!(refused.contains("`pm session send developer#refund '<답>'`"), "{refused}");
    let read = lab.shell(&before, "pm session inbox").ok();
    assert!(read.contains("첫째 물음") && read.contains("둘째 물음"), "{read}");
    lab.shell(&before, "pm session send developer#refund '답'").ok();
    assert!(lab.shell(&asker, "pm session inbox").ok().contains("답"));
}

/// 사용자가 연 창이 닫힌 역할의 이름을 이어받으면 그 대화가 앞 대화다. 물은 뒤에도 찬 정도를 안다.
#[test]
fn a_role_taken_over_by_a_window_asks() {
    const WINDOWS: [&str; 2] = ["cccccccc-0000-4000-8000-000000000001", "cccccccc-0000-4000-8000-000000000002"];
    let mut lab = SessionLab::opened("claude", "prev-window-role");
    lab.allow_watchers();
    let join = format!("pm session join developer --task {TASK}");
    let [before, next] = WINDOWS;
    lab.set_status(before, Some("idle"));
    lab.shell(before, &join).ok();
    let fill = |pct| write_seen(&lab.engine_home(), before, Some(pct), None, None).unwrap();
    fill(80);
    lab.set_status(before, None);
    lab.set_status(next, Some("busy"));
    lab.shell(next, &join).ok();
    let full = |pct| {
        let shown = lab.shell(next, "pm").ok();
        assert!(offer(&shown).is_some_and(|line| line.contains(&format!("(claude, {pct}% 참"))), "{shown}");
    };
    full(80);
    lab.shell(next, "pm session send prev:developer '물음'").ok();
    lab.shell(before, "pm session inbox").ok();
    lab.shell(before, "pm session send developer '답'").ok();
    fill(83);
    lab.set_status(before, Some("idle"));
    lab.until("물음의 끝", || open_question(&lab).is_none());
    full(83);
}
