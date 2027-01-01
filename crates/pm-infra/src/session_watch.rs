//! 지켜보는 프로세스 — 맡은 일이 있는 세션마다 하나, 일이 끝나면 끝난다 (ADR-0116).
//!
//! 턴을 프로세스로 돌리는 하네스(`Delivery::ByWatcher`)에서는 편지마다 턴 하나를 띄우고, 끝나기를 보고, 부탁받으면 끊는다. 실패한 턴을
//! 스스로 다시 돌리지 않는다. 그 밖의 하네스에서는 되풀이 한 번이 편지 나르기(`deliver_step`), 보기(`observe`), 판정(`watch_act`), 알리기
//! (`notify_step`)의 넷이다. 물음에 답하는 앞 대화는 답하고 쉬거나 답하지 않으면 끄고 행을 지운다(`question_step`).
//! 그 밖의 세션은 끊거나 다시 띄우지 않는다. 끊을지는 PM 이 `pm session end` 로 정한다.

use crate::clock::now_local;
use crate::ctx::Ctx;
use crate::detached::spawn_detached;
use crate::fs::{append_atomic, is_absent, lock_is_held, try_hold, FsError, HeldLock};
use crate::paths::{display, session_file, tests_lock_file};
use crate::pool_store::{edit_records, read_records, with_lease_lock, Records};
use crate::process::{ProcessTree, WatchedProcess};
use crate::session_board::shown;
use crate::session_harness::{
    harness_for, read_turn, watch_env, write_turn, Delivery, Launch, SessionError, SessionHarness, SessionState, Turn, STOP_FILE, TURN_LOCK,
};
use crate::session_previous::{asker_notice, asker_of, left_on, settled, unanswered};
use crate::session_store::{caller, drop_row, mail, post, read_seen, remove_session_files, write_fill, NewMail};
use crate::shell_run::run_env;
use crate::session_wake::{dead_end, forget_ended_turn, missed_text, reach_with, take_wake, Missed, ReachTiming};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::home::Home;
use pm_core::session_rules::{first_line, parse_session_name, question_end, quoted_command, wake_line, watch_act, MailKind, NoticeReason, Observation, QuestionEnd, SeenState, SessionRole, WatchAct, WatchTiming, NOTICE_ASKED};
use pm_core::worktree_records::{OpenedBy, SessionRow, Work};
use std::path::Path;
use std::time::{Duration, Instant};

const WATCH_LOCK: &str = "watch.lock";
pub(crate) const WATCH_LOG: &str = "log";
/// 답한 앞 대화를 확인 간격마다 다시 끄는 횟수. 그래도 켜져 있으면 물은 세션에 알린다.
const STOP_TRIES: u32 = 3;

/// 하네스를 고르는 방법. 되풀이마다 새로 만들어 목록을 다시 묻는다.
pub type MakeHarness<'a> = dyn Fn(&str) -> Result<Box<dyn SessionHarness + 'a>, SessionError> + 'a;

/// 되풀이 사이에 기억하는 것.
struct Memory {
    /// 지금 턴을 시작한 것 — 마지막으로 깨운 편지와 띄우거나 등록한 때. 바뀌면 시간을 새로 센다.
    turn: (u64, String),
    /// 이 턴을 처음 본 때. 등록 전이면 띄운 뒤의 시간으로 센다.
    started: Instant,
    state: SeenState,
    /// 지금 상태가 시작된 때.
    since: Instant,
    /// 깨우지 못한 편지와 그때의 상태. 둘이 그대로면 다시 깨우지 않는다.
    undelivered: Option<(u64, SeenState)>,
    /// 마지막으로 본 실패의 까닭.
    failure: Option<String>,
    /// 물음이 끝난 앞 대화를 잇따라 끄지 못한 수.
    unstopped: u32,
}

/// 등록 번호 `id` 의 세션을 지켜본다. 이미 지켜보는 프로세스가 있거나, 행이 없거나, 맡은 일도 깨울 편지도 없으면 0 으로 끝난다.
/// 엔진 오류는 기록 파일에 적고 끝난다. 다음 `bootstrap`, `assign`, `send` 가 다시 띄운다.
pub fn run_watch(ctx: &Ctx, id: u64, timing: &WatchTiming, harness: &MakeHarness, interrupted: &dyn Fn() -> bool) -> Result<Exit, PmError> {
    let Some(lock) = try_hold(&session_file(&ctx.home, id, WATCH_LOCK)).map_err(EngineError::from)? else { return Ok(Exit::Success) };
    let mut turn = None;
    let watched = watch(ctx, id, timing, harness, interrupted, lock, &mut turn);
    if let Err(error) = &watched {
        let text = |error: &PmError| match error {
            PmError::Reject(text) => text.clone(),
            PmError::Engine(error) => error.lines().join("\n"),
        };
        // 더 볼 쪽이 없는 턴을 남기지 않는다. 적지 못하는 PC 에서도 끊기게 먼저 끊는다. 돌려주는 것은 처음 오류다.
        let cut = turn.as_mut().map_or(Ok(()), |turn| cut_turn(ctx, id, turn, Some("지켜보는 프로세스가 오류로 멈췄다")));
        let uncut = cut.err().map(|error| format!("턴을 정리하지 못했다. {}\n", text(&error))).unwrap_or_default();
        let _ = append_atomic(&session_file(&ctx.home, id, WATCH_LOG), &format!("지켜보기를 멈췄다. {}\n{uncut}", text(error)));
    }
    watched
}

