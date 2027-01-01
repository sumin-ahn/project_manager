//! 지켜보는 프로세스의 되묻기와 알림(AT-007). 하네스는 대본대로 답한다.

use crate::session_rig::{work, SessionRig};
use pm_core::exit::Exit;
use pm_core::session_rules::{Mail, WatchTiming};
use pm_core::worktree_records::{OpenedBy, Previous, SessionRow, Work};
use pm_infra::pool_store::edit_records;
use pm_infra::session_harness::{Delivery, HarnessCan, Launch, SessionError, SessionHarness, SessionState, Turn};
use pm_infra::session_previous::post_question;
use pm_infra::session_store::{mails_after, post, write_seen, NewMail};
use pm_infra::session_watch::run_watch;
use std::cell::{Cell, RefCell};
use std::time::Duration;

const PM: u64 = 1;
const DEVELOPER: u64 = 2;
const REVIEWER: u64 = 4;
const MS: fn(u64) -> Duration = Duration::from_millis;
const NEVER: Duration = Duration::from_secs(3_600);
const QUICK: WatchTiming = WatchTiming { poll: Duration::from_millis(2), turn_poll: Duration::from_millis(2), ask_again: Duration::from_millis(12), unregistered: Duration::from_millis(12), stalled: NEVER };

/// 되풀이마다 답할 상태(끝나면 마지막 것을 되풀이한다)와 받은 깨우기. `after_wake` 가 있으면 깨운 뒤에는 그 차례로 답한다.
struct Script {
    delivery: Delivery,
    states: Vec<SessionState>,
    after_wake: Vec<SessionState>,
    asked: Cell<usize>,
    wakes: RefCell<Vec<String>>,
    wake_fails: bool,
    /// 상태를 답하기 전에 하는 일.
    on_state: Option<Box<dyn Fn()>>,
    stops: Cell<usize>,
    stop_fails: bool,
    /// 끄는 동안 일어나는 일.
    on_stop: Option<Box<dyn Fn()>>,
}

struct Scripted<'s>(&'s Script);

impl SessionHarness for Scripted<'_> {
    fn can(&self, _row: &SessionRow) -> HarnessCan {
        HarnessCan { fork: false, delivery: self.0.delivery, output_bytes: None }
    }
    fn start(&self, _launch: &Launch, _from: Option<&SessionRow>, _line: &str) -> Result<Turn, SessionError> {
        panic!("지켜보는 프로세스는 세션을 띄우지 않는다")
    }
    fn wake(&self, row: &SessionRow, line: &str) -> Result<Turn, SessionError> {
        self.0.wakes.borrow_mut().push(format!("{} {line}", row.name));
        if !self.0.after_wake.is_empty() {
            self.0.asked.set(0);
        }
        if self.0.wake_fails { Err(SessionError::Launch("한도".into())) } else { Ok(Turn::ByHarness) }
    }
    fn state(&self, row: &SessionRow) -> Result<SessionState, SessionError> {
        if row.is_pm() {
            return Ok(SessionState::Working);
        }
        if let Some(act) = &self.0.on_state {
            act();
        }
        let woken = !self.0.after_wake.is_empty() && !self.0.wakes.borrow().is_empty();
        let states = if woken { &self.0.after_wake } else { &self.0.states };
        let index = self.0.asked.replace(self.0.asked.get() + 1).min(states.len() - 1);
        match &states[index] {
            SessionState::Unknown(reason) if reason == "부르지 못함" => Err(SessionError::TimedOut(30)),
            state => Ok(state.clone()),
        }
    }
    fn stop(&self, row: &SessionRow) -> Result<(), SessionError> {
        assert!(row.is_previous(), "지켜보는 프로세스는 세션을 끄지 않는다");
        self.0.stops.set(self.0.stops.get() + 1);
        if let Some(act) = &self.0.on_stop {
            act();
        }
        if self.0.stop_fails { Err(SessionError::TimedOut(30)) } else { Ok(()) }
    }
    fn open_command(&self, _row: &SessionRow) -> Option<String> {
        Some("연다".into())
    }
}

struct Watched {
    rig: SessionRig,
    script: Script,
}

impl Watched {
    /// `developer` 가 일 하나를 맡은 홈.
    fn new(tag: &str, states: &[SessionState]) -> Watched {
        let rig = SessionRig::new(tag);
        rig.change("developer", |row| row.work.push(work("T-0001", "developer", "work/code_1")));
        Watched { rig, script: Script { delivery: Delivery::WhenIdle, states: states.to_vec(), after_wake: Vec::new(), asked: Cell::new(0), wakes: RefCell::new(Vec::new()), wake_fails: false, on_state: None, stops: Cell::new(0), stop_fails: false, on_stop: None } }
    }

    /// 되풀이를 `rounds` 번 하고 끊는다.
    fn run(&self, timing: &WatchTiming, rounds: usize) -> Exit {
        self.run_with(timing, &|round| round >= rounds)
    }

    fn run_with(&self, timing: &WatchTiming, stop: &dyn Fn(usize) -> bool) -> Exit {
        self.run_for(DEVELOPER, timing, stop)
    }

    fn run_for(&self, id: u64, timing: &WatchTiming, stop: &dyn Fn(usize) -> bool) -> Exit {
        let round = Cell::new(0);
        self.rig.with_ctx(|ctx| {
            run_watch(ctx, id, timing, &|_| Ok(Box::new(Scripted(&self.script)) as Box<dyn SessionHarness + '_>), &|| {
                // 끊겼는지는 되풀이의 앞에서 묻는다. `round` 번을 마친 뒤의 물음이다.
                stop(round.replace(round.get() + 1))
            })
            .unwrap()
        })
    }

    fn to(&self, id: u64) -> Vec<Mail> {
        mails_after(&self.rig.home, id, 0).unwrap()
    }

    fn notice(&self) -> Option<String> {
        self.rig.row("developer").work[0].notice.clone()
    }
}

/// 쉬면 그 세션에 한 번 되묻고, 그래도 제출이 없으면 PM 에게 한 번 알린다. 되묻기에 답만 하고 다시 쉬어도 또 되묻지 않는다.
#[test]
fn an_idle_session_is_asked_once_then_reported_once() {
    let mut watched = Watched::new("watch-idle", &[SessionState::Idle]);
    // 되묻기에 답하는 턴. 그 뒤 다시 쉰다.
    watched.script.after_wake = vec![SessionState::Working, SessionState::Working, SessionState::Idle];
    assert_eq!(watched.run(&QUICK, 120), Exit::Interrupted);
    let asked = watched.to(DEVELOPER);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].text.contains("T-0001 를 내지 않고 쉰다") && asked[0].from.is_none());
    let told = watched.to(PM);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].text.starts_with("developer (T-0001): 제출하지 않고 쉰다."), "{told:?}");
    assert_eq!(watched.notice().as_deref(), Some("idle"));
    assert_eq!(watched.script.wakes.borrow().len(), 1, "되묻기로 한 번 깨운다: {:?}", watched.script.wakes.borrow());
    // PM 이 새로 보내면 표시가 지워지고 다시 센다.
    let pm = watched.rig.row("pm");
    let sent = edit_records(&watched.rig.home, |records| {
        post(&watched.rig.home, &pm_infra::clock::SystemClock, records, NewMail { kind: pm_core::session_rules::MailKind::Message, from: Some(&pm), to: DEVELOPER, tickets: Vec::new(), rounds: Vec::new(), text: "이어 하라".into() })
    });
    sent.unwrap();
    assert_eq!(watched.notice(), None);
}

