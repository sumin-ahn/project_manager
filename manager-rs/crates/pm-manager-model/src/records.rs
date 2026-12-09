//! 현황 탭의 글 줄 — 기계 기록 한 줄·보드 줄 (`StatusTab.tsx`), 슬롯 보유자 (`StatusRowActions.tsx` 의 `holderLabel`).

use crate::api::{BoardSection, SlotRow};
use crate::slot_lines::short;
use serde_json::{Map, Value};

/// JavaScript `String(value)` 와 같은 글. 기록 값은 엔진 것 그대로이고 다시 계산하지 않는다.
fn script_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::String(text) => text.clone(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => match number.as_f64() {
            Some(float) if number.is_f64() && float.fract() == 0.0 && float.abs() < 1e21 => format!("{float:.0}"),
            _ => number.to_string(),
        },
        Value::Array(items) => items
            .iter()
            .map(|item| if item.is_null() { String::new() } else { script_string(item) })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// 기록 값을 ` · ` 로 잇는다 — 없는 값(키 없음·null)은 자리째 뺀다.
fn join_parts(record: &Map<String, Value>, keys: &[&str]) -> String {
    keys.iter()
        .filter_map(|key| record.get(*key).filter(|value| !value.is_null()))
        .map(script_string)
        .collect::<Vec<_>>()
        .join(" · ")
}

/// 회귀 줄 — 판정(`status`) · 명령(`command`) · 시각(`ts`).
pub fn regression_line(record: &Map<String, Value>) -> String {
    join_parts(record, &["status", "command", "ts"])
}

/// 라이브 시험 줄 — 판정 · 시각. 함께 실린 `command`·`collected` 는 쓰지 않는다.
pub fn live_test_line(record: &Map<String, Value>) -> String {
    join_parts(record, &["status", "ts"])
}

/// 보드 줄 — `open 3 · claimed 0 · … · lint 22`. counts 는 엔진 JSON 순서다.
pub fn board_counts_line(board: &BoardSection) -> String {
    let counts = board.counts.iter().map(|(name, count)| format!("{name} {}", script_string(count))).collect::<Vec<_>>();
    format!("{} · lint {}", counts.join(" · "), board.lint.len())
}

fn present(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|text| !text.is_empty())
}

/// 슬롯을 잡은 쪽 — task 로 연 슬롯은 task 이름, 슬롯 세션은 세션 이름이다. task 를 먼저 본다.
pub fn holder_label(row: &SlotRow) -> Option<String> {
    if let Some(task) = present(&row.task) {
        return Some(format!("task {task}"));
    }
    present(&row.session).map(|session| format!("세션 {session}"))
}

/// 슬롯 행 넷째 칸의 첫 줄 — 보유자(없으면 "비어 있음") · 브랜치(없으면 "브랜치 없음") @HEAD 8자.
pub fn slot_holder_line(row: &SlotRow) -> String {
    let mut line = holder_label(row).unwrap_or_else(|| "비어 있음".to_string());
    match present(&row.branch) {
        Some(branch) => line.push_str(&format!(" · {branch}")),
        None => line.push_str(" · 브랜치 없음"),
    }
    if let Some(head) = present(&row.head) {
        line.push_str(&format!(" @{}", short(head)));
    }
    line
}
