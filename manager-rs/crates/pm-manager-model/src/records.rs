//! 현황 탭의 글 줄 — 기계 기록 한 줄·보드 줄 (`StatusTab.tsx`), 슬롯 보유자·비활성 사유·강제 닫기 문구·todo 줄
//! (`StatusRowActions.tsx` 의 `holderLabel`·`disabledReason`·`forceCloseNote`·`todoLine`).

use crate::api::{BoardSection, SlotRow, TaskRow, TaskTodo};
use crate::status::{DotVerdict, RowAction};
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

/// 비활성 사유 한 줄 — 판정표가 `disabled` 인 슬롯 행에만 "<보유자> 사용 중"(보유자가 없으면 슬롯 이름).
pub fn slot_disabled_reason(row: &SlotRow, verdict: &DotVerdict) -> Option<String> {
    if verdict.actions != RowAction::Disabled {
        return None;
    }
    Some(format!("{} 사용 중", holder_label(row).unwrap_or_else(|| row.slot.clone())))
}

/// 비활성 사유 한 줄 — 판정표가 `disabled` 인 task 행에만 "task <task> 사용 중".
pub fn task_disabled_reason(row: &TaskRow, verdict: &DotVerdict) -> Option<String> {
    if verdict.actions != RowAction::Disabled {
        return None;
    }
    Some(format!("task {} 사용 중", row.name))
}

/// 강제 닫기 확인 문구 — `release <slot> --force` 가 실제로 하는 일(커밋하지 않은 변경을 stash 로 옮김)을 그대로 적는다.
pub fn force_close_note(row: &SlotRow) -> String {
    let stash = if row.dirty {
        "이 슬롯에는 커밋하지 않은 변경이 있다 — 그 변경은 stash 로 옮겨진다(슬롯에는 남지 않는다)."
    } else {
        "커밋하지 않은 변경이 생긴 뒤라면 그 변경은 stash 로 옮겨진다."
    };
    format!("그 세션이 인계를 남기지 못하고 끝났을 때 쓴다. 아직 그 창이 살아 있으면 그 세션의 기록이 사라진다. 슬롯 자체는 남는다. {stash}")
}

/// 하루의 밀리초.
const DAY_MS: f64 = 86_400_000.0;

/// 그레고리력 날짜의 1970-01-01 부터의 날 수 (Howard Hinnant 의 days_from_civil).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn digits(text: &str) -> Option<i64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// 엔진이 적는 등록 시각 꼴(`YYYY-MM-DDTHH:MM:SS`, 소수 초 있어도 됨, 끝에 `Z` 또는 `±HH:MM`)의 UTC 밀리초.
/// 그 꼴이 아니면 None 이다(그 줄은 나이 없이 등록일만 적는다).
fn utc_ms(stamp: &str) -> Option<f64> {
    let (date, rest) = stamp.split_once('T')?;
    let mut date_parts = date.split('-');
    let (year, month, day) = (date_parts.next()?, date_parts.next()?, date_parts.next()?);
    if date_parts.next().is_some() || year.len() != 4 || month.len() != 2 || day.len() != 2 {
        return None;
    }
    let (clock, offset_minutes) = if let Some(clock) = rest.strip_suffix('Z') {
        (clock, 0)
    } else {
        let at = rest.rfind(['+', '-'])?;
        let (clock, offset) = rest.split_at(at);
        let (hours, minutes) = offset[1..].split_once(':')?;
        if hours.len() != 2 || minutes.len() != 2 {
            return None;
        }
        let minutes = digits(hours)? * 60 + digits(minutes)?;
        (clock, if offset.starts_with('-') { -minutes } else { minutes })
    };
    let (whole, fraction) = clock.split_once('.').unwrap_or((clock, ""));
    let mut clock_parts = whole.split(':');
    let (hour, minute, second) = (clock_parts.next()?, clock_parts.next()?, clock_parts.next()?);
    if clock_parts.next().is_some() || hour.len() != 2 || minute.len() != 2 || second.len() != 2 {
        return None;
    }
    if !fraction.is_empty() && !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let (month, day) = (digits(month)?, digits(day)?);
    let (hour, minute, second) = (digits(hour)?, digits(minute)?, digits(second)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let millis: f64 = format!("0.{fraction}0").parse::<f64>().ok()? * 1000.0;
    let days = days_from_civil(digits(year)?, month, day);
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second - offset_minutes * 60;
    Some(seconds as f64 * 1000.0 + millis.floor())
}

/// 열린 todo 한 줄 — `#<ID> <내용> (등록 <날짜> · N일째)`. 엔진 `format_todo_line` 과 같은 꼴이다.
/// 등록일이 없으면 "(등록일 없음)", 등록 시각을 읽지 못하면 나이 없이 등록일만 적는다. `now_ms` 는 지금 시각(밀리초)이다.
pub fn todo_line(todo: &TaskTodo, now_ms: f64) -> String {
    let head = format!("#{} {}", todo.id, todo.text);
    if todo.created.is_empty() {
        return format!("{head} (등록일 없음)");
    }
    let date: String = todo.created.chars().take(10).collect();
    match utc_ms(&todo.created) {
        None => format!("{head} (등록 {date})"),
        Some(created) => {
            let days = ((now_ms - created) / DAY_MS).floor().max(0.0);
            format!("{head} (등록 {date} · {days:.0}일째)")
        }
    }
}
