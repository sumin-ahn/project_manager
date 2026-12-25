//! `live-test record|check`. 실제 환경 시험. 계정 사용량과 긴 시간이 들어 사용자의 허락이 있어야 돈다.
//!
//! record 는 그 커밋의 전체 시험이 통과했을 때만 플랫폼 칸들과 주 명령을 돌리고, 끝난 것마다 시험 기록에 한 줄을 적는다. check 는 지금 선언된
//! 칸과 주 명령이 모두 그 커밋에서 통과했는지 본다. 기록이 없으면 통과하지 않은 것이다.

use crate::board_regression::{blocked_lines, changed_text, subject_of, target};
use crate::cli::{LiveTestAction, LiveTestArgs};
use crate::session_cmd::{interrupt_guard, stop};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::regression_rules::{live_verdict, short, verdict_text, TestRow, Verdict};
use pm_core::session_rules::{parse_session_name, SessionRole};
use pm_infra::clock::now_local;
use pm_infra::completion_check::{sync_release_must_fix_marker, MarkerSyncError};
use pm_infra::ctx::Ctx;
use pm_infra::git::git_head_at;
use pm_infra::paths::test_records_file;
use pm_infra::regression::{changed_since, judged, platform_test_commands_at, run_platform_cell, start_line, NoSubject, Subject};
use pm_infra::regression_store::{add_row, read_rows};
use pm_infra::release::{live_test_command, must_fix_block_guidance, release_rounds_records, LIVE_TEST_COMMAND_UNSET};
use pm_infra::session_board::records_of;
use pm_infra::session_store::{caller, sessions_in_env};
use pm_infra::verification::run;
use std::path::Path;
use std::time::Instant;

pub(crate) fn cmd_live_test(ctx: &Ctx, args: &LiveTestArgs) -> Result<Exit, PmError> {
    match args.action {
        LiveTestAction::Record => record(ctx, args),
        LiveTestAction::Check => check(ctx, args),
    }
}

/// 남은 must-fix 표식을 지금에 맞춘다. 남은 것이 있거나 표식을 쓰지 못하면 안내하고 거짓이다. 판정하지 못한 것은 엔진 오류다.
fn no_must_fix_left(ctx: &Ctx) -> Result<bool, PmError> {
    let records = test_records_file(&ctx.home);
    match sync_release_must_fix_marker(ctx, &records) {
        Ok(problems) if problems.is_empty() => Ok(true),
        Ok(problems) => {
            ctx.out.err_line(&must_fix_block_guidance(&problems, &release_rounds_records(&records)));
            Ok(false)
        }
        Err(MarkerSyncError::Judgment(error)) => Err(error.into()),
        Err(MarkerSyncError::Marker(error)) => {
            ctx.out.err_line(&format!(
                "live-test: fail — 남은 must-fix 표시를 원자 갱신할 수 없어 차단 ({}: {}). 기록 파일/`.local` 권한을 복구한 뒤 다시 실행하세요.",
                error.kind, error.detail
            ));
            Ok(false)
        }
    }
}

/// 사용자가 허락한 시각. 사용자의 터미널이면 None 이고 묻지 않는다. 세션이면 이 폴더의 QA 일에 허락이 적혀 있어야 한다.
fn approval(ctx: &Ctx, tree: &Path, command: &str) -> Result<Option<String>, PmError> {
    if sessions_in_env(ctx.env)?.is_empty() {
        return Ok(None);
    }
    let records = records_of(ctx)?;
    let lease = records.lease_at(&ctx.home, tree)?;
    let row = caller(&ctx.home, ctx.env)?.filter(|row| parse_session_name(&row.name).is_ok_and(|name| name.role == SessionRole::Qa));
    let work = row.as_ref().and_then(|row| row.work.iter().find(|work| work.slot.is_some() && work.slot.as_ref() == lease.map(|lease| &lease.slot)));
    if let Some(at) = work.and_then(|work| work.approved.clone()) {
        return Ok(Some(at));
    }
    let rows = read_rows(&ctx.home)?;
    let last = rows.iter().rev().find(|row| row.approved.is_some() && row.command == command);
    let last = last.map_or("없음".to_string(), |row| format!("{}, {} ({})", duration_text(row.seconds), if row.passed { "통과" } else { "실패" }, row.at.get(..DATE_CHARS).unwrap_or(&row.at)));
    let (of, repo) = (work.map_or("<티켓이나 묶음>", |work| work.target()), lease.map_or("<저장소>", |lease| lease.repo.as_str()));
    let ask = if row.is_some() { format!("\nPM 에게 알린다: `pm session send pm '{of} 의 실제 환경 시험에 사용자의 허락이 필요하다'`") } else { String::new() };
    Err(stop(format!(
        "실제 환경 시험은 사용자의 허락이 있어야 돈다.\n  명령    {command}\n  지난번  {last}\nPM 이 사용자에게 묻고 `pm session assign qa {of} '<글>' --user-ack {repo}` 으로 다시 맡긴다.{ask}"
    )))
}

/// 시각 글에서 날짜의 글자 수.
const DATE_CHARS: usize = 10;

fn duration_text(seconds: u64) -> String {
    if seconds < 60 { format!("{seconds}초") } else { format!("{}분", seconds / 60) }
}

