//! 편지를 기다리는 쪽과 받는 세션을 깨우는 쪽 (ADR-0116).
//!
//! 기다리는 쪽(`Stop` 훅, `inbox --wait`, 창 안의 배달 프로세스)은 세션마다 하나만 잠금을 쥔다. 새로 온 쪽이 자기 표식을 적으면 앞의 쪽이 그것을 보고 끝난다.
//! 편지 하나로는 한 번만 깨운다. 깨우는 쪽은 `take_wake` 로 `woke_to` 를 먼저 올린다. 배달 프로세스만 창이 받았다고 답한
//! 뒤에 올린다(`mark_woken`). 혼자 넣으므로 두 번 깨우지 않고, 넣다가 죽으면 잃지 않고 한 번 더 넣는다.

use crate::ctx::Ctx;
use crate::fs::{exclusive_file_lock_interruptible, hold_now, is_absent, lock_is_held, read_text, write_atomic_shared, FsError, DEFAULT_LOCK_MODE};
use crate::paths::session_file;
use crate::pool_store::{edit_records, read_records};
use crate::process::InterruptGuard;
use crate::session_board::shown;
use crate::session_harness::{harness_for, read_turn, Delivery, SessionError, SessionHarness, SessionState};
use crate::session_store::{mail, mails_after};
use crate::session_watch::{watcher_present, MakeHarness, WATCH_LOG};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::session_rules::{join_command, notice_cleared_by_turn, quoted_command, wake_line, Mail};
use pm_core::worktree_records::{OpenedBy, SessionRow};
use std::cell::RefCell;
use std::hash::{BuildHasher, Hasher};
use std::time::{Duration, Instant};

const WAIT_MARK: &str = "wait";
const WAIT_LOCK: &str = "wait.lock";
/// 하네스를 직접 깨우는 동안 쥔다.
const WAKE_LOCK: &str = "wake.lock";

/// 무엇이 오면 끝나는가.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitFor {
    /// 아직 깨우는 데 쓰지 않은 편지(`Stop` 훅).
    Wake,
    /// 읽지 않은 편지(`inbox --wait`).
    Read,
}

/// 기다림의 끝.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaitEnd {
    Mail(Mail),
    /// 새로 뜬 쪽이 이어받았다.
    Replaced,
    /// 하네스가 사라졌거나 이 세션의 등록이 바뀌었다.
    Gone,
    TimedOut,
    Interrupted,
}

#[derive(Clone, Copy, Debug)]
pub struct WaitTiming {
    pub poll: Duration,
    pub limit: Duration,
}

impl WaitTiming {
    /// 확인 1초, 상한 24시간(출하 `Stop` 항목의 시간 제한과 같다).
    pub fn standard() -> WaitTiming {
        WaitTiming { poll: Duration::from_secs(1), limit: Duration::from_secs(24 * 60 * 60) }
    }
}

/// 깨우는 데 쓰기로 한 편지와 그 앞의 `woke_to`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Woken {
    pub mail: Mail,
    before: u64,
}

/// 이 기다림만의 표식.
fn new_mark() -> String {
    let random = std::collections::hash_map::RandomState::new().build_hasher().finish();
    format!("{}-{random:016x}", std::process::id())
}

