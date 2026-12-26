//! 실제 환경 시험의 명령과 그 커밋의 결과.

use crate::ctx::Ctx;
use crate::fs::{is_absent, listed_names, read_text, FsError};
use crate::paths::tickets_dir;
use crate::regression::platform_test_commands_at;
use crate::regression_store::read_rows;
use crate::session_board::TicketFacts;
use crate::stores::{local_config, rounds_dir};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::regression_rules::{live_test_rev_matches, live_verdict, verdict_text, TestRow, Verdict};
use pm_core::release_flow_rules::LiveState;
use pm_core::round_rules::parse_round_filename;
use pm_core::session_rules::{submit_records, SessionRole, SubmitRecord, LIVE_KEY};
use pm_pycompat::pyfmt::py_strip;
use pm_pycompat::pyjson::JValue;

/// 릴리즈 라이브 시험 명령의 설정 키(실행 홈 local.conf).
pub const LIVE_TEST_COMMAND_KEY: &str = "qa.live.cmd";
/// 명령을 정하지 않았을 때의 글.
pub const LIVE_TEST_COMMAND_UNSET: &str = "live-test: 릴리즈 라이브 시험 명령을 정하지 않았다(local.conf `qa.live.cmd`). 실행·기록하지 않는다. 정하는 명령: `pm config apply --set \"qa.live.cmd=<명령>\"`.";

/// `live_test_command(home)` — 실행 홈 local.conf 의 릴리즈 라이브 시험 명령(없거나 빈 값이면 None).
pub fn live_test_command(home: &Home) -> Result<Option<String>, crate::fs::FsError> {
    let values = local_config(home)?;
    let value = values.iter().rev().find(|(key, _)| key == LIVE_TEST_COMMAND_KEY).map(|(_, value)| py_strip(value).to_string());
    Ok(value.filter(|value| !value.is_empty()))
}

/// 그 커밋의 실제 환경 시험. 지금 적힌 플랫폼 칸과 주 명령마다 이 PC 의 줄을 보고, 줄이 없으면 QA 라운드의 제출 기록을 본다.
pub fn live_state(ctx: &Ctx, commit: &str) -> Result<LiveState, PmError> {
    let platforms = platform_test_commands_at(&ctx.home.root).map_err(|error| PmError::Reject(format!("멈춤: 플랫폼 설정(qa.platforms)을 읽지 못했다. {error}")))?;
    let Some(main) = live_test_command(&ctx.home).map_err(EngineError::from)? else {
        if platforms.is_empty() {
            return Ok(LiveState::NotUsed);
        }
        return Err(PmError::Reject(format!("멈춤: 플랫폼의 실제 환경 시험(qa.platforms)만 적혀 있어 돌릴 수 없다. {LIVE_TEST_COMMAND_UNSET}")));
    };
    let rows = read_rows(&ctx.home)?;
    let mut submitted: Option<Vec<TestRow>> = None;
    let (mut seconds, mut failed, mut missing) = (0, Vec::new(), Vec::new());
    for command in platforms.into_iter().map(|(_, command)| command).chain([main]) {
        let mut verdict = live_verdict(&rows, commit, &command);
        if verdict == Verdict::Missing {
            if submitted.is_none() {
                submitted = Some(qa_round_of(ctx, commit)?.map(|(_, rows)| rows).unwrap_or_default());
            }
            verdict = live_verdict(submitted.as_deref().unwrap_or_default(), commit, &command);
        }
        match &verdict {
            Verdict::Passed(row) => seconds += row.seconds,
            Verdict::Failed(_) => failed.push(verdict_text(&verdict, &command)),
            Verdict::Missing | Verdict::NoTests => missing.push(command),
        }
    }
    Ok(match (failed.is_empty(), missing.is_empty()) {
        (true, true) => LiveState::Passed { seconds },
        (false, _) => LiveState::Failed(failed.join("; ")),
        (true, false) => LiveState::Missing(missing),
    })
}

/// 제출 기록의 실제 환경 시험의 줄들. 칸이 빠졌거나 꼴이 다른 줄은 지나간다(다른 판의 `pm` 이 적었을 수 있고, 없는 것은 통과가 아니다).
fn submitted_live(record: &SubmitRecord) -> Vec<TestRow> {
    let Some((_, JValue::Arr(rows))) = record.extra.iter().find(|(key, _)| key == LIVE_KEY) else { return Vec::new() };
    rows.iter()
        .filter_map(|row| {
            let text = |key: &str| row.get(key).and_then(JValue::as_str).map(str::to_string);
            let passed = text("status")? == "pass";
            Some(TestRow {
                tree: String::new(),
                head: text("head")?,
                command: text("command")?,
                passed,
                rc: i64::from(!passed),
                seconds: row.get("seconds").and_then(JValue::as_int).and_then(|seconds| u64::try_from(seconds).ok())?,
                place: String::new(),
                after_failure: None,
                at: text("at")?,
                approved: Some(None),
            })
        })
        .collect()
}

/// 티켓 번호의 큰 차례. 번호가 같으면 이름의 차례다.
fn ticket_order(id: &str) -> (u64, &str) {
    let digits = id.rsplit(|character: char| !character.is_ascii_digit()).next().unwrap_or_default();
    (digits.parse().unwrap_or(0), id)
}

/// 제출 기록에 그 커밋의 실제 환경 시험이 든 QA 라운드. (티켓, 그 티켓의 줄들)이고 여럿이면 티켓 번호가 가장 큰 것이다.
pub fn qa_round_of(ctx: &Ctx, commit: &str) -> Result<Option<(TicketFacts, Vec<TestRow>)>, PmError> {
    let folder = rounds_dir(&tickets_dir(&ctx.home));
    let mut found: Option<(String, Vec<TestRow>)> = None;
    for ticket in listed_names(&folder).map_err(EngineError::from)? {
        if found.as_ref().is_some_and(|(other, _)| ticket_order(other) >= ticket_order(&ticket)) {
            continue;
        }
        let mut names: Vec<String> = match listed_names(&folder.join(&ticket)) {
            Ok(names) => names,
            // 라운드 폴더 옆에 놓인 파일이다.
            Err(FsError::Io { error, .. }) if is_absent(&error) || error.kind() == std::io::ErrorKind::NotADirectory => continue,
            Err(error) => return Err(EngineError::from(error).into()),
        };
        names.retain(|name| parse_round_filename(name).is_some_and(|(_, role)| role == SessionRole::Qa.as_str()));
        names.sort_by_key(|name| parse_round_filename(name));
        let mut rows = Vec::new();
        for name in names {
            let text = read_text(&folder.join(&ticket).join(name)).map_err(EngineError::from)?;
            rows.extend(submit_records(&text).iter().flat_map(submitted_live));
        }
        rows.retain(|row| live_test_rev_matches(commit, &row.head));
        if !rows.is_empty() {
            found = Some((ticket, rows));
        }
    }
    let Some((ticket, rows)) = found else { return Ok(None) };
    let facts = TicketFacts::load(ctx, &ticket)?.map_err(|why| PmError::Reject(format!("멈춤: 실제 환경 시험을 한 티켓을 읽지 못했다. {why}")))?;
    Ok(Some((facts, rows)))
}
