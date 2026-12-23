//! 지켜보는 프로세스의 되묻기와 알림(AT-007). 하네스는 대본대로 답한다.

use crate::session_rig::{work, SessionRig};
use pm_core::exit::Exit;
use pm_core::session_rules::{Mail, WatchTiming};
use pm_core::worktree_records::SessionRow;
use pm_infra::pool_store::edit_records;
use pm_infra::session_harness::{HarnessCan, Launch, SessionError, SessionHarness, SessionState, Turn};
use pm_infra::session_store::{mails_after, post, write_seen, NewMail};
use pm_infra::session_watch::run_watch;
use std::cell::{Cell, RefCell};
use std::time::Duration;

const PM: u64 = 1;
const DEVELOPER: u64 = 2;
const MS: fn(u64) -> Duration = Duration::from_millis;
const NEVER: Duration = Duration::from_secs(3_600);
const QUICK: WatchTiming = WatchTiming { poll: Duration::from_millis(2), ask_again: Duration::from_millis(12), unregistered: Duration::from_millis(12), stalled: NEVER };

/// 되풀이마다 답할 상태(끝나면 마지막 것을 되풀이한다)와 받은 깨우기. `after_wake` 가 있으면 깨운 뒤에는 그 차례로 답한다.
struct Script {
    states: Vec<SessionState>,
    after_wake: Vec<SessionState>,
    asked: Cell<usize>,
    wakes: RefCell<Vec<String>>,
    wake_fails: bool,
    /// 상태를 답하기 전에 하는 일.
    on_state: Option<Box<dyn Fn()>>,
}

struct Scripted<'s>(&'s Script);

impl SessionHarness for Scripted<'_> {
    fn can(&self, _row: &SessionRow) -> HarnessCan {
        HarnessCan { fork: false, reads_between_tools: false, wake_from_outside: true }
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
    fn stop(&self, _row: &SessionRow) -> Result<(), SessionError> {
        panic!("지켜보는 프로세스는 세션을 끄지 않는다")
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
        Watched { rig, script: Script { states: states.to_vec(), after_wake: Vec::new(), asked: Cell::new(0), wakes: RefCell::new(Vec::new()), wake_fails: false, on_state: None } }
    }

    /// 되풀이를 `rounds` 번 하고 끊는다.
    fn run(&self, timing: &WatchTiming, rounds: usize) -> Exit {
        self.run_with(timing, &|round| round >= rounds)
    }

    fn run_with(&self, timing: &WatchTiming, stop: &dyn Fn(usize) -> bool) -> Exit {
        let round = Cell::new(0);
        self.rig.with_ctx(|ctx| {
            run_watch(ctx, DEVELOPER, timing, &|_| Ok(Box::new(Scripted(&self.script)) as Box<dyn SessionHarness + '_>), &|| {
                round.set(round.get() + 1);
                stop(round.get())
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
