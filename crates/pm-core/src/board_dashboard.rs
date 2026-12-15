//! `board.md` 대시보드 그리기 (Python `app/board_dashboard._refresh_board_locked` 의 그리기 몫).
//!
//! 칸마다 Python 3.12 의 값 형별 결과(`str()`, `", ".join`, `[:19]`, 정렬 비교)와 같은 글을 낸다. Python 이 예외로 끝나는 값은
//! `RenderError`(종류와 글)다. 머리말에 `id` 키가 없는 티켓은 파일 이름 ID 로 그린다(Python 판은 `KeyError: 'id'`, 다른 동작 1).

use crate::ticket_rules::{table_cell, tag_values, STATUS_DIRS, TERMINAL_STATUS_DIRS};
use pm_pycompat::pyfmt::{py_repr, py_str};
use pm_pycompat::pyyaml::Value;

/// 상태 절 머리의 그림 글자(STATUS_DIRS 순서).
const STATUS_EMOJI: [(&str, &str); 5] =
    [("open", "🟢"), ("claimed", "🟡"), ("blocked", "🔴"), ("done", "✅"), ("discarded", "🗃️")];
/// 시각 칸이 보이는 앞 글자 수(`[:19]`).
const TIMESTAMP_CHARS: usize = 19;
/// open 표의 touches 칸이 보이는 앞 항목 수.
const TOUCHES_SHOWN: usize = 3;
/// done 표가 보이는 최근 티켓 수.
const DONE_SHOWN: usize = 10;
/// 빈 칸 표시.
const EMPTY_CELL: &str = "—";
/// touches 가 글 목록이 아닐 때의 칸.
const TOUCHES_FORMAT_ERROR: &str = "touches 형식 오류";
/// 티켓 파일 이름의 확장자.
const TICKET_SUFFIX: &str = ".md";

/// 그리기 실패 — Python 예외 이름(`TypeError`·`KeyError`)과 글.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderError {
    pub kind: &'static str,
    pub text: String,
}

impl RenderError {
    fn type_error(text: impl Into<String>) -> RenderError {
        RenderError { kind: "TypeError", text: text.into() }
    }
}

/// 그릴 티켓 하나 — 머리말(매핑)과 파일 이름 ID(머리말에 `id` 키가 없을 때만 쓴다).
#[derive(Debug, Clone)]
pub struct DashRow {
    pub fm: Value,
    pub file_id: String,
}

/// 파일 이름 ID — 티켓 ID 문법에 맞는 앞부분, 맞지 않으면 확장자를 뗀 이름.
pub fn file_ticket_id(file_name: &str) -> String {
    crate::ticket_rules::ticket_id_from_filename(file_name)
        .unwrap_or_else(|| file_name.strip_suffix(TICKET_SUFFIX).unwrap_or(file_name).to_string())
}

/// CPython 오류 글의 형 이름(`tp_name`) — 날짜 형은 모듈 이름이 붙는다.
fn tp_name(value: &Value) -> &'static str {
    match value {
        Value::Date { .. } => "datetime.date",
        Value::DateTime(_) => "datetime.datetime",
        other => other.type_name(),
    }
}

/// `fm['id']` — 키가 있으면 `str(값)`, 없으면 파일 이름 ID.
fn id_cell(row: &DashRow) -> String {
    match row.fm.get("id") {
        Some(id) => py_str(id),
        None => row.file_id.clone(),
    }
}

/// `fm.get(key, '')` 의 `str()`.
fn text_cell(fm: &Value, key: &str) -> String {
    fm.get(key).map(py_str).unwrap_or_default()
}

/// `", ".join(value or [])` — 글은 글자마다, 목록은 원소, 매핑은 키. 원소가 글이 아니거나 순회가 안 되면 `TypeError`.
fn join_items(value: Option<&Value>) -> Result<String, RenderError> {
    let Some(value) = value.filter(|v| v.truthy()) else { return Ok(String::new()) };
    let items: Vec<&Value> = match value {
        Value::Str(text) => return Ok(text.chars().map(String::from).collect::<Vec<_>>().join(", ")),
        Value::Seq(items) => items.iter().collect(),
        Value::Map(entries) => entries.iter().map(|(key, _)| key).collect(),
        _ => return Err(RenderError::type_error("can only join an iterable")),
    };
    let mut parts = Vec::with_capacity(items.len());
    for (index, item) in items.into_iter().enumerate() {
        match item {
            Value::Str(text) => parts.push(text.clone()),
            other => {
                return Err(RenderError::type_error(format!(
                    "sequence item {index}: expected str instance, {} found",
                    tp_name(other)
                )))
            }
        }
    }
    Ok(parts.join(", "))
}