fn watch(
    ctx: &Ctx,
    id: u64,
    timing: &WatchTiming,
    harness: &MakeHarness,
    interrupted: &dyn Fn() -> bool,
    mut lock: HeldLock,
    turn: &mut Option<RunningTurn>,
) -> Result<Exit, PmError> {
    let started = Instant::now();
    let mut memory = Memory { turn: Default::default(), started, state: SeenState::Unknown, since: started, undelivered: None, failure: None, unstopped: 0 };
    let mut looked: Option<Instant> = None;
    loop {
        let records = read_records(&ctx.home).map_err(EngineError::from)?;
        let row = records.by_id(id);
        let stopped = interrupted();
        let mut ended = end_turn(ctx, row, timing, harness, turn, stopped)?;
        if let Some(row) = row.filter(|row| !stopped && turn.is_none() && ends_when_done(row)) {
            // 제출한 턴이 PM 을 깨우는 중일 수 있어 하네스가 쉴 때까지 기다린다.
            if !end_finished(ctx, row, harness)? {
                std::thread::sleep(timing.poll);
            }
            continue;
        }
        if turn.is_none() && row.is_none_or(is_done) {
            match finish_watch(&ctx.home, id, lock)? {
                Some(kept) => lock = kept,
                None => return Ok(Exit::Success),
            }
            if !stopped {
                continue;
            }
        }
        if stopped {
            return Ok(Exit::Interrupted);
        }
        let Some(row) = row else { continue };
        let by_watcher = runs_turns(row, harness)?;
        if by_watcher && turn.is_none() && row.mail_to > row.read_to.max(row.woke_to) {
            *turn = begin_turn(ctx, &records, row, timing, harness)?;
            ended = turn.is_none();
        }
        // 턴의 끝과 새 편지는 자주 보고, 상태의 판정은 확인 간격마다 한다. 방금 끝난 턴은 바로 본다.
        if ended || !by_watcher || looked.is_none_or(|at| at.elapsed() >= timing.poll) {
            looked = Some(Instant::now());
            // 턴이 행을 바꿨을 수 있어 다시 읽는다.
            let records = read_records(&ctx.home).map_err(EngineError::from)?;
            if let Some(row) = records.by_id(id) {
                if let Some(running) = turn.as_ref() {
                    note_fill(ctx, row, own_harness(running, harness)?.as_ref(), &running.tree.partial_output().0)?;
                }
                let seen = Observation { turn_over: by_watcher && turn.is_none() && read_turn(&ctx.home, id)?.is_some(), ..observe(ctx, row, harness, &mut memory)? };
                if row.is_previous() {
                    if !by_watcher {
                        deliver_again(ctx, row, &seen, timing, harness, &mut memory)?;
                    }
                    question_step(ctx, row, &seen, &mut memory, turn.is_some(), timing, harness)?;
                } else if by_watcher || deliver_step(ctx, row, &seen, timing, harness, &mut memory)? {
                    let previous = row.work.first().and_then(|work| work.notice.as_deref());
                    notify_step(ctx, row, watch_act(previous, &seen, timing), memory.failure.as_deref(), timing, harness)?;
                }
            }
        }
        std::thread::sleep(if by_watcher { timing.turn_poll } else { timing.poll });
    }
}

/// 이 프로세스가 더 할 일이 없는 행인가. 이미 깨우는 데 쓴 편지는 읽지 않았어도 할 일이 아니다. 앞 대화는 행이 없어질 때까지 본다.
fn is_done(row: &SessionRow) -> bool {
    !row.is_previous() && row.work.is_empty() && row.mail_to <= row.read_to.max(row.woke_to)
}

/// 한 일을 내면 끝나는 세션이 할 일을 마쳤는가. `pm` 이 띄운 조사 세션이다.
fn ends_when_done(row: &SessionRow) -> bool {
    let researcher = parse_session_name(&row.name).is_ok_and(|name| name.role == SessionRole::Researcher);
    researcher && row.opened_by == OpenedBy::Pm && row.work.is_empty() && row.mail_to <= row.read_to
}

