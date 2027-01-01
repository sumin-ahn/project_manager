//! 사용자가 연 창 안에서 그 창에 편지를 넣는 프로세스(`Delivery::FromInside`). 세션마다 하나다. 창의 접속 열쇠는 이 프로세스의 환경에만 있다.
//!
//! `pm session` 의 명령과 `pm bootstrap` 이 띄우고(`ensure_delivery`), 창이 닫히거나 등록이 없어지거나 새로 뜬 쪽이 이어받으면 끝난다.
//! 창이 편지를 거절하면 까닭을 `.turn` 과 `.log` 에 남기고 끝난다. 그 편지는 읽지 않은 것으로 남아, 다시 뜬 프로세스가 넣는다.

use crate::ctx::Ctx;
use crate::detached::spawn_detached;
use crate::fs::append_atomic;
use crate::paths::session_file;
use crate::session_board::shown;
use crate::session_harness::{harness_for, read_turn, write_turn, SessionError, SessionHarness};
use crate::session_wake::{forget_ended_turn, hold_mailbox, last_mail, mark_woken, waiter_mark, waiter_present, WaitEnd, WaitTiming};
use crate::session_watch::{watch_args, MakeHarness, WATCH_LOG};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::home::Home;
use pm_core::session_rules::wake_line;
use pm_core::worktree_records::SessionRow;
use std::cell::Cell;
use std::path::Path;
use std::time::{Duration, Instant};

/// 편지를 보는 간격. 시간 상한은 없다. 두면 오래 쉰 창이 조용히 편지를 받지 못하게 된다.
const TIMING: WaitTiming = WaitTiming { poll: Duration::from_secs(1), limit: Duration::MAX };
/// 창이 닫혔는지 보는 간격.
const WINDOW_CHECK: Duration = Duration::from_secs(5);
/// 닿지 않은 뒤 다시 보는 간격과, 잇따라 몇 번 닿지 않으면 닫힌 것인가. 절전에서 깨어난 직후나 바쁜 PC 에서는 열린 창도 한두 번 답하지 않는다.
const WINDOW_RECHECK: Duration = Duration::from_secs(1);
const MISSES_TO_CLOSE: u32 = 3;
/// 띄운 프로세스가 편지함을 쥐기를 기다리는 시간.
const START_LIMIT: Duration = Duration::from_secs(10);
const START_POLL: Duration = Duration::from_millis(100);

fn engine_error(error: SessionError) -> EngineError {
    match error {
        SessionError::Engine(error) => error,
        error => EngineError::new("실행 오류", error.to_string()),
    }
}

/// 배달 프로세스가 본 자기 창.
struct Window<'w> {
    harness: &'w dyn SessionHarness,
    row: &'w SessionRow,
    looked: Cell<Option<Instant>>,
    /// 잇따라 닿지 않은 수.
    missed: Cell<u32>,
}

impl Window<'_> {
    /// 지금 창에 닿는지 보고 적는다.
    fn look(&self) -> Result<bool, EngineError> {
        let reached = self.harness.unreachable_reason(&self.row.session, self.row.opened_by).map_err(engine_error)?.is_none();
        self.missed.set(if reached { 0 } else { self.missed.get() + 1 });
        self.looked.set(Some(Instant::now()));
        Ok(reached)
    }

    /// 창이 닫혔는가. 볼 때가 되었으면 다시 본다.
    fn closed(&self) -> Result<bool, EngineError> {
        let every = if self.missed.get() == 0 { WINDOW_CHECK } else { WINDOW_RECHECK };
        if self.looked.get().is_none_or(|at| at.elapsed() >= every) {
            self.look()?;
        }
        Ok(self.missed.get() >= MISSES_TO_CLOSE)
    }
}

/// 이 프로세스가 `row` 의 창 안에 있으면 편지함을 쥐고, 온 편지를 그 창에 넣는다. 창 밖이면 None 이다.
pub fn deliver_mails(ctx: &Ctx, row: &SessionRow, make: &MakeHarness, interrupted: &dyn Fn() -> bool) -> Result<Option<Exit>, PmError> {
    let (home, id) = (&ctx.home, row.id);
    let harness = match make(&row.harness) {
        Ok(harness) => harness,
        Err(SessionError::Engine(error)) => return Err(error.into()),
        // 방법이 없는 하네스는 지켜보는 쪽이 모르는 상태로 본다.
        Err(_) => return Ok(None),
    };
    if harness.inside_env(row).map_err(engine_error)?.is_none() {
        return Ok(None);
    }
    let window = Window { harness: harness.as_ref(), row, looked: Cell::new(None), missed: Cell::new(0) };
    let started = Cell::new(false);
    let ended = hold_mailbox(home, id, &row.session, &TIMING, &|| window.closed(), interrupted, &|now| {
        // 잠금을 쥔 뒤에 지운다. 그 앞이면 물러나는 앞 프로세스가 뒤늦게 적은 까닭이 남는다.
        if !started.replace(true) {
            clear_failure(home, id)?;
        }
        deliver(ctx, now, &window)
    });
    match ended {
        Ok(WaitEnd::Interrupted) => Ok(Some(Exit::Interrupted)),
        Ok(_) => Ok(Some(Exit::Success)),
        Err(error) => {
            note_failure(home, id, &error);
            Err(error)
        }
    }
}

