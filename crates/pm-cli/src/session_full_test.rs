//! `pm session watch-tests <슬롯>`. 리뷰 앞의 전체 시험을 돌리고, 통과하면 기다리던 리뷰를 맡기는 떼어 낸 프로세스.
//!
//! 기다리는 리뷰는 대여 기록의 `waiting` 이고 여럿일 수 있다. 시험은 한 번 돌고, 맡긴 차례로 하나씩 맡긴다. 그 줄이 모두 없어지면 시험을 자손까지 끊고 끝난다. 맡기지 못하면 줄을 지우고 까닭을 PM 에게 알린다.

use crate::assign_plan::Request;
use crate::board_regression::{changed_text, retry_commands};
use crate::session_assign::{assign_request, Assigned};
use crate::session_cmd::{interrupt_guard, problem_text, wake_or_reason, Unreached};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::regression_rules::Verdict;
use pm_core::session_rules::{MailKind, SessionRole, PM_NAME};
use pm_core::worktree_records::{SessionRow, Waiting};
use pm_infra::ctx::Ctx;
use pm_infra::fs::{try_hold, FsError};
use pm_infra::paths::{slot_path, tests_lock_file, tests_log_file};
use pm_infra::pool_store::{edit_records, read_records, with_lease_lock, Records};
use pm_infra::process::InterruptGuard;
use pm_infra::record_push::{receive, Place};
use pm_infra::regression::{full_tests, subject, uncommitted, NoSubject, Ran, Shown};
use pm_infra::session_board::{records_of, shown};
use pm_infra::session_commit::with_slot_lock;
use pm_infra::session_store::{post, NewMail};
use std::cell::RefCell;

/// 한 번 해 본 결과.
enum Tried {
    /// 하나를 맡겼거나, 모두 거두었거나, 그 사이 기다리는 줄이나 커밋이 바뀌었다. 남은 줄을 다시 본다.
    Done,
    Interrupted,
    /// 시험하지 못했거나 실패했다. 기다리는 리뷰를 모두 맡기지 않는다. PM 에게 보낼 까닭이다.
    Dropped(String),
    /// 이 리뷰 하나를 맡기지 못했다.
    Refused(Waiting, String),
    /// 맡겼으나 세션에 닿지 못했다.
    Unreached(Waiting, String),
}

pub(crate) fn cmd_watch_tests(ctx: &Ctx, slot: &str) -> Result<Exit, PmError> {
    let guard = interrupt_guard()?;
    let Some(mut lock) = try_hold(&tests_lock_file(&ctx.home, slot)).map_err(EngineError::from)? else { return Ok(Exit::Success) };
    loop {
        // 끝낼지를 대여 잠금 안에서 보고 그 안에서 잠금을 버린다. `waiting` 도 그 잠금 안에서 적으므로 방금 적힌 줄을 놓치지 않는다.
        let left = with_lease_lock(&ctx.home, || {
            let records = read_records(&ctx.home).map_err(EngineError::from)?;
            Ok(waiting_of(&records, slot).map(|(_, pm)| (lock, pm)))
        })?;
        let Some((kept, pm)) = left else { return Ok(Exit::Success) };
        lock = kept;
        let tried = attempt(ctx, slot, &guard);
        if guard.interrupted() {
            return Ok(Exit::Interrupted);
        }
        match tried {
            Ok(Tried::Done) => {}
            Ok(Tried::Interrupted) => return Ok(Exit::Interrupted),
            Ok(Tried::Unreached(waiting, reason)) => tell(ctx, &pm, |_| Some(format!("{} 의 리뷰. {reason}", waiting.cluster)))?,
            Ok(Tried::Dropped(reason)) => drop_waiting(ctx, slot, None, &pm, &reason)?,
            Ok(Tried::Refused(waiting, reason)) => drop_waiting(ctx, slot, Some(&waiting), &pm, &reason)?,
            Err(error) => drop_waiting(ctx, slot, None, &pm, reason_of(&error))?,
        }
    }
}

/// 이 슬롯에서 가장 먼저 맡긴 기다리는 리뷰와 그 task 의 PM.
fn waiting_of(records: &Records, slot: &str) -> Option<(Waiting, SessionRow)> {
    let lease = records.lease(slot)?;
    Some((lease.waiting.first()?.clone(), records.named(&lease.session, PM_NAME)?.clone()))
}

fn reason_of(error: &PmError) -> &str {
    problem_text(error).trim_start_matches("멈춤: ")
}