/// 쉬고 있는 세션을 하네스에서 끄고 등록을 지운다. 아직 턴이 돌면 거짓이다. 끄지 못하면 까닭을 기록 파일에 적고 등록만 지운다.
fn end_finished(ctx: &Ctx, row: &SessionRow, harness: &MakeHarness) -> Result<bool, PmError> {
    if stop_ended(ctx, row, false, harness)? == Ok(false) {
        return Ok(false);
    }
    let dropped = edit_records(&ctx.home, |records| {
        // 끄는 동안 새 일이나 편지가 왔으면 남긴다.
        let finished = records.by_id(row.id).is_some_and(|now| ends_when_done(now) && now.session == row.session);
        if finished {
            drop_row(records, row.id);
        }
        Ok(finished)
    })?;
    if dropped {
        remove_session_files(&ctx.home, row)?;
    }
    Ok(true)
}

/// 끝난 세션을 하네스에서 끈다. 턴이 돌면 `working` 일 때만 끄고 아니면 거짓이다. 끄지 못하면 까닭을 기록 파일에 적고 돌려준다.
fn stop_ended(ctx: &Ctx, row: &SessionRow, working: bool, harness: &MakeHarness) -> Result<Result<bool, String>, PmError> {
    let ended = harness(&row.harness).and_then(|harness| match harness.state(row)? {
        SessionState::Working if !working => Ok(false),
        SessionState::Closed => Ok(true),
        _ => harness.stop(row).map(|()| true),
    });
    match ended {
        Ok(ended) => Ok(Ok(ended)),
        Err(SessionError::Engine(error)) => Err(error.into()),
        Err(error) => {
            append_atomic(&session_file(&ctx.home, row.id, WATCH_LOG), &format!("끝난 세션을 끄지 못했다. {error}\n")).map_err(EngineError::from)?;
            Ok(Err(error.to_string()))
        }
    }
}

/// 앞 대화의 물음을 끝낼 때면 끄고 행을 지운다. 답하지 못했거나 `STOP_TRIES` 번 끄지 못했으면 물은 세션에 한 번 알린다. 끄는 사이에 새 물음이 왔으면 행을 두고 그 물음으로 다시
/// 깨우게 한다. `holds_turn` 이면 이 프로세스가 쥔 턴이라 여기서 끊지 않는다. 행이 없어진 다음 되풀이가 끊는다.
fn question_step(ctx: &Ctx, row: &SessionRow, seen: &Observation, memory: &mut Memory, holds_turn: bool, timing: &WatchTiming, harness: &MakeHarness) -> Result<(), PmError> {
    let home = &ctx.home;
    let answered = settled(home, &read_records(home).map_err(EngineError::from)?, row)?;
    // 아직 깨우는 데 쓰지 않은 물음이 있으면 지금 보이는 실패는 그 물음의 것이 아니다.
    let old_failure = seen.state == SeenState::Failed && row.mail_to > row.read_to.max(row.woke_to) && seen.state_for < timing.ask_again;
    let Some(end) = question_end(answered, seen, timing).filter(|_| answered || !old_failure) else { return Ok(()) };
    let stopped = if holds_turn { Ok(true) } else { stop_ended(ctx, row, seen.state == SeenState::Working, harness)? };
    memory.unstopped = if stopped.is_err() { memory.unstopped + 1 } else { 0 };
    if stopped == Ok(false) || (1..STOP_TRIES).contains(&memory.unstopped) {
        return Ok(());
    }
    memory.unstopped = 0;
    let why = match end {
        QuestionEnd::NoAnswer(NoticeReason::Failed) => Some(memory.failure.as_deref().unwrap_or("까닭을 읽지 못했다")),
        QuestionEnd::NoAnswer(NoticeReason::Idle) => Some("답하지 않고 쉰다"),
        QuestionEnd::NoAnswer(reason) => Some(reason.describe()),
        QuestionEnd::Settled => None,
    };
    let left = stopped.err().map(|reason| left_on(&reason, open_command(row, harness).as_deref()));
    let told = edit_records(home, |records| {
        let Some(now) = records.by_id(row.id).cloned() else { return Ok(None) };
        if now.session != row.session || now.mail_to != row.mail_to || (!answered && settled(home, records, &now)?) {
            // 방금 껐으므로 그 사이에 깨운 것도 없어졌다.
            let now = records.by_id_mut(row.id).expect("방금 본 행");
            now.woke_to = now.woke_to.min(now.read_to.max(row.mail_to));
            return Ok(None);
        }
        let asker = asker_of(home, records, &now)?.cloned();
        drop_row(records, row.id);
        let told: Vec<String> = why.map(|why| unanswered(&now, why)).into_iter().chain(left).collect();
        let Some(asker) = asker.filter(|_| !told.is_empty()) else { return Ok(Some(None)) };
        post(home, ctx.clock, records, asker_notice(&asker, told.join(". ")))?;
        Ok(Some(Some(asker.id)))
    })?;
    let Some(told) = told else { return Ok(()) };
    remove_session_files(home, row)?;
    if let Some(asker) = told {
        let _ = reach_with(ctx, asker, &reach_timing(timing), harness)?;
    }
    Ok(())
}