/// open 표의 depends_on 칸.
fn depends_cell(fm: &Value) -> Result<String, RenderError> {
    let joined = join_items(fm.get("depends_on"))?;
    Ok(if joined.is_empty() { EMPTY_CELL.to_string() } else { joined })
}

/// open 표의 touches 칸 — 없음 `—`, 모두 글인 목록은 앞 3개, 그 밖은 형식 오류 표시.
fn touches_cell(fm: &Value) -> String {
    match fm.get("touches") {
        None | Some(Value::Null) => EMPTY_CELL.to_string(),
        Some(Value::Seq(items)) if items.iter().all(|item| matches!(item, Value::Str(_))) => {
            let shown: Vec<String> = items.iter().take(TOUCHES_SHOWN).map(py_str).collect();
            let joined = shown.join(", ");
            if joined.is_empty() { EMPTY_CELL.to_string() } else { joined }
        }
        Some(_) => TOUCHES_FORMAT_ERROR.to_string(),
    }
}

/// `(fm.get(key) or '')[:19]` — 글은 앞 19글자, 목록은 앞 19원소의 표기, 매핑은 `KeyError`, 그 밖은 `TypeError`.
fn timestamp_cell(fm: &Value, key: &str) -> Result<String, RenderError> {
    let Some(value) = fm.get(key).filter(|v| v.truthy()) else { return Ok(String::new()) };
    match value {
        Value::Str(text) => Ok(text.chars().take(TIMESTAMP_CHARS).collect()),
        Value::Seq(items) => Ok(py_repr(&Value::Seq(items.iter().take(TIMESTAMP_CHARS).cloned().collect()))),
        Value::Map(_) => Err(RenderError { kind: "KeyError", text: "slice(None, 19, None)".into() }),
        other => Err(RenderError::type_error(format!("'{}' object is not subscriptable", tp_name(other)))),
    }
}

/// `x or ""` — 정렬 열쇠.
fn sort_key(fm: &Value, key: &str) -> Value {
    match fm.get(key) {
        Some(value) if value.truthy() => value.clone(),
        _ => Value::Str(String::new()),
    }
}

fn numeric(value: &Value) -> Option<f64> {
    match value {
        Value::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
        Value::Int(number) => Some(*number as f64),
        Value::Float(number) => Some(*number),
        _ => None,
    }
}

/// 날짜·시각의 비교 열쇠와 시간대 유무.
fn datetime_key(value: &pm_pycompat::pyyaml::DateTime) -> (bool, (i64, i64)) {
    let days = days_from_civil(value.year, value.month, value.day);
    let seconds = days * 86_400 + i64::from(value.hour) * 3_600 + i64::from(value.minute) * 60 + i64::from(value.second);
    let utc = seconds - i64::from(value.tz_offset_minutes.unwrap_or(0)) * 60;
    (value.tz_offset_minutes.is_some(), (utc, i64::from(value.microsecond)))
}

/// 1970-01-01 부터의 날 수.
pub(crate) fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Python `a == b`(정렬이 목록 비교에서 쓰는 같음). 예외가 없다.
fn py_eq(a: &Value, b: &Value) -> bool {
    if let (Some(x), Some(y)) = (numeric(a), numeric(b)) {
        return x == y;
    }
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::Date { .. }, Value::Date { .. }) => a == b,
        (Value::DateTime(x), Value::DateTime(y)) => {
            let (aware_x, key_x) = datetime_key(x);
            let (aware_y, key_y) = datetime_key(y);
            aware_x == aware_y && key_x == key_y
        }
        (Value::Seq(x), Value::Seq(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| py_eq(p, q)),
        (Value::Map(x), Value::Map(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.iter().any(|(k2, v2)| py_eq(k, k2) && py_eq(v, v2)))
        }
        _ => false,
    }
}

fn unsupported(a: &Value, b: &Value) -> RenderError {
    RenderError::type_error(format!("'<' not supported between instances of '{}' and '{}'", tp_name(a), tp_name(b)))
}