/// 허용 대기, 닫힘, 등록하지 않음, 오래 움직임 없음은 한 번 알리고, 풀리면 표시를 지운다.
#[test]
fn stuck_sessions_are_reported_once_and_cleared() {
    let waiting = SessionState::WaitingForUser("permission prompt".into());
    let mut states = vec![waiting; 6];
    states.push(SessionState::Working);
    let watched = Watched::new("watch-approval", &states);
    watched.run(&QUICK, 4);
    assert_eq!(watched.notice().as_deref(), Some("approval"));
    watched.run(&QUICK, 8);
    let told = watched.to(PM);
    assert_eq!((told.len(), watched.notice()), (1, None), "{told:?}");
    assert!(told[0].text.contains("허용을 기다린다. 사용자가 `연다` 로 열어 정한다"), "{told:?}");

    let watched = Watched::new("watch-closed", &[SessionState::Closed]);
    watched.run(&QUICK, 8);
    assert_eq!((watched.to(PM).len(), watched.notice().as_deref()), (1, Some("closed")));

    let watched = Watched::new("watch-join", &[SessionState::Working]);
    watched.rig.change("developer", |row| row.session.clear());
    watched.run(&QUICK, 20);
    assert_eq!((watched.to(PM).len(), watched.notice().as_deref()), (1, Some("unregistered")));

    let watched = Watched::new("watch-stalled", &[SessionState::Working]);
    write_seen(&watched.rig.home, "s-developer", None, None, None).unwrap();
    watched.run(&WatchTiming { stalled: MS(10), ..QUICK }, 20);
    assert_eq!((watched.to(PM).len(), watched.notice().as_deref()), (1, Some("stalled")));
}

/// 일하는 중, 모르는 상태, 묻지 못함, 이어 여는 동안의 짧은 닫힘으로는 알리지 않는다.
#[test]
fn working_and_unknown_sessions_are_left_alone() {
    let long = WatchTiming { poll: MS(10), ..QUICK };
    for (tag, states) in [
        ("watch-working", vec![SessionState::Working]),
        ("watch-unknown", vec![SessionState::Unknown("새 상태".into())]),
        ("watch-failed", vec![SessionState::Unknown("부르지 못함".into())]),
        ("watch-blink", vec![SessionState::Working, SessionState::Closed, SessionState::Working]),
    ] {
        let watched = Watched::new(tag, &states);
        watched.run(&long, 6);
        assert!(watched.to(PM).is_empty() && watched.to(DEVELOPER).is_empty(), "{tag}");
        assert_eq!(watched.notice(), None, "{tag}");
    }
}

/// 쉬는 세션의 편지는 이 프로세스가 나른다. 깨우지 못하면 한 번 알리고 같은 편지로 다시 깨우지 않는다.
#[test]
fn unread_mail_is_delivered_or_reported_once() {
    let send = |watched: &Watched, text: &str| {
        let pm = watched.rig.row("pm");
        edit_records(&watched.rig.home, |records| {
            post(&watched.rig.home, &pm_infra::clock::SystemClock, records, NewMail { kind: pm_core::session_rules::MailKind::Message, from: Some(&pm), to: DEVELOPER, tickets: Vec::new(), rounds: Vec::new(), text: text.into() })
        })
        .unwrap();
    };
    let slow = WatchTiming { ask_again: NEVER, ..QUICK };
    let watched = Watched::new("watch-deliver", &[SessionState::Idle]);
    send(&watched, "글");
    watched.run(&slow, 10);
    assert_eq!(watched.script.wakes.borrow().len(), 1);
    assert!(watched.to(PM).is_empty());

    let mut watched = Watched::new("watch-missed", &[SessionState::Closed]);
    watched.script.wake_fails = true;
    send(&watched, "글");
    watched.run(&slow, 10);
    assert_eq!(watched.script.wakes.borrow().len(), 1, "같은 편지로 되풀이하지 않는다");
    let told = watched.to(PM);
    assert_eq!((told.len(), watched.notice().as_deref()), (1, Some("unreachable")), "{told:?}");
    assert!(told[0].text.contains("한도"), "{told:?}");
    send(&watched, "새 글");
    watched.run(&slow, 10);
    assert_eq!(watched.script.wakes.borrow().len(), 2, "새 편지면 다시 깨운다");
}

/// 깨운 세션이 또 닫히면 또 알린다. 깨운 직후에는 앞 턴의 시간으로 움직임이 없다고 하지 않는다.
#[test]
fn a_woken_session_is_judged_anew() {
    let send = |watched: &Watched| {
        let pm = watched.rig.row("pm");
        let mail = NewMail { kind: pm_core::session_rules::MailKind::Message, from: Some(&pm), to: DEVELOPER, tickets: Vec::new(), rounds: Vec::new(), text: "글".into() };
        edit_records(&watched.rig.home, |records| post(&watched.rig.home, &pm_infra::clock::SystemClock, records, mail)).unwrap();
    };
    let mut watched = Watched::new("watch-closed-again", &[SessionState::Closed]);
    watched.script.after_wake = vec![SessionState::Closed];
    watched.run_with(&QUICK, &|round| {
        if round == 8 {
            assert_eq!(watched.to(PM).len(), 1);
            send(&watched);
        }
        round > 40
    });
    assert_eq!((watched.to(PM).len(), watched.script.wakes.borrow().len()), (2, 1), "{:?}", watched.to(PM));

    let stalled = MS(100);
    let mut watched = Watched::new("watch-quiet", &[SessionState::Idle]);
    watched.script.after_wake = vec![SessionState::Working];
    let after = Cell::new(0);
    watched.run_with(&WatchTiming { ask_again: NEVER, stalled, ..QUICK }, &|round| {
        if round == 1 {
            std::thread::sleep(stalled);
            send(&watched);
        }
        after.set(after.get() + usize::from(!watched.script.wakes.borrow().is_empty()));
        after.get() == 3
    });
    assert!(watched.to(PM).is_empty(), "{:?}", watched.to(PM));
}

/// 할 일이 없으면 바로 끝난다. 둘째 프로세스도 바로 끝난다. 일을 내면 되풀이가 끝난다.
#[test]
fn the_watch_ends_with_the_work() {
    let watched = Watched::new("watch-end", &[SessionState::Working]);
    let end = watched.run_with(&QUICK, &|round| {
        if round == 2 {
            // 도는 동안 뜬 둘째 프로세스.
            assert_eq!(watched.run(&QUICK, 1), Exit::Success);
        }
        if round == 3 {
            watched.rig.change("developer", |row| row.work.clear());
        }
        assert!(round < 50, "일이 끝났는데 돈다");
        false
    });
    assert_eq!(end, Exit::Success);
    assert_eq!(watched.run(&QUICK, 1), Exit::Success);
}