/// 끝낼 때인지를 대여 잠금 안에서 보고, 끝낼 때면 그 안에서 `lock` 을 버린다. 아니면 돌려준다. 편지도 그 잠금 안에서 적으므로, 편지를 적은 쪽은
/// 이 프로세스가 그 편지를 보았거나 이미 끝났음을 안다.
fn finish_watch(home: &Home, id: u64, lock: HeldLock) -> Result<Option<HeldLock>, PmError> {
    with_lease_lock(home, || {
        let records = read_records(home).map_err(EngineError::from)?;
        Ok((!records.by_id(id).is_none_or(is_done)).then_some(lock))
    })
}

// ── 프로세스로 도는 턴 ────────────────────────────────────────────────────

/// 쥐고 있는 턴 하나.
struct RunningTurn {
    tree: ProcessTree,
    _lock: HeldLock,
    harness: String,
    /// 띄울 때의 세션 번호. 새 대화면 비어 있다.
    session: String,
    line: String,
}

/// 턴이 끝난 뒤 출력을 더 받는 시간.
const TURN_DRAIN: Duration = Duration::from_millis(500);

/// 지켜보는 프로세스가 턴을 돌리는 세션인가.
fn runs_turns(row: &SessionRow, harness: &MakeHarness) -> Result<bool, PmError> {
    match harness(&row.harness) {
        Ok(harness) => Ok(harness.can(row).delivery == Delivery::ByWatcher),
        Err(SessionError::Engine(error)) => Err(error.into()),
        Err(_) => Ok(false),
    }
}

/// 깨울 편지로 턴 하나를 띄운다. 번호가 빈 행은 새 대화, 나눈 행은 원래 대화를 나눈 것, 그 밖은 이어 하기다. 띄우지 못하면 까닭을 적고, 같은
/// 편지로 다시 띄우지 않는다.
fn begin_turn(ctx: &Ctx, records: &Records, row: &SessionRow, timing: &WatchTiming, harness: &MakeHarness) -> Result<Option<RunningTurn>, PmError> {
    let (home, id) = (&ctx.home, row.id);
    let lock = try_hold(&session_file(home, id, TURN_LOCK)).map_err(EngineError::from)?;
    let lock = lock.ok_or_else(|| EngineError::new("실행 오류", format!("세션 {} 의 턴을 다른 프로세스가 쥐고 있다", row.name)))?;
    let Some(woken) = take_wake(home, id)? else { return Ok(None) };
    forget_ended_turn(home, id)?;
    let stop = session_file(home, id, STOP_FILE);
    match std::fs::remove_file(&stop) {
        Err(error) if !is_absent(&error) => return Err(EngineError::from(FsError::io(error, &stop)).into()),
        _ => {}
    }
    write_turn(home, id, true, None)?;
    let line = if row.session.is_empty() { first_line(&row.name, &row.task) } else { wake_line(&woken.mail, &row.task) };
    let started = harness(&row.harness).and_then(|harness| {
        if !row.session.is_empty() {
            return harness.wake(row, &line);
        }
        let from = match row.forked_from {
            None => None,
            Some(from) => Some(records.by_id(from).ok_or_else(|| SessionError::Launch("나눌 원래 세션이 등록에서 없어졌다".into()))?),
        };
        let title = row.title().ok_or_else(|| SessionError::Launch("띄울 때의 이름이 등록에 없다".into()))?.to_string();
        let launch = Launch { title, model: row.model.clone(), reasoning: row.reasoning.clone(), permission: row.permission.clone() };
        harness.start(&launch, from, &line)
    });
    match started {
        Ok(Turn::ByProcess(tree)) => Ok(Some(RunningTurn { tree, _lock: lock, harness: row.harness.clone(), session: row.session.clone(), line })),
        Ok(Turn::ByHarness) => {
            write_turn(home, id, false, None)?;
            Ok(None)
        }
        Err(SessionError::Engine(error)) => {
            write_turn(home, id, false, Some(&error.detail))?;
            Err(error.into())
        }
        Err(error) => {
            let reason = error.to_string();
            write_turn(home, id, false, Some(&reason))?;
            tell_failure_without_work(ctx, row, &reason, timing, harness)?;
            Ok(None)
        }
    }
}

