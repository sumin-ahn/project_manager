//! 하네스가 쓴 바깥 기록에서 컨텍스트 점유 토큰을 읽는다 (Python `.claude/ctx_guard.py` 의 `context_tokens_from_transcript`·
//! `_statusline_used_tokens`, `.codex/pm_orch_codex.py` 의 `rollout_context_tokens`).
//!
//! 기록이 없음(`NotFound`)·중간이 폴더 아님(`NotADirectory`)만 측정 없음(0)이고, 그 밖의 열기·읽기 실패는 엔진 오류다(Python 은 모든
//! `OSError` 를 0 으로 삼켰다, 다른 동작 D3). 하네스가 쓰는 중인 마지막 줄이 잘릴 수 있으므로 줄의 UTF-8·JSON 실패는 그 줄을
//! 건너뛴다(H8). 끝에서부터 정한 범위만 읽어 훅 한 번의 메모리·시간이 기록 크기와 무관하다.

use crate::fs::{is_absent, when_free, FsError};
use pm_core::exit::EngineError;
use pm_pycompat::pyfmt::{py_splitlines, py_strip};
use pm_pycompat::pyjson::{loads, py_repr_value, JValue};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// 대화 기록을 끝에서부터 읽는 단위.
pub const READ_CHUNK_BYTES: usize = 64 * 1024;
/// usage 를 찾은 뒤 압축 경계를 더 찾는 끝부분 범위.
pub const TAIL_WINDOW_BYTES: usize = 4 * 1024 * 1024;
/// rollout 꼬리 범위.
pub const ROLLOUT_TAIL_BYTES: u64 = 256 * 1024;
const BOUNDARY_TOKEN: &[u8] = b"\"compact_boundary\"";
const USAGE_KEYS: [&str; 3] = ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"];

/// 대화 기록 한 번 읽은 결과 — 점유 토큰, 그 요청의 모델, 마지막 압축 경계 uuid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptReading {
    pub tokens: i128,
    pub model: Option<String>,
    pub boundary: Option<String>,
}

impl TranscriptReading {
    const UNMEASURED: TranscriptReading = TranscriptReading { tokens: 0, model: None, boundary: None };
}

/// 열기 — 없음·중간이 폴더 아님은 None.
fn open_record(path: &Path) -> Result<Option<File>, EngineError> {
    match File::open(path) {
        Ok(file) => Ok(Some(file)),
        Err(error) if is_absent(&error) => Ok(None),
        Err(error) => Err(FsError::io(error, path).into()),
    }
}

/// 끝에서부터 `\n` 으로 나눈 줄(줄바꿈 뺌)을 차례로 넘긴다. `visit` 이 거짓을 돌려주면 멈춘다(Python `_reverse_lines`).
fn reverse_lines(file: &mut File, path: &Path, mut visit: impl FnMut(&[u8]) -> Result<bool, EngineError>) -> Result<(), EngineError> {
    let io = |error: std::io::Error| EngineError::from(FsError::io(error, path));
    let mut position = file.seek(SeekFrom::End(0)).map_err(io)?;
    let mut pieces: Vec<Vec<u8>> = Vec::new();
    let joined = |pieces: &Vec<Vec<u8>>| pieces.iter().rev().flatten().copied().collect::<Vec<u8>>();
    while position > 0 {
        let size = READ_CHUNK_BYTES.min(position as usize);
        position -= size as u64;
        file.seek(SeekFrom::Start(position)).map_err(io)?;
        let mut chunk = vec![0u8; size];
        file.read_exact(&mut chunk).map_err(io)?;
        let parts: Vec<&[u8]> = chunk.split(|byte| *byte == b'\n').collect();
        pieces.push(parts[parts.len() - 1].to_vec());
        if parts.len() == 1 {
            continue;
        }
        if !visit(&joined(&pieces))? {
            return Ok(());
        }
        for part in parts[1..parts.len() - 1].iter().rev() {
            if !visit(part)? {
                return Ok(());
            }
        }
        pieces = vec![parts[0].to_vec()];
    }
    visit(&joined(&pieces))?;
    Ok(())
}

/// 기록 한 줄의 JSON 객체(빈 줄·깨진 JSON·객체 아님은 None).
fn json_object(line: &str) -> Option<JValue> {
    let line = py_strip(line);
    if line.is_empty() {
        return None;
    }
    loads(line).ok().filter(|value| matches!(value, JValue::Obj(_)))
}

/// 수 하나의 토큰 값(Python `isinstance(val, (int, float)) and val == val` 뒤 `int(val)`). 무한대는 Python 과 같이 실패다.
fn token_value(value: &JValue) -> Result<Option<i128>, EngineError> {
    Ok(match value {
        JValue::Int(number) => Some(*number),
        JValue::Bool(flag) => Some(i128::from(*flag)),
        JValue::Float(number) if number.is_nan() => None,
        JValue::Float(number) if number.is_infinite() => {
            return Err(EngineError::new("범위 초과", "무한대는 정수로 바꿀 수 없다"));
        }
        JValue::Float(number) => Some(number.trunc() as i128),
        _ => None,
    })
}