/// 아직 넣지 않은 편지가 있으면 마지막 것의 깨우는 줄을 넣는다. 창이 받은 뒤에 적는다. 창에 닿지 않는 동안에는 넣지 않고, 다시 닿으면 넣는다.
fn deliver(ctx: &Ctx, row: &SessionRow, window: &Window) -> Result<Option<WaitEnd>, PmError> {
    let (home, id) = (&ctx.home, row.id);
    if row.mail_to <= row.read_to.max(row.woke_to) || window.missed.get() > 0 {
        return Ok(None);
    }
    let mail = last_mail(home, row)?;
    let error = match window.harness.wake(row, &wake_line(&mail, &row.task)) {
        Ok(_) => {
            mark_woken(home, id, mail.n)?;
            forget_ended_turn(home, id)?;
            return Ok(None);
        }
        Err(SessionError::Interrupted) => return Ok(Some(WaitEnd::Interrupted)),
        Err(SessionError::Engine(error)) => return Err(error.into()),
        Err(error) => error,
    };
    // 넣는 사이에 세션이 끝났으면 실패가 아니라 끝이다.
    let registered = crate::pool_store::read_records(home).map_err(EngineError::from)?.by_id(id).is_some_and(|now| now.session == row.session);
    if !registered {
        return Ok(Some(WaitEnd::Gone));
    }
    // 닿지 않아 실패한 것은 거절이 아니다. 닫혔는지는 `closed` 가 정한다.
    if !window.look()? {
        return Ok(None);
    }
    Err(PmError::Reject(error.to_string()))
}

/// 앞 프로세스가 남긴 까닭을 지운다.
fn clear_failure(home: &Home, id: u64) -> Result<(), EngineError> {
    match read_turn(home, id)? {
        Some((running, Some(_))) => write_turn(home, id, running, None),
        _ => Ok(()),
    }
}

/// 멈춘 까닭을 보낸 쪽이 읽는 `.turn` 과 기록 파일에 적는다. 적지 못해도 부른 쪽이 올리는 것은 처음 오류다.
fn note_failure(home: &Home, id: u64, error: &PmError) {
    let reason = match error {
        PmError::Reject(text) => text.clone(),
        PmError::Engine(error) => error.lines().join(" "),
    };
    // 일하는 중인 창이면 그대로 둔다. 쉬는 것으로 바꾸면 그 창의 훅이 이 까닭을 바로 지운다.
    let running = matches!(read_turn(home, id), Ok(Some((true, _))));
    let _ = write_turn(home, id, running, Some(&format!("{reason}. 그 창에서 `pm session` 을 실행하면 다시 받는다")));
    let _ = append_atomic(&session_file(home, id, WATCH_LOG), &format!("메시지 배달을 멈췄다. {reason}\n"));
}

/// 이 명령을 부른 창에 배달 프로세스를 둔다. `again` 이면 도는 것이 있어도 새로 띄워 이어받게 한다. 창 밖이면 아무것도 하지 않는다.
pub fn ensure_delivery(ctx: &Ctx, row: &SessionRow, program: &Path, again: bool, interrupted: &dyn Fn() -> bool) -> Result<Exit, PmError> {
    let (home, id) = (&ctx.home, row.id);
    let harness = harness_for(ctx, &row.harness).map_err(engine_error)?;
    let Some(env) = harness.inside_env(row).map_err(engine_error)? else { return Ok(Exit::Success) };
    if !again && waiter_present(home, id)? {
        return Ok(Exit::Success);
    }
    // 여기서 닿지 않으면 띄운 프로세스도 닿지 않아 바로 끝난다.
    if let Some(reason) = harness.unreachable_reason(&row.session, row.opened_by).map_err(engine_error)? {
        return Err(PmError::Reject(format!("멈춤: {reason}")));
    }
    let before = waiter_mark(home, id)?;
    spawn_detached(program, &watch_args(home, id), &env, &std::env::temp_dir())?;
    let started = Instant::now();
    while !(waiter_mark(home, id)? != before && waiter_present(home, id)?) {
        if interrupted() {
            return Ok(Exit::Interrupted);
        }
        if started.elapsed() >= START_LIMIT {
            let log = shown(ctx, &session_file(home, id, WATCH_LOG));
            return Err(PmError::Reject(format!(
                "멈춤: 이 창에 메시지를 넣는 프로세스가 {}초 안에 뜨지 않았다. 기록 {log}. `pm session` 을 실행하면 다시 띄운다",
                START_LIMIT.as_secs()
            )));
        }
        std::thread::sleep(START_POLL);
    }
    Ok(Exit::Success)
}