fn record(ctx: &Ctx, args: &LiveTestArgs) -> Result<Exit, PmError> {
    let guard = interrupt_guard()?;
    let tree = target(ctx, "live-test", args.cwd.as_deref(), args.repo.as_deref(), args.slot, args.task.as_deref())?.tree;
    let Some(command) = live_test_command(&ctx.home).map_err(EngineError::from)? else {
        ctx.out.err_line(LIVE_TEST_COMMAND_UNSET);
        return Ok(Exit::Rejected);
    };
    let approved = approval(ctx, &tree, &command)?;
    let platforms = platforms_of(ctx)?;
    let subject = match subject_of(ctx, &tree)? {
        Ok(subject) => subject,
        Err(NoSubject::Refused(reason)) => return Err(stop(reason)),
        Err(NoSubject::NotATarget) => return Err(stop("시험할 폴더를 정하지 못했다. PM 홈에 등록한 코드가 없다. `--task <task>` 나 `--cwd <폴더>` 를 준다")),
    };
    if !no_must_fix_left(ctx)? {
        return Ok(Exit::Rejected);
    }
    if !subject.dirty.is_empty() {
        return Err(stop(format!("커밋하지 않은 변경이 있다: {}. 커밋하거나 되돌린 뒤 다시 부른다", subject.dirty.join(", "))));
    }
    let verdict = judged(ctx, &subject)?;
    if !matches!(verdict, Verdict::Passed(_) | Verdict::NoTests) {
        ctx.out.err_line("멈춤: 이 커밋의 전체 시험이 통과하지 않았다.");
        blocked_lines(&subject, &verdict).iter().for_each(|line| ctx.out.err_line(line));
        return Ok(Exit::Rejected);
    }
    for (name, platform) in &platforms {
        let ran = run_platform_cell(ctx, name, platform, &tree, &subject.head)?;
        if guard.interrupted() {
            return Ok(Exit::Interrupted);
        }
        add_row(&ctx.home, &live_row(ctx, &subject, platform, ran.passed, ran.rc, ran.seconds, &approved)?)?;
        if !ran.passed {
            ctx.out.err_line(&format!("실제 환경 시험이 실패했다: 플랫폼 {name}. 남은 시험은 돌리지 않았다"));
            return Ok(Exit::Rejected);
        }
    }
    ctx.out.line(&start_line(ctx, &command, &subject.place)?);
    let started = Instant::now();
    let rc = run(ctx, &tree, &command)?;
    if guard.interrupted() {
        return Ok(Exit::Interrupted);
    }
    let changed = changed_since(ctx, &subject)?;
    if !changed.is_empty() {
        return Err(stop(changed_text(&changed)));
    }
    let row = live_row(ctx, &subject, &command, rc == 0, rc, started.elapsed().as_secs(), &approved)?;
    add_row(&ctx.home, &row)?;
    if row.passed {
        ctx.out.line(&verdict_text(&Verdict::Passed(row), &command));
        return Ok(Exit::Success);
    }
    ctx.out.err_line(&verdict_text(&Verdict::Failed(row), &command));
    Ok(Exit::Rejected)
}

fn live_row(ctx: &Ctx, subject: &Subject, command: &str, passed: bool, rc: i64, seconds: u64, approved: &Option<String>) -> Result<TestRow, EngineError> {
    Ok(TestRow {
        tree: subject.key.clone(),
        head: subject.head.clone(),
        command: command.to_string(),
        passed,
        rc,
        seconds,
        place: subject.place.clone(),
        after_failure: None,
        at: now_local(ctx.clock)?,
        approved: Some(approved.clone()),
    })
}

/// PM 홈의 `local.conf` 에 적은 플랫폼 칸들.
fn platforms_of(ctx: &Ctx) -> Result<Vec<(String, String)>, PmError> {
    platform_test_commands_at(&ctx.home.root).map_err(|error| stop(format!("플랫폼 설정(qa.platforms)을 읽지 못했다. {error}")))
}

fn check(ctx: &Ctx, args: &LiveTestArgs) -> Result<Exit, PmError> {
    let rev = match args.rev.as_deref().filter(|rev| !rev.is_empty()) {
        Some(rev) => rev.to_string(),
        None => {
            let tree = target(ctx, "live-test", args.cwd.as_deref(), args.repo.as_deref(), args.slot, args.task.as_deref())?.tree;
            git_head_at(ctx.git, &tree).map_err(EngineError::from)?
        }
    };
    if !no_must_fix_left(ctx)? {
        return Ok(Exit::Rejected);
    }
    let Some(command) = live_test_command(&ctx.home).map_err(EngineError::from)? else {
        ctx.out.err_line(LIVE_TEST_COMMAND_UNSET);
        return Ok(Exit::Rejected);
    };
    let rows = read_rows(&ctx.home)?;
    let mut missing = Vec::new();
    for command in platforms_of(ctx)?.into_iter().map(|(_, command)| command).chain([command]) {
        let verdict = live_verdict(&rows, &rev, &command);
        if !matches!(verdict, Verdict::Passed(_)) {
            missing.push(format!("  {}", verdict_text(&verdict, &command)));
        }
    }
    if missing.is_empty() {
        ctx.out.line(&format!("live-test: green @ {}", short(&rev)));
        return Ok(Exit::Success);
    }
    ctx.out.err_line(&format!("live-test: 커밋 {} 의 실제 환경 시험이 통과하지 않았다. QA 에게 맡기거나 사용자가 터미널에서 `pm board live-test record` 를 돌린다.", short(&rev)));
    missing.iter().for_each(|line| ctx.out.err_line(line));
    Ok(Exit::Rejected)
}
