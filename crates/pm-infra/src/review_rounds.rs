//! 리뷰 라운드 기록 (Python `infra/review_rounds.py`).
//!
//! 소유 PM 홈 `.project_manager/.local/review_rounds.json` 의 리뷰 집계 티켓 항목(예약·산출·처분)과 그 판정을 맡는다. 쓰기는
//! 부르는 쪽(R4-11)이 `round_record_lock` 안에서 `load_round_records` → 고치기 → `write_records` 를 한다. 임시 파일은
//! `review_rounds.json.tmp` 하나다(D4).
//!
//! Python 판과 다르게 가는 곳: 손상 기록(JSON 아님, 최상위가 객체 아님, UTF-8 아님)은 빈 기록이 아니라 엔진 오류다(D1). 정수 칸은
//! 없음·`null`(0)과 정수만 받고 글·실수·참거짓 등은 엔진 오류다(D2). 옛 형식(폐지 칸 `acked_through`, `sequence` 없이
//! `number` 만 있는 예약 행)은 받아 주지 않고 읽을 때 엔진 오류다(옛 기록은 9단계 다리가 옮긴다).

use crate::clock::{iso_utc_auto, shift_seconds, Clock};
use crate::fs::{exclusive_file_lock, is_absent, read_text, replace_via_temp, FsError, DEFAULT_LOCK_MODE};
use crate::paths::{display, local_owner_root};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::reviewer_budget::{python_type_name, Convergence};
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use pm_pycompat::pyjson::{dumps, loads, py_repr_value, py_truthy, JValue, JsonErrorKind, JsonLayout};
use std::path::{Path, PathBuf};

/// 리뷰 라운드 기록 파일 이름.
pub const REVIEW_ROUNDS_RECORD_NAME: &str = "review_rounds.json";
/// 기계 확인 증거로 여는 처분.
pub const RESOLUTION_PM_VERIFIED: &str = "pm-verified";
/// 처분 표기(선언 응답과 차단 사유가 같은 말을 쓴다).
pub const REVIEW_TICKET_RESOLUTION_LABELS: [(&str, &str); 1] =
    [(RESOLUTION_PM_VERIFIED, "pm-verified(PM 기계 확인 해소·reviewer 재투입 없음)")];

const REVIEW_ROUNDS_LOCK_NAME: &str = "review_rounds.lock";
/// 기록 교체 임시 파일 꼬리(`review_rounds.json.tmp`).
const TEMP_SUFFIX: &str = ".tmp";
/// 새 기록 파일 권한(Python `Path.write_text` 의 0o666, umask 적용).
const RECORD_FILE_MODE: u32 = 0o666;
/// 폐지 칸(옛 라운드 연장 승인).
const RETIRED_ACK_FIELD: &str = "acked_through";
/// 남은 must-fix 를 모를 때의 표기.
const RESIDUAL_UNKNOWN_LABEL: &str = "미상(판정 무효 라운드)";
/// 처분이 연결되는 라운드 좌표 칸.
const BINDING_SEQUENCE_KEY: &str = "round_sequence";
const BINDING_ROUNDS_KEY: &str = "rounds";
/// Rust 판만 읽지 못하는 JSON(짝 없는 대리 코드)의 엔진 오류 이름.
const UNSUPPORTED_JSON_ERROR: &str = "리뷰 라운드 기록";

/// 리뷰 집계 티켓의 지금 라운드 좌표 — 마지막 라운드의 예약 순번과 산출 수.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoundBinding {
    pub round_sequence: Option<i128>,
    pub rounds: usize,
}

/// 해석한 처분 선언.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclaredResolution {
    pub kind: String,
    pub round_sequence: Option<i128>,
    pub rounds: i128,
    pub ts: Option<String>,
}

// ── 자리와 잠금 ─────────────────────────────────────────────────────────

/// `_round_record_path` — 소유 PM 홈(`home.local_dir` 의 두 단계 위)의 `.project_manager/.local/review_rounds.json`.
pub fn round_record_path(home: &Home) -> PathBuf {
    local_owner_root(home).join(".project_manager").join(".local").join(REVIEW_ROUNDS_RECORD_NAME)
}

/// `_round_record_lock_path` — 기록 옆 `review_rounds.lock`(기록 경로에서 낸다).
pub fn round_record_lock_path(home: &Home) -> PathBuf {
    round_record_path(home).with_file_name(REVIEW_ROUNDS_LOCK_NAME)
}

/// `_round_record_lock` — 리뷰 라운드 기록 읽기·고치기·쓰기를 묶는 OS 잠금. 겹쳐 잡지 않는다.
pub fn round_record_lock<T>(home: &Home, body: impl FnOnce() -> Result<T, PmError>) -> Result<T, PmError> {
    exclusive_file_lock(&round_record_lock_path(home), DEFAULT_LOCK_MODE, body)
}

// ── 읽기·쓰기 ───────────────────────────────────────────────────────────

/// `read_records` — 없음(없는 경로·중간이 폴더 아님)만 빈 객체다. JSON 아님·최상위가 객체 아님·UTF-8 아님·읽기 실패는 엔진
/// 오류다(D1). 옛 형식 항목도 엔진 오류다(표 4-1).
pub fn read_records(path: &Path) -> Result<JValue, EngineError> {
    let data = read_records_raw(path)?;
    let shown = display(path);
    let JValue::Obj(entries) = &data else { unreachable!("read_records_raw 는 객체만 돌려준다") };
    for (review_ticket, entry) in entries {
        if let Some(problem) = legacy_shape(entry) {
            return Err(EngineError::new(
                "ValueError",
                format!("리뷰 라운드 기록에 옛 형식이 남아 있다: {shown} 리뷰 집계 티켓 {review_ticket}: {problem} — 옛 기록은 다리가 옮긴다"),
            ));
        }
    }
    Ok(data)
}

/// 옛 형식 확인 없는 읽기(다리가 옛 형식을 바꿀 때) — 없음은 빈 객체, JSON 아님·최상위가 객체 아님·UTF-8 아님·읽기 실패는 엔진 오류.
pub(crate) fn read_records_raw(path: &Path) -> Result<JValue, EngineError> {
    let text = match read_text(path) {
        Ok(text) => text,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(JValue::Obj(Vec::new())),
        Err(error) => return Err(error.into()),
    };
    let shown = display(path);
    let data = loads(&text).map_err(|error| {
        let kind = match error.kind {
            JsonErrorKind::Invalid => "JSONDecodeError",
            JsonErrorKind::TooDeep => "RecursionError",
            JsonErrorKind::LoneSurrogate => UNSUPPORTED_JSON_ERROR,
        };
        EngineError::new(kind, format!("리뷰 라운드 기록을 읽지 못했다: {shown}: {}", error.message))
    })?;
    if !matches!(data, JValue::Obj(_)) {
        return Err(EngineError::new(
            "ValueError",
            format!("리뷰 라운드 기록 형식 오류: {shown} (최상위가 {} 다)", python_type_name(&data)),
        ));
    }
    Ok(data)
}