/// 도는 턴이 끝났거나 끊어야 하면 정리하고 참이다. 오류면 턴은 그대로 두어 부르는 쪽이 끊는다.
fn end_turn(
    ctx: &Ctx,
    row: Option<&SessionRow>,
    timing: &WatchTiming,
    harness: &MakeHarness,
    turn: &mut Option<RunningTurn>,
    interrupted: bool,
) -> Result<bool, PmError> {
    let failed = |text: String| EngineError::new("실행 오류", text);
    let Some(running) = turn.as_mut() else { return Ok(false) };
    if let (true, Some(row)) = (running.tree.exited().map_err(failed)?, row) {
        running.tree.settle(TURN_DRAIN).map_err(failed)?;
        let code = running.tree.returncode().unwrap_or(-1);
        let (stdout, stderr) = running.tree.partial_output();
        log_turn(ctx, row.id, running, &format!("종료 {code}"))?;
        let own = own_harness(running, harness)?;
        note_fill(ctx, row, own.as_ref(), &stdout)?;
        let mut error = own.turn_error(code, &stdout, &stderr);
        // 사용자가 그 대화를 창으로 열어 두었으면 줄을 그 창에 보낸다. 까닭은 그대로 적어, 다음 턴이 돌 때까지 상태를 모르는 것으로 본다.
        let handed = match error.as_deref().and_then(|text| own.hand_to_window(row, text, &running.line)) {
            None => false,
            Some(Ok(()) | Err(SessionError::Queued(_))) => true,
            Some(Err(unsent)) => {
                error = Some(unsent.to_string());
                false
            }
        };
        write_turn(&ctx.home, row.id, false, error.as_deref())?;
        *turn = None;
        if let Some(reason) = error.filter(|_| !handed) {
            tell_failure_without_work(ctx, row, &reason, timing, harness)?;
        }
        return Ok(true);
    }
    let Some(row) = row else {
        running.tree.kill_tree().map_err(failed)?;
        *turn = None;
        return Ok(true);
    };
    // 새 대화로 바꿨으면 앞 대화의 턴을 더 돌리지 않는다.
    let replaced = !running.session.is_empty() && row.session != running.session;
    if !(interrupted || replaced || session_file(&ctx.home, row.id, STOP_FILE).exists()) {
        return Ok(false);
    }
    let reason = interrupted.then_some("지켜보는 프로세스가 끊겼다");
    cut_turn(ctx, row.id, running, reason)?;
    *turn = None;
    if let Some(reason) = reason {
        tell_failure_without_work(ctx, row, reason, timing, harness)?;
    }
    Ok(true)
}

/// 이 턴을 띄운 하네스.
fn own_harness<'h>(turn: &RunningTurn, harness: &MakeHarness<'h>) -> Result<Box<dyn SessionHarness + 'h>, EngineError> {
    harness(&turn.harness).map_err(|error| EngineError::new("실행 오류", error.to_string()))
}

/// 턴의 출력으로 안 찬 정도를 상태줄과 같은 파일에 적는다. 도는 중에도 적어야 그 턴 안의 압축을 훅이 알아본다. 등록하지 않은 대화면 적지 않는다.
fn note_fill(ctx: &Ctx, row: &SessionRow, own: &dyn SessionHarness, stdout: &str) -> Result<(), EngineError> {
    if row.session.is_empty() {
        return Ok(());
    }
    own.used_pct(&row.session, stdout).map_or(Ok(()), |pct| write_fill(&ctx.home, &row.session, pct))
}

/// 턴을 끊고 적는다. 부탁받아 끊은 것이면 까닭이 없다.
fn cut_turn(ctx: &Ctx, id: u64, turn: &mut RunningTurn, reason: Option<&str>) -> Result<(), PmError> {
    turn.tree.kill_tree().map_err(|text| EngineError::new("실행 오류", text))?;
    write_turn(&ctx.home, id, false, reason)?;
    log_turn(ctx, id, turn, "끊음")
}

/// 턴의 명령(글 제외)과 두 출력을 기록 파일에 덧붙인다.
fn log_turn(ctx: &Ctx, id: u64, turn: &RunningTurn, ended: &str) -> Result<(), PmError> {
    let (stdout, stderr) = turn.tree.partial_output();
    let text = format!("[{}] {} → {ended}\n{stdout}\n{stderr}\n", now_local(ctx.clock)?, turn.tree.argv().join(" "));
    Ok(append_atomic(&session_file(&ctx.home, id, WATCH_LOG), &text).map_err(EngineError::from)?)
}

// ── 보기, 나르기, 알리기 ──────────────────────────────────────────────────