/// 엔진 오류는 기록 파일에 까닭을 남기고 끝난다.
#[test]
fn engine_errors_are_written_to_the_log() {
    let watched = Watched::new("watch-broken", &[SessionState::Working]);
    let broken = Cell::new(false);
    let failed = watched.rig.with_ctx(|ctx| {
        run_watch(ctx, DEVELOPER, &QUICK, &|_| Ok(Box::new(Scripted(&watched.script)) as Box<dyn SessionHarness + '_>), &|| {
            if !broken.replace(true) {
                std::fs::write(watched.rig.leases_path(), "{").unwrap();
            }
            false
        })
    });
    assert!(failed.is_err());
    let log = std::fs::read_to_string(watched.rig.home.local_dir.join("sessions/2.log")).unwrap();
    assert!(log.contains("지켜보기를 멈췄다.") && log.contains("worktree-leases.json"), "{log}");
}

/// 하네스에 묻는 동안 일을 냈거나 새 대화로 바뀐 세션은 PM 에게 문제로 알리지 않는다.
#[test]
fn work_submitted_while_asking_is_not_reported() {
    let changes: [(&str, fn(&mut SessionRow)); 2] = [("watch-submitted", |row| row.work.clear()), ("watch-renewed", |row| row.session = "s-renewed".into())];
    for (tag, change) in changes {
        let mut watched = Watched::new(tag, &[SessionState::WaitingForUser("permission prompt".into())]);
        let home = watched.rig.home.clone();
        watched.script.on_state = Some(Box::new(move || {
            edit_records(&home, |records| {
                change(records.by_id_mut(DEVELOPER).unwrap());
                Ok(())
            })
            .unwrap()
        }));
        watched.run(&QUICK, 1);
        assert!(watched.to(PM).is_empty(), "{tag}: {:?}", watched.to(PM));
    }
}

/// Reviewer 가 두 task 의 리뷰를 맡은 홈. 첫 리뷰는 `main`(PM), 둘째는 `billing` 의 것이다. 그 PM 의 등록 번호와 함께다.
fn two_reviews(rig: &SessionRig) -> u64 {
    edit_records(&rig.home, |records| {
        let row = SessionRow { session: "s-billing".into(), ..SessionRow::new("billing", "pm", "claude", OpenedBy::User, "t".into()) };
        let id = records.add_session(row);
        records.leases.iter_mut().find(|lease| lease.slot == "work/code_2").unwrap().session = "billing".into();
        let review = |message: u64, ticket: &str, cluster: &str, slot: &str| Work { message, cluster: Some(cluster.into()), ..work(ticket, "code-reviewer", slot) };
        records.named_mut("billing", "code-reviewer").unwrap().work = vec![review(1, "T-0001", "C-coupon", "work/code_1"), review(2, "T-0003", "C-rate", "work/code_2")];
        Ok(id)
    })
    .unwrap()
}