/// 항목의 옛 형식 — 폐지 칸 `acked_through`, `sequence` 없이 `number` 만 있는 예약 행.
fn legacy_shape(entry: &JValue) -> Option<String> {
    if entry.get(RETIRED_ACK_FIELD).is_some() {
        return Some(format!("폐지 칸 `{RETIRED_ACK_FIELD}`"));
    }
    let Some(JValue::Arr(rows)) = entry.get("records") else { return None };
    rows.iter().position(|row| row.get("sequence").is_none() && row.get("number").is_some()).map(|index| {
        format!("records[{index}] 에 sequence 없이 number 만 있다")
    })
}

/// `_load_round_records` — 소유 PM 홈의 리뷰 라운드 기록.
pub fn load_round_records(home: &Home) -> Result<JValue, EngineError> {
    read_records(&round_record_path(home))
}

/// `write_records` — 들여쓰기 2, 끝 줄바꿈 없음. 부모 폴더를 만든다. 기록 잠금을 쥔 채로 부른다.
pub fn write_records(path: &Path, records: &JValue) -> Result<(), FsError> {
    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|error| FsError::io(error, parent))?;
    }
    let mut temp = path.as_os_str().to_os_string();
    temp.push(TEMP_SUFFIX);
    replace_via_temp(path, Path::new(&temp), dumps(records, JsonLayout::Indent2).as_bytes(), RECORD_FILE_MODE)
}

/// `as_int` — 기록 정수 칸. 없음·`null` 은 0, 정수(참거짓 아님, `i64` 안)는 그 값이다. 그 밖(글·실수·참거짓·큰 정수)은 엔진 오류다(D2).
pub fn record_int(value: Option<&JValue>, field: &str) -> Result<i64, EngineError> {
    match value {
        None | Some(JValue::Null) => Ok(0),
        Some(JValue::Int(number)) if i64::try_from(*number).is_ok() => Ok(*number as i64),
        Some(other) => Err(EngineError::new(
            "ValueError",
            format!("리뷰 라운드 기록의 정수 칸이 정수가 아니다: {field}={}", py_repr_value(other)),
        )),
    }
}

/// `utc_now_iso` — `datetime.now(timezone.utc).isoformat()`(마이크로초가 0 이면 소수 없음).
pub fn utc_now_iso(clock: &dyn Clock) -> String {
    iso_utc_auto(clock.now())
}

fn object_mut<'a>(value: &'a mut JValue, what: &str) -> Result<&'a mut Vec<(String, JValue)>, EngineError> {
    match value {
        JValue::Obj(pairs) => Ok(pairs),
        other => Err(EngineError::new("ValueError", format!("{what} 가 객체가 아니다({})", python_type_name(other)))),
    }
}

/// 객체 칸 넣기 — 이미 있는 키는 그 자리에서 값만 바뀐다(Python dict 대입).
fn set_key(object: &mut Vec<(String, JValue)>, key: &str, value: JValue) -> usize {
    match object.iter().position(|(name, _)| name == key) {
        Some(index) => {
            object[index].1 = value;
            index
        }
        None => {
            object.push((key.to_string(), value));
            object.len() - 1
        }
    }
}

/// 객체 행만.
fn dict_rows(value: Option<&JValue>) -> Vec<JValue> {
    match value {
        Some(JValue::Arr(rows)) => rows.iter().filter(|row| matches!(row, JValue::Obj(_))).cloned().collect(),
        _ => Vec::new(),
    }
}

/// `normalize_review_ticket_entry` — 리뷰 집계 티켓 항목을 지금 꼴(`count`, `sequence`, `resolution`, `records`, `rounds`)로 고쳐
/// 기록에 넣고 그 항목을 돌려준다. 모르는 칸과 객체가 아닌 행은 버린다. 예약 키는 리뷰 집계 티켓 이름이 될 수 없다.
pub fn normalize_review_ticket_entry<'a>(
    records: &'a mut JValue,
    review_ticket: &str,
    reserved_keys: &[&str],
) -> Result<&'a mut JValue, EngineError> {
    if reserved_keys.contains(&review_ticket) {
        let mut keys = reserved_keys.to_vec();
        keys.sort();
        return Err(EngineError::new(
            "ValueError",
            format!(
                "라운드 기록 예약 키를 리뷰 집계 티켓으로 쓸 수 없습니다: {} (예약 키: {})",
                py_repr_str(review_ticket),
                keys.join(", ")
            ),
        ));
    }
    let top = object_mut(records, "리뷰 라운드 기록")?;
    let empty = JValue::Obj(Vec::new());
    let entry = match top.iter().find(|(key, _)| key == review_ticket) {
        Some((_, value @ JValue::Obj(_))) => value,
        _ => &empty,
    };
    let rows = dict_rows(entry.get("records"));
    let rounds = dict_rows(entry.get("rounds"));
    let resolution = match entry.get("resolution") {
        Some(value @ JValue::Obj(_)) => value.clone(),
        _ => JValue::Null,
    };
    let count = record_int(entry.get("count"), "count")?;
    let mut sequence = record_int(entry.get("sequence"), "sequence")?.max(0);
    for row in &rows {
        sequence = sequence.max(record_int(row.get("sequence"), "records[].sequence")?);
    }
    let normalized = JValue::Obj(vec![
        ("count".into(), JValue::Int(count.into())),
        ("sequence".into(), JValue::Int(sequence.into())),
        ("resolution".into(), resolution),
        ("records".into(), JValue::Arr(rows)),
        ("rounds".into(), JValue::Arr(rounds)),
    ]);
    let index = set_key(top, review_ticket, normalized);
    Ok(&mut top[index].1)
}

/// `reservation_deadline` — 예약이 실행 중일 수 있는 마지막 시각(시간 제한이 없거나 0 이하이면 None).
pub fn reservation_deadline(wall_timeout_sec: Option<i64>, clock: &dyn Clock) -> Result<Option<String>, EngineError> {
    match wall_timeout_sec {
        Some(seconds) if seconds > 0 => Ok(Some(iso_utc_auto(shift_seconds(clock.now(), seconds)?))),
        _ => Ok(None),
    }
}

/// `entry[key]` 의 배열(없으면 만든다, Python `setdefault(key, [])`).
fn array_slot<'a>(entry: &'a mut JValue, key: &str) -> Result<&'a mut Vec<JValue>, EngineError> {
    let pairs = object_mut(entry, "리뷰 집계 티켓 항목")?;
    let index = match pairs.iter().position(|(name, _)| name == key) {
        Some(index) => index,
        None => set_key(pairs, key, JValue::Arr(Vec::new())),
    };
    match &mut pairs[index].1 {
        JValue::Arr(rows) => Ok(rows),
        other => Err(EngineError::new("ValueError", format!("리뷰 집계 티켓 항목의 {key} 가 배열이 아니다({})", python_type_name(other)))),
    }
}

/// 1 을 더한 값(넘치면 엔진 오류).
fn next_of(value: i64, field: &str) -> Result<i64, EngineError> {
    value.max(0).checked_add(1).ok_or_else(|| EngineError::new("OverflowError", format!("리뷰 라운드 기록의 {field} 가 너무 크다")))
}