/// 등록 번호 `id` 의 편지함을 마지막으로 쥐려 한 쪽의 표식. 없으면 None 이다.
pub(crate) fn waiter_mark(home: &Home, id: u64) -> Result<Option<String>, EngineError> {
    match read_text(&session_file(home, id, WAIT_MARK)) {
        Ok(mark) => Ok(Some(mark)),
        Err(FsError::Io { error, .. }) if is_absent(&error) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// 등록 번호 `id`(하네스 번호 `session`)에 편지가 오기를 기다린다. `gone` 은 하네스가 사라졌는가다.
pub fn wait_for_mail(
    home: &Home,
    id: u64,
    session: &str,
    wait: WaitFor,
    timing: &WaitTiming,
    gone: &dyn Fn() -> Result<bool, EngineError>,
    interrupted: &dyn Fn() -> bool,
) -> Result<WaitEnd, PmError> {
    hold_mailbox(home, id, session, timing, gone, interrupted, &|row| {
        let found = match wait {
            WaitFor::Wake if row.mail_to > row.read_to.max(row.woke_to) => take_wake(home, id)?.map(|woken| woken.mail),
            WaitFor::Read if row.mail_to > row.read_to => mails_after(home, id, row.read_to)?.into_iter().next(),
            _ => None,
        };
        Ok(found.map(WaitEnd::Mail))
    })
}

/// 이 세션의 편지함을 혼자 쥔다. 되풀이마다 `step` 에 지금의 행을 준다. `step` 이 끝을 답하거나, 새로 뜬 쪽이 이어받거나, 등록이 바뀌면 끝난다.
pub(crate) fn hold_mailbox(
    home: &Home,
    id: u64,
    session: &str,
    timing: &WaitTiming,
    gone: &dyn Fn() -> Result<bool, EngineError>,
    interrupted: &dyn Fn() -> bool,
    step: &dyn Fn(&SessionRow) -> Result<Option<WaitEnd>, PmError>,
) -> Result<WaitEnd, PmError> {
    let (mark_path, mark) = (session_file(home, id, WAIT_MARK), new_mark());
    write_atomic_shared(&mark_path, mark.as_bytes()).map_err(EngineError::from)?;
    let started = Instant::now();
    // 잠금을 기다리는 동안과 쥔 동안에 함께 보는 것.
    let stopped = || -> Result<Option<WaitEnd>, EngineError> {
        if read_text(&mark_path)? != mark {
            return Ok(Some(WaitEnd::Replaced));
        }
        if gone()? {
            return Ok(Some(WaitEnd::Gone));
        }
        if interrupted() {
            return Ok(Some(WaitEnd::Interrupted));
        }
        Ok((started.elapsed() >= timing.limit).then_some(WaitEnd::TimedOut))
    };
    let early: RefCell<Option<Result<WaitEnd, EngineError>>> = RefCell::new(None);
    let stop_waiting = || {
        let end = stopped().transpose();
        let stop = end.is_some();
        *early.borrow_mut() = end;
        stop
    };
    let ended = exclusive_file_lock_interruptible(&session_file(home, id, WAIT_LOCK), DEFAULT_LOCK_MODE, timing.poll, &stop_waiting, || loop {
        // 편지보다 먼저 본다. 사라진 하네스의 훅이 깨우기를 써 버리면 그 편지로는 아무도 깨우지 않는다.
        if let Some(end) = stopped()? {
            return Ok(end);
        }
        let records = read_records(home).map_err(EngineError::from)?;
        let Some(row) = records.by_id(id).filter(|row| row.session == session) else { return Ok(WaitEnd::Gone) };
        if let Some(end) = step(row)? {
            return Ok(end);
        }
        std::thread::sleep(timing.poll);
    })?;
    match ended {
        Some(end) => Ok(end),
        None => Ok(early.into_inner().expect("멈춘 까닭은 적은 뒤에 멈춘다")?),
    }
}

/// 이 세션에 온 마지막 편지. 온 것이 있을 때 부른다.
pub(crate) fn last_mail(home: &Home, row: &SessionRow) -> Result<Mail, PmError> {
    Ok(mail(home, row.mail_to)?
        .ok_or_else(|| EngineError::new("형식 오류", format!("편지함에 메시지 {} 이 없다. 세션 {} 에 온 마지막 번호다", row.mail_to, row.name)))?)
}

/// 깨울 편지가 있으면 `woke_to` 를 올리고 그 편지와 앞의 값을 돌려준다. 없으면 None 이다.
pub fn take_wake(home: &Home, id: u64) -> Result<Option<Woken>, PmError> {
    edit_records(home, |records| {
        let Some(row) = records.by_id_mut(id).filter(|row| row.mail_to > row.read_to.max(row.woke_to)) else { return Ok(None) };
        let found = last_mail(home, row)?;
        let before = std::mem::replace(&mut row.woke_to, row.mail_to);
        Ok(Some(Woken { mail: found, before }))
    })
}

/// 창에 넣은 편지의 번호를 적는다. 뒤로 가지 않는다.
pub(crate) fn mark_woken(home: &Home, id: u64, n: u64) -> Result<(), PmError> {
    edit_records(home, |records| {
        if let Some(row) = records.by_id_mut(id) {
            row.woke_to = row.woke_to.max(n);
        }
        Ok(())
    })
}

/// 깨우지 못했을 때 앞의 값으로 되돌린다. 그 사이 다른 편지로 더 올랐으면 그대로 둔다.
pub fn undo_wake(home: &Home, id: u64, woken: &Woken) -> Result<(), PmError> {
    edit_records(home, |records| {
        if let Some(row) = records.by_id_mut(id).filter(|row| row.woke_to == woken.mail.n) {
            row.woke_to = woken.before;
        }
        Ok(())
    })
}

/// 새 턴을 시작했으므로 앞 턴의 끝을 알린 표시를 지운다. 편지가 온 때 지우면 앞 턴의 실패를 한 번 더 알린다.
pub fn forget_ended_turn(home: &Home, id: u64) -> Result<(), PmError> {
    edit_records(home, |records| {
        let works = records.by_id_mut(id).map(|row| row.work.as_mut_slice()).unwrap_or_default();
        for work in works.iter_mut().filter(|work| work.notice.as_deref().is_some_and(notice_cleared_by_turn)) {
            work.notice = None;
        }
        Ok(())
    })
}

/// 이 세션의 편지를 기다리는 쪽이 있는가.
pub fn waiter_present(home: &Home, id: u64) -> Result<bool, EngineError> {
    Ok(lock_is_held(&session_file(home, id, WAIT_LOCK))?)
}

// ── 깨우기 (6.7절, 7.4절) ─────────────────────────────────────────────────

/// 편지가 닿는 길.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// 기다리는 쪽이 읽는다.
    Waiting,
    /// 일하는 중이다. 도구 사이의 알림 줄이나 턴 끝의 훅이 읽게 한다.
    Working,
    /// 하네스가 줄을 받았다. 일하는 중이면 도구 사이나 턴이 끝난 뒤에 읽는다.
    Delivered,
    /// 멈췄거나 기다리지 않는 세션을 이어 열었다.
    Resumed,
    /// 띄운 세션이 등록할 때 읽는다.
    OnJoin,
}

/// 깨우지 못한 까닭.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Missed {
    PmClosed,
    UserClosed,
    NotWaiting,
    Approval(String),
    Unknown(String),
    Failed(String),
    /// Ctrl+C 로 멈췄다. 편지와 맡은 일은 남는다.
    Interrupted,
}

