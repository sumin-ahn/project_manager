//! 시험 기록 파일(`.local/regression.jsonl`)의 읽기와 덧붙이기.

use crate::fs::{exclusive_file_lock, exists, read_text, write_atomic_shared, DEFAULT_LOCK_MODE};
use crate::paths::{display, test_records_file};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::regression_rules::{TestRow, KEPT_ROWS};

/// 읽지 못하는 기록 줄의 엔진 오류 이름.
const RECORD_ERROR: &str = "시험 기록";

/// 기록의 글. 파일이 없으면 빈 글이다.
fn record_text(home: &Home) -> Result<String, EngineError> {
    let path = test_records_file(home);
    Ok(if exists(&path)? { read_text(&path)? } else { String::new() })
}

/// 이 PC 의 시험 줄들(적은 차례). 읽지 못하는 줄은 자리를 적은 엔진 오류다.
pub fn read_rows(home: &Home) -> Result<Vec<TestRow>, EngineError> {
    let text = record_text(home)?;
    let rows = text.lines().enumerate().filter(|(_, line)| !line.trim().is_empty());
    rows.map(|(at, line)| {
        TestRow::from_line(line).map_err(|reason| {
            let path = display(&test_records_file(home));
            EngineError::new(RECORD_ERROR, format!("시험 기록의 줄을 읽지 못했다: {path} {}번째 줄: {reason}. 그 줄을 지우면 이어 간다", at + 1))
        })
    })
    .collect()
}

/// 끝에 한 줄을 더하고 뒤의 `KEPT_ROWS` 줄만 남긴다. 있던 줄은 글자 그대로 둔다.
pub fn add_row(home: &Home, row: &TestRow) -> Result<(), EngineError> {
    let path = test_records_file(home);
    let written = exclusive_file_lock(&path.with_extension("jsonl.lock"), DEFAULT_LOCK_MODE, || {
        let text = record_text(home)?;
        let added = row.to_line();
        let lines: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).chain([added.as_str()]).collect();
        let kept = &lines[lines.len().saturating_sub(KEPT_ROWS)..];
        Ok(write_atomic_shared(&path, format!("{}\n", kept.join("\n")).as_bytes()).map_err(EngineError::from)?)
    });
    written.map_err(|error| match error {
        PmError::Engine(error) => error,
        PmError::Reject(text) => EngineError::new(RECORD_ERROR, text),
    })
}