/// Python `a < b` — 비교할 수 없는 형이면 `TypeError`.
pub fn py_lt(a: &Value, b: &Value) -> Result<bool, RenderError> {
    if let (Some(x), Some(y)) = (numeric(a), numeric(b)) {
        return Ok(x < y);
    }
    match (a, b) {
        (Value::Str(x), Value::Str(y)) => Ok(x < y),
        (Value::Date { year, month, day }, Value::Date { year: y2, month: m2, day: d2 }) => {
            Ok((year, month, day) < (y2, m2, d2))
        }
        (Value::DateTime(x), Value::DateTime(y)) => {
            let (aware_x, key_x) = datetime_key(x);
            let (aware_y, key_y) = datetime_key(y);
            if aware_x != aware_y {
                return Err(RenderError::type_error("can't compare offset-naive and offset-aware datetimes"));
            }
            Ok(key_x < key_y)
        }
        (Value::Date { .. }, Value::DateTime(_)) | (Value::DateTime(_), Value::Date { .. }) => {
            Err(RenderError::type_error("can't compare datetime.datetime to datetime.date"))
        }
        (Value::Seq(x), Value::Seq(y)) => {
            match x.iter().zip(y).find(|(p, q)| !py_eq(p, q)) {
                Some((p, q)) => py_lt(p, q),
                None => Ok(x.len() < y.len()),
            }
        }
        _ => Err(unsupported(a, b)),
    }
}

/// 안정 정렬(이진 삽입) — 비교가 실패하면 그 오류.
fn stable_sort(keys: &[Value]) -> Result<Vec<usize>, RenderError> {
    let mut order: Vec<usize> = Vec::with_capacity(keys.len());
    for index in 0..keys.len() {
        let (mut low, mut high) = (0, order.len());
        while low < high {
            let middle = (low + high) / 2;
            if py_lt(&keys[index], &keys[order[middle]])? {
                high = middle;
            } else {
                low = middle + 1;
            }
        }
        order.insert(low, index);
    }
    Ok(order)
}

/// `sorted(items, key=…, reverse=True)` — 뒤집어 안정 정렬한 뒤 다시 뒤집는다(같은 열쇠는 원래 순서).
fn sorted_descending(keys: &[Value]) -> Result<Vec<usize>, RenderError> {
    let reversed: Vec<Value> = keys.iter().rev().cloned().collect();
    let order = stable_sort(&reversed)?;
    Ok(order.into_iter().rev().map(|index| keys.len() - 1 - index).collect())
}

fn emoji(status: &str) -> &'static str {
    STATUS_EMOJI.iter().find(|(name, _)| *name == status).map(|(_, mark)| *mark).expect("STATUS_DIRS 의 상태")
}

fn rows_of<'a>(sections: &'a [(&str, Vec<DashRow>)], status: &str) -> &'a [DashRow] {
    sections.iter().find(|(name, _)| *name == status).map(|(_, rows)| rows.as_slice()).unwrap_or(&[])
}