#[derive(Clone, Copy, Debug)]
pub struct ReachTiming {
    /// 쉬는 세션에 기다리는 쪽이 뜨기를 기다리는 시간(턴이 끝난 뒤 훅이 뜨기까지의 틈).
    pub waiter: Duration,
    /// 배달 프로세스가 창에 넣기를 기다리는 시간. 도는 쪽이 앞 편지를 넣는 중일 수 있다.
    pub delivered: Duration,
    pub poll: Duration,
}

impl ReachTiming {
    pub fn standard() -> ReachTiming {
        ReachTiming { waiter: Duration::from_secs(3), delivered: Duration::from_secs(30), poll: Duration::from_millis(100) }
    }
}

/// 하네스의 답을 판정 값으로. 끊김은 다른 까닭과 섞지 않고, 엔진 오류는 그대로 올린다.
fn unless_stopped<T>(result: Result<T, SessionError>, missed: impl FnOnce(String) -> Missed) -> Result<Result<T, Missed>, PmError> {
    match result {
        Ok(value) => Ok(Ok(value)),
        Err(SessionError::Engine(error)) => Err(error.into()),
        Err(SessionError::Interrupted) => Ok(Err(Missed::Interrupted)),
        Err(error) => Ok(Err(missed(error.to_string()))),
    }
}

/// 받는 세션 `id` 의 지금 상태를 보고 편지가 닿게 한다. 도는 세션에 다시 열기를 하지 않는다.
pub fn reach(ctx: &Ctx, id: u64, timing: &ReachTiming) -> Result<Result<Reach, Missed>, PmError> {
    reach_with(ctx, id, timing, &|name| harness_for(ctx, name))
}