/// 멈춘 Reviewer 는 리뷰를 맡긴 PM 마다 자기 것만 적힌 편지 하나로 알린다. 되묻기는 지금 리뷰만 말한다. 맡은 일이 없으면 마지막 편지를 보낸
/// PM 에게만 알린다.
#[test]
fn each_pm_is_told_about_its_own_reviews() {
    for (tag, state, reason, mails) in [("watch-two-idle", SessionState::Idle, "제출하지 않고 쉰다", 1), ("watch-two-closed", SessionState::Closed, "닫혔다", 0)] {
        let mut watched = Watched::new(tag, &[state.clone()]);
        watched.script.after_wake = vec![SessionState::Working, state];
        let other = two_reviews(&watched.rig);
        let rounds = Cell::new(0);
        watched.rig.with_ctx(|ctx| {
            run_watch(ctx, REVIEWER, &QUICK, &|_| Ok(Box::new(Scripted(&watched.script)) as Box<dyn SessionHarness + '_>), &|| {
                rounds.set(rounds.get() + 1);
                rounds.get() > 120
            })
            .unwrap()
        });
        let asked = watched.to(REVIEWER);
        assert_eq!(asked.len(), mails, "{asked:?}");
        assert!(asked.iter().all(|mail| mail.text.starts_with("C-coupon 를 내지 않고 쉰다") && mail.tickets == ["T-0001"]), "{asked:?}");
        for (pm, own, ticket, stranger) in [(PM, "C-coupon", "T-0001", "C-rate"), (other, "C-rate", "T-0003", "C-coupon")] {
            let told = watched.to(pm);
            assert_eq!(told.len(), 1, "{tag}: {told:?}");
            assert!(told[0].text.starts_with(&format!("code-reviewer ({own}): ")) && told[0].text.contains(reason) && !told[0].text.contains(stranger) && told[0].tickets == [ticket], "{told:?}");
        }
        assert!(watched.rig.row("code-reviewer").work.iter().all(|work| work.notice.is_some()));
    }

    // 슬롯을 돌려준 리뷰의 멈춤은 다른 PM 에게 가지 않는다.
    let watched = Watched::new("watch-returned", &[SessionState::Closed]);
    let other = two_reviews(&watched.rig);
    edit_records(&watched.rig.home, |records| {
        let lease = records.leases.iter_mut().find(|lease| lease.slot == "work/code_2").unwrap();
        (lease.state, lease.session) = ("idle".into(), String::new());
        Ok(())
    })
    .unwrap();
    let rounds = Cell::new(0);
    watched.rig.with_ctx(|ctx| {
        run_watch(ctx, REVIEWER, &QUICK, &|_| Ok(Box::new(Scripted(&watched.script)) as Box<dyn SessionHarness + '_>), &|| {
            rounds.set(rounds.get() + 1);
            rounds.get() > 8
        })
        .unwrap()
    });
    let told = watched.to(PM);
    assert!(told.len() == 1 && !told[0].text.contains("C-rate") && watched.to(other).is_empty(), "{told:?}");

    let turns = Turns::new("turn-two-pms");
    let other = two_reviews(&turns.rig);
    turns.launch_fails.set(true);
    edit_records(&turns.rig.home, |records| {
        let row = records.named_mut("", "code-reviewer").unwrap();
        (row.harness, row.work) = ("codex".into(), Vec::new());
        let billing = records.by_id(other).unwrap().clone();
        post(&turns.rig.home, &pm_infra::clock::SystemClock, records, NewMail { kind: pm_core::session_rules::MailKind::Message, from: Some(&billing), to: REVIEWER, tickets: Vec::new(), rounds: Vec::new(), text: "물음".into() })
    })
    .unwrap();
    let end = turns.rig.with_ctx(|ctx| run_watch(ctx, REVIEWER, &QUICK, &|name| Ok(Box::new(TurnHarness { turns: &turns, codex: pm_infra::session_harness::harness_for(ctx, name)? }) as Box<dyn SessionHarness + '_>), &|| false).unwrap());
    let told = mails_after(&turns.rig.home, other, 0).unwrap();
    assert!(end == Exit::Success && told.len() == 1 && told[0].text.starts_with("code-reviewer: 턴이 오류로 끝났다."), "{told:?}");
    assert!(turns.told().is_empty(), "{:?}", turns.told());
}

// ── 물음에 답하는 앞 대화 ─────────────────────────────────────────────────

const PREVIOUS: u64 = 5;

/// PM 이 앞 대화에 물었다. 그 대화의 행은 `PREVIOUS` 다.
fn ask(rig: &SessionRig, harness: &str) {
    rig.change("pm", |row| row.previous = Some(Previous { harness: harness.into(), session: "s-before".into(), model: None, reasoning: None, handoff: None }));
    let (row, _, made) = question(rig);
    assert_eq!((row.id, row.name.as_str(), made), (PREVIOUS, "prev:pm", true));
}

fn question(rig: &SessionRig) -> (SessionRow, u64, bool) {
    rig.with_ctx(|ctx| post_question(ctx, &rig.row("pm"), Vec::new(), "물음").unwrap())
}

/// 앞 대화가 온 물음을 모두 읽고 답한다.
fn answer(home: &pm_core::home::Home) {
    edit_records(home, |records| {
        let row = records.by_id_mut(PREVIOUS).unwrap();
        row.read_to = row.mail_to;
        let row = row.clone();
        post(home, &pm_infra::clock::SystemClock, records, NewMail { kind: pm_core::session_rules::MailKind::Message, from: Some(&row), to: PM, tickets: Vec::new(), rounds: Vec::new(), text: "답".into() })
    })
    .unwrap();
}

fn is_open(rig: &SessionRig) -> bool {
    rig.records().by_id(PREVIOUS).is_some()
}

/// 도는 대화는 답했어도 끄지 않고, 쉬면 끄고 행을 지운다. 답하지 않으면 까닭을 한 번만 알린다. 물은 세션이 먼저 끝났으면 알리지 않는다.
#[test]
fn a_question_leaves_nothing_behind() {
    let asked = |tag: &str, states: &[SessionState]| {
        let watched = Watched::new(tag, states);
        ask(&watched.rig, "claude");
        watched
    };
    let no_end = |round: usize| {
        assert!(round < 2_000, "끝나지 않는다");
        false
    };
    let watched = asked("prev-answered", &[SessionState::Working]);
    answer(&watched.rig.home);
    assert_eq!(watched.run_for(PREVIOUS, &QUICK, &|round| round > 20), Exit::Interrupted);
    assert!(is_open(&watched.rig) && watched.script.stops.get() == 0);
    let watched = asked("prev-settled", &[SessionState::Working, SessionState::Working, SessionState::Idle]);
    answer(&watched.rig.home);
    assert_eq!(watched.run_for(PREVIOUS, &QUICK, &no_end), Exit::Success);
    assert!(!is_open(&watched.rig) && watched.script.stops.get() == 1);
    assert_eq!(watched.to(PM).len(), 1, "답 하나뿐이다: {:?}", watched.to(PM));

    for (tag, state, stops, reason) in [
        ("prev-idle", SessionState::Idle, 1, "답하지 않고 쉰다"),
        ("prev-approval", SessionState::WaitingForUser("permission prompt".into()), 1, "허용을 기다린다"),
        ("prev-closed", SessionState::Closed, 0, "세션이 닫혔다"),
        ("prev-failed", SessionState::Failed("한도 초과".into()), 1, "한도 초과"),
    ] {
        let watched = asked(tag, &[state]);
        assert_eq!(watched.run_for(PREVIOUS, &QUICK, &no_end), Exit::Success, "{tag}");
        let told = watched.to(PM);
        assert_eq!((told.len(), is_open(&watched.rig), watched.script.stops.get()), (1, false, stops), "{tag}: {told:?}");
        assert_eq!(told[0].text, format!("앞 대화가 메시지 1 에 답하지 못했다. {reason}. 기록과 코드로 이어 간다"));
        // 다시 물을 수 있다.
        assert!(watched.rig.row("pm").previous.is_some());
    }
    let watched = asked("prev-stalled", &[SessionState::Working]);
    assert_eq!(watched.run_for(PREVIOUS, &WatchTiming { stalled: MS(20), ..QUICK }, &no_end), Exit::Success);
    assert!(watched.to(PM).len() == 1 && watched.script.stops.get() == 1 && !is_open(&watched.rig));

    let watched = asked("prev-alone", &[SessionState::Idle]);
    edit_records(&watched.rig.home, |records| {
        records.sessions.retain(|row| row.id != PM);
        Ok(())
    })
    .unwrap();
    assert_eq!(watched.run_for(PREVIOUS, &WatchTiming { ask_again: NEVER, ..QUICK }, &no_end), Exit::Success);
    assert!(watched.to(PM).is_empty() && !is_open(&watched.rig));
}

/// 끝내 끄지 못하면 답하지 못한 것과 함께 한 통으로 알린다. 물은 세션이 없으면 행만 지운다.
#[test]
fn an_unstoppable_conversation_is_reported_once() {
    for (tag, asker) in [("prev-unstopped", true), ("prev-unstopped-alone", false)] {
        let mut watched = Watched::new(tag, &[SessionState::Idle]);
        watched.script.stop_fails = true;
        ask(&watched.rig, "claude");
        if !asker {
            edit_records(&watched.rig.home, |records| {
                records.sessions.retain(|row| row.id != PM);
                Ok(())
            })
            .unwrap();
        }
        let end = watched.run_for(PREVIOUS, &QUICK, &|round| {
            assert!(round < 2_000, "끝나지 않는다");
            false
        });
        assert_eq!((end, watched.script.stops.get(), is_open(&watched.rig)), (Exit::Success, 3, false));
        let told: Vec<String> = watched.to(PM).into_iter().map(|mail| mail.text).collect();
        let expected = "앞 대화가 메시지 1 에 답하지 못했다. 답하지 않고 쉰다. 기록과 코드로 이어 간다. 앞 대화를 끄지 못해 켜진 채 남았다. 하네스가 30초 안에 답하지 않았다. 사용자가 `연다` 로 열어 끝낸다";
        assert_eq!(told, if asker { vec![expected] } else { vec![] });
    }
}

/// 물음을 적는 순간에 물은 세션이나 답할 대화가 바뀌었으면 아무 행에도 적지 않는다. 끄는 사이에 새 번호로 다시 열린 대화의 행은 지우지 않는다.
#[test]
fn a_changed_conversation_is_not_touched() {
    let changes: [(&str, fn(&mut pm_infra::pool_store::Records)); 3] = [
        ("prev-asker-changed", |records| records.by_id_mut(PM).unwrap().session = "s-other".into()),
        ("prev-answers-other", |records| records.by_id_mut(PREVIOUS).unwrap().session = "s-older".into()),
        ("prev-at-work", |records| records.by_id_mut(PREVIOUS).unwrap().name = "qa".into()),
    ];
    for (tag, change) in changes {
        let watched = Watched::new(tag, &[SessionState::Idle]);
        ask(&watched.rig, "claude");
        let asker = watched.rig.row("pm");
        edit_records(&watched.rig.home, |records| {
            change(records);
            Ok(())
        })
        .unwrap();
        let before = watched.rig.records();
        let refused = watched.rig.with_ctx(|ctx| post_question(ctx, &asker, Vec::new(), "둘째 물음").unwrap_err());
        assert!(format!("{refused:?}").contains("그 사이에 앞 대화가 바뀌었다"), "{tag}: {refused:?}");
        assert!(watched.rig.records() == before && watched.to(PREVIOUS).len() == 1, "{tag}");
    }

    let mut watched = Watched::new("prev-renewed", &[SessionState::Idle]);
    ask(&watched.rig, "claude");
    answer(&watched.rig.home);
    let (home, renewed) = (watched.rig.home.clone(), Cell::new(false));
    watched.script.on_stop = Some(Box::new(move || {
        if !renewed.replace(true) {
            edit_records(&home, |records| {
                records.renew_session(PREVIOUS, "s-copy");
                Ok(())
            })
            .unwrap();
        }
    }));
    let end = watched.run_for(PREVIOUS, &QUICK, &|round| {
        assert!(round < 2_000, "끝나지 않는다");
        false
    });
    assert_eq!((end, watched.script.stops.get(), is_open(&watched.rig)), (Exit::Success, 2, false), "새 번호의 대화도 끈다");
}

/// 끄는 동안 온 물음은 잃지 않는다. 그 사이의 훅이 깨우는 데 써 버렸어도 대화를 다시 열어 답하게 한다.
#[test]
fn a_question_that_comes_while_ending_is_answered() {
    let mut watched = Watched::new("prev-again", &[SessionState::Idle]);
    watched.script.after_wake = vec![SessionState::Working, SessionState::Working, SessionState::Idle];
    ask(&watched.rig, "claude");
    answer(&watched.rig.home);
    let (home, asked) = (watched.rig.home.clone(), Cell::new(false));
    watched.script.on_stop = Some(Box::new(move || {
        if !asked.replace(true) {
            edit_records(&home, |records| {
                let pm = records.by_id(PM).unwrap().clone();
                post(&home, &pm_infra::clock::SystemClock, records, NewMail { kind: pm_core::session_rules::MailKind::Message, from: Some(&pm), to: PREVIOUS, tickets: Vec::new(), rounds: Vec::new(), text: "둘째 물음".into() })?;
                let row = records.by_id_mut(PREVIOUS).unwrap();
                row.woke_to = row.mail_to;
                Ok(())
            })
            .unwrap();
        }
    }));
    let answered = Cell::new(false);
    let end = watched.run_for(PREVIOUS, &WatchTiming { ask_again: NEVER, ..QUICK }, &|round| {
        assert!(round < 2_000, "끝나지 않는다");
        if !watched.script.wakes.borrow().is_empty() && !answered.replace(true) {
            answer(&watched.rig.home);
        }
        false
    });
    assert_eq!((end, watched.script.wakes.borrow().len(), watched.script.stops.get(), is_open(&watched.rig)), (Exit::Success, 1, 2, false));
    assert!(watched.to(PM).iter().all(|mail| mail.text == "답"), "{:?}", watched.to(PM));
}

/// 이 프로세스가 쥔 턴이 움직이지 않으면 행을 지우고 턴을 끊는다. 자기가 쥔 턴이 끝나기를 기다리지 않는다. 답하고 끝난 턴이면 알리지 않는다.
#[test]
fn a_held_turn_is_cut_with_the_question() {
    let stuck = WatchTiming { stalled: MS(200), ..QUICK };
    for (tag, answers) in [("prev-turn-stuck", false), ("prev-turn-done", true)] {
        let turns = Turns::new(tag);
        ask(&turns.rig, "codex");
        let timing = if answers { QUICK } else { stuck };
        let started = std::time::Instant::now();
        let end = turns.run_for(PREVIOUS, &timing, &|| {
            if answers && turns.count() == 1 && !turns.end_file(1).exists() {
                answer(&turns.rig.home);
                turns.end(1, 0, "");
            }
            false
        });
        assert!(started.elapsed() < MS(25_000), "자기가 쥔 턴을 기다렸다");
        assert_eq!((end.unwrap(), turns.count(), is_open(&turns.rig)), (Exit::Success, 1, false));
        assert!(turns.started.borrow()[0].starts_with("resume s-before [pm 메시지 1] main 의 pm 이 prev:pm 에게."), "{:?}", turns.started.borrow());
        let expected = if answers { "답" } else { "앞 대화가 메시지 1 에 답하지 못했다. 오래 움직임이 없다. 기록과 코드로 이어 간다" };
        assert_eq!(turns.told(), [expected]);
    }
}

// ── 프로세스로 도는 턴 ────────────────────────────────────────────────────

/// 턴 프로세스가 끝내기를 기다리는 파일. 첫 줄이 종료 코드, 나머지가 표준 오류다.
const TURN_END: &str = "PM_TEST_TURN_END";
/// 이 파일이 생길 때까지 출력 파이프를 물려받은 손자를 남긴다.
const TURN_HEIR: &str = "PM_TEST_TURN_HEIR";
const LIMIT: Duration = Duration::from_secs(60);

fn wait_for(path: &std::path::Path) -> String {
    let started = std::time::Instant::now();
    loop {
        match std::fs::read_to_string(path) {
            Ok(text) if text.ends_with('\n') => return text,
            _ if started.elapsed() > LIMIT => panic!("{} 가 생기지 않는다", path.display()),
            _ => std::thread::sleep(MS(2)),
        }
    }
}

/// 턴 프로세스의 몸. `Turns` 가 이 시험 실행 파일을 다시 띄워 부른다.
#[test]
#[ignore]
fn turn_child() {
    if let Some(heir) = std::env::var_os(TURN_HEIR) {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.args(["session_watch::turn_child", "--exact", "--ignored", "--nocapture"]).env_remove(TURN_HEIR).env(TURN_END, heir);
        child.spawn().unwrap();
    }
    let end = std::path::PathBuf::from(std::env::var_os(TURN_END).unwrap());
    // 끝날 때까지 쥔다. 프로세스가 남았는지는 이 잠금으로 본다.
    let alive = std::fs::File::create(end.with_extension("alive")).unwrap();
    alive.lock().unwrap();
    let told = wait_for(&end);
    let (code, error) = told.split_once('\n').unwrap();
    eprint!("{error}");
    std::process::exit(code.parse().unwrap());
}

/// 턴마다 프로세스를 하나 띄우는 하네스. 상태와 끊기는 실제 Codex 의 것이다.
struct Turns {
    rig: SessionRig,
    started: RefCell<Vec<String>>,
    heir: bool,
    /// 프로세스를 띄우지 않고 바로 끝난 것으로 답한다.
    at_once: bool,
    /// 띄우지 못한 것으로 답한다.
    launch_fails: Cell<bool>,
}

struct TurnHarness<'t> {
    turns: &'t Turns,
    codex: Box<dyn SessionHarness + 't>,
}

impl Turns {
    fn new(tag: &str) -> Turns {
        let rig = SessionRig::new(tag);
        rig.change("developer", |row| {
            row.harness = "codex".into();
            row.work.push(work("T-0001", "developer", "work/code_1"));
        });
        Turns { rig, started: RefCell::new(Vec::new()), heir: false, at_once: false, launch_fails: Cell::new(false) }
    }

    fn send(&self, words: &str) {
        let pm = self.rig.row("pm");
        let mail = NewMail { kind: pm_core::session_rules::MailKind::Message, from: Some(&pm), to: DEVELOPER, tickets: Vec::new(), rounds: Vec::new(), text: words.into() };
        edit_records(&self.rig.home, |records| post(&self.rig.home, &pm_infra::clock::SystemClock, records, mail)).unwrap();
    }

    fn end_file(&self, number: usize) -> std::path::PathBuf {
        self.rig.root.join(format!("turn-{number}.end"))
    }

    fn end(&self, number: usize, code: i32, error: &str) {
        std::fs::write(self.end_file(number), format!("{code}\n{error}\n")).unwrap();
    }

    fn local(&self, name: &str) -> std::path::PathBuf {
        self.rig.home.local_dir.join("sessions").join(name)
    }

    fn turn_text(&self) -> String {
        std::fs::read_to_string(self.local("2.turn")).unwrap_or_default()
    }

    fn holds(&self) -> bool {
        pm_infra::fs::lock_is_held(&self.local("2.turn.lock")).unwrap()
    }

    /// 턴의 잠금이 풀렸다. 같은 프로세스의 다른 시험이 자식을 띄우는 짧은 동안에는 그 자식도 손잡이를 쥐고 있어 잠깐 더 본다.
    fn released(&self) -> bool {
        let started = std::time::Instant::now();
        while self.holds() {
            if started.elapsed() > LIMIT {
                return false;
            }
            std::thread::sleep(MS(2));
        }
        true
    }

    fn count(&self) -> usize {
        self.started.borrow().len()
    }

    fn told(&self) -> Vec<String> {
        mails_after(&self.rig.home, PM, 0).unwrap().into_iter().map(|mail| mail.text).collect()
    }

    fn notice(&self) -> Option<String> {
        self.rig.row("developer").work[0].notice.clone()
    }

    /// `step` 이 참일 때까지 돌리고 끊는다. `step` 은 되풀이마다 한 번 부른다.
    fn run(&self, step: &dyn Fn() -> bool) -> Exit {
        self.run_at(&QUICK, step).unwrap()
    }

    fn run_at(&self, timing: &WatchTiming, step: &dyn Fn() -> bool) -> Result<Exit, pm_core::exit::PmError> {
        self.run_for(DEVELOPER, timing, step)
    }

    fn run_for(&self, id: u64, timing: &WatchTiming, step: &dyn Fn() -> bool) -> Result<Exit, pm_core::exit::PmError> {
        let started = std::time::Instant::now();
        self.rig.with_ctx(|ctx| {
            run_watch(ctx, id, timing, &|name| Ok(Box::new(TurnHarness { turns: self, codex: pm_infra::session_harness::harness_for(ctx, name)? }) as Box<dyn SessionHarness + '_>), &|| {
                assert!(started.elapsed() < LIMIT, "턴 {}개, {} {:?}", self.count(), self.turn_text(), self.told());
                step()
            })
        })
    }
}

impl TurnHarness<'_> {
    fn turn(&self, how: &str, line: &str) -> Result<Turn, SessionError> {
        let mut started = self.turns.started.borrow_mut();
        started.push(format!("{how} {line}"));
        if self.turns.launch_fails.get() {
            return Err(SessionError::Launch("띄우지 못함".into()));
        }
        if self.turns.at_once {
            return Ok(Turn::ByHarness);
        }
        let mut env = pm_infra::process::child_env_of(&self.turns.rig.env);
        env.push((TURN_END.into(), self.turns.end_file(started.len()).into_os_string()));
        if self.turns.heir {
            env.push((TURN_HEIR.into(), self.turns.end_file(99).into_os_string()));
        }
        let argv = [std::env::current_exe().unwrap().to_str().unwrap(), "session_watch::turn_child", "--exact", "--ignored", "--nocapture"].map(str::to_string).to_vec();
        let spec = pm_infra::process::SpawnSpec { argv, cwd: None, env, stdin: None, grace: Duration::from_secs(30) };
        let search = pm_infra::process::ExecSearch { path: None, pathext: None, base: &self.turns.rig.root };
        let clock = std::sync::Arc::new(pm_infra::process::SystemClock);
        Ok(Turn::ByProcess(pm_infra::process::ProcessTree::spawn(&spec, &search, clock).unwrap()))
    }
}

impl SessionHarness for TurnHarness<'_> {
    fn can(&self, row: &SessionRow) -> HarnessCan {
        self.codex.can(row)
    }
    fn start(&self, launch: &Launch, from: Option<&SessionRow>, line: &str) -> Result<Turn, SessionError> {
        self.turn(&format!("new {} {}", launch.title, from.map_or("-", |from| &from.session)), line)
    }
    fn wake(&self, row: &SessionRow, line: &str) -> Result<Turn, SessionError> {
        self.turn(&format!("resume {}", row.session), line)
    }
    /// 끝난 턴의 잠금은 다른 시험이 자식을 띄우는 동안 잠깐 쥐인 것처럼 보인다(`released`). 상태를 한 번만 보는 시험이 있어 풀린 뒤에 본다.
    /// 띄우지 못한 턴의 알림은 잠금을 쥔 채 물으므로 기다리지 않는다.
    fn state(&self, row: &SessionRow) -> Result<SessionState, SessionError> {
        let ended = !self.turns.launch_fails.get() && self.turns.turn_text().contains("\"running\": false");
        assert!(!ended || self.turns.released());
        self.codex.state(row)
    }
    fn stop(&self, row: &SessionRow) -> Result<(), SessionError> {
        self.codex.stop(row)
    }
    fn open_command(&self, row: &SessionRow) -> Option<String> {
        self.codex.open_command(row)
    }
    fn turn_error(&self, code: i32, stdout: &str, stderr: &str) -> Option<String> {
        self.codex.turn_error(code, stdout, stderr)
    }
}

