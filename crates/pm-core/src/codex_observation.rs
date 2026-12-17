//! Codex 위임 관측 줄의 짝 맞추기와 lint 한 줄 (Python `infra/codex_observation.scan_codex_observation_misses` 의 판정,
//! `app/ticket_lint.lint_codex_delegate_observations` 의 글).
//!
//! 같은 세션의 허용된 생성(`PreToolUse` + `decision_allow`) 수를 세어 두고, `SubagentStart` 마다 하나씩 쓴다. 쓸 것이 없거나
//! 이름(세션·턴·에이전트)이 비면 놓친 줄이다. 같은 이름의 `SubagentStart` 는 한 번만 본다. 줄은 지우거나 표시하지 않는다.
//!
//! 쓰는 쪽의 줄 만들기(Python `infra/codex_observation._append_codex_observation` 의 줄, `_bounded_observation_text`,
//! `domain/codex_envelope._codex_spawn_role`)와 한도 상수도 여기에 둔다(R7-03). 파일 쓰기·돌리기·줄이기는 pm-infra 다.

use crate::delegate_channel_rules::{CODEX_CORRELATION_FIELDS, CODEX_ROLE_INPUT_FIELD};
use crate::lint_report::LintFinding;
use pm_pycompat::pyfmt::py_strip;
use pm_pycompat::pyjson::{dumps, loads, py_str_or_empty, JValue, JsonError, JsonErrorKind, JsonLayout};
use std::collections::{HashMap, HashSet};

pub const KIND_MATCHER_MISS: &str = "codex-delegate-matcher-miss";
const LABEL: &str = "Codex SubagentStart";
const EVENT_KEY: &str = "hook_event_name";
const STATUS_KEY: &str = "status";
const SESSION_KEY: &str = "session_id";
const SPAWN_EVENT: &str = "PreToolUse";
const SPAWN_ALLOWED: &str = "decision_allow";
const START_EVENT: &str = "SubagentStart";
/// 보이는 이름 수.
const SHOWN_IDENTITIES: usize = 3;
/// 비어 있는 필드의 표시.
const MISSING_FIELD: &str = "?";

/// `_codex_observation_identity` — 세 필드(글이면 다듬고, 아니면 빈 값)가 모두 비지 않을 때만 이름.
fn identity(entry: &JValue) -> Option<[String; 3]> {
    let values = CODEX_CORRELATION_FIELDS.map(|field| match entry.get(field) {
        Some(JValue::Str(text)) => py_strip(text).to_string(),
        _ => String::new(),
    });
    values.iter().all(|value| !value.is_empty()).then_some(values)
}

/// Rust 판만 읽지 못하는 관측 줄(겹침 상한 초과, 짝 없는 대리 코드) — `file` 은 받은 목록의 차례, `line` 은 1 부터.
#[derive(Clone, Debug, PartialEq)]
pub struct UnreadableLine {
    pub file: usize,
    pub line: usize,
    pub error: JsonError,
}

/// 파일마다 줄 목록(읽는 순서)에서 짝 없는 `SubagentStart` 줄. JSON 이 아닌 줄(Python 도 거부)과 객체가 아닌 줄은 건너뛴다.
/// Python 이 읽는 줄을 Rust 가 읽지 못하면(`TooDeep`, `LoneSurrogate`) 건너뛰지 않고 그 줄로 끝낸다(다른 동작 14).
pub fn observation_misses(files: &[Vec<String>]) -> Result<Vec<JValue>, UnreadableLine> {
    let mut available: HashMap<String, u64> = HashMap::new();
    let mut seen: HashSet<[String; 3]> = HashSet::new();
    let mut misses = Vec::new();
    let lines = files.iter().enumerate().flat_map(|(file, lines)| lines.iter().enumerate().map(move |(at, line)| (file, at + 1, line)));
    for (file, line_number, line) in lines {
        let entry = match loads(line) {
            Ok(entry) => entry,
            Err(error) if error.kind == JsonErrorKind::Invalid => continue,
            Err(error) => return Err(UnreadableLine { file, line: line_number, error }),
        };
        if !matches!(entry, JValue::Obj(_)) {
            continue;
        }
        let event = entry.get(EVENT_KEY).and_then(JValue::as_str);
        if event == Some(SPAWN_EVENT) && entry.get(STATUS_KEY).and_then(JValue::as_str) == Some(SPAWN_ALLOWED) {
            if let Some(JValue::Str(session)) = entry.get(SESSION_KEY) {
                let session = py_strip(session);
                if !session.is_empty() {
                    *available.entry(session.to_string()).or_default() += 1;
                }
            }
        } else if event == Some(START_EVENT) {
            let name = identity(&entry);
            if let Some(name) = &name {
                if !seen.insert(name.clone()) {
                    continue;
                }
            }
            match name.and_then(|name| available.get_mut(&name[0]).filter(|count| **count > 0)) {
                Some(count) => *count -= 1,
                None => misses.push(entry),
            }
        }
    }
    Ok(misses)
}