/// `reach` 와 같되 하네스를 고르는 방법을 받는다. 하네스를 직접 깨우는 일은 한 세션에 한 번에 하나다. 이어 열고 있는 대화는 아직 닫힌 것으로 보여,
/// 나란히 온 편지마다 한 번씩 열게 된다.
pub(crate) fn reach_with(ctx: &Ctx, id: u64, timing: &ReachTiming, make: &MakeHarness) -> Result<Result<Reach, Missed>, PmError> {
    let guard = InterruptGuard::install().map_err(|error| EngineError::new("OS 오류", error.to_string()))?;
    let mut waited = false;
    let mut alone = None;
    // 기다린 뒤에는 행과 상태를 처음부터 다시 본다. 그 사이에 턴을 시작한 세션을 멈추거나, 끝낸 세션을 다시 열지 않는다.
    let (row, harness) = loop {
        let records = read_records(&ctx.home).map_err(EngineError::from)?;
        let Some(row) = records.by_id(id).cloned() else {
            return Err(EngineError::new("값 오류", format!("깨울 세션 {id} 이 기록에 없다")).into());
        };
        // 만들고 아직 연 적이 없는 task 의 PM 이다.
        if row.is_pm() && row.harness.is_empty() {
            return Ok(Err(Missed::PmClosed));
        }
        let by_pm = row.opened_by == OpenedBy::Pm;
        let harness = match unless_stopped(make(&row.harness), Missed::Unknown)? {
            Ok(harness) => harness,
            Err(missed) => return Ok(Err(missed)),
        };
        let delivery = harness.can(&row).delivery;
        if delivery == Delivery::ByWatcher {
            return watcher_takes(ctx, id, timing, &guard);
        }
        if row.session.is_empty() {
            return Ok(if row.is_pm() { Err(Missed::PmClosed) } else if by_pm { Ok(Reach::OnJoin) } else { Err(Missed::UserClosed) });
        }
        if delivery == Delivery::FromInside {
            return deliverer_takes(ctx, &row, timing, &guard);
        }
        if waiter_present(&ctx.home, id)? {
            return Ok(Ok(Reach::Waiting));
        }
        if alone.is_none() {
            // 쥔 쪽은 하네스 명령의 시간 제한 안에 놓고, 죽으면 바로 풀린다.
            alone = hold_now(&session_file(&ctx.home, id, WAKE_LOCK), false).map_err(EngineError::from)?;
            if alone.is_none() {
                if guard.interrupted() {
                    return Ok(Err(Missed::Interrupted));
                }
                std::thread::sleep(timing.poll);
            }
            continue;
        }
        if delivery == Delivery::AnyTime {
            return deliver(ctx, &row, harness.as_ref());
        }
        let state = match unless_stopped(harness.state(&row), Missed::Unknown)? {
            Ok(state) => state,
            Err(missed) => return Ok(Err(missed)),
        };
        match state {
            SessionState::Working => return Ok(Ok(Reach::Working)),
            SessionState::WaitingForUser(what) => return Ok(Err(Missed::Approval(what))),
            SessionState::Unknown(reason) => return Ok(Err(Missed::Unknown(reason))),
            SessionState::Idle | SessionState::Failed(_) if !waited => {
                let started = Instant::now();
                while started.elapsed() < timing.waiter && !waiter_present(&ctx.home, id)? {
                    if guard.interrupted() {
                        return Ok(Err(Missed::Interrupted));
                    }
                    std::thread::sleep(timing.poll);
                }
                waited = true;
            }
            SessionState::Idle | SessionState::Failed(_) if !by_pm => return Ok(Err(Missed::NotWaiting)),
            SessionState::Closed if !by_pm => return Ok(Err(if row.is_pm() { Missed::PmClosed } else { Missed::UserClosed })),
            SessionState::Idle | SessionState::Failed(_) | SessionState::Closed => break (row, harness),
        }
    };
    match wake_once(ctx, &row, harness.as_ref())? {
        None => Ok(Ok(Reach::Waiting)),
        Some(Ok(())) => Ok(Ok(Reach::Resumed)),
        Some(Err(error)) => unless_stopped(Err(error), Missed::Failed),
    }
}