/// 편지마다 턴 하나이고, 도는 동안 온 편지는 다음 턴이 된다. 도는 턴이 있으면 끝나지 않고, 읽지 않아도 이미 깨운 편지면 끝난다.
#[test]
fn each_mail_becomes_one_turn() {
    let turns = Turns::new("turn-two");
    turns.send("첫째");
    let (sent, rounds) = (Cell::new(false), Cell::new(0));
    let end = turns.run(&|| {
        assert!(turns.count() <= 1 || turns.end_file(1).exists(), "턴 하나가 도는 동안 또 띄웠다");
        if turns.count() == 1 && turns.holds() && !sent.replace(true) {
            turns.send("둘째");
            turns.rig.change("developer", |row| row.work.clear());
        }
        if sent.get() {
            rounds.set(rounds.get() + 1);
        }
        if rounds.get() == 20 {
            turns.end(1, 0, "");
        }
        if turns.count() == 2 {
            turns.end(2, 0, "");
        }
        false
    });
    assert_eq!(end, Exit::Success);
    let started = turns.started.borrow();
    assert_eq!(started.len(), 2, "{started:?}");
    assert!(started[0].starts_with("resume s-developer [pm 메시지 1]") && started[1].starts_with("resume s-developer [pm 메시지 2]"), "{started:?}");
    let row = turns.rig.row("developer");
    assert_eq!((row.woke_to, row.read_to), (2, 0));
    assert_eq!(turns.turn_text(), "{\"running\": false, \"error\": null}");
}