/// 전체 시험을 돌리고, 통과했으면 가장 먼저 맡긴 리뷰 하나를 맡긴다. 나머지는 다시 불려 맡긴다. 시험의 기록이 있어 다시 돌지 않는다.
fn attempt(ctx: &Ctx, slot: &str, guard: &InterruptGuard) -> Result<Tried, PmError> {
    // 다른 PC 가 적은 실패를 받는다.
    receive(ctx, Place::Board)?;
    // 묻는 자리는 참거짓만 받으므로 기록을 읽지 못한 까닭은 여기 남겼다가 돌려준다.
    let unread: RefCell<Option<PmError>> = RefCell::default();
    let withdrawn = || match records_of(ctx) {
        // 하나를 거두어도 남은 것이 있으면 이어 간다.
        Ok(records) => records.lease(slot).is_none_or(|lease| lease.waiting.is_empty()),
        Err(error) => {
            unread.replace(Some(error));
            true
        }
    };
    let stop = || guard.interrupted() || withdrawn();
    let log = tests_log_file(&ctx.home, slot);
    let ran = with_slot_lock(ctx, slot, "전체 시험", &stop, || {
        let subject = match subject(ctx, &slot_path(&ctx.home, slot), "HEAD")? {
            Ok(subject) => subject,
            Err(NoSubject::NotATarget) => return Ok(Err(format!("{slot} 의 저장소가 등록되어 있지 않다"))),
            Err(NoSubject::Refused(reason)) => return Ok(Err(reason)),
        };
        let dirty = uncommitted(ctx, &subject)?;
        if !dirty.is_empty() {
            return Ok(Err(format!("{slot} 에 커밋하지 않은 변경이 있다: {}", dirty.join(", "))));
        }
        let at_log = |error| EngineError::from(FsError::io(error, &log));
        std::fs::create_dir_all(log.parent().expect("잠금 폴더 안의 파일이다")).map_err(at_log)?;
        std::fs::write(&log, "").map_err(at_log)?;
        full_tests(ctx, &subject, &dirty, None, Shown::Log(&log), &stop).map(|ran| Ok((subject, ran)))
    })?;
    if let Some(error) = unread.take() {
        return Err(error);
    }
    match ran {
        None | Some(Ok((_, Ran::Stopped))) => return Ok(Tried::Done),
        Some(Err(problem)) => return Ok(Tried::Dropped(problem)),
        Some(Ok((_, Ran::Changed(files)))) => return Ok(Tried::Dropped(format!("{}. 다시 맡긴다", changed_text(&files)))),
        Some(Ok((_, Ran::Unrecorded(rc)))) => return Ok(Tried::Dropped(format!("커밋하지 않은 변경이 있어 결과를 적지 않았다. 시험은 종료 {rc}"))),
        Some(Ok((subject, Ran::Kept(Verdict::Failed(row)) | Ran::Judged(Verdict::Failed(row))))) => {
            let retry = retry_commands(&subject).join("\n");
            return Ok(Tried::Dropped(format!("전체 시험이 실패했다: `{}` 종료 {}. 출력 {}\n고치거나, 코드 밖의 원인이면 QA 가 까닭을 적고 다시 돌린다.\n{retry}", row.command, row.rc, shown(ctx, &log))));
        }
        Some(Ok((_, Ran::Kept(_) | Ran::Judged(_)))) => {}
    }
    if stop() {
        return unread.take().map_or(Ok(Tried::Done), Err);
    }
    let Some((waiting, pm)) = waiting_of(&records_of(ctx)?, slot) else { return Ok(Tried::Done) };
    let request = Request {
        name: waiting.name.clone(),
        targets: vec![waiting.cluster.clone()],
        text: waiting.text.clone(),
        design: false,
        harness: waiting.harness.clone(),
        model: waiting.model.clone(),
        new: waiting.new,
        fork: false,
        user_ack: None,
    };
    Ok(match assign_request(ctx, &pm, &request, Some(&waiting), guard) {
        Ok(Assigned::Waits | Assigned::Reached(Ok(()))) => Tried::Done,
        Ok(Assigned::Interrupted | Assigned::Reached(Err(Unreached::Interrupted))) => Tried::Interrupted,
        Ok(Assigned::Reached(Err(Unreached::Reason(reason)))) => Tried::Unreached(waiting, reason),
        Err(error) => Tried::Refused(waiting, reason_of(&error).to_string()),
    })
}

/// 기다리는 줄(`only` 를 주면 그 하나, 아니면 모두)을 지우고 PM 에게 까닭을 보낸다. 이미 거둔 줄이면 알리지 않는다. 그 사이 이름이나 번호가 바뀐 줄은
/// 그대로 두어 다시 맡긴다.
fn drop_waiting(ctx: &Ctx, slot: &str, only: Option<&Waiting>, pm: &SessionRow, reason: &str) -> Result<(), PmError> {
    tell(ctx, pm, |records| {
        let waiting = &mut records.leases.iter_mut().find(|lease| lease.slot == slot)?.waiting;
        let (dropped, kept): (Vec<Waiting>, Vec<Waiting>) = std::mem::take(waiting).into_iter().partition(|waiting| only.is_none_or(|only| only == waiting));
        let names: Vec<&str> = dropped.iter().map(|waiting| waiting.name.as_str()).collect();
        // 하나뿐인 Reviewer 의 이름은 적지 않는다.
        let names = if kept.is_empty() && names == [SessionRole::CodeReviewer.as_str()] { String::new() } else { format!("({})", names.join(", ")) };
        *waiting = kept;
        dropped.first().map(|waiting| format!("{} 의 리뷰{names}를 맡기지 않았다. {reason}", waiting.cluster))
    })
}

/// `change` 가 글을 돌려주면 같은 기록 쓰기 안에서 PM 에게 편지를 적고 깨운다.
fn tell(ctx: &Ctx, pm: &SessionRow, change: impl FnOnce(&mut Records) -> Option<String>) -> Result<(), PmError> {
    let told = edit_records(&ctx.home, |records| {
        let Some(text) = change(records).filter(|_| records.by_id(pm.id).is_some()) else { return Ok(false) };
        post(&ctx.home, ctx.clock, records, NewMail { kind: MailKind::Drop, from: None, to: pm.id, tickets: Vec::new(), rounds: Vec::new(), text })?;
        Ok(true)
    })?;
    if told {
        // 닫혀 있거나 바쁜 PM 은 다음에 메시지를 읽는다.
        wake_or_reason(ctx, pm.id)?.ok();
    }
    Ok(())
}