/// `reserve_round` — 한 라운드를 단조 순번으로 예약하고 예약 행을 돌려준다(`count`·`sequence` 를 하나씩 올린다).
pub fn reserve_round(
    entry: &mut JValue,
    record_id: &str,
    wall_timeout_sec: Option<i64>,
    target_rev: Option<&str>,
    clock: &dyn Clock,
) -> Result<JValue, EngineError> {
    let sequence = next_of(record_int(entry.get("sequence"), "sequence")?, "sequence")?;
    let count = next_of(record_int(entry.get("count"), "count")?, "count")?;
    let started_at = utc_now_iso(clock);
    let deadline = reservation_deadline(wall_timeout_sec, clock)?;
    let pairs = object_mut(entry, "리뷰 집계 티켓 항목")?;
    set_key(pairs, "sequence", JValue::Int(sequence.into()));
    set_key(pairs, "count", JValue::Int(count.into()));
    let record = JValue::Obj(vec![
        ("id".into(), JValue::Str(record_id.into())),
        ("number".into(), JValue::Int(sequence.into())),
        ("sequence".into(), JValue::Int(sequence.into())),
        ("started_at".into(), JValue::Str(started_at)),
        ("target_rev".into(), target_rev.map_or(JValue::Null, |rev| JValue::Str(rev.into()))),
        ("deadline".into(), deadline.map_or(JValue::Null, JValue::Str)),
    ]);
    array_slot(entry, "records")?.push(record.clone());
    Ok(record)
}

/// `refund_round` — 띄우기 전에 실패한 예약을 지운다(순번은 다시 쓰지 않는다). 지웠으면 `count` 를 하나 내린다.
pub fn refund_round(entry: &mut JValue, record_id: &str) -> Result<bool, EngineError> {
    let rows = array_slot(entry, "records")?;
    let before = rows.len();
    rows.retain(|row| matches!(row, JValue::Obj(_)) && row.get("id").and_then(JValue::as_str) != Some(record_id));
    let refunded = rows.len() != before;
    let count = record_int(entry.get("count"), "count")?;
    if refunded && count > 0 {
        set_key(object_mut(entry, "리뷰 집계 티켓 항목")?, "count", JValue::Int((count - 1).into()));
    }
    Ok(refunded)
}

/// `append_round_outcome` — 끝난 라운드 산출을 이력에 더한다.
pub fn append_round_outcome(entry: &mut JValue, outcome: JValue) -> Result<(), EngineError> {
    array_slot(entry, "rounds")?.push(outcome);
    Ok(())
}

/// 정수(참거짓 아님) 칸의 값.
fn int_field(row: &JValue, key: &str) -> Option<i128> {
    row.get(key).and_then(JValue::as_int)
}

/// `round_outcome_order_key` — 예약 순번 정렬 키. 순번 없는 산출은 순번 있는 산출 앞이다.
pub fn round_outcome_order_key(outcome: &JValue) -> (bool, i128) {
    match int_field(outcome, "sequence") {
        Some(sequence) => (true, sequence),
        None => (false, 0),
    }
}

/// `ordered_round_outcomes` — 예약 순번 차례(같은 키는 넣은 차례).
pub fn ordered_round_outcomes(rounds: &[JValue]) -> Vec<&JValue> {
    let mut ordered: Vec<&JValue> = rounds.iter().collect();
    ordered.sort_by_key(|outcome| round_outcome_order_key(outcome));
    ordered
}

/// `recorded_must_fix_series` — 예약 차례의 must-fix 수(셀 근거가 없으면 None).
pub fn recorded_must_fix_series(entry: &JValue) -> Vec<Option<i128>> {
    let rounds = dict_rows(entry.get("rounds"));
    ordered_round_outcomes(&rounds).into_iter().map(|outcome| int_field(outcome, "must_fix")).collect()
}

/// `inflight_reservations` — 아직 실행 중일 수 있는 미마감 예약 수. 만료 시각이 있으면 그것으로, 없으면 시작 시각과 호출 시간
/// 제한으로 센다(시각은 글 차례로 비교한다). 읽을 수 없는 만료 시각은 센다.
pub fn inflight_reservations(entry: &JValue, wall_timeout_sec: Option<i64>, clock: &dyn Clock) -> Result<usize, EngineError> {
    let now = utc_now_iso(clock);
    let cutoff = match wall_timeout_sec {
        Some(seconds) if seconds > 0 => Some(iso_utc_auto(shift_seconds(clock.now(), -seconds)?)),
        _ => None,
    };
    let Some(JValue::Arr(rows)) = entry.get("records") else { return Ok(0) };
    let mut total = 0;
    for row in rows {
        if !matches!(row, JValue::Obj(_)) || row.get("finished_at").is_some_and(py_truthy) {
            continue;
        }
        if let Some(JValue::Str(deadline)) = row.get("deadline").filter(|value| value.as_str().is_some_and(|text| !text.is_empty())) {
            if deadline.as_str() >= now.as_str() {
                total += 1;
            }
            continue;
        }
        let stale = match (&cutoff, row.get("started_at")) {
            (Some(cutoff), Some(JValue::Str(started))) => !started.is_empty() && started.as_str() < cutoff.as_str(),
            _ => false,
        };
        if !stale {
            total += 1;
        }
    }
    Ok(total)
}

/// `convergence_round_usage` — (끝난 산출 수, 실행 중 예약 수).
pub fn convergence_round_usage(entry: &JValue, wall_timeout_sec: Option<i64>, clock: &dyn Clock) -> Result<(usize, usize), EngineError> {
    Ok((recorded_must_fix_series(entry).len(), inflight_reservations(entry, wall_timeout_sec, clock)?))
}

/// `convergence_refusal` — must-fix 가 늘었거나(발산) 끝난 산출과 실행 중 예약의 합이 상한에 닿았으면 그 사유.
pub fn convergence_refusal(entry: &JValue, limit: usize, wall_timeout_sec: Option<i64>, clock: &dyn Clock) -> Result<Option<Convergence>, EngineError> {
    let series = recorded_must_fix_series(entry);
    if let [.., Some(previous), Some(last)] = series.as_slice() {
        if last > previous {
            return Ok(Some(Convergence::Diverging));
        }
    }
    let (completed, inflight) = convergence_round_usage(entry, wall_timeout_sec, clock)?;
    if completed + inflight >= limit {
        let last = series.last().copied().flatten();
        return Ok(Some(if last == Some(0) { Convergence::CapReached } else { Convergence::CapUnresolved }));
    }
    Ok(None)
}

/// `describe_pm_verified_resolution` — 보고·완료 출력의 처분 표기(종류 고정).
pub fn describe_pm_verified_resolution() -> &'static str {
    REVIEW_TICKET_RESOLUTION_LABELS[0].1
}

// ── 리뷰 집계 티켓 판정 ─────────────────────────────────────────────────