/// 실패한 턴은 까닭과 함께 한 번 알리고 스스로 다시 띄우지 않는다. 새 편지면 다시 띄우고 표시가 풀린다. 출력은 기록 파일에 남는다.
#[test]
fn a_failed_turn_is_reported_once() {
    let turns = Turns::new("turn-failed");
    turns.send("글");
    turns.end(1, 3, "한도 초과");
    let rounds = Cell::new(0);
    turns.run(&|| {
        rounds.set(rounds.get() + usize::from(!turns.told().is_empty()));
        rounds.get() > 30
    });
    let told = turns.told();
    assert_eq!((told.len(), turns.count(), turns.notice().as_deref()), (1, 1, Some("failed")), "{told:?}");
    assert!(told[0].contains("턴이 오류로 끝났다. 종료 3. 한도 초과. 이어 가게 하려면 `pm session send developer '<글>'`"), "{told:?}");
    let log = std::fs::read_to_string(turns.local("2.log")).unwrap();
    assert!(log.contains("→ 종료 3") && log.contains("한도 초과") && !log.contains("[pm 메시지"), "{log}");
    turns.send("다시");
    turns.end(2, 0, "");
    turns.run(&|| turns.count() == 2 && !turns.holds() && turns.notice().is_none());
    assert_eq!(turns.told().len(), 1);
}

