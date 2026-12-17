//! `pm delegate raw [close]` — 위임·추가 리뷰 원문 출력 기록 조회와 미마감 항목 손 마감 (Python `cli/delegate_cmd._cmd_raw`·
//! `_cmd_raw_close`·`_print_orphan_raw_summary`).
//!
//! 기록 자리는 진입 홈의 `raw_storage`(`--output-dir` 은 받은 그대로라 상대 경로는 현재 폴더 기준)다. 다른 엔진 사본의 기록 파일
//! 경고는 내지 않는다(D10). 기록 파일이 깨졌으면 첫 줄 뒤 엔진 오류다.

use crate::delegate_sub::entry_root;
use crate::delegate_sub_cli::{RawCloseArgs, RawListArgs};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_infra::clock::{instant_of, Clock, UtcInstant};
use pm_infra::ctx::Ctx;
use pm_infra::paths::{display, resolve_lenient};
use pm_infra::raw_output::{
    finish_raw_record, parse_raw_time, pid_is_alive, raw_records, raw_storage, raw_storage_paths, scan_orphan_raw_files, RawFinish, RawRecordError,
    RAW_RECORD_COMPLETED_DAYS,
};
use pm_pycompat::pyjson::{py_str_value, JValue};
use std::path::Path;

const DELEGATE_SURFACE: &str = "delegate";
const REVIEW_SURFACE: &str = "review";
/// 손 마감 행의 종료 코드(비정상 종료).
const MANUAL_CLOSE_RC: i32 = -1;
const MICROS_PER_SECOND: f64 = 1_000_000.0;

/// Python `Path.resolve()` — 상대 경로(`--output-dir` 를 받은 그대로 쓴 기록 자리)는 현재 폴더 기준이다.
fn resolved(ctx: &Ctx, path: &Path) -> Result<std::path::PathBuf, EngineError> {
    resolve_lenient(&ctx.cwd.join(path))
}

/// 기록 오류는 엔진 오류다(JSON 아님 등).
fn engine(error: RawRecordError) -> PmError {
    EngineError::from(error).into()
}

fn finished(row: &JValue) -> bool {
    !matches!(row.get("finished_at"), None | Some(JValue::Null))
}

/// `pm delegate raw` — 기록 행 목록과 기록이 가리키지 않는 엔진 명명 원문 목록(지우지 않는다).
pub(crate) fn raw_list(ctx: &Ctx, args: &RawListArgs) -> Result<Exit, PmError> {
    let output_dir = args.output_dir.as_deref();
    let (_raw_dir, record_path) = raw_storage(&ctx.home, output_dir)?;
    ctx.out.line(&format!("조회 기록 파일: {}", display(&resolved(ctx, &record_path)?)));
    let rows = raw_records(&record_path, args.unfinished, true).map_err(engine)?;
    let shown: Vec<&JValue> = rows.iter().take(args.limit).collect();
    let label = if args.unfinished { "미마감 raw" } else { "최근 raw" };
    if shown.is_empty() {
        ctx.out.line(&format!("{label} 없음"));
    } else {
        ctx.out.line(&format!("{label} {}건", shown.len()));
        for row in shown {
            let status = if finished(row) { format!("완료(rc={})", py_str_value(row.get("rc"))) } else { "미마감".to_string() };
            let field = |key: &str| py_str_value(row.get(key));
            ctx.out.line(&format!(
                "{} · {status} · {} · {} · role={} · pid={} · raw={}",
                field("started_at"),
                field("surface"),
                field("harness"),
                field("role"),
                field("pid"),
                field("raw_path")
            ));
        }
    }
    orphan_summary(ctx, output_dir, &record_path, args.limit)?;
    Ok(Exit::Success)
}

/// 기록이 가리키지 않는 엔진 명명 원문 — delegate·review 두 폴더를 본다. 0 건이면 아무것도 쓰지 않는다.
fn orphan_summary(ctx: &Ctx, output_dir: Option<&Path>, record_path: &Path, limit: usize) -> Result<(), PmError> {
    let repo = entry_root(&ctx.home);
    let (delegate_dir, _) = raw_storage_paths(&repo, DELEGATE_SURFACE, output_dir)?;
    let (review_dir, _) = raw_storage_paths(&repo, REVIEW_SURFACE, output_dir)?;
    let summary = scan_orphan_raw_files(&[delegate_dir, review_dir], record_path).map_err(engine)?;
    if summary.count == 0 {
        return Ok(());
    }
    ctx.out.line(&format!("경고: 기록에 없는 원문 {}건 {}바이트 (엔진 명명 · 삭제 안 함 · 목록은 아래)", summary.count, summary.total_bytes));
    let shown = summary.paths.iter().take(limit);
    let shown_count = shown.len();
    for path in shown {
        ctx.out.line(&format!("  · {}", display(&resolved(ctx, path)?)));
    }
    let omitted = summary.count - shown_count;
    if omitted > 0 {
        ctx.out.line(&format!("  · (이하 {omitted}건 생략 — --limit 상향 시 더 표시)"));
    }
    Ok(())
}

