//! 지켜보는 프로세스 — 맡은 일이 있는 세션마다 하나, 일이 끝나면 끝난다 (ADR-0116).
//!
//! 되풀이 한 번은 편지 나르기(`deliver_step`), 보기(`observe`), 판정(`watch_act`), 알리기(`notify_step`)의 넷이다. 하네스를 끊거나 다시
//! 띄우지 않는다. 끊을지는 PM 이 `pm session end` 로 정한다.

use crate::ctx::Ctx;
use crate::detached::spawn_detached;
use crate::fs::{append_atomic, lock_is_held, try_file_lock, DEFAULT_LOCK_MODE};
use crate::paths::{display, session_file};
use crate::pool_store::{edit_records, read_records, Records};
use crate::session_board::shown;
use crate::session_harness::{session_env, SessionError, SessionHarness, SessionState};
use crate::session_store::{post, read_seen, NewMail};
use crate::session_wake::{missed_text, reach_with, Missed, ReachTiming};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::session_rules::{watch_act, MailKind, NoticeReason, Observation, SeenState, WatchAct, WatchTiming, NOTICE_ASKED, PM_NAME};
use pm_core::worktree_records::{SessionRow, Work};
use std::path::Path;
use std::time::{Duration, Instant};

const WATCH_LOCK: &str = "watch.lock";
const WATCH_LOG: &str = "log";

/// 하네스를 고르는 방법. 되풀이마다 새로 만들어 목록을 다시 묻는다.
pub type MakeHarness<'a> = dyn Fn(&str) -> Result<Box<dyn SessionHarness + 'a>, SessionError> + 'a;

/// 되풀이 사이에 기억하는 것.
struct Memory {
    /// 처음 본 때. 등록 전이면 띄운 뒤의 시간으로 센다.
    started: Instant,
    state: SeenState,
    /// 지금 상태가 시작된 때.
    since: Instant,
    /// 깨우지 못한 편지와 그때의 상태. 둘이 그대로면 다시 깨우지 않는다.
    undelivered: Option<(u64, SeenState)>,
}

/// 등록 번호 `id` 의 세션을 지켜본다. 이미 지켜보는 프로세스가 있거나, 행이 없거나, 맡은 일도 안 읽은 편지도 없으면 0 으로 끝난다.
/// 엔진 오류는 기록 파일에 적고 끝난다. 다음 `bootstrap`, `assign`, `send` 가 다시 띄운다.
pub fn run_watch(ctx: &Ctx, id: u64, timing: &WatchTiming, harness: &MakeHarness, interrupted: &dyn Fn() -> bool) -> Result<Exit, PmError> {
    let watched = try_file_lock(&session_file(&ctx.home, id, WATCH_LOCK), DEFAULT_LOCK_MODE, || watch(ctx, id, timing, harness, interrupted));
    if let Err(error) = &watched {
        let text = match error {
            PmError::Reject(text) => text.clone(),
            PmError::Engine(error) => error.lines().join("\n"),
        };
        append_atomic(&session_file(&ctx.home, id, WATCH_LOG), &format!("지켜보기를 멈췄다. {text}\n")).map_err(EngineError::from)?;
    }
    Ok(watched?.unwrap_or(Exit::Success))
}

fn watch(ctx: &Ctx, id: u64, timing: &WatchTiming, harness: &MakeHarness, interrupted: &dyn Fn() -> bool) -> Result<Exit, PmError> {
    let started = Instant::now();
    let mut memory = Memory { started, state: SeenState::Unknown, since: started, undelivered: None };
    loop {
        let records = read_records(&ctx.home).map_err(EngineError::from)?;
        let Some(row) = records.by_id(id).filter(|row| !row.work.is_empty() || row.mail_to > row.read_to) else { return Ok(Exit::Success) };
        let seen = observe(ctx, row, harness, &mut memory)?;
        if deliver_step(ctx, row, &seen, timing, harness, &mut memory)? {
            let previous = row.work.first().and_then(|work| work.notice.as_deref());
            notify_step(ctx, row, watch_act(previous, &seen, timing), timing, harness)?;
        }
        if interrupted() {
            return Ok(Exit::Interrupted);
        }
        std::thread::sleep(timing.poll);
    }
}

