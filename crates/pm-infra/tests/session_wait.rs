//! 편지를 기다리는 쪽 — 이어받기, 편지 하나에 한 번, 사라진 하네스(AT-006).

use crate::session_rig::{write, SessionRig};
use pm_core::exit::{Exit, PmError};
use pm_core::session_rules::MailKind;
use pm_core::worktree_records::{OpenedBy, SessionRow};
use pm_infra::clock::SystemClock;
use pm_infra::pool_store::edit_records;
use pm_infra::process::ChildEnv;
use pm_infra::session_delivery::deliver_mails;
use pm_infra::session_harness::{Delivery, HarnessCan, Launch, SessionError, SessionHarness, SessionState, Turn};
use pm_infra::session_store::{mark_read, post, NewMail};
use pm_infra::session_wake::{reach, take_wake, undo_wake, wait_for_mail, waiter_present, Missed, Reach, ReachTiming, WaitEnd, WaitFor, WaitTiming};
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const DEVELOPER: u64 = 2;
const QUICK: WaitTiming = WaitTiming { poll: Duration::from_millis(5), limit: Duration::from_secs(20) };

fn send(rig: &SessionRig, text: &str) -> u64 {
    edit_records(&rig.home, |records| {
        post(&rig.home, &SystemClock, records, NewMail { kind: MailKind::Message, from: None, to: DEVELOPER, tickets: Vec::new(), rounds: Vec::new(), text: text.into() })
    })
    .unwrap()
    .n
}

fn wait(rig: &SessionRig, wait: WaitFor, timing: &WaitTiming, gone: &AtomicBool) -> Result<WaitEnd, PmError> {
    wait_for_mail(&rig.home, DEVELOPER, "s-developer", wait, timing, &|| Ok(gone.load(Ordering::SeqCst)), &|| false)
}