/// `review_ticket_last_round` — 예약 순번으로 마지막인 산출(같은 키는 나중에 넣은 것). 기록이 없거나 `rounds` 가 배열이 아니면 None.
pub fn review_ticket_last_round(entry: &JValue) -> Option<&JValue> {
    let Some(JValue::Arr(rounds)) = entry.get("rounds") else { return None };
    let mut last: Option<&JValue> = None;
    for outcome in rounds.iter().filter(|row| matches!(row, JValue::Obj(_))) {
        if last.is_none_or(|best| round_outcome_order_key(outcome) >= round_outcome_order_key(best)) {
            last = Some(outcome);
        }
    }
    last
}

/// `_last_round_verdict` — 마지막 라운드의 판정 rc(없거나 정수가 아니면 None).
fn last_round_verdict(entry: &JValue) -> Option<i128> {
    review_ticket_last_round(entry).and_then(|outcome| int_field(outcome, "verdict"))
}

/// `review_ticket_residual_must_fix` — 마지막 라운드가 남긴 must-fix 수. 산출이 없으면 0, 셀 근거가 없으면 판정 통과(rc 0)일 때만 0
/// 이고 아니면 None(미상).
pub fn review_ticket_residual_must_fix(entry: &JValue) -> Option<i128> {
    let Some(outcome) = review_ticket_last_round(entry) else { return Some(0) };
    match int_field(outcome, "must_fix") {
        Some(value) => Some(value.max(0)),
        None if last_round_verdict(entry) == Some(0) => Some(0),
        None => None,
    }
}

/// `review_ticket_has_residual` — 처분이 필요한 남은 must-fix 가 있는가(N>0 또는 미상).
pub fn review_ticket_has_residual(entry: &JValue) -> bool {
    review_ticket_residual_must_fix(entry).is_none_or(|residual| residual > 0)
}

/// `review_ticket_residual_label` — `N건` 또는 `미상(판정 무효 라운드)`.
pub fn review_ticket_residual_label(entry: &JValue) -> String {
    match review_ticket_residual_must_fix(entry) {
        Some(residual) => format!("{residual}건"),
        None => RESIDUAL_UNKNOWN_LABEL.to_string(),
    }
}

/// `review_ticket_entry_corruption` — 항목을 해석할 수 없으면 그 사유(정상이면 None).
pub fn review_ticket_entry_corruption(entry: &JValue) -> Option<String> {
    if !matches!(entry, JValue::Obj(_)) {
        return Some(format!("리뷰 집계 티켓 항목 형식 오류({}) — 해석 불가", python_type_name(entry)));
    }
    match entry.get("rounds") {
        None | Some(JValue::Null) => {}
        Some(JValue::Arr(rows)) => {
            if rows.iter().any(|row| !matches!(row, JValue::Obj(_))) {
                return Some("`rounds` 에 매핑이 아닌 원소 — 라운드 이력 해석 불가".into());
            }
        }
        Some(other) => return Some(format!("`rounds` 형식 오류({}) — 라운드 이력 해석 불가", python_type_name(other))),
    }
    match entry.get("resolution") {
        None | Some(JValue::Null) | Some(JValue::Obj(_)) => None,
        Some(other) => Some(format!("`resolution` 형식 오류({}) — 처분 선언 해석 불가", python_type_name(other))),
    }
}

/// `review_ticket_round_binding` — 지금 라운드 좌표.
pub fn review_ticket_round_binding(entry: &JValue) -> RoundBinding {
    let rounds = dict_rows(entry.get("rounds")).len();
    let round_sequence = review_ticket_last_round(entry).and_then(|outcome| int_field(outcome, "sequence"));
    RoundBinding { round_sequence, rounds }
}

/// `review_ticket_resolution` — 처분 선언의 해석. 선언이 없거나, 지금 종류(`pm-verified`)가 아니거나, 좌표(`round_sequence` 키,
/// 정수 `rounds`)를 읽을 수 없으면 None(미처분).
pub fn review_ticket_resolution(entry: &JValue) -> Option<DeclaredResolution> {
    let raw @ JValue::Obj(_) = entry.get("resolution")? else { return None };
    if raw.get("kind").and_then(JValue::as_str) != Some(RESOLUTION_PM_VERIFIED) {
        return None;
    }
    let round_sequence = match raw.get(BINDING_SEQUENCE_KEY)? {
        JValue::Null => None,
        JValue::Int(sequence) => Some(*sequence),
        _ => return None,
    };
    let rounds = int_field(raw, BINDING_ROUNDS_KEY)?;
    let ts = raw.get("ts").and_then(JValue::as_str).map(py_strip).filter(|text| !text.is_empty()).map(str::to_string);
    Some(DeclaredResolution { kind: RESOLUTION_PM_VERIFIED.to_string(), round_sequence, rounds, ts })
}

/// `review_ticket_resolution_is_stale` — 처분이 연결된 좌표가 지금 기록과 다른가.
pub fn review_ticket_resolution_is_stale(entry: &JValue, declared: &DeclaredResolution) -> bool {
    let current = review_ticket_round_binding(entry);
    current.round_sequence != declared.round_sequence || i128::try_from(current.rounds).ok() != Some(declared.rounds)
}

/// Python `str(value)` — None 은 `None`.
fn optional_text(value: Option<i128>) -> String {
    value.map_or_else(|| "None".to_string(), |number| number.to_string())
}