/// 깨울 편지로 하네스를 한 번 깨운다. 다른 쪽이 그 편지로 이미 깨웠으면 None 이다.
fn wake_once(ctx: &Ctx, row: &SessionRow, harness: &dyn SessionHarness) -> Result<Option<Result<(), SessionError>>, PmError> {
    let Some(woken) = take_wake(&ctx.home, row.id)? else { return Ok(None) };
    let woke = harness.wake(row, &wake_line(&woken.mail, &row.task)).map(drop);
    match &woke {
        Ok(()) => forget_ended_turn(&ctx.home, row.id)?,
        // 줄은 하네스에 남아 있다. 되돌리면 같은 글을 두 번 넣는다.
        Err(SessionError::Queued(_)) => {}
        Err(_) => undo_wake(&ctx.home, row.id, &woken)?,
    }
    Ok(Some(woke))
}

/// 지켜보는 프로세스가 있으면 그것이 편지를 턴으로 돌린다. 방금 띄웠으면 뜰 때까지 기다린다.
fn watcher_takes(ctx: &Ctx, id: u64, timing: &ReachTiming, guard: &InterruptGuard) -> Result<Result<Reach, Missed>, PmError> {
    let started = Instant::now();
    while !watcher_present(ctx, id)? {
        if guard.interrupted() {
            return Ok(Err(Missed::Interrupted));
        }
        if started.elapsed() >= timing.waiter {
            let log = shown(ctx, &session_file(&ctx.home, id, WATCH_LOG));
            return Ok(Err(Missed::Failed(format!("지켜보는 프로세스가 뜨지 않았다. 기록 {log}"))));
        }
        std::thread::sleep(timing.poll);
    }
    Ok(Ok(Reach::Waiting))
}

/// 창 안의 배달 프로세스가 지금까지 온 편지를 그 창에 넣기를 기다린다. 그 프로세스가 없으면 창이 닫힌 것이고, 남긴 까닭이 있으면 그 까닭이다.
fn deliverer_takes(ctx: &Ctx, row: &SessionRow, timing: &ReachTiming, guard: &InterruptGuard) -> Result<Result<Reach, Missed>, PmError> {
    let closed = if row.is_pm() { Missed::PmClosed } else { Missed::UserClosed };
    let started = Instant::now();
    let mut held_at = started;
    loop {
        // 잠금을 먼저 본다. 기록을 먼저 보면, 그 사이에 넣고 끝난 프로세스의 일을 놓친다.
        let held = waiter_present(&ctx.home, row.id)?;
        let records = read_records(&ctx.home).map_err(EngineError::from)?;
        let Some(now) = records.by_id(row.id).filter(|now| now.session == row.session) else { return Ok(Err(closed)) };
        if row.mail_to <= now.read_to.max(now.woke_to) {
            return Ok(Ok(Reach::Delivered));
        }
        if guard.interrupted() {
            return Ok(Err(Missed::Interrupted));
        }
        if held {
            held_at = Instant::now();
        } else if held_at.elapsed() >= timing.waiter {
            // 다시 등록하면 새 프로세스가 이어받는 동안 잠금이 잠깐 빈다. 그래서 그 시간만큼 기다린 뒤에 말한다.
            let left = read_turn(&ctx.home, row.id)?.and_then(|(_, reason)| reason);
            return Ok(Err(left.map_or(closed, Missed::Failed)));
        }
        if started.elapsed() >= timing.delivered {
            return Ok(Err(Missed::Unknown(format!("{}초 안에 창에 넣지 못했다. 메시지는 남아 있고, 넣는 프로세스가 마저 넣는다", timing.delivered.as_secs()))));
        }
        std::thread::sleep(timing.poll);
    }
}