/// 하네스에 물은 상태와 그 상태가 이어진 시간. 묻지 못한 것은 닫힘이 아니라 모름이다.
fn observe(ctx: &Ctx, row: &SessionRow, harness: &MakeHarness, memory: &mut Memory) -> Result<Observation, PmError> {
    let registered = !row.session.is_empty();
    if !registered {
        return Ok(Observation { registered, state: SeenState::Unknown, state_for: memory.started.elapsed(), quiet_for: Duration::ZERO });
    }
    let state = match harness(&row.harness).and_then(|harness| harness.state(row)) {
        Ok(SessionState::Working) => SeenState::Working,
        Ok(SessionState::Idle) => SeenState::Idle,
        Ok(SessionState::WaitingForUser(_)) => SeenState::Approval,
        Ok(SessionState::Closed) => SeenState::Closed,
        Ok(SessionState::Unknown(_)) => SeenState::Unknown,
        Err(SessionError::Engine(error)) => return Err(error.into()),
        Err(_) => SeenState::Unknown,
    };
    if state != memory.state {
        (memory.state, memory.since) = (state, Instant::now());
    }
    // 도구를 아직 부르지 않았거나 PC 의 시계가 뒤로 갔으면 지켜보기 시작한 때부터 센다.
    let moved = read_seen(&ctx.home, &row.session)?.and_then(|seen| seen.at.elapsed().ok());
    let watched = memory.started.elapsed();
    Ok(Observation { registered, state, state_for: memory.since.elapsed(), quiet_for: moved.map_or(watched, |moved| moved.min(watched)) })
}

/// 쉬거나 닫힌 세션에 아직 깨우는 데 쓰지 않은 편지가 있으면 깨운다. 깨우지 못하면 PM 에게 한 번 알리고 거짓이다(이번 되풀이의 판정을 하지
/// 않는다).
fn deliver_step(ctx: &Ctx, row: &SessionRow, seen: &Observation, timing: &WatchTiming, harness: &MakeHarness, memory: &mut Memory) -> Result<bool, PmError> {
    let idle = seen.registered && matches!(seen.state, SeenState::Idle | SeenState::Closed) && seen.state_for >= timing.poll;
    if !idle || row.mail_to <= row.read_to.max(row.woke_to) || memory.undelivered == Some((row.mail_to, seen.state)) {
        return Ok(true);
    }
    let missed = match reach_with(ctx, row.id, &reach_timing(timing), harness)? {
        Ok(_) => return Ok(true),
        // 되풀이의 끝에서 멈춘다.
        Err(Missed::Interrupted) => return Ok(false),
        Err(missed) => missed,
    };
    memory.undelivered = Some((row.mail_to, seen.state));
    tell_pm(ctx, row, NoticeReason::Unreachable, &missed_text(&missed, row, open_command(row, harness).as_deref()), &|_| true, timing, harness)?;
    Ok(false)
}

/// 기다리는 쪽이 뜨기를 기다리는 시간은 확인 간격보다 길지 않다.
fn reach_timing(timing: &WatchTiming) -> ReachTiming {
    let standard = ReachTiming::standard();
    ReachTiming { waiter: standard.waiter.min(timing.poll), poll: standard.poll.min(timing.poll) }
}

fn open_command(row: &SessionRow, harness: &MakeHarness) -> Option<String> {
    harness(&row.harness).ok().and_then(|harness| harness.open_command(row))
}

fn targets(row: &SessionRow) -> String {
    let mut targets: Vec<&str> = Vec::new();
    for work in &row.work {
        if !targets.contains(&work.target()) {
            targets.push(work.target());
        }
    }
    targets.join(", ")
}