/// `lint_codex_delegate_observations` — 놓친 줄이 있으면 한 건. 이름은 처음 나온 순서로 중복 없이 앞 3개와 나머지 수.
pub fn matcher_miss_finding(misses: &[JValue]) -> Option<LintFinding> {
    if misses.is_empty() {
        return None;
    }
    let mut identities: Vec<String> = Vec::new();
    for entry in misses {
        let shown = CODEX_CORRELATION_FIELDS
            .map(|field| {
                let text = py_str_or_empty(entry.get(field));
                if text.is_empty() { MISSING_FIELD.to_string() } else { text }
            })
            .join("/");
        if !identities.contains(&shown) {
            identities.push(shown);
        }
    }
    let sample = identities.iter().take(SHOWN_IDENTITIES).cloned().collect::<Vec<_>>().join(", ");
    let remainder = identities.len().saturating_sub(SHOWN_IDENTITIES);
    let suffix = if remainder > 0 { format!(" 외 {remainder}개 identity") } else { String::new() };
    Some(LintFinding::new(
        LABEL,
        KIND_MATCHER_MISS,
        format!(
            "일치하는 PreToolUse 처리 기록이 없는 SubagentStart {}건 — spawn matcher drift 또는 가드가 실행되지 않았을 가능성({sample}{suffix}). append-only 관측은 소비하지 않았으며 native spawn은 사후 관측만 한다.",
            misses.len()
        ),
    ))
}

// ── 쓰는 쪽의 줄 (R7-03) ─────────────────────────────────────────────

/// 본 관측 파일 한 개의 바이트 한도(256 KiB). 덧붙일 줄로 이 값을 넘으면 먼저 본 파일을 돌린다.
pub const SEGMENT_MAX_BYTES: u64 = 262_144;
/// 남기는 관측 파일 수(본 파일 포함). 크기 합 한도는 `SEGMENT_MAX_BYTES × SEGMENT_MAX_FILES` 다.
pub const SEGMENT_MAX_FILES: usize = 4;
/// SubagentStart 관측 줄의 사유.
pub const SUBAGENT_START_REASON: &str = "[delegate-channel/record] SubagentStart 관측 기록 — PreToolUse 대조는 board.py lint의 멱등 스캔이 수행";
const OBSERVED_STATUS: &str = "observed";
const DECISION_STATUS_PREFIX: &str = "decision_";
const TOOL_INPUT_KEY: &str = "tool_input";
const TRUNCATION_MARK: char = '…';
/// 칸마다 남기는 글자 수 상한.
const STATUS_LIMIT: usize = 128;
const REASON_LIMIT: usize = 4096;
const IDENTITY_LIMIT: usize = 512;
const ROLE_LIMIT: usize = 256;

/// 관측 줄 하나의 사건: PreToolUse 판정(판정 글과 사유)이나 SubagentStart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObservedEvent<'a> {
    PreToolUse { verdict: &'a str, reason: &'a str },
    SubagentStart,
}

/// `_bounded_observation_text` — 글이 아니면 빈 글, 다듬고, 글자 수가 한도보다 크면 앞 (한도 − 1)글자와 `…`.
pub fn bounded_observation_text(value: Option<&str>, limit: usize) -> String {
    let text = py_strip(value.unwrap_or(""));
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut kept: String = text.chars().take(limit.saturating_sub(1)).collect();
    kept.push(TRUNCATION_MARK);
    kept
}

/// `_codex_spawn_role` — `tool_input` 이 객체이고 `agent_type` 이 글이면 다듬은 그 글, 아니면 빈 글.
pub fn codex_spawn_role(payload: &JValue) -> String {
    match payload.get(TOOL_INPUT_KEY).and_then(|input| input.get(CODEX_ROLE_INPUT_FIELD)) {
        Some(JValue::Str(name)) => py_strip(name).to_string(),
        _ => String::new(),
    }
}