/// 지켜보기 한 번에서 다시 돌린 턴이 또 실패하거나 또 등록하지 않고 끝나면 또 알린다. 확인 간격은 턴보다 길다. 도는 턴은 앞 턴의 시간으로 알리지
/// 않는다.
#[test]
fn each_ended_turn_is_told_and_a_running_one_is_not() {
    let slow = WatchTiming { poll: NEVER, unregistered: NEVER, ..QUICK };
    for (tag, code, reason) in [("turn-again", 3, "failed"), ("turn-join-again", 0, "unregistered")] {
        let turns = Turns::new(tag);
        if code == 0 {
            turns.rig.change("developer", |row| row.session.clear());
        }
        turns.end(1, code, "까닭");
        turns.end(2, code, "까닭");
        turns.send("글");
        let after = Cell::new(0);
        turns
            .run_at(&slow, &|| {
                if turns.told().len() == 1 && turns.count() == 1 {
                    turns.send("다시");
                }
                after.set(after.get() + usize::from(turns.count() == 2 && !turns.holds()));
                after.get() > 10
            })
            .unwrap();
        assert_eq!((turns.told().len(), turns.count(), turns.notice().as_deref()), (2, 2, Some(reason)), "{:?}", turns.told());
    }

    // 첫 턴을 띄우고 끝내는 시간보다 길어야 한다. 짧으면 도는 첫 턴이 등록하지 않았다고 먼저 알린다.
    let late = MS(3000);
    let turns = Turns::new("turn-running");
    turns.rig.change("developer", |row| row.session.clear());
    turns.end(1, 3, "까닭");
    turns.send("글");
    let sent = Cell::new(false);
    turns
        .run_at(&WatchTiming { unregistered: late, ..QUICK }, &|| {
            if turns.told().len() == 1 && !sent.replace(true) {
                std::thread::sleep(late);
                turns.send("다시");
            }
            // 둘째 턴을 띄운 되풀이가 상태도 보았다.
            turns.count() == 2
        })
        .unwrap();
    assert_eq!(turns.told().len(), 1, "{:?}", turns.told());
}

/// 맡은 일이 없는 세션의 턴이 실패해도 한 번 알린다. 성공이면 알리지 않는다. 어느 쪽이든 지켜보기는 끝난다.
#[test]
fn a_failed_turn_without_work_is_told() {
    for (tag, code, told) in [("turn-idle-failed", 3, 1), ("turn-idle-done", 0, 0)] {
        let turns = Turns::new(tag);
        turns.rig.change("developer", |row| row.work.clear());
        turns.send("물음");
        turns.end(1, code, "한도 초과");
        assert_eq!(turns.run(&|| false), Exit::Success);
        assert_eq!((turns.told().len(), turns.count()), (told, 1), "{:?}", turns.told());
        assert!(turns.told().iter().all(|text| text.starts_with("developer: 턴이 오류로 끝났다. 종료 3. 한도 초과.")), "{:?}", turns.told());
    }
}

/// 띄우지 못한 턴은 한 번 알리고 같은 편지로 다시 띄우지 않는다. 새 편지면 다시 띄운다. 도는 동안 새 대화로 바뀐 행의 턴은 끊는다.
#[test]
fn a_turn_that_cannot_start_is_told() {
    let turns = Turns::new("turn-launch");
    turns.launch_fails.set(true);
    let rounds = Cell::new(0);
    let again = |count: usize| {
        turns.send("글");
        rounds.set(0);
        turns.run(&|| {
            rounds.set(rounds.get() + usize::from(turns.count() == count));
            rounds.get() > 20
        });
        assert_eq!((turns.count(), turns.told().len(), turns.notice().as_deref()), (count, count, Some("failed")), "{:?}", turns.told());
        assert!(turns.told()[count - 1].contains("턴이 오류로 끝났다. 띄우지 못함."), "{:?}", turns.told());
    };
    again(1);
    again(2);
    turns.rig.change("developer", |row| row.work.clear());
    turns.send("일이 없을 때");
    assert_eq!(turns.run(&|| false), Exit::Success);
    assert_eq!((turns.count(), turns.told().len()), (3, 3), "{:?}", turns.told());

    turns.launch_fails.set(false);
    turns.rig.change("developer", |row| row.work.push(work("T-0001", "developer", "work/code_1")));
    turns.send("글");
    let renewed = Cell::new(false);
    turns.run(&|| {
        if turns.holds() && !renewed.replace(true) {
            turns.rig.change("developer", |row| row.session.clear());
        }
        renewed.get() && !turns.holds()
    });
    assert_eq!(turns.turn_text(), "{\"running\": false, \"error\": null}");
}