/// 판정대로 되묻거나 알리거나 풀린 표시를 지운다.
fn notify_step(ctx: &Ctx, row: &SessionRow, act: WatchAct, timing: &WatchTiming, harness: &MakeHarness) -> Result<(), PmError> {
    // 하네스에 묻는 동안 일을 냈거나 대화가 바뀌었으면 판정이 옛것이다. 적을 때 기록 잠금 안에서 다시 견준다.
    let still_open = |records: &Records| records.by_id(row.id).is_some_and(|now| !now.work.is_empty() && now.work == row.work && now.session == row.session);
    match act {
        WatchAct::None => Ok(()),
        WatchAct::Clear => edit_records(&ctx.home, |records| {
            set_notice(records, row.id, None);
            Ok(())
        }),
        WatchAct::Ask => {
            let asked = edit_records(&ctx.home, |records| {
                if !still_open(records) {
                    return Ok(false);
                }
                set_notice(records, row.id, Some(NOTICE_ASKED));
                let text = format!("{} 를 내지 않고 쉰다. 다 했으면 `pm session submit`, 막혔으면 까닭을 라운드에 적고 `pm session send pm '<까닭>'` 을 실행한다", targets(row));
                post(&ctx.home, ctx.clock, records, NewMail { kind: MailKind::Notice, from: None, to: row.id, tickets: tickets(row), rounds: Vec::new(), text })?;
                Ok(true)
            })?;
            if asked {
                // 깨우지 못하면 다음 되풀이의 `deliver_step` 이 다시 본다.
                let _ = reach_with(ctx, row.id, &reach_timing(timing), harness)?;
            }
            Ok(())
        }
        WatchAct::Notify(reason) => {
            let open = open_command(row, harness);
            let detail = match (reason, open) {
                (NoticeReason::Approval, Some(open)) => format!("사용자가 `{open}` 로 열어 정한다"),
                (NoticeReason::Idle, _) => format!("되물었으나 제출이 없다. `pm session send {} '<글>'` 로 묻거나 `pm session end {} --force` 로 거둔다", row.name, row.name),
                (NoticeReason::Unregistered, _) => {
                    format!("하네스가 이 폴더를 믿는지, 로그인했는지 본다. 거두려면 `pm session end {} --force` 다. 기록 {}", row.name, shown(ctx, &session_file(&ctx.home, row.id, WATCH_LOG)))
                }
                (_, Some(open)) => format!("`{open}` 로 열어 본다. 이어 가게 하려면 `pm session send {} '<글>'`, 거두려면 `pm session end {} --force` 다", row.name, row.name),
                (_, None) => format!("이어 가게 하려면 `pm session send {} '<글>'`, 거두려면 `pm session end {} --force` 다", row.name, row.name),
            };
            tell_pm(ctx, row, reason, &detail, &still_open, timing, harness)
        }
    }
}

fn tickets(row: &SessionRow) -> Vec<String> {
    row.work.iter().filter_map(|work| work.ticket.clone()).collect()
}

fn set_notice(records: &mut Records, id: u64, notice: Option<&str>) {
    if let Some(row) = records.by_id_mut(id) {
        row.work.iter_mut().for_each(|work: &mut Work| work.notice = notice.map(str::to_string));
    }
}

/// `holds` 가 참이면 PM 의 편지함에 알림을 적고 PM 을 깨운다. PM 을 깨우지 못해도 다시 하지 않는다. 편지는 남아 다음 `bootstrap` 이 보인다.
fn tell_pm(ctx: &Ctx, row: &SessionRow, reason: NoticeReason, detail: &str, holds: &dyn Fn(&Records) -> bool, timing: &WatchTiming, harness: &MakeHarness) -> Result<(), PmError> {
    let pm = edit_records(&ctx.home, |records| {
        if !holds(records) {
            return Ok(None);
        }
        let Some(pm) = records.named(&row.task, PM_NAME).map(|pm| pm.id) else { return Ok(None) };
        set_notice(records, row.id, Some(reason.as_str()));
        let work = if row.work.is_empty() { String::new() } else { format!(" ({})", targets(row)) };
        let text = format!("{}{work}: {}. {detail}", row.name, reason.describe());
        post(&ctx.home, ctx.clock, records, NewMail { kind: MailKind::Notice, from: None, to: pm, tickets: tickets(row), rounds: Vec::new(), text })?;
        Ok(Some(pm))
    })?;
    if let Some(pm) = pm {
        let _ = reach_with(ctx, pm, &reach_timing(timing), harness)?;
    }
    Ok(())
}

/// 이 세션을 지켜보는 프로세스가 있는가.
pub fn watcher_present(ctx: &Ctx, id: u64) -> Result<bool, EngineError> {
    Ok(lock_is_held(&session_file(&ctx.home, id, WATCH_LOCK))?)
}

/// `task` 에서 열린 일이 있는데 지켜보는 프로세스가 없는 세션마다 하나씩 띄운다. `program` 은 이 `pm` 이다.
pub fn ensure_watchers(ctx: &Ctx, task: &str, program: &Path) -> Result<(), PmError> {
    let records = read_records(&ctx.home).map_err(EngineError::from)?;
    let cwd = std::env::temp_dir();
    for row in records.sessions.iter().filter(|row| row.task == task && !row.is_pm() && !row.work.is_empty()) {
        if watcher_present(ctx, row.id)? {
            continue;
        }
        let env = session_env(&row.harness, ctx.env, &cwd).map_err(|error| EngineError::new("실행 오류", error.to_string()))?;
        let args = ["--home", &display(&ctx.home.root), "session", "watch", &row.id.to_string()].map(str::to_string);
        spawn_detached(program, &args, &env, &cwd)?;
    }
    Ok(())
}