/// 하네스에 물은 상태와 그 상태가 이어진 시간. 묻지 못한 것은 닫힘이 아니라 모름이다.
fn observe(ctx: &Ctx, row: &SessionRow, harness: &MakeHarness, memory: &mut Memory) -> Result<Observation, PmError> {
    let registered = !row.session.is_empty();
    let turn = (row.woke_to, row.joined.clone());
    if turn != memory.turn {
        (memory.turn, memory.started, memory.since) = (turn, Instant::now(), Instant::now());
    }
    let state = match harness(&row.harness).and_then(|harness| harness.state(row)) {
        Ok(SessionState::Failed(reason)) => {
            memory.failure = Some(reason);
            SeenState::Failed
        }
        // 등록하기 전에 뜻이 있는 것은 실패뿐이다.
        Ok(_) if !registered => SeenState::Unknown,
        Ok(SessionState::Working) => SeenState::Working,
        Ok(SessionState::Idle) => SeenState::Idle,
        Ok(SessionState::WaitingForUser(_)) => SeenState::Approval,
        Ok(SessionState::Closed) => SeenState::Closed,
        Ok(SessionState::Unknown(_)) => SeenState::Unknown,
        Err(SessionError::Engine(error)) => return Err(error.into()),
        Err(_) => SeenState::Unknown,
    };
    if !registered {
        return Ok(Observation { registered, state, state_for: memory.started.elapsed(), quiet_for: Duration::ZERO, turn_over: false });
    }
    if state != memory.state {
        (memory.state, memory.since) = (state, Instant::now());
    }
    // 도구를 아직 부르지 않았거나 PC 의 시계가 뒤로 갔으면 지켜보기 시작한 때부터 센다.
    let moved = read_seen(&ctx.home, &row.session)?.and_then(|seen| seen.at.elapsed().ok());
    let watched = memory.started.elapsed();
    Ok(Observation { registered, state, state_for: memory.since.elapsed(), quiet_for: moved.map_or(watched, |moved| moved.min(watched)), turn_over: false })
}

/// 쉬거나 닫힌 세션에 아직 깨우는 데 쓰지 않은 편지가 있으면 깨우고, 깨우지 못했으면 까닭을 돌려준다.
fn deliver_again(ctx: &Ctx, row: &SessionRow, seen: &Observation, timing: &WatchTiming, harness: &MakeHarness, memory: &mut Memory) -> Result<Option<Missed>, PmError> {
    let idle = seen.registered && matches!(seen.state, SeenState::Idle | SeenState::Failed | SeenState::Closed) && seen.state_for >= timing.poll;
    if !idle || row.mail_to <= row.read_to.max(row.woke_to) || memory.undelivered == Some((row.mail_to, seen.state)) {
        return Ok(None);
    }
    let missed = reach_with(ctx, row.id, &reach_timing(timing), harness)?.err();
    if missed.as_ref().is_some_and(|missed| *missed != Missed::Interrupted) {
        memory.undelivered = Some((row.mail_to, seen.state));
    }
    Ok(missed)
}

/// 편지를 나른다. 깨우지 못하면 PM 에게 한 번 알리고 거짓이다(이번 되풀이의 판정을 하지 않는다).
fn deliver_step(ctx: &Ctx, row: &SessionRow, seen: &Observation, timing: &WatchTiming, harness: &MakeHarness, memory: &mut Memory) -> Result<bool, PmError> {
    let missed = match deliver_again(ctx, row, seen, timing, harness, memory)? {
        None => return Ok(true),
        // 되풀이의 끝에서 멈춘다.
        Some(Missed::Interrupted) => return Ok(false),
        Some(missed) => missed,
    };
    let open = open_command(row, harness);
    tell_pm(ctx, row, NoticeReason::Unreachable, &|own| missed_text(&missed, own, open.as_deref()), &|_| true, timing, harness)?;
    Ok(false)
}