/// 관측 줄 하나(끝 `\n` 포함). 칸 차례는 `recorded_at, hook_event_name, status, reason, session_id, turn_id, agent_id, role`,
/// 구분자 `,`·`:`, 글자 그대로다. 역할 칸은 PreToolUse 에만 채운다.
pub fn observation_line(recorded_at: &str, event: &ObservedEvent, payload: &JValue) -> String {
    let (event_name, status, reason, role) = match event {
        ObservedEvent::PreToolUse { verdict, reason } => (SPAWN_EVENT, format!("{DECISION_STATUS_PREFIX}{verdict}"), *reason, codex_spawn_role(payload)),
        ObservedEvent::SubagentStart => (START_EVENT, OBSERVED_STATUS.to_string(), SUBAGENT_START_REASON, String::new()),
    };
    let field = |key: &str| bounded_observation_text(payload.get(key).and_then(JValue::as_str), IDENTITY_LIMIT);
    let entry = JValue::Obj(vec![
        ("recorded_at".into(), JValue::Str(recorded_at.into())),
        (EVENT_KEY.into(), JValue::Str(event_name.into())),
        (STATUS_KEY.into(), JValue::Str(bounded_observation_text(Some(&status), STATUS_LIMIT))),
        ("reason".into(), JValue::Str(bounded_observation_text(Some(reason), REASON_LIMIT))),
        (SESSION_KEY.into(), JValue::Str(field(SESSION_KEY))),
        ("turn_id".into(), JValue::Str(field("turn_id"))),
        ("agent_id".into(), JValue::Str(field("agent_id"))),
        ("role".into(), JValue::Str(bounded_observation_text(Some(&role), ROLE_LIMIT))),
    ]);
    format!("{}\n", dumps(&entry, JsonLayout::Compact))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nested(depth: usize, event: &str) -> String {
        format!(r#"{{"hook_event_name":"{event}","status":"decision_allow","session_id":"s","turn_id":"t","agent_id":"a","x":{}{}}}"#, "[".repeat(depth), "]".repeat(depth))
    }

    /// JSON 이 아닌 줄(Python 도 거부)만 건너뛰고, Python 이 읽는 줄을 Rust 가 읽지 못하면 그 파일 차례와 줄 번호로 끝낸다.
    /// 건너뛰면 결과가 양쪽으로 갈린다(겹침 200 `SubagentStart` 한 줄: Python 1건, 짝 `PreToolUse` 가 깊으면 Python 0건).
    #[test]
    fn only_invalid_lines_are_skipped() {
        let start = r#"{"hook_event_name":"SubagentStart","session_id":"s","turn_id":"t","agent_id":"a"}"#.to_string();
        assert_eq!(observation_misses(&[vec!["not json".into(), start.clone()]]).unwrap().len(), 1);
        let deep = observation_misses(&[vec![], vec!["x".into(), nested(200, START_EVENT)]]).unwrap_err();
        assert_eq!((deep.file, deep.line, deep.error.kind), (1, 2, JsonErrorKind::TooDeep));
        let deep_spawn = observation_misses(&[vec![nested(200, SPAWN_EVENT), start]]).unwrap_err();
        assert_eq!((deep_spawn.file, deep_spawn.line), (0, 1));
        let surrogate = observation_misses(&[vec![r#"{"hook_event_name":"SubagentStart","session_id":"\ud800"}"#.into()]]).unwrap_err();
        assert_eq!(surrogate.error.kind, JsonErrorKind::LoneSurrogate);
    }

    /// 칸 차례·구분자·자르기(한도 초과에서만)·글 아닌 칸은 빈 글·역할 칸은 PreToolUse 에만.
    #[test]
    fn observation_line_fields() {
        let payload = loads(&format!(
            r#"{{"session_id":"  s  ","turn_id":"{}","agent_id":5,"tool_input":{{"agent_type":" developer "}}}}"#,
            "t".repeat(600)
        ))
        .unwrap();
        let line = observation_line("T", &ObservedEvent::PreToolUse { verdict: "allow", reason: " 사유 " }, &payload);
        assert_eq!(
            line,
            format!(
                r#"{{"recorded_at":"T","hook_event_name":"PreToolUse","status":"decision_allow","reason":"사유","session_id":"s","turn_id":"{}…","agent_id":"","role":"developer"}}"#,
                "t".repeat(511)
            ) + "\n"
        );
        let start = observation_line("T", &ObservedEvent::SubagentStart, &payload);
        assert!(start.contains(r#""status":"observed","reason":"[delegate-channel/record] SubagentStart 관측 기록 — PreToolUse 대조는 board.py lint의 멱등 스캔이 수행""#));
        assert!(start.ends_with("\"agent_id\":\"\",\"role\":\"\"}\n"), "{start}");
        assert_eq!(bounded_observation_text(Some(&"가".repeat(512)), 512), "가".repeat(512), "한도와 같으면 자르지 않음");
        assert_eq!(bounded_observation_text(Some(&"가".repeat(513)), 512), format!("{}…", "가".repeat(511)));
        assert_eq!(bounded_observation_text(None, 4), "");
    }

    /// 역할 칸: `tool_input` 이 객체이고 `agent_type` 이 글일 때만.
    #[test]
    fn spawn_role_reads_agent_type_only() {
        let role = |text: &str| codex_spawn_role(&loads(text).unwrap());
        assert_eq!(role(r#"{"tool_input":{"agent_type":" architect "}}"#), "architect");
        assert_eq!(role(r#"{"tool_input":{"agent_type":7}}"#), "");
        assert_eq!(role(r#"{"tool_input":"developer"}"#), "");
        assert_eq!(role(r#"{"agent_type":"developer"}"#), "");
    }
}