/// 상태와 관계없이 줄을 받는 하네스에 바로 넣는다.
fn deliver(ctx: &Ctx, row: &SessionRow, harness: &dyn SessionHarness) -> Result<Result<Reach, Missed>, PmError> {
    let error = match wake_once(ctx, row, harness)? {
        None => return Ok(Ok(Reach::Waiting)),
        Some(Ok(())) => return Ok(Ok(Reach::Delivered)),
        Some(Err(error)) => error,
    };
    Ok(Err(match error {
        SessionError::Queued(reason) => Missed::Unknown(reason),
        SessionError::Closed(_) if row.is_pm() => Missed::PmClosed,
        SessionError::Closed(_) if row.opened_by == OpenedBy::User => Missed::UserClosed,
        SessionError::Closed(reason) => Missed::Failed(dead_end(row, Delivery::AnyTime, true).map_or(reason.clone(), |then| format!("{reason}. {then}"))),
        error => return unless_stopped(Err(error), Missed::Failed),
    }))
}

/// 거두고 다시 맡기는 두 명령. 프로젝트의 세션에는 다른 task 의 리뷰가 남아 있을 수 있어 새 대화로 바꾸는 옵션을 함께 준다.
fn assign_again(row: &SessionRow) -> String {
    let mut targets: Vec<&str> = Vec::new();
    for work in &row.work {
        if !targets.contains(&work.target()) {
            targets.push(work.target());
        }
    }
    let targets = if targets.is_empty() { "<티켓>".to_string() } else { targets.join(" ") };
    let (targets, new) = if row.project_wide() { ("<묶음 이름>".to_string(), " --new") } else { (targets, "") };
    let name = &row.name;
    format!("메시지로는 이어지지 않는다. 거둔 뒤 다시 맡긴다\n  `pm session end {name} --force`\n  `pm session assign {name} {targets} '<글>'{new}`")
}

/// 턴이 실패했거나(`closed` 거짓) 닫힌 역할 세션이 메시지를 보내도 이어지지 않으면 할 일. 이어지면 None 이다. 앞 대화에는 맡긴 일이 없어 할 일도 없다.
pub fn dead_end(row: &SessionRow, delivery: Delivery, closed: bool) -> Option<String> {
    if row.is_previous() {
        return None;
    }
    if row.opened_by == OpenedBy::User {
        return closed.then(|| missed_text(&Missed::UserClosed, row, None));
    }
    // 지켜보는 프로세스가 턴을 돌리는 하네스는 등록 전이어도 새 메시지로 새 대화를 띄운다.
    let lost = delivery != Delivery::ByWatcher && row.session.is_empty() || delivery == Delivery::AnyTime && closed;
    lost.then(|| assign_again(row))
}

/// 띄운 세션의 첫 턴이 등록 전에 실패해 메시지를 읽을 세션이 없으면 까닭과 할 일. 메시지를 적기 전에 본다.
pub fn failed_before_joining(ctx: &Ctx, row: &SessionRow) -> Result<Option<String>, PmError> {
    if row.opened_by != OpenedBy::Pm || !row.session.is_empty() {
        return Ok(None);
    }
    match harness_for(ctx, &row.harness).and_then(|harness| Ok((harness.state(row)?, harness.can(row).delivery))) {
        Ok((SessionState::Failed(reason), delivery)) => {
            Ok(dead_end(row, delivery, false).map(|then| format!("{} 의 첫 턴이 등록하기 전에 오류로 끝났다. {reason}. {then}", row.name)))
        }
        Err(SessionError::Engine(error)) => Err(error.into()),
        // 상태를 묻지 못했으면 등록할 때 읽게 둔다.
        _ => Ok(None),
    }
}

/// 깨우지 못한 까닭과 할 일. `open` 은 그 세션을 여는 명령이다.
pub fn missed_text(missed: &Missed, row: &SessionRow, open: Option<&str>) -> String {
    let name = &row.name;
    let opened = |then: &str| match open {
        Some(command) => format!("사용자가 {} 로 열어 {then}", quoted_command(command)),
        None => format!("사용자가 그 창을 열어 {then}"),
    };
    match missed {
        Missed::PmClosed => format!("PM 세션이 닫혀 있다. 다음 `pm bootstrap --task {}` 가 보인다. 다시 보내지 않는다", row.task),
        Missed::UserClosed => format!("{name} 세션이 닫혀 있다. 사용자가 다시 열어 `{}` 을 실행하면 읽는다", join_command(name, &row.task)),
        Missed::NotWaiting => format!("{name} 가 쉬는데 메시지를 기다리지 않는다. 사용자가 그 창에 아무 말이나 하면 턴이 끝날 때 다시 이어진다."),
        Missed::Approval(what) if what.is_empty() => format!("{name} 가 허용을 기다린다. {}", opened("정한다")),
        Missed::Approval(what) => format!("{name} 가 허용을 기다린다 ({what}). {}", opened("정한다")),
        Missed::Unknown(reason) => format!("{name} 의 상태를 모른다. {reason}"),
        Missed::Failed(reason) => format!("{name} 를 깨우지 못했다. {reason}"),
        Missed::Interrupted => format!("{name} 를 깨우다가 Ctrl+C 로 멈췄다"),
    }
}