/// `board.md` 글 — 줄을 `\n` 으로 잇고 마지막 칸이 빈 줄이라 줄바꿈 하나로 끝난다.
pub fn render_board(updated: &str, sections: &[(&str, Vec<DashRow>)]) -> Result<String, RenderError> {
    let mut lines: Vec<String> = vec![
        "---".into(),
        "title: Ticket Board".into(),
        "type: dashboard".into(),
        format!("updated: {updated}"),
        "---".into(),
        String::new(),
        "# Ticket Board".into(),
        String::new(),
        "> 자동 생성 파생물 (git-untracked) — `board.py` 변경 명령마다 로컬 갱신 · `board.py refresh` 로 재생성. 단일 진실은 `tickets/`, 라이브 상태는 `board.py list`. 수동 편집 금지.".into(),
        "> 작업 흐름: [`tickets/README.md`](tickets/README.md).".into(),
        String::new(),
    ];
    let totals: Vec<String> =
        STATUS_DIRS.iter().map(|status| format!("{status}={}", rows_of(sections, status).len())).collect();
    lines.push(format!("**현황:** {}", totals.join(" · ")));
    lines.push(String::new());
    for status in STATUS_DIRS {
        let items = rows_of(sections, status);
        if TERMINAL_STATUS_DIRS.contains(&status) && items.is_empty() {
            continue;
        }
        lines.push(format!("## {} {} ({})", emoji(status), status.to_uppercase(), items.len()));
        lines.push(String::new());
        if items.is_empty() {
            lines.push("*없음*".into());
            lines.push(String::new());
            continue;
        }
        match status {
            "open" => {
                lines.push("| ID | Title | depends_on | touches | tags |".into());
                lines.push("|---|---|---|---|---|".into());
                for row in items {
                    let fm = &row.fm;
                    let dep = depends_cell(fm)?;
                    let touches = touches_cell(fm);
                    let tags = tag_values(fm).map_err(|error| RenderError::type_error(error.0))?.join(", ");
                    lines.push(format!("| {} | {} | {dep} | {touches} | {tags} |", id_cell(row), text_cell(fm, "title")));
                }
            }
            "claimed" => {
                lines.push("| ID | Title | Claimed by | Since (UTC) |".into());
                lines.push("|---|---|---|---|".into());
                for row in items {
                    let fm = &row.fm;
                    lines.push(format!(
                        "| {} | {} | `{}` | {} |",
                        id_cell(row),
                        text_cell(fm, "title"),
                        text_cell(fm, "claimed_by"),
                        timestamp_cell(fm, "claimed_at")?
                    ));
                }
            }
            "blocked" => {
                lines.push("| ID | Title | (reason at the bottom of the file) |".into());
                lines.push("|---|---|---|".into());
                for row in items {
                    lines.push(format!("| {} | {} | — |", id_cell(row), text_cell(&row.fm, "title")));
                }
            }
            "done" => {
                lines.push("| ID | Title | Completed (UTC) |".into());
                lines.push("|---|---|---|".into());
                let keys: Vec<Value> = items.iter().map(|row| sort_key(&row.fm, "completed_at")).collect();
                for index in sorted_descending(&keys)?.into_iter().take(DONE_SHOWN) {
                    let row = &items[index];
                    lines.push(format!(
                        "| {} | {} | {} |",
                        id_cell(row),
                        text_cell(&row.fm, "title"),
                        timestamp_cell(&row.fm, "completed_at")?
                    ));
                }
            }
            _ => {
                lines.push("| ID | Title | 처분 | 사유 |".into());
                lines.push("|---|---|---|---|".into());
                let keys: Vec<Value> = items.iter().map(|row| sort_key(&row.fm, "id")).collect();
                for index in stable_sort(&keys)? {
                    let row = &items[index];
                    let fm = &row.fm;
                    let disposition = match fm.get("disposition") {
                        Some(value) if value.truthy() => py_str(value),
                        _ => EMPTY_CELL.to_string(),
                    };
                    let reason = table_cell(fm.get("disposition_reason").unwrap_or(&Value::Null));
                    lines.push(format!("| {} | {} | {disposition} | {reason} |", id_cell(row), text_cell(fm, "title")));
                }
            }
        }
        lines.push(String::new());
    }
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(text: &str) -> Value {
        Value::Str(text.into())
    }

    fn fm(pairs: &[(&str, Value)]) -> Value {
        Value::Map(pairs.iter().map(|(k, v)| (s(k), v.clone())).collect())
    }

    fn row(pairs: &[(&str, Value)], file_id: &str) -> DashRow {
        DashRow { fm: fm(pairs), file_id: file_id.into() }
    }

    #[test]
    fn missing_id_uses_file_name_id_and_null_id_is_none() {
        let sections = vec![("blocked", vec![row(&[("title", s("t"))], "T-0009"), row(&[("id", Value::Null)], "T-0010")])];
        let text = render_board("U", &sections).unwrap();
        assert!(text.contains("| T-0009 | t | — |") && text.contains("| None |  | — |"), "{text}");
        assert_eq!(file_ticket_id("T-0001-x.md"), "T-0001");
        assert_eq!(file_ticket_id("T-x.md"), "T-x");
    }

    #[test]
    fn join_and_slice_follow_python_types() {
        assert_eq!(join_items(Some(&s("ab"))).unwrap(), "a, b");
        assert_eq!(join_items(Some(&Value::Int(5))).unwrap_err().text, "can only join an iterable");
        let mixed = Value::Seq(vec![s("a"), Value::Date { year: 2026, month: 1, day: 2 }]);
        assert_eq!(join_items(Some(&mixed)).unwrap_err().text, "sequence item 1: expected str instance, datetime.date found");
        let map = fm(&[("claimed_at", fm(&[("a", s("b"))]))]);
        assert_eq!(timestamp_cell(&map, "claimed_at").unwrap_err().kind, "KeyError");
        let int = fm(&[("claimed_at", Value::Int(3))]);
        assert_eq!(timestamp_cell(&int, "claimed_at").unwrap_err().text, "'int' object is not subscriptable");
    }

    #[test]
    fn done_sort_is_stable_descending_and_mixed_types_raise() {
        let keys = vec![s("b"), s("a"), s("b"), s("c")];
        assert_eq!(sorted_descending(&keys).unwrap(), [3, 0, 2, 1]);
        assert!(sorted_descending(&[s("a"), Value::Int(1)]).unwrap_err().text.starts_with("'<' not supported"));
        assert!(py_lt(&Value::Bool(true), &Value::Float(1.5)).unwrap());
        assert!(py_lt(&Value::Seq(vec![Value::Int(1)]), &Value::Seq(vec![Value::Int(1), Value::Int(0)])).unwrap());
    }
}