/// 기록 파일에 쓸 수 없는 오류로 멈춰도 도는 턴은 끊긴다. 돌려주는 것은 처음 오류다.
#[test]
fn an_unwritable_log_still_cuts_the_turn() {
    let turns = Turns::new("turn-unlogged");
    turns.send("글");
    let alive = turns.end_file(1).with_extension("alive");
    let held = || alive.exists() && pm_infra::fs::lock_is_held(&alive).unwrap();
    let failed = turns.run_at(&QUICK, &|| {
        if held() {
            std::fs::create_dir_all(turns.local("2.log")).unwrap();
            std::fs::write(turns.rig.leases_path(), "{").unwrap();
        }
        false
    });
    let text = format!("{:?}", failed.unwrap_err());
    assert!(text.contains("worktree-leases.json"), "{text}");
    assert!(turns.released() && !held(), "턴의 프로세스가 남았다");
    assert!(turns.turn_text().contains("지켜보는 프로세스가 오류로 멈췄다"), "{}", turns.turn_text());
}

/// 부탁받으면 끊고, 까닭 없이 쉬는 것으로 적는다. 행이 없어지면 끊고 끝난다. 이 프로세스가 끊기면 까닭을 적는다.
#[test]
fn turns_are_cut() {
    let turns = Turns::new("turn-stop");
    turns.send("글");
    std::fs::create_dir_all(turns.local("")).unwrap();
    std::fs::write(turns.local("2.stop"), "").unwrap();
    let asked = Cell::new(false);
    turns.run(&|| {
        if turns.count() == 1 && turns.holds() && !asked.replace(true) {
            assert!(!turns.local("2.stop").exists(), "앞의 부탁은 턴이 시작할 때 지운다");
            std::fs::write(turns.local("2.stop"), "").unwrap();
        }
        asked.get() && !turns.holds()
    });
    assert_eq!((turns.count(), turns.turn_text().as_str()), (1, "{\"running\": false, \"error\": null}"));
    assert!(turns.told().is_empty());

    let turns = Turns::new("turn-cut");
    turns.send("글");
    assert_eq!(turns.run(&|| turns.holds()), Exit::Interrupted);
    assert!(turns.turn_text().contains("끊겼다") && turns.released(), "{}", turns.turn_text());

    let turns = Turns::new("turn-gone");
    turns.send("글");
    let end = turns.run(&|| {
        if turns.holds() {
            edit_records(&turns.rig.home, |records| {
                records.sessions.retain(|row| row.id != DEVELOPER);
                Ok(())
            })
            .unwrap();
        }
        false
    });
    assert_eq!((end, turns.count(), turns.released()), (Exit::Success, 1, true));
}

/// 등록하지 않고 끝난 턴은 기다리지 않고 알린다. 나눈 행의 첫 턴은 원래 대화에서 시작한다. 손자가 파이프를 쥐고 있어도 턴의 끝을 안다.
#[test]
fn a_turn_without_registration_is_reported() {
    let mut turns = Turns::new("turn-join");
    turns.heir = true;
    turns.rig.change("developer", |row| (row.session, row.forked_from) = (String::new(), Some(3)));
    turns.send("글");
    turns.end(1, 0, "");
    turns.run(&|| !turns.told().is_empty());
    turns.end(99, 0, "");
    assert!(turns.started.borrow()[0].starts_with("new main developer s-developer-order [pm] 이 세션은 main 의 developer 다."), "{:?}", turns.started.borrow());
    assert_eq!(turns.notice().as_deref(), Some("unregistered"), "{:?}", turns.told());

    // 앞 프로세스가 턴 도중에 사라졌다.
    let turns = Turns::new("turn-left");
    std::fs::create_dir_all(turns.local("")).unwrap();
    std::fs::write(turns.local("2.turn"), "{\"running\": true, \"error\": null}").unwrap();
    turns.run(&|| !turns.told().is_empty());
    assert!(turns.told()[0].contains("턴이 끝나기 전에 지켜보는 프로세스가 사라졌다"), "{:?}", turns.told());
    assert_eq!(turns.count(), 0);
}

/// 지켜보기를 한 번 하고 끝나는 프로세스의 몸. 잠금이 시험 프로세스의 다른 자식에게 넘어가지 않게 따로 띄운다.
const WATCH_HOME: &str = "PM_TEST_WATCH_HOME";

#[test]
#[ignore]
fn watch_child() {
    let root = std::path::PathBuf::from(std::env::var_os(WATCH_HOME).unwrap());
    let home = pm_infra::paths::home_at(&root.join("H"), None, None).unwrap();
    let rig = SessionRig { root, env: pm_infra::env::Env::from_pairs(std::env::vars_os()), home };
    let turns = Turns { rig, started: RefCell::new(Vec::new()), heir: false, at_once: true, launch_fails: Cell::new(false) };
    let end = turns.run(&|| false);
    // 폴더는 띄운 시험의 것이라 지우지 않고 끝낸다.
    std::process::exit(i32::from(end != Exit::Success));
}

/// 끝낼지 정하는 동안 온 편지는 남지 않는다. 보낸 쪽이 지켜보는 프로세스를 보았으면 그 편지는 턴이 된다.
#[test]
fn no_mail_is_left_when_the_watch_ends() {
    let turns = Turns::new("turn-race");
    turns.rig.change("developer", |row| row.work.clear());
    let lock = turns.local("2.watch.lock");
    let watch = || {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.args(["session_watch::watch_child", "--exact", "--ignored"]).env(WATCH_HOME, &turns.rig.root).stdout(std::process::Stdio::piped());
        child.spawn().unwrap()
    };
    let ended_well = |child: std::process::Child| {
        let ended = child.wait_with_output().unwrap();
        let log = std::fs::read_to_string(turns.local("2.log")).unwrap_or_default();
        assert!(ended.status.success(), "{}\n{}\n{log}", ended.status, String::from_utf8_lossy(&ended.stdout));
    };
    let last = || turns.rig.row("developer");
    for round in 0..25 {
        turns.send("앞");
        let child = watch();
        let started = std::time::Instant::now();
        while last().woke_to < last().mail_to {
            assert!(started.elapsed() < LIMIT, "첫 편지를 나르지 않는다");
        }
        std::thread::sleep(Duration::from_micros(150 * round));
        turns.send("뒤");
        let watched = pm_infra::fs::lock_is_held(&lock).unwrap();
        ended_well(child);
        if watched {
            assert_eq!(last().woke_to, last().mail_to, "지켜보는 것을 보고 보낸 편지가 남았다");
        }
        // 남았으면 새로 띄운 것이 가져간다.
        ended_well(watch());
        assert_eq!(last().woke_to, last().mail_to);
    }
}