/// `_usage_input_tokens` — 세 키의 합. 하나도 수가 아니면 None.
fn usage_input_tokens(usage: &JValue) -> Result<Option<i128>, EngineError> {
    if !matches!(usage, JValue::Obj(_)) {
        return Ok(None);
    }
    let mut total: Option<i128> = None;
    for key in USAGE_KEYS {
        if let Some(value) = usage.get(key) {
            if let Some(count) = token_value(value)? {
                total = Some(total.unwrap_or(0).saturating_add(count));
            }
        }
    }
    Ok(total)
}

/// `_usage_tokens_and_model` — usage 합이 양수면 (합, 모델).
fn usage_tokens_and_model(entry: &JValue) -> Result<(i128, Option<String>), EngineError> {
    let message = entry.get("message").filter(|value| matches!(value, JValue::Obj(_)));
    let Some(usage) = message.and_then(|message| message.get("usage")) else { return Ok((0, None)) };
    match usage_input_tokens(usage)? {
        Some(tokens) if tokens > 0 => Ok((tokens, message.and_then(|message| message.get("model")).and_then(JValue::as_str).map(str::to_string))),
        _ => Ok((0, None)),
    }
}

fn is_compact_boundary(entry: &JValue) -> bool {
    entry.get("type").and_then(JValue::as_str) == Some("system") && entry.get("subtype").and_then(JValue::as_str) == Some("compact_boundary")
}

/// 경계 항목의 uuid(없거나 빈 글이면 형식이 바뀐 것 — `ValueError`).
fn boundary_uuid(entry: &JValue) -> Result<String, EngineError> {
    match entry.get("uuid").and_then(JValue::as_str).filter(|uuid| !uuid.is_empty()) {
        Some(uuid) => Ok(uuid.to_string()),
        None => {
            let timestamp = entry.get("timestamp").map_or_else(|| "None".to_string(), py_repr_value);
            Err(EngineError::new("값 오류", format!("compact 경계 항목에 uuid 가 없음(timestamp={timestamp})")))
        }
    }
}

/// `context_tokens_from_transcript` — 마지막 압축 경계 뒤 가장 최근 usage 의 입력 토큰합과 모델, 마지막 경계 uuid.
pub fn claude_transcript_reading(path: &Path) -> Result<TranscriptReading, EngineError> {
    let Some(mut file) = open_record(path)? else { return Ok(TranscriptReading::UNMEASURED) };
    let mut reading = TranscriptReading::UNMEASURED;
    let mut measured = false;
    let mut scanned = 0usize;
    let mut boundary: Option<String> = None;
    reverse_lines(&mut file, path, |raw| {
        scanned += raw.len() + 1;
        if !measured || raw.windows(BOUNDARY_TOKEN.len()).any(|window| window == BOUNDARY_TOKEN) {
            let decoded = std::str::from_utf8(raw).ok();
            for line in decoded.map(|text| py_splitlines(text, false)).unwrap_or_default().into_iter().rev() {
                let Some(entry) = json_object(line) else { continue };
                if is_compact_boundary(&entry) {
                    boundary = Some(boundary_uuid(&entry)?);
                    return Ok(false);
                }
                if !measured {
                    let (tokens, model) = usage_tokens_and_model(&entry)?;
                    reading.tokens = tokens;
                    reading.model = model;
                    measured = tokens > 0;
                }
            }
        }
        Ok(!(measured && scanned >= TAIL_WINDOW_BYTES))
    })?;
    reading.boundary = boundary;
    Ok(reading)
}

/// 대화 기록의 지금 길이(바이트). 새 대화의 첫 글이 들어온 때에는 파일이 아직 없고, 그때는 0 이다.
pub fn transcript_length(path: &Path) -> Result<u64, EngineError> {
    match when_free(|| std::fs::metadata(path)) {
        Ok(metadata) => Ok(metadata.len()),
        Err(error) if is_absent(&error) => Ok(0),
        Err(error) => Err(FsError::io(error, path).into()),
    }
}

/// Claude 대화 기록의 사용자 줄에서 모델이 받은 글. 도구 결과만 든 줄은 빈 글이다.
fn user_text(entry: &JValue) -> Option<String> {
    if entry.get("type").and_then(JValue::as_str) != Some("user") {
        return None;
    }
    let field = |block: &JValue, key: &str| block.get(key).and_then(JValue::as_str).map(str::to_string);
    match entry.get("message")?.get("content")? {
        JValue::Arr(blocks) => {
            let texts: Vec<String> = blocks.iter().filter(|block| field(block, "type").as_deref() == Some("text")).filter_map(|block| field(block, "text")).collect();
            Some(texts.join("\n"))
        }
        content => content.as_str().map(str::to_string),
    }
}