/// 기다리는 쪽이 잠금을 쥘 때까지.
fn until_waiting(rig: &SessionRig) {
    let started = Instant::now();
    while !waiter_present(&rig.home, DEVELOPER).unwrap() {
        assert!(started.elapsed() < Duration::from_secs(20), "아무도 기다리지 않는다");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn mark(rig: &SessionRig) -> String {
    std::fs::read_to_string(rig.home.local_dir.join("sessions/2.wait")).unwrap_or_default()
}

/// 새로 뜬 쪽이 앞의 쪽을 끝낸다. 겹친 셋에 편지 하나가 오면 한 번만 깨운다.
#[test]
fn the_newest_waiter_takes_over_and_one_mail_wakes_once() {
    let rig = SessionRig::new("wait-three");
    let alive = AtomicBool::new(false);
    let ends: Vec<WaitEnd> = std::thread::scope(|scope| {
        let mut waiting = Vec::new();
        for _ in 0..3 {
            let before = mark(&rig);
            waiting.push(scope.spawn(|| wait(&rig, WaitFor::Wake, &QUICK, &alive).unwrap()));
            while mark(&rig) == before {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        until_waiting(&rig);
        send(&rig, "하나");
        waiting.into_iter().map(|thread| thread.join().unwrap()).collect()
    });
    assert_eq!(ends.iter().filter(|end| matches!(end, WaitEnd::Mail(mail) if mail.text == "하나")).count(), 1, "{ends:?}");
    assert_eq!(ends.iter().filter(|end| **end == WaitEnd::Replaced).count(), 2, "{ends:?}");
    assert!(!waiter_present(&rig.home, DEVELOPER).unwrap());
}

/// 이미 깨우는 데 쓴 편지로는 읽지 않았어도 다시 깨우지 않는다. 새 편지와, 깨우기를 되돌린 편지로는 깨운다.
#[test]
fn a_used_mail_does_not_wake_again() {
    let rig = SessionRig::new("wait-used");
    let alive = AtomicBool::new(false);
    let brief = WaitTiming { poll: Duration::from_millis(2), limit: Duration::from_millis(40) };
    let once = |kind| wait(&rig, kind, &brief, &alive).unwrap();
    assert_eq!(once(WaitFor::Wake), WaitEnd::TimedOut);
    send(&rig, "첫째");
    assert!(matches!(once(WaitFor::Wake), WaitEnd::Mail(mail) if mail.n == 1));
    assert_eq!(once(WaitFor::Wake), WaitEnd::TimedOut);
    assert!(matches!(once(WaitFor::Read), WaitEnd::Mail(mail) if mail.n == 1), "읽는 쪽은 안 읽은 편지로 끝난다");
    assert!(take_wake(&rig.home, DEVELOPER).unwrap().is_none());
    send(&rig, "둘째");
    let woken = take_wake(&rig.home, DEVELOPER).unwrap().unwrap();
    undo_wake(&rig.home, DEVELOPER, &woken).unwrap();
    assert!(matches!(once(WaitFor::Wake), WaitEnd::Mail(mail) if mail.n == 2));
    send(&rig, "셋째");
    let third = take_wake(&rig.home, DEVELOPER).unwrap().unwrap();
    send(&rig, "넷째");
    take_wake(&rig.home, DEVELOPER).unwrap().unwrap();
    undo_wake(&rig.home, DEVELOPER, &third).unwrap();
    assert_eq!(rig.row("developer").woke_to, 4, "그 사이 더 오른 값은 되돌리지 않는다");
    mark_read(&rig.home, DEVELOPER, 4).unwrap();
    assert_eq!(once(WaitFor::Read), WaitEnd::TimedOut);
}

/// 하네스가 사라지거나 등록이 바뀌면 끝난다. 다른 세션의 번호로는 기다리지 않는다.
#[test]
fn waiting_ends_with_its_harness_and_its_registration() {
    let rig = SessionRig::new("wait-gone");
    let gone = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| wait(&rig, WaitFor::Wake, &QUICK, &gone).unwrap());
        until_waiting(&rig);
        gone.store(true, Ordering::SeqCst);
        assert_eq!(waiting.join().unwrap(), WaitEnd::Gone);
    });
    gone.store(false, Ordering::SeqCst);
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| wait(&rig, WaitFor::Wake, &QUICK, &gone).unwrap());
        until_waiting(&rig);
        rig.change("developer", |row| row.session = "s-new".into());
        assert_eq!(waiting.join().unwrap(), WaitEnd::Gone);
    });
    send(&rig, "새 세션의 것");
    assert_eq!(wait(&rig, WaitFor::Wake, &QUICK, &gone).unwrap(), WaitEnd::Gone);
    assert_eq!(rig.row("developer").woke_to, 0);
}

/// 끊으면 기다리던 자리가 잠금 앞이든 뒤든 끝난다.
#[test]
fn an_interrupt_ends_both_places() {
    let rig = SessionRig::new("wait-stop");
    let stopped = |interrupted: &dyn Fn() -> bool| wait_for_mail(&rig.home, DEVELOPER, "s-developer", WaitFor::Wake, &QUICK, &|| Ok(false), interrupted).unwrap();
    assert_eq!(stopped(&|| true), WaitEnd::Interrupted);
    let lock = rig.home.local_dir.join("sessions/2.wait.lock");
    pm_infra::fs::exclusive_file_lock(&lock, pm_infra::fs::DEFAULT_LOCK_MODE, || Ok::<_, PmError>(assert_eq!(stopped(&|| true), WaitEnd::Interrupted))).unwrap();
}

