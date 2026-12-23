//! 편지를 기다리는 쪽 — 이어받기, 편지 하나에 한 번, 사라진 하네스(AT-006).

use crate::session_rig::SessionRig;
use pm_core::exit::PmError;
use pm_core::session_rules::MailKind;
use pm_infra::clock::SystemClock;
use pm_infra::pool_store::edit_records;
use pm_infra::session_store::{mark_read, post, NewMail};
use pm_infra::session_wake::{take_wake, undo_wake, wait_for_mail, waiter_present, WaitEnd, WaitFor, WaitTiming};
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