/// Claude 대화 기록의 `from` 바이트 뒤에서 글이 `wanted` 에 맞는 첫 사용자 줄을 사람이 적었는가. 그런 줄이 없으면 None 이다. 다른 세션의 메시지,
/// 예약 작업, 이어 하기로 넣은 글은 입력 훅에서는 사람의 글과 같고 이 줄의 `origin` 만 다르다.
pub fn typed_by_a_person(path: &Path, from: u64, wanted: impl Fn(&str) -> bool) -> Result<Option<bool>, EngineError> {
    let io = |error: std::io::Error| EngineError::from(FsError::io(error, path));
    let Some(mut file) = open_record(path)? else { return Ok(None) };
    file.seek(SeekFrom::Start(from)).map_err(io)?;
    let mut lines = BufReader::new(file);
    let mut raw = Vec::new();
    while lines.read_until(b'\n', &mut raw).map_err(io)? > 0 {
        if let Some(entry) = std::str::from_utf8(&raw).ok().and_then(json_object).filter(|entry| user_text(entry).is_some_and(|text| wanted(&text))) {
            let origin = entry.get("origin").and_then(|origin| origin.get("kind")).and_then(JValue::as_str);
            return Ok(Some(origin == Some("human") && entry.get("isMeta") != Some(&JValue::Bool(true))));
        }
        raw.clear();
    }
    Ok(None)
}

/// Codex 대화 기록에서 이 턴을 시작한 것(`user`, `queue`, `exec`). 턴의 시작 줄은 입력 훅이 돌 때 이미 적혀 있다. 줄이 없으면 None 이다.
pub fn codex_turn_trigger(path: &Path, turn: &str) -> Result<Option<String>, EngineError> {
    let Some(mut file) = open_record(path)? else { return Ok(None) };
    let mut found = None;
    reverse_lines(&mut file, path, |raw| {
        let entry = std::str::from_utf8(raw).ok().filter(|line| line.contains("task_started")).and_then(json_object);
        let started = entry.as_ref().and_then(|entry| entry.get("payload")).filter(|payload| {
            let text = |key: &str| payload.get(key).and_then(JValue::as_str);
            text("type") == Some("task_started") && text("turn_id") == Some(turn)
        });
        if let Some(started) = started {
            found = Some(started.get("turn_attribution").and_then(|from| from.get("turn_trigger")).and_then(JValue::as_str).unwrap_or_default().to_string());
        }
        Ok(found.is_none())
    })?;
    Ok(found)
}

/// rollout 한 줄이 token_count 면 `info.last_token_usage.input_tokens`(음수·불·정수 아님은 None).
fn rollout_input_tokens(raw: &[u8]) -> Option<i128> {
    let text = std::str::from_utf8(raw).ok()?;
    if py_strip(text).is_empty() {
        return None;
    }
    let event = loads(text).ok().filter(|value| matches!(value, JValue::Obj(_)))?;
    let token_event = event.get("payload").filter(|value| matches!(value, JValue::Obj(_))).unwrap_or(&event);
    if token_event.get("type").and_then(JValue::as_str) != Some("token_count") {
        return None;
    }
    match token_event.get("info")?.get("last_token_usage")?.get("input_tokens")? {
        JValue::Int(count) if *count >= 0 => Some(*count),
        _ => None,
    }
}

/// `rollout_context_tokens` — rollout 꼬리의 마지막 token_count 점유 토큰. 경로가 비었거나 없으면 0.
pub fn codex_rollout_tokens(path: &str) -> Result<i128, EngineError> {
    if py_strip(path).is_empty() {
        return Ok(0);
    }
    let path = Path::new(path);
    let Some(mut file) = open_record(path)? else { return Ok(0) };
    let io = |error: std::io::Error| EngineError::from(FsError::io(error, path));
    let size = file.seek(SeekFrom::End(0)).map_err(io)?;
    let start = size.saturating_sub(ROLLOUT_TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).map_err(io)?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).map_err(io)?;
    let lines: Vec<&[u8]> = tail.split(|byte| *byte == b'\n').collect();
    // 꼬리의 첫 줄은 잘려 있어 JSON 이 아니다.
    let whole = if start > 0 { &lines[1..] } else { &lines[..] };
    Ok(whole.iter().rev().find_map(|line| rollout_input_tokens(line)).unwrap_or(0))
}

/// `_statusline_used_tokens` — 상태줄 입력 `context_window.current_usage` 의 세 키 합(없음·객체 아님은 0, 음수는 0).
pub fn statusline_tokens(window: &JValue) -> Result<i128, EngineError> {
    let usage = match window.get("current_usage") {
        Some(value) if pm_pycompat::pyjson::py_truthy(value) => value,
        _ => return Ok(0),
    };
    Ok(usage_input_tokens(usage)?.unwrap_or(0).max(0))
}