/// 하네스가 사라진 뒤에 온 편지는 사라진 세션의 훅이 가져가지 않는다. 다음 `send` 나 지켜보는 쪽이 그 편지로 깨운다.
#[test]
fn a_mail_after_the_harness_is_gone_is_left() {
    let rig = SessionRig::new("wait-gone-mail");
    let slow = WaitTiming { poll: Duration::from_secs(1), ..QUICK };
    let gone = AtomicBool::new(false);
    let end = std::thread::scope(|scope| {
        let waiting = scope.spawn(|| wait(&rig, WaitFor::Wake, &slow, &gone).unwrap());
        until_waiting(&rig);
        // 첫 확인이 끝나고 다음 확인까지 쉬는 사이다.
        std::thread::sleep(Duration::from_millis(200));
        gone.store(true, Ordering::SeqCst);
        send(&rig, "늦은 글");
        waiting.join().unwrap()
    });
    assert_eq!(end, WaitEnd::Gone);
    assert_eq!(rig.row("developer").woke_to, 0);
}

/// 창 안의 배달 프로세스가 넣는 세션에서 보낸 쪽의 답: 넣은 뒤에만 닿았다고 하고, 넣는 쪽이 없으면 남긴 까닭이나 닫힘, 있으면 모름이다.
#[test]
fn a_sender_waits_for_the_delivering_process() {
    let rig = SessionRig::new("wait-deliver");
    rig.change("developer", |row| (row.harness, row.opened_by) = ("agy".into(), OpenedBy::User));
    let patient = ReachTiming { waiter: Duration::from_millis(50), delivered: Duration::from_secs(20), poll: Duration::from_millis(5) };
    let ask = |timing: &ReachTiming| rig.with_ctx(|ctx| reach(ctx, DEVELOPER, timing).unwrap());
    assert_eq!(ask(&patient), Ok(Reach::Delivered), "넣을 편지가 없다");
    send(&rig, "첫째");
    assert_eq!(ask(&patient), Err(Missed::UserClosed));
    let turn = rig.home.local_dir.join("sessions/2.turn");
    write(&turn, r#"{"running": true, "error": "받지 않았다"}"#);
    assert_eq!(ask(&patient), Err(Missed::Failed("받지 않았다".into())));

    let lock = rig.home.local_dir.join("sessions/2.wait.lock");
    let held = pm_infra::fs::try_hold(&lock).unwrap().unwrap();
    let brief = ReachTiming { delivered: Duration::from_millis(60), ..patient };
    assert!(matches!(ask(&brief), Err(Missed::Unknown(text)) if text.contains("넣는 프로세스가 마저 넣는다")));
    std::thread::scope(|scope| {
        let asked = scope.spawn(|| ask(&patient));
        // 쥔 쪽이 있으면 `waiter` 가 지나도 닫힘이라고 하지 않는다.
        std::thread::sleep(Duration::from_millis(200));
        assert!(!asked.is_finished(), "넣기 전에 답했다");
        rig.change("developer", |row| row.woke_to = 1);
        assert_eq!(asked.join().unwrap(), Ok(Reach::Delivered));
    });
    send(&rig, "둘째");
    // 기다리는 동안 등록이 바뀌면 그 창은 닫힌 것이다. 물음이 바꾸기보다 늦었으면 새 세션을 기다리다 모름이 되므로 다시 한다.
    let short = ReachTiming { delivered: Duration::from_secs(1), ..patient };
    let changed = (0..20).map(|round| {
        std::thread::scope(|scope| {
            let asked = scope.spawn(|| ask(&short));
            std::thread::sleep(Duration::from_millis(50));
            rig.change("developer", |row| row.session = format!("s-new-{round}"));
            asked.join().unwrap()
        })
    });
    assert_eq!(changed.into_iter().find(|end| !matches!(end, Err(Missed::Unknown(_)))), Some(Err(Missed::UserClosed)));
    drop(held);
}

/// 대본대로 답하는 창. `reached` 는 볼 때마다의 답(끝나면 마지막 것을 되풀이한다)이고, 처음 `refused` 번의 넣기는 실패한다.
struct Window {
    reached: &'static [bool],
    refused: usize,
    looks: Cell<usize>,
    lines: RefCell<Vec<String>>,
}

struct Scripted<'w>(&'w Window);