/// `_review_ticket_disposition_problem` — 리뷰 집계 티켓 하나의 처분 판정. 통과면 None, 아니면 차단 사유 한 줄. 차례: 항목 해석
/// 가능성 → 남은 must-fix(0 이면 대상 아님, 미상은 대상) → 처분 선언(없거나 좌표가 낡으면 차단) → `pm-verified` 증거 재확인.
pub fn review_ticket_disposition_problem(
    review_ticket: &str,
    entry: &JValue,
    allow_pm_verified: bool,
    pm_verified_problem: Option<&dyn Fn() -> Result<Option<String>, EngineError>>,
) -> Result<Option<String>, EngineError> {
    if let Some(corruption) = review_ticket_entry_corruption(entry) {
        return Ok(Some(format!("  · {review_ticket}: {corruption} — 남은 must-fix 를 확인할 수 없어 차단합니다")));
    }
    if !review_ticket_has_residual(entry) {
        return Ok(None);
    }
    let prefix = format!("  · {review_ticket}: 최종 라운드 must_fix {}", review_ticket_residual_label(entry));
    let Some(declared) = review_ticket_resolution(entry) else {
        return Ok(Some(format!("{prefix} · 처분 선언 없음")));
    };
    let label = format!("{} 선언", describe_pm_verified_resolution());
    if review_ticket_resolution_is_stale(entry, &declared) {
        let current = review_ticket_round_binding(entry);
        return Ok(Some(format!(
            "{prefix} · {label} 이후 새 라운드가 기록됐습니다 (선언 시점 #{}/{}건 ≠ 현재 #{}/{}건) · 새 남은 지적으로 다시 선언하세요",
            optional_text(declared.round_sequence),
            declared.rounds,
            optional_text(current.round_sequence),
            current.rounds
        )));
    }
    if !allow_pm_verified {
        return Ok(Some(format!("{prefix} · {label} — 이 기록에서는 pm-verified 처분을 허용하지 않습니다")));
    }
    let Some(problem_of) = pm_verified_problem else {
        return Ok(Some(format!("{prefix} · {label} — 발동 조건을 재검증할 수 없습니다(호출부 설정 누락)")));
    };
    Ok(problem_of()?.map(|problem| format!("{prefix} · {label} — 발동 조건 재검증 실패: {problem}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::{FixedUtcClock, UtcInstant};
    use crate::tempdir::TempDir;

    const T0: UtcInstant = UtcInstant { secs: 1_796_950_923, micros: 0 };
    const T1: UtcInstant = UtcInstant { secs: 1_796_950_924, micros: 500_000 };

    fn json(text: &str) -> JValue {
        loads(text).unwrap()
    }

    fn home_at_root(root: &Path) -> Home {
        Home {
            root: root.to_path_buf(),
            board_root: root.join(".project_manager").join("board"),
            local_dir: root.join(".project_manager").join(".local"),
            local_conf: root.join(".project_manager").join("local.conf"),
        }
    }

    fn now() -> crate::clock::SystemClock {
        crate::clock::SystemClock
    }

    /// `_ago(seconds)` — 지금에서 `seconds` 초 전 시각 글.
    fn ago(seconds: i64) -> String {
        iso_utc_auto(shift_seconds(crate::clock::SystemClock.now(), -seconds).unwrap())
    }

    fn inflight_entry(deadline: Option<JValue>, started_at: &str) -> JValue {
        let mut record = vec![("id".to_string(), JValue::Str("live1".into())), ("sequence".into(), JValue::Int(1)), ("started_at".into(), JValue::Str(started_at.into()))];
        if let Some(deadline) = deadline {
            record.push(("deadline".into(), deadline));
        }
        JValue::Obj(vec![("records".into(), JValue::Arr(vec![JValue::Obj(record)])), ("rounds".into(), JValue::Arr(vec![]))])
    }

    fn rejected_entry(resolution: &str) -> JValue {
        json(&format!(r#"{{"count": 1, "rounds": [{{"sequence": 1, "verdict": 1, "must_fix": 2}}], "resolution": {resolution}}}"#))
    }

    #[test]
    fn record_path_derives_from_repo() {
        let d = TempDir::new();
        let home = home_at_root(d.path());
        assert_eq!(round_record_path(&home), d.path().join(".project_manager").join(".local").join("review_rounds.json"));
        let pm_home = d.path().join("pm-home");
        let mut owned = home_at_root(d.path());
        owned.local_dir = pm_home.join(".project_manager").join(".local");
        assert_eq!(round_record_path(&owned), pm_home.join(".project_manager").join(".local").join("review_rounds.json"));
    }

    #[test]
    fn record_lock_path_follows_the_record_path() {
        let d = TempDir::new();
        let home = home_at_root(d.path());
        assert_eq!(round_record_lock_path(&home), round_record_path(&home).with_file_name("review_rounds.lock"));
        let pm_home = d.path().join("pm-home");
        let mut owned = home_at_root(d.path());
        owned.local_dir = pm_home.join(".project_manager").join(".local");
        assert_eq!(round_record_lock_path(&owned), pm_home.join(".project_manager").join(".local").join("review_rounds.lock"));
    }

    #[test]
    fn record_load_missing_is_empty() {
        let d = TempDir::new();
        assert_eq!(load_round_records(&home_at_root(d.path())).unwrap(), JValue::Obj(vec![]));
        let not_dir = d.path().join("file");
        std::fs::write(&not_dir, "x").unwrap();
        assert_eq!(read_records(&not_dir.join("review_rounds.json")).unwrap(), JValue::Obj(vec![]));
    }

    /// D1: Python 은 손상 기록을 빈 기록으로 읽는다(측정 `rr.read.*`). Rust 는 엔진 오류다.
    #[test]
    fn damaged_record_is_engine_error() {
        let d = TempDir::new();
        let path = d.path().join("review_rounds.json");
        let shown = display(&path);
        let cases: [(&[u8], &str, String); 4] = [
            (b"{", "JSONDecodeError", format!("리뷰 라운드 기록을 읽지 못했다: {shown}: Expecting property name enclosed in double quotes: line 1 column 2 (char 1)")),
            (b"", "JSONDecodeError", format!("리뷰 라운드 기록을 읽지 못했다: {shown}: Expecting value: line 1 column 1 (char 0)")),
            (b"[1]", "ValueError", format!("리뷰 라운드 기록 형식 오류: {shown} (최상위가 list 다)")),
            (b"\xff{}", "UnicodeDecodeError", "'utf-8' codec can't decode byte 0xff in position 0: invalid start byte".into()),
        ];
        for (bytes, kind, detail) in cases {
            std::fs::write(&path, bytes).unwrap();
            let error = read_records(&path).unwrap_err();
            assert_eq!((error.kind.as_str(), error.detail.as_str()), (kind, detail.as_str()), "{bytes:?}");
        }
    }

    /// D2: 정수 칸은 없음·`null`(0)과 정수만. Python 측정 `rr.as_int` 의 12·7·10·3·1·0·0·OverflowError 는 모두 엔진 오류다.
    #[test]
    fn record_int_accepts_only_integers() {
        assert_eq!(record_int(None, "count").unwrap(), 0);
        assert_eq!(record_int(Some(&JValue::Null), "count").unwrap(), 0);
        assert_eq!(record_int(Some(&JValue::Int(-3)), "count").unwrap(), -3);
        let cases = [
            (json(r#""12""#), "'12'"),
            (json(r#"" 7 ""#), "' 7 '"),
            (json(r#""1_0""#), "'1_0'"),
            (json("3.9"), "3.9"),
            (json("true"), "True"),
            (json("[1]"), "[1]"),
            (json(r#""x""#), "'x'"),
            (json("Infinity"), "inf"),
            (JValue::Int(1 << 63), "9223372036854775808"),
            (json("123456789012345678901234567890123456789012"), "123456789012345678901234567890123456789012"),
        ];
        for (value, shown) in cases {
            let error = record_int(Some(&value), "count").unwrap_err();
            assert_eq!((error.kind.as_str(), error.detail), ("ValueError", format!("리뷰 라운드 기록의 정수 칸이 정수가 아니다: count={shown}")));
        }
        // 정규화와 예약도 같은 규칙으로 멈춘다.
        let mut records = json(r#"{"T-1": {"count": "3"}}"#);
        assert_eq!(normalize_review_ticket_entry(&mut records, "T-1", &[]).unwrap_err().detail, "리뷰 라운드 기록의 정수 칸이 정수가 아니다: count='3'");
        let mut entry = json(r#"{"sequence": 2.9}"#);
        assert_eq!(reserve_round(&mut entry, "a", None, None, &FixedUtcClock(T0)).unwrap_err().kind, "ValueError");
    }

    /// 옛 형식 셋(PM 판단: 받지 않음) — 폐지 칸 `acked_through`, 순번 없이 `number` 만 있는 예약 행은 파일과 항목을 말하는 엔진 오류다.
    #[test]
    fn legacy_fields_are_engine_errors() {
        let d = TempDir::new();
        let path = d.path().join("review_rounds.json");
        let shown = display(&path);
        let cases = [
            (r#"{"T-1": {"count": 3, "acked_through": 4}}"#, "T-1: 폐지 칸 `acked_through`"),
            (r#"{"T-2": {"records": [{"id": "s", "sequence": 1}, {"id": "a", "number": 7}]}}"#, "T-2: records[1] 에 sequence 없이 number 만 있다"),
        ];
        for (body, problem) in cases {
            std::fs::write(&path, body).unwrap();
            let error = read_records(&path).unwrap_err();
            assert_eq!(
                (error.kind.as_str(), error.detail),
                ("ValueError", format!("리뷰 라운드 기록에 옛 형식이 남아 있다: {shown} 리뷰 집계 티켓 {problem} — 옛 기록은 다리가 옮긴다"))
            );
        }
        // 지금 작성기의 꼴(`deadline` 없음, 두 칸 다 있음, 세션 예산 절)은 받는다.
        std::fs::write(&path, r#"{"T-3": {"records": [{"id": "a", "number": 1, "sequence": 1, "started_at": "2026-01-01T00:00:00+00:00"}]}, "wave": {"started": "x", "spent": 1}}"#).unwrap();
        assert!(read_records(&path).is_ok());
    }

    /// Python 측정 `rr.bytes`·`rr.mode`·`rr.dir`: 정규화 → 예약 둘(시간 제한 600·없음) → 산출 → 잠금 안 쓰기. 끝 줄바꿈 없음.
    #[test]
    fn write_records_bytes_match_python() {
        let d = TempDir::new();
        let home = home_at_root(d.path());
        let mut records = JValue::Obj(vec![]);
        let clock = FixedUtcClock(T1);
        let entry = normalize_review_ticket_entry(&mut records, "T-9", &[]).unwrap();
        let first = reserve_round(entry, "id1", Some(600), Some("abc"), &clock).unwrap();
        let second = reserve_round(entry, "id2", None, None, &clock).unwrap();
        let weird = "한글 \u{1F600} \x7f \x01 \"q\" \\ é\u{2028}";
        let outcome = JValue::Obj(vec![
            ("ts".into(), JValue::Str("t".into())),
            ("id".into(), JValue::Str("id1".into())),
            ("sequence".into(), JValue::Int(1)),
            ("verdict".into(), JValue::Int(1)),
            ("must_fix".into(), JValue::Int(2)),
            ("note".into(), JValue::Str(weird.into())),
        ]);
        append_round_outcome(entry, outcome).unwrap();
        assert_eq!(first.get("deadline"), Some(&JValue::Str("2026-12-11T01:12:04.500000+00:00".into())));
        assert_eq!(second.get("deadline"), Some(&JValue::Null));
        let path = round_record_path(&home);
        round_record_lock(&home, || write_records(&path, &records).map_err(|e| EngineError::from(e).into())).unwrap();
        let ts = "2026-12-11T01:02:04.500000+00:00";
        let expected = format!("{{\n  \"T-9\": {{\n    \"count\": 2,\n    \"sequence\": 2,\n    \"resolution\": null,\n    \"records\": [\n      {{\n        \"id\": \"id1\",\n        \"number\": 1,\n        \"sequence\": 1,\n        \"started_at\": \"{ts}\",\n        \"target_rev\": \"abc\",\n        \"deadline\": \"2026-12-11T01:12:04.500000+00:00\"\n      }},\n      {{\n        \"id\": \"id2\",\n        \"number\": 2,\n        \"sequence\": 2,\n        \"started_at\": \"{ts}\",\n        \"target_rev\": null,\n        \"deadline\": null\n      }}\n    ],\n    \"rounds\": [\n      {{\n        \"ts\": \"t\",\n        \"id\": \"id1\",\n        \"sequence\": 1,\n        \"verdict\": 1,\n        \"must_fix\": 2,\n        \"note\": \"{}\"\n      }}\n    ]\n  }}\n}}", "한글 \u{1F600} \x7f \\u0001 \\\"q\\\" \\\\ é\u{2028}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        let mut names: Vec<String> = std::fs::read_dir(path.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["review_rounds.json", "review_rounds.lock"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let umask = crate::log_store::tests::current_umask();
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o666 & !umask);
        }
        // 마이크로초 0 의 예약 시각은 소수가 없다(`isoformat()` 기본 꼴).
        let mut other = JValue::Obj(vec![]);
        let record = reserve_round(&mut other, "z", Some(1), None, &FixedUtcClock(T0)).unwrap();
        assert_eq!((record.get("started_at"), record.get("deadline")), (Some(&JValue::Str("2026-12-11T01:02:03+00:00".into())), Some(&JValue::Str("2026-12-11T01:02:04+00:00".into()))));
    }

    /// 정규화: 칸 차례, 모르는 칸·객체 아닌 행 버림, 순번은 항목·행의 최대, 이미 있는 항목은 그 자리, 예약 키 거절(측정 `rr.normalize.*`).
    #[test]
    fn normalize_keeps_the_current_shape() {
        let mut records = json(r#"{"A": 1, "T-1": {"count": 3, "sequence": 2, "records": [{"id": "a", "sequence": 7}, 5], "rounds": "x", "resolution": [], "extra": 1}, "Z": {}}"#);
        let entry = normalize_review_ticket_entry(&mut records, "T-1", &[]).unwrap().clone();
        assert_eq!(entry, json(r#"{"count": 3, "sequence": 7, "resolution": null, "records": [{"id": "a", "sequence": 7}], "rounds": []}"#));
        let JValue::Obj(top) = &records else { panic!() };
        assert_eq!(top.iter().map(|(key, _)| key.as_str()).collect::<Vec<_>>(), ["A", "T-1", "Z"]);
        normalize_review_ticket_entry(&mut records, "T-new", &[]).unwrap();
        assert_eq!(records.get("T-new"), Some(&json(r#"{"count": 0, "sequence": 0, "resolution": null, "records": [], "rounds": []}"#)));
        let error = normalize_review_ticket_entry(&mut JValue::Obj(vec![]), "wave", &["wave", "aa"]).unwrap_err();
        assert_eq!(error.detail, "라운드 기록 예약 키를 리뷰 집계 티켓으로 쓸 수 없습니다: 'wave' (예약 키: aa, wave)");
    }

    /// 환불은 그 예약만 지우고 `count` 를 내린다(순번은 그대로). 수렴 판정: 발산, 상한 도달(마지막 0), 상한 미해소.
    #[test]
    fn refund_and_convergence_refusal() {
        let clock = FixedUtcClock(T1);
        let mut records = JValue::Obj(vec![]);
        let entry = normalize_review_ticket_entry(&mut records, "T-1", &[]).unwrap();
        reserve_round(entry, "a", None, None, &clock).unwrap();
        reserve_round(entry, "b", None, None, &clock).unwrap();
        assert!(refund_round(entry, "a").unwrap());
        assert!(!refund_round(entry, "nope").unwrap());
        assert_eq!((entry.get("count"), entry.get("sequence")), (Some(&JValue::Int(1)), Some(&JValue::Int(2))));
        let diverging = json(r#"{"rounds": [{"sequence": 2, "must_fix": 3}, {"sequence": 1, "must_fix": 1}]}"#);
        assert_eq!(convergence_refusal(&diverging, 9, None, &clock).unwrap(), Some(Convergence::Diverging));
        let reached = json(r#"{"rounds": [{"sequence": 1, "must_fix": 2}, {"sequence": 2, "must_fix": 0}]}"#);
        assert_eq!(convergence_refusal(&reached, 2, None, &clock).unwrap(), Some(Convergence::CapReached));
        let unresolved = json(r#"{"rounds": [{"sequence": 1, "must_fix": 2}], "records": [{"id": "x", "started_at": "2026-12-11T01:00:00+00:00"}]}"#);
        assert_eq!(convergence_round_usage(&unresolved, None, &clock).unwrap(), (1, 1));
        assert_eq!(convergence_refusal(&unresolved, 2, None, &clock).unwrap(), Some(Convergence::CapUnresolved));
        assert_eq!(convergence_refusal(&unresolved, 3, None, &clock).unwrap(), None);
        assert_eq!(recorded_must_fix_series(&json(r#"{"rounds": [{"must_fix": true}, {"sequence": 1, "must_fix": 4}]}"#)), [None, Some(4)]);
        assert_eq!(describe_pm_verified_resolution(), "pm-verified(PM 기계 확인 해소·reviewer 재투입 없음)");
    }

    #[test]
    fn legacy_pm_fixed_resolution_is_unrecognized() {
        for kind in ["pm-fixed", "pm-acknowledged", "fixed"] {
            let entry = json(&format!(r#"{{"rounds": [{{"sequence": 1, "verdict": 1, "must_fix": 1}}], "resolution": {{"kind": "{kind}", "round_sequence": 1, "rounds": 1}}}}"#));
            assert_eq!(review_ticket_resolution(&entry), None, "{kind}");
            assert_eq!(
                review_ticket_disposition_problem("T-1", &entry, true, Some(&|| Ok(None))).unwrap(),
                Some("  · T-1: 최종 라운드 must_fix 1건 · 처분 선언 없음".into())
            );
        }
    }

    #[test]
    fn a_sequenceless_old_rejection_is_not_the_latest_round() {
        assert_eq!(last_round_verdict(&json(r#"{"rounds": [{"verdict": 1}, {"sequence": 1, "verdict": 0}]}"#)), Some(0));
    }

    #[test]
    fn a_sequenceless_round_is_still_the_latest_when_alone() {
        let entry = json(r#"{"rounds": [{"verdict": 1, "must_fix": 2}]}"#);
        assert_eq!(last_round_verdict(&entry), Some(1));
        assert_eq!(review_ticket_residual_label(&entry), "2건");
        let unknown = json(r#"{"rounds": [{"sequence": 1, "verdict": 1}]}"#);
        assert_eq!((review_ticket_residual_must_fix(&unknown), review_ticket_residual_label(&unknown)), (None, "미상(판정 무효 라운드)".into()));
        assert!(review_ticket_has_residual(&unknown));
        assert_eq!(review_ticket_residual_must_fix(&json(r#"{"rounds": [{"sequence": 1, "verdict": 0}]}"#)), Some(0));
        assert_eq!(review_ticket_residual_must_fix(&json(r#"{"rounds": "x"}"#)), Some(0));
    }

    #[test]
    fn round_order_key_puts_sequenced_rounds_after_legacy_ones() {
        let rounds = [json(r#"{"sequence": 2}"#), json(r#"{"verdict": 1}"#), json(r#"{"sequence": 1}"#)];
        let ordered: Vec<JValue> = ordered_round_outcomes(&rounds).into_iter().cloned().collect();
        assert_eq!(ordered, [json(r#"{"verdict": 1}"#), json(r#"{"sequence": 1}"#), json(r#"{"sequence": 2}"#)]);
        // 측정 `rr.order_key`: 정수만 순번이다(null·참거짓·없음은 순번 없음).
        let keys: Vec<(bool, i128)> = [r#"{"sequence": 2}"#, r#"{"sequence": null}"#, r#"{"sequence": true}"#, "{}"].iter().map(|text| round_outcome_order_key(&json(text))).collect();
        assert_eq!(keys, [(true, 2), (false, 0), (false, 0), (false, 0)]);
        // 같은 키면 나중에 넣은 산출이 마지막이다.
        assert_eq!(review_ticket_last_round(&json(r#"{"rounds": [{"sequence": 1, "verdict": 1}, {"sequence": 1, "verdict": 0}]}"#)).and_then(|r| r.get("verdict")), Some(&JValue::Int(0)));
    }

    #[test]
    fn board_review_ticket_resolution_recognizes_pm_verified_kind() {
        let entry = json(r#"{"resolution": {"kind": "pm-verified", "round_sequence": 2, "rounds": 2, "ts": " 2026-08-21T00:00:00+00:00 "}, "rounds": [{"sequence": 2}, {"sequence": 1}]}"#);
        let declared = review_ticket_resolution(&entry).unwrap();
        assert_eq!(declared, DeclaredResolution { kind: "pm-verified".into(), round_sequence: Some(2), rounds: 2, ts: Some("2026-08-21T00:00:00+00:00".into()) });
        assert!(!review_ticket_resolution_is_stale(&entry, &declared));
        // 좌표가 없거나 읽을 수 없으면 처분이 아니다. `round_sequence: null` 은 읽는다.
        for resolution in [r#"{"kind": "pm-verified", "rounds": 1}"#, r#"{"kind": "pm-verified", "round_sequence": true, "rounds": 1}"#, r#"{"kind": "pm-verified", "round_sequence": 1, "rounds": "1"}"#] {
            assert_eq!(review_ticket_resolution(&json(&format!(r#"{{"resolution": {resolution}}}"#))), None, "{resolution}");
        }
        assert_eq!(review_ticket_resolution(&json(r#"{"resolution": {"kind": "pm-verified", "round_sequence": null, "rounds": 0, "ts": "  "}}"#)).map(|d| (d.round_sequence, d.ts)), Some((None, None)));
    }

    #[test]
    fn review_ticket_disposition_problem_rejects_pm_verified_when_not_allowed() {
        let entry = json(r#"{"resolution": {"kind": "pm-verified", "round_sequence": 1, "rounds": 1}, "rounds": [{"sequence": 1, "verdict": 1, "must_fix": 1}]}"#);
        assert_eq!(
            review_ticket_disposition_problem("T-0786", &entry, false, None).unwrap(),
            Some("  · T-0786: 최종 라운드 must_fix 1건 · pm-verified(PM 기계 확인 해소·reviewer 재투입 없음) 선언 — 이 기록에서는 pm-verified 처분을 허용하지 않습니다".into())
        );
        assert_eq!(
            review_ticket_disposition_problem("T-0786", &entry, true, None).unwrap(),
            Some("  · T-0786: 최종 라운드 must_fix 1건 · pm-verified(PM 기계 확인 해소·reviewer 재투입 없음) 선언 — 발동 조건을 재검증할 수 없습니다(호출부 설정 누락)".into())
        );
    }

    #[test]
    fn review_ticket_disposition_problem_accepts_pm_verified_when_evidence_clears() {
        let entry = json(r#"{"resolution": {"kind": "pm-verified", "round_sequence": 1, "rounds": 1}, "rounds": [{"sequence": 1, "verdict": 1, "must_fix": 1}]}"#);
        assert_eq!(review_ticket_disposition_problem("T-0786", &entry, true, Some(&|| Ok(None))).unwrap(), None);
        // 남은 must-fix 가 없으면 처분을 보지 않는다. 손상 항목은 차단한다.
        assert_eq!(review_ticket_disposition_problem("T-1", &json(r#"{"rounds": [{"sequence": 1, "verdict": 0}]}"#), false, None).unwrap(), None);
        let corrupt = [
            ("[]", "리뷰 집계 티켓 항목 형식 오류(list) — 해석 불가"),
            (r#"{"rounds": "x"}"#, "`rounds` 형식 오류(str) — 라운드 이력 해석 불가"),
            (r#"{"rounds": [1]}"#, "`rounds` 에 매핑이 아닌 원소 — 라운드 이력 해석 불가"),
            (r#"{"rounds": [], "resolution": 3}"#, "`resolution` 형식 오류(int) — 처분 선언 해석 불가"),
        ];
        for (text, reason) in corrupt {
            assert_eq!(review_ticket_disposition_problem("T-1", &json(text), true, None).unwrap(), Some(format!("  · T-1: {reason} — 남은 must-fix 를 확인할 수 없어 차단합니다")));
        }
    }

    #[test]
    fn review_ticket_disposition_problem_surfaces_pm_verified_evidence_failure() {
        let entry = json(r#"{"resolution": {"kind": "pm-verified", "round_sequence": 1, "rounds": 1}, "rounds": [{"sequence": 1, "verdict": 1, "must_fix": 1}]}"#);
        let problem = review_ticket_disposition_problem("T-0786", &entry, true, Some(&|| Ok(Some("PM 판정 accepted 남은 것이 있습니다: F-001".into())))).unwrap();
        assert_eq!(problem, Some("  · T-0786: 최종 라운드 must_fix 1건 · pm-verified(PM 기계 확인 해소·reviewer 재투입 없음) 선언 — 발동 조건 재검증 실패: PM 판정 accepted 남은 것이 있습니다: F-001".into()));
        // 증거 확인의 엔진 오류는 그대로 올라간다.
        let failed = review_ticket_disposition_problem("T-0786", &entry, true, Some(&|| Err(EngineError::new("OSError", "x")))).unwrap_err();
        assert_eq!(failed.kind, "OSError");
    }

    #[test]
    fn pm_verified_is_the_only_current_resolution_and_revalidates_callback() {
        let entry = rejected_entry(r#"{"kind": "pm-verified", "round_sequence": 1, "rounds": 1}"#);
        assert_eq!(review_ticket_resolution(&entry).map(|d| d.kind), Some("pm-verified".into()));
        assert_eq!(review_ticket_disposition_problem("T-0610", &entry, true, Some(&|| Ok(None))).unwrap(), None);
        let problem = review_ticket_disposition_problem("T-0610", &entry, true, Some(&|| Ok(Some("accepted 남은 지적 F-001".into())))).unwrap().unwrap();
        assert!(problem.contains("발동 조건 재검증 실패"), "{problem}");
    }

    #[test]
    fn pm_verified_resolution_is_bound_to_the_latest_round() {
        let mut entry = rejected_entry(r#"{"kind": "pm-verified", "round_sequence": 1, "rounds": 1}"#);
        append_round_outcome(&mut entry, json(r#"{"sequence": 2, "verdict": 1, "must_fix": 1}"#)).unwrap();
        assert_eq!(review_ticket_round_binding(&entry), RoundBinding { round_sequence: Some(2), rounds: 2 });
        assert_eq!(
            review_ticket_disposition_problem("T-0610", &entry, true, Some(&|| Ok(None))).unwrap(),
            Some("  · T-0610: 최종 라운드 must_fix 1건 · pm-verified(PM 기계 확인 해소·reviewer 재투입 없음) 선언 이후 새 라운드가 기록됐습니다 (선언 시점 #1/1건 ≠ 현재 #2/2건) · 새 남은 지적으로 다시 선언하세요".into())
        );
        let null_bound = json(r#"{"rounds": [{"verdict": 1, "must_fix": 1}, {"verdict": 1, "must_fix": 1}], "resolution": {"kind": "pm-verified", "round_sequence": null, "rounds": 1}}"#);
        assert!(review_ticket_disposition_problem("T-1", &null_bound, true, Some(&|| Ok(None))).unwrap().unwrap().contains("(선언 시점 #None/1건 ≠ 현재 #None/2건)"));
    }

    #[test]
    fn an_expired_deadline_is_reclaimed_even_with_a_long_caller_timeout() {
        let entry = inflight_entry(Some(JValue::Str(ago(1))), &ago(30));
        assert_eq!(inflight_reservations(&entry, Some(3600 * 24), &now()).unwrap(), 0);
    }

    #[test]
    fn a_legacy_record_without_a_deadline_keeps_the_previous_rule() {
        let fresh = inflight_entry(None, &ago(5));
        let stale = inflight_entry(None, &ago(3600 + 60));
        assert_eq!(inflight_reservations(&fresh, Some(3600), &now()).unwrap(), 1);
        assert_eq!(inflight_reservations(&stale, Some(3600), &now()).unwrap(), 0);
        assert_eq!(inflight_reservations(&stale, None, &now()).unwrap(), 1);
        // 측정 `rr.inflight`: 지난 만료·남은 만료·옛 시작·새 시작·마감·빈 행·객체 아님 → 3.
        let mixed = json(r#"{"records": [{"deadline": "2000-01-01T00:00:00+00:00"}, {"deadline": "2999-01-01T00:00:00+00:00"}, {"started_at": "2000-01-01T00:00:00+00:00"}, {"started_at": "2999-01-01T00:00:00+00:00"}, {"finished_at": "x"}, {}, 5]}"#);
        assert_eq!(inflight_reservations(&mixed, Some(600), &now()).unwrap(), 3);
    }

    #[test]
    fn an_unreadable_deadline_is_counted_conservatively() {
        let entry = inflight_entry(Some(JValue::Int(12345)), &ago(5));
        assert_eq!(inflight_reservations(&entry, Some(3600), &now()).unwrap(), 1);
        let overflow = shift_seconds(crate::clock::SystemClock.now(), i64::MAX);
        assert!(overflow.is_err());
        assert_eq!(inflight_reservations(&entry, Some(i64::MAX), &now()).unwrap_err().kind, "OverflowError");
    }
}
