//! 실제 환경 시험의 명령과, 남은 must-fix 표시(`release-must-fix`)의 자리와 쓰기.
//!
//! 표시는 잠금 안에서 `<표시>.tmp` 에 쓰고 바꿔 끼운다(실패하면 임시 파일을 남기지 않는다).

use crate::ctx::Ctx;
use crate::fs::{is_absent, listed_names, read_text, write_atomic, FsError};
use crate::paths::{display, tickets_dir};
use crate::regression::platform_test_commands_at;
use crate::regression_store::read_rows;
use crate::review_rounds::REVIEW_ROUNDS_RECORD_NAME;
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
use std::path::{Path, PathBuf};

/// 릴리즈 라이브 시험 명령의 설정 키(실행 홈 local.conf).
pub const LIVE_TEST_COMMAND_KEY: &str = "qa.live.cmd";
/// 명령을 정하지 않았을 때의 글.
pub const LIVE_TEST_COMMAND_UNSET: &str = "live-test: 릴리즈 라이브 시험 명령을 정하지 않았다(local.conf `qa.live.cmd`). 실행·기록하지 않는다. 정하는 명령: `pm config apply --set \"qa.live.cmd=<명령>\"`.";
/// 남은 must-fix 표시(한 줄 `clear` 또는 `blocked`).
pub const RELEASE_MUST_FIX_MARKER_NAME: &str = "release-must-fix";
pub const RELEASE_MUST_FIX_CLEAR: &str = "clear";
pub const RELEASE_MUST_FIX_BLOCKED: &str = "blocked";
/// 라운드 기록 잠금 파일 이름(라운드 기록 옆).
const ROUNDS_LOCK_NAME: &str = "review_rounds.lock";

/// `_MUST_FIX_BLOCK_GUIDANCE` — 건수, 사유 줄, 해결 명령, 라운드 기록 경로.
pub fn must_fix_block_guidance(problems: &[String], record_path: &Path) -> String {
    format!(
        "live-test: fail — 미해소로 남은 must-fix {}건 (릴리즈 차단 · 우회 플래그 없음).\n{}\n  해결 방법 — 현재 티켓 fix의 기계 확인 증거로 리뷰 집계 티켓마다 처분을 선언하세요:\n    pm additional-reviewer --resolve-review <T-NNNN> --pm-verified\n  라운드 기록: {}",
        problems.len(),
        problems.join("\n"),
        display(record_path)
    )
}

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

fn sibling(flag: &Path, name: &str) -> PathBuf {
    flag.parent().map_or_else(|| PathBuf::from(name), |parent| parent.join(name))
}

/// 시험 기록 `flag` 와 같은 `.local` 의 리뷰 라운드 기록.
pub fn release_rounds_records(flag: &Path) -> PathBuf {
    sibling(flag, REVIEW_ROUNDS_RECORD_NAME)
}

/// `_release_must_fix_marker(flag)`.
pub fn release_must_fix_marker(flag: &Path) -> PathBuf {
    sibling(flag, RELEASE_MUST_FIX_MARKER_NAME)
}

/// `_release_rounds_lock(record_path)` — 라운드 기록 옆 `review_rounds.lock`(실행 홈 기준이 아니라 기록 자리 기준).
pub fn release_rounds_lock(record_path: &Path) -> PathBuf {
    record_path.with_file_name(ROUNDS_LOCK_NAME)
}

/// `_write_release_must_fix_marker(flag, problems)` — 표시를 `clear\n`·`blocked\n` 한 줄로 바꿔 끼운다. 라운드 기록 잠금을 쥔 쪽이
/// 부른다. 폴더가 없으면 만든다.
pub fn write_release_must_fix_marker(flag: &Path, blocked: bool) -> Result<PathBuf, FsError> {
    let marker = release_must_fix_marker(flag);
    if let Some(parent) = marker.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|error| FsError::io(error, parent))?;
    }
    let state = if blocked { RELEASE_MUST_FIX_BLOCKED } else { RELEASE_MUST_FIX_CLEAR };
    write_atomic(&marker, format!("{state}\n").as_bytes())?;
    Ok(marker)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

    /// 표시는 끝 줄바꿈이 있는 한 줄이고, 잠금 안 고정 임시 이름(`<표시>.tmp`)이라 쓰고 나면 남지 않는다.
    #[test]
    fn marker_is_one_line_with_newline() {
        let dir = TempDir::new();
        let flag = dir.path().join("nested/.local/regression.jsonl");
        let marker = write_release_must_fix_marker(&flag, true).unwrap();
        assert_eq!(marker, dir.path().join("nested/.local/release-must-fix"));
        assert_eq!(std::fs::read(&marker).unwrap(), b"blocked\n");
        write_release_must_fix_marker(&flag, false).unwrap();
        assert_eq!(std::fs::read(&marker).unwrap(), b"clear\n");
        let names: Vec<String> =
            std::fs::read_dir(marker.parent().unwrap()).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["release-must-fix"]);
    }

    /// D8 — 표시 교체가 실패해도(자리에 폴더) 임시 파일이 남지 않는다.
    #[test]
    fn marker_write_leaves_no_temp_on_failure() {
        let dir = TempDir::new();
        let flag = dir.path().join(".local/regression.jsonl");
        std::fs::create_dir_all(dir.path().join(".local/release-must-fix/inner")).unwrap();
        assert!(write_release_must_fix_marker(&flag, true).is_err());
        assert!(!dir.path().join(".local/release-must-fix.tmp").exists());
    }

    /// 라운드 기록·잠금·표시는 기록 자리(flag) 옆이다(engine-root 모드에서 실행 홈 `.local` 과 다를 수 있다).
    #[test]
    fn record_locations_follow_the_flag() {
        let flag = Path::new("/engine/.project_manager/.local/regression.jsonl");
        let record = release_rounds_records(flag);
        assert_eq!(record, Path::new("/engine/.project_manager/.local/review_rounds.json"));
        assert_eq!(release_rounds_lock(&record), Path::new("/engine/.project_manager/.local/review_rounds.lock"));
        assert_eq!(release_must_fix_marker(flag), Path::new("/engine/.project_manager/.local/release-must-fix"));
    }

    #[test]
    fn guidance_lists_problems_and_record_path() {
        let text = must_fix_block_guidance(&["  · T-1: a".to_string(), "  · T-2: b".to_string()], Path::new("/x/review_rounds.json"));
        assert!(text.starts_with("live-test: fail — 미해소로 남은 must-fix 2건 (릴리즈 차단 · 우회 플래그 없음).\n  · T-1: a\n  · T-2: b\n"));
        assert!(text.ends_with("  라운드 기록: /x/review_rounds.json"));
    }
}