/// 마감 시각을 하나로 고정한 시계 — 경과 초와 `finished_at` 이 같은 순간을 쓴다(Python `now=current`).
struct FixedClock<'a> {
    at: UtcInstant,
    inner: &'a dyn Clock,
}

impl Clock for FixedClock<'_> {
    fn now(&self) -> UtcInstant {
        self.at
    }

    fn local_offset(&self, at: UtcInstant) -> Result<i32, EngineError> {
        self.inner.local_offset(at)
    }
}

fn seconds_between(later: UtcInstant, earlier: UtcInstant) -> f64 {
    let micros = (later.secs - earlier.secs) as f64 * MICROS_PER_SECOND + (f64::from(later.micros) - f64::from(earlier.micros));
    micros / MICROS_PER_SECOND
}

/// `pm delegate raw close <id>...` — 모든 id 를 먼저 확인한 뒤 차례로 rc=-1 마감. 어느 id 든 거절이면 아무것도 마감하지 않는다.
pub(crate) fn raw_close(ctx: &Ctx, args: &RawCloseArgs) -> Result<Exit, PmError> {
    let (_raw_dir, record_path) = raw_storage(&ctx.home, args.output_dir.as_deref())?;
    let resolved_record = display(&resolved(ctx, &record_path)?);
    let mut record_ids: Vec<&str> = Vec::new();
    for record_id in &args.record_ids {
        if !record_ids.contains(&record_id.as_str()) {
            record_ids.push(record_id);
        }
    }
    let rows = raw_records(&record_path, false, true).map_err(engine)?;
    // 같은 id 가 둘이면 뒤 행(Python dict 대입).
    let row_of = |record_id: &str| rows.iter().rev().find(|row| py_str_value(row.get("id")) == record_id);
    let current = ctx.clock.now();
    let mut selected: Vec<(&str, f64)> = Vec::new();
    for record_id in record_ids {
        let Some(row) = row_of(record_id) else {
            ctx.out.err_line(&format!("오류: raw 출력 기록에 항목 없음: {record_id} (기록 파일: {resolved_record})"));
            return Ok(Exit::Rejected);
        };
        if finished(row) {
            ctx.out.err_line(&format!("오류: raw 출력 기록 항목 이미 마감: {record_id}"));
            return Ok(Exit::Rejected);
        }
        if !args.force && pid_is_alive(row.get("pid"))? {
            ctx.out.err_line(&format!(
                "오류: raw 출력 기록 항목 PID가 실행 중이어서 마감 거부: {record_id} (pid={}; 의도한 우회는 --force)",
                py_str_value(row.get("pid"))
            ));
            return Ok(Exit::Rejected);
        }
        // 기록 읽기(`raw_records`)가 먼저 막으므로 닿지 않는다. 닿으면 거절 글이 아니라 엔진 오류다(설계 D9).
        let started = parse_raw_time(row.get("started_at"))
            .ok_or_else(|| EngineError::new("ValueError", format!("raw 출력 기록 형식 오류: {resolved_record} (id={record_id} started_at)")))?;
        selected.push((record_id, seconds_between(current, instant_of(&started))));
    }
    let clock = FixedClock { at: current, inner: ctx.clock };
    for (record_id, elapsed_sec) in selected {
        let finish = RawFinish { rc: MANUAL_CLOSE_RC, elapsed_sec, silence_sec: None, finish_note: Some(&args.note), extra: &[] };
        match finish_raw_record(&record_path, record_id, &finish, &clock) {
            Ok(()) => {}
            Err(error @ (RawRecordError::AlreadyFinished(_) | RawRecordError::Invalid(_))) => {
                ctx.out.err_line(&format!("오류: {error}"));
                return Ok(Exit::Rejected);
            }
            Err(error) => return Err(engine(error)),
        }
        ctx.out.line(&format!("raw 레코드 마감: {record_id}"));
        let after = raw_records(&record_path, false, true).map_err(engine)?;
        if !after.iter().any(|item| py_str_value(item.get("id")) == record_id) {
            ctx.out.line(&format!("경고: raw 레코드 {record_id}는 완료 보존창({RAW_RECORD_COMPLETED_DAYS}일) 밖이어서 마감과 동시에 기록에서 제거됨"));
        }
    }
    ctx.out.line(&format!("마감 기록 파일: {resolved_record}"));
    Ok(Exit::Success)
}