// ── 하네스가 사라졌는지 ───────────────────────────────────────────────────

/// 훅을 띄운 하네스가 아직 있는가를 본다. Unix 는 표준 오류의 읽는 쪽이 있는지, Windows 는 셸을 건너뛴 조상 프로세스가 사는지다.
pub struct HarnessWatch {
    #[cfg(windows)]
    ancestor: Option<win::ProcessHandle>,
}

impl Default for HarnessWatch {
    fn default() -> HarnessWatch {
        HarnessWatch::new()
    }
}

#[cfg(unix)]
impl HarnessWatch {
    pub fn new() -> HarnessWatch {
        HarnessWatch {}
    }

    pub fn gone(&self) -> Result<bool, EngineError> {
        const STDERR_FD: i32 = 2;
        crate::unix_sys::reader_gone(STDERR_FD).map_err(|error| EngineError::new("OS 오류", format!("표준 오류의 상태를 보지 못했다: {error}")))
    }
}

#[cfg(windows)]
impl HarnessWatch {
    /// 조상을 찾지 못하면 사라지지 않은 것으로 보고 시간 상한에 맡긴다. 사라진 것으로 보면 그 PC 에서는 기다리기가 되지 않는다.
    pub fn new() -> HarnessWatch {
        HarnessWatch { ancestor: win::harness_ancestor() }
    }

    pub fn gone(&self) -> Result<bool, EngineError> {
        Ok(self.ancestor.as_ref().is_some_and(win::ProcessHandle::ended))
    }
}

#[cfg(windows)]
#[allow(non_snake_case)]
mod win {
    //! 훅을 띄운 하네스 프로세스를 찾아 손잡이를 쥔다. 번호가 다시 쓰여도 손잡이는 처음 프로세스를 가리킨다.

    use std::ffi::c_void;

    type Handle = *mut c_void;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const WAIT_OBJECT_0: u32 = 0;
    /// 하네스와 훅 사이에 끼는 셸.
    const SHELLS: [&str; 5] = ["cmd.exe", "powershell.exe", "pwsh.exe", "bash.exe", "sh.exe"];

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
        fn CloseHandle(handle: Handle) -> i32;
    }

    pub(super) struct ProcessHandle(Handle);

    impl ProcessHandle {
        pub(super) fn ended(&self) -> bool {
            // SAFETY: 이 값이 쥔 살아 있는 손잡이다. 기다리지 않고 묻는다.
            unsafe { WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0 }
        }
    }

    impl Drop for ProcessHandle {
        fn drop(&mut self) {
            // SAFETY: 이 값이 연 손잡이를 한 번 닫는다.
            unsafe { CloseHandle(self.0) };
        }
    }

    pub(super) fn harness_ancestor() -> Option<ProcessHandle> {
        let rows = crate::console::win::processes().ok()?;
        let mut pid = std::process::id();
        for _ in 0..rows.len() {
            let parent = rows.iter().find(|(own, _, _)| *own == pid)?.1;
            let (_, _, name) = rows.iter().find(|(own, _, _)| *own == parent)?;
            if !SHELLS.contains(&name.to_lowercase().as_str()) {
                // SAFETY: 값 인자만 넘긴다. 돌려받은 손잡이는 이 값이 닫는다.
                let handle = unsafe { OpenProcess(SYNCHRONIZE, 0, parent) };
                return (!handle.is_null()).then_some(ProcessHandle(handle));
            }
            pid = parent;
        }
        None
    }
}