/// 기다리는 쪽이 뜨기를 기다리는 시간은 확인 간격보다 길지 않다. 배달 프로세스가 창에 넣는 시간은 줄이지 않는다.
fn reach_timing(timing: &WatchTiming) -> ReachTiming {
    let standard = ReachTiming::standard();
    ReachTiming { waiter: standard.waiter.min(timing.poll), delivered: standard.delivered, poll: standard.poll.min(timing.poll) }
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
fn notify_step(ctx: &Ctx, row: &SessionRow, act: WatchAct, failure: Option<&str>, timing: &WatchTiming, harness: &MakeHarness) -> Result<(), PmError> {
    // 하네스에 묻는 동안 일을 냈거나 대화가 바뀌었으면 판정이 옛것이다. 적을 때 기록 잠금 안에서 다시 견준다.
    let still_open = |records: &Records| records.by_id(row.id).is_some_and(|now| !now.work.is_empty() && now.work == row.work && now.session == row.session);
    match act {
        WatchAct::None => Ok(()),
        WatchAct::Clear => edit_records(&ctx.home, |records| {
            set_notice(records, row.id, None);
            Ok(())
        }),
        WatchAct::Ask => {
            // 기다리는 리뷰는 아직 할 일이 아니다.
            let now = SessionRow { work: row.now_and_waiting().0.to_vec(), ..row.clone() };
            let asked = edit_records(&ctx.home, |records| {
                if !still_open(records) {
                    return Ok(false);
                }
                set_notice(records, row.id, Some(NOTICE_ASKED));
                let text = format!("{} 를 내지 않고 쉰다. 다 했으면 `pm session submit`, 막혔으면 까닭을 라운드에 적고 `pm session send pm '<까닭>'` 을 실행한다", targets(&now));
                post(&ctx.home, ctx.clock, records, NewMail { kind: MailKind::Notice, from: None, to: row.id, tickets: tickets(&now), rounds: Vec::new(), text })?;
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
            let detail = |row: &SessionRow| match (reason, &open) {
                (NoticeReason::Failed, _) => failed_detail(ctx, row, failure, harness),
                (NoticeReason::Closed, _) if lost(row, true, harness).is_some() => lost(row, true, harness).unwrap_or_default(),
                (NoticeReason::Approval, Some(open)) => format!("사용자가 {} 로 열어 정한다", quoted_command(open)),
                (NoticeReason::Idle, _) => format!("되물었으나 제출이 없다. `pm session send {} '<글>'` 로 묻거나 `pm session end {} --force` 로 거둔다", row.name, row.name),
                (NoticeReason::Unregistered, _) => {
                    format!("하네스가 이 폴더와 훅을 믿는지(Codex 는 `/hooks`), 로그인했는지, Windows 의 Codex 는 샌드박스를 골랐는지(`config.toml` 의 `[windows] sandbox`) 본다. 거두려면 `pm session end {} --force` 다. 기록 {}", row.name, shown(ctx, &session_file(&ctx.home, row.id, WATCH_LOG)))
                }
                (_, Some(open)) => format!("{} 로 열어 본다. 이어 가게 하려면 `pm session send {} '<글>'`, 거두려면 `pm session end {} --force` 다", quoted_command(open), row.name, row.name),
                (_, None) => format!("이어 가게 하려면 `pm session send {} '<글>'`, 거두려면 `pm session end {} --force` 다", row.name, row.name),
            };
            tell_pm(ctx, row, reason, &detail, &still_open, timing, harness)
        }
    }
}

/// 메시지를 보내도 이어지지 않는 세션이면 할 일.
fn lost(row: &SessionRow, closed: bool, harness: &MakeHarness) -> Option<String> {
    harness(&row.harness).ok().and_then(|harness| dead_end(row, harness.can(row).delivery, closed))
}

fn failed_detail(ctx: &Ctx, row: &SessionRow, failure: Option<&str>, harness: &MakeHarness) -> String {
    let (reason, name) = (failure.unwrap_or("까닭을 읽지 못했다"), &row.name);
    if let Some(then) = lost(row, false, harness) {
        return format!("{reason}. {then}");
    }
    let log = shown(ctx, &session_file(&ctx.home, row.id, WATCH_LOG));
    format!("{reason}. 이어 가게 하려면 `pm session send {name} '<글>'`, 거두려면 `pm session end {name} --force` 다. 기록 {log}")
}

/// 맡은 일이 없는 세션의 방금 끝난 턴이 실패했으면 알린다. 앞 대화의 실패는 `question_step` 이 물은 세션에 알린다.
/// 표시를 붙일 일이 없고 지켜보기도 곧 끝나므로, 턴이 끝난 자리에서 한 번만 부른다.
fn tell_failure_without_work(ctx: &Ctx, row: &SessionRow, reason: &str, timing: &WatchTiming, harness: &MakeHarness) -> Result<(), PmError> {
    if !row.work.is_empty() || row.is_previous() {
        return Ok(());
    }
    tell_pm(ctx, row, NoticeReason::Failed, &|own| failed_detail(ctx, own, Some(reason), harness), &|records| records.by_id(row.id).is_some_and(|now| now.work.is_empty()), timing, harness)
}

fn tickets(row: &SessionRow) -> Vec<String> {
    row.work.iter().filter_map(|work| work.ticket.clone()).collect()
}

fn set_notice(records: &mut Records, id: u64, notice: Option<&str>) {
    if let Some(row) = records.by_id_mut(id) {
        row.work.iter_mut().for_each(|work: &mut Work| work.notice = notice.map(str::to_string));
    }
}

/// `holds` 가 참이면 일을 맡긴 PM 마다 편지함에 자기 일의 알림을 적고 깨운다. `detail` 은 그 PM 의 일만 남긴 행으로 짓는 글이다. PM 을 깨우지 못해도
/// 다시 하지 않는다. 편지는 남아 다음 `bootstrap` 이 보인다.
fn tell_pm(ctx: &Ctx, row: &SessionRow, reason: NoticeReason, detail: &dyn Fn(&SessionRow) -> String, holds: &dyn Fn(&Records) -> bool, timing: &WatchTiming, harness: &MakeHarness) -> Result<(), PmError> {
    let told = told_pms(ctx, &read_records(&ctx.home).map_err(EngineError::from)?, row)?;
    // 글은 하네스에 묻기도 하므로 기록 잠금 밖에서 짓는다.
    let letters: Vec<(u64, Vec<String>, String)> = told
        .iter()
        .map(|(pm, own)| {
            let work = if own.work.is_empty() { String::new() } else { format!(" ({})", targets(own)) };
            (*pm, tickets(own), format!("{}{work}: {}. {}", own.name, reason.describe(), detail(own)))
        })
        .collect();
    let posted = edit_records(&ctx.home, |records| {
        if letters.is_empty() || !holds(records) || told_pms(ctx, records, row)? != told {
            return Ok(false);
        }
        set_notice(records, row.id, Some(reason.as_str()));
        for (pm, tickets, text) in &letters {
            post(&ctx.home, ctx.clock, records, NewMail { kind: MailKind::Notice, from: None, to: *pm, tickets: tickets.clone(), rounds: Vec::new(), text: text.clone() })?;
        }
        Ok(true)
    })?;
    for (pm, _, _) in letters.iter().filter(|_| posted) {
        let _ = reach_with(ctx, *pm, &reach_timing(timing), harness)?;
    }
    Ok(())
}

/// 이 세션의 멈춤을 알릴 PM 마다의 등록 번호와 그 PM 의 일만 남긴 행. 맡은 일이 없는 프로젝트의 세션이면 마지막 편지를 보낸 PM 이다.
fn told_pms(ctx: &Ctx, records: &Records, row: &SessionRow) -> Result<Vec<(u64, SessionRow)>, PmError> {
    if !row.project_wide() || !row.work.is_empty() {
        return Ok(records.by_pm(row));
    }
    let from = mail(&ctx.home, row.mail_to)?.and_then(|mail| records.by_id(mail.from?));
    Ok(from.filter(|from| from.is_pm()).map(|pm| (pm.id, row.clone())).into_iter().collect())
}

/// 이 세션을 지켜보는 프로세스가 있는가.
pub fn watcher_present(ctx: &Ctx, id: u64) -> Result<bool, EngineError> {
    Ok(lock_is_held(&session_file(&ctx.home, id, WATCH_LOCK))?)
}

/// 등록 번호 `id` 로 뜨는 프로세스의 인자. 사용자가 연 창 안에서는 배달 프로세스, 밖에서는 지켜보는 프로세스다.
pub(crate) fn watch_args(home: &Home, id: u64) -> [String; 5] {
    ["--home", &display(&home.root), "session", "watch", &id.to_string()].map(str::to_string)
}

/// `task` 의 세션과 프로젝트의 세션 가운데 열린 일이 있거나 지켜보는 프로세스가 돌릴 편지가 있는데 그 프로세스가 없는 세션마다 하나씩 띄운다. `program` 은 이 `pm` 이다.
pub fn ensure_watchers(ctx: &Ctx, task: &str, program: &Path) -> Result<(), PmError> {
    let records = read_records(&ctx.home).map_err(EngineError::from)?;
    let cwd = std::env::temp_dir();
    for row in records.sessions_of(task).filter(|row| !row.is_pm() && !is_done(row)) {
        if (row.work.is_empty() && !row.is_previous() && !runs_turns(row, &|name| harness_for(ctx, name))?) || watcher_present(ctx, row.id)? {
            continue;
        }
        spawn_detached(program, &watch_args(&ctx.home, row.id), &watch_env(ctx.env), &cwd)?;
    }
    // 전체 시험은 PM 이 부를 때만 띄운다. 역할 세션의 샌드박스 안에서 띄우면 그 제한을 물려받는다.
    if !caller(&ctx.home, ctx.env)?.is_some_and(|row| row.is_pm() && row.task == task) {
        return Ok(());
    }
    for lease in records.leases.iter().filter(|lease| lease.session == task && !lease.waiting.is_empty()) {
        if lock_is_held(&tests_lock_file(&ctx.home, &lease.slot)).map_err(EngineError::from)? {
            continue;
        }
        let args = ["--home", &display(&ctx.home.root), "session", "watch-tests", &lease.slot].map(str::to_string);
        spawn_detached(program, &args, &run_env(ctx), &cwd)?;
    }
    Ok(())
}