impl SessionHarness for Scripted<'_> {
    fn can(&self, _row: &SessionRow) -> HarnessCan {
        HarnessCan { fork: false, delivery: Delivery::FromInside, output_bytes: None }
    }
    fn start(&self, _launch: &Launch, _from: Option<&SessionRow>, _line: &str) -> Result<Turn, SessionError> {
        panic!("배달 프로세스는 세션을 띄우지 않는다")
    }
    fn wake(&self, _row: &SessionRow, line: &str) -> Result<Turn, SessionError> {
        self.0.lines.borrow_mut().push(line.into());
        if self.0.lines.borrow().len() <= self.0.refused { Err(SessionError::Launch("닿지 않았다".into())) } else { Ok(Turn::ByHarness) }
    }
    fn state(&self, _row: &SessionRow) -> Result<SessionState, SessionError> {
        Ok(SessionState::Idle)
    }
    fn stop(&self, _row: &SessionRow) -> Result<(), SessionError> {
        panic!("배달 프로세스는 세션을 끄지 않는다")
    }
    fn open_command(&self, _row: &SessionRow) -> Option<String> {
        None
    }
    fn unreachable_reason(&self, _session: &str, _opened_by: OpenedBy) -> Result<Option<String>, SessionError> {
        let at = self.0.looks.replace(self.0.looks.get() + 1).min(self.0.reached.len() - 1);
        Ok((!self.0.reached[at]).then(|| "닿지 않는다".into()))
    }
    fn inside_env(&self, _row: &SessionRow) -> Result<Option<ChildEnv>, SessionError> {
        Ok(Some(Vec::new()))
    }
}

/// 열린 창이 한두 번 답하지 않아도(절전에서 깨어난 직후, 넣는 순간) 배달은 이어지고 편지는 들어간다. 잇따라 세 번이면 닫힌 것이고 편지는 남는다.
#[test]
fn a_missed_look_is_not_a_closed_window() {
    // (볼 때마다의 답, 실패하는 넣기의 수, 끝, 넣어 본 수, 본 수, 적은 편지)
    let rows: [(&'static [bool], usize, Exit, usize, usize, u64); 4] = [
        (&[false, false, true, false, false, true], 0, Exit::Interrupted, 1, 6, 1),
        (&[true, false, true], 1, Exit::Interrupted, 2, 3, 1),
        (&[false], 0, Exit::Success, 0, 3, 0),
        (&[true, false], usize::MAX, Exit::Success, 1, 4, 0),
    ];
    std::thread::scope(|scope| {
        for (at, (reached, refused, end, tried, looks, woke)) in rows.into_iter().enumerate() {
            scope.spawn(move || {
                let rig = SessionRig::new(&format!("wait-missed-{at}"));
                rig.change("developer", |row| row.opened_by = OpenedBy::User);
                send(&rig, "글");
                let window = Window { reached, refused, looks: Cell::new(0), lines: RefCell::new(Vec::new()) };
                let started = Instant::now();
                // 대본을 다 쓰고 넣었으면 시험이 끊는다. 닫힌 창은 스스로 끝나야 한다.
                let interrupted = || started.elapsed() > Duration::from_secs(60) || window.looks.get() >= reached.len() && rig.row("developer").woke_to == 1;
                let row = rig.row("developer");
                let ended = rig.with_ctx(|ctx| deliver_mails(ctx, &row, &|_| Ok(Box::new(Scripted(&window))), &interrupted)).unwrap();
                let lines = window.lines.borrow();
                assert_eq!((ended, lines.len(), window.looks.get(), rig.row("developer").woke_to), (Some(end), tried, looks, woke), "{reached:?}");
                assert!(lines.iter().all(|line| line.starts_with("[pm 메시지 1]")), "{lines:?}");
                assert!(!rig.home.local_dir.join("sessions/2.log").exists(), "거절로 적었다: {reached:?}");
                assert_eq!(rig.row("developer").read_to, 0);
            });
        }
    });
}
