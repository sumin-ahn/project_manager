//! Codex 위임 관측 줄의 짝 맞추기와 lint 한 줄 (Python `infra/codex_observation.scan_codex_observation_misses` 의 판정,
//! `app/ticket_lint.lint_codex_delegate_observations` 의 글).
//!
//! 같은 세션의 허용된 생성(`PreToolUse` + `decision_allow`) 수를 세어 두고, `SubagentStart` 마다 하나씩 쓴다. 쓸 것이 없거나
//! 이름(세션·턴·에이전트)이 비면 놓친 줄이다. 같은 이름의 `SubagentStart` 는 한 번만 본다. 줄은 지우거나 표시하지 않는다.

use crate::delegate_channel_rules::CODEX_CORRELATION_FIELDS;
use crate::lint_report::LintFinding;
use pm_pycompat::pyfmt::py_strip;
use pm_pycompat::pyjson::{loads, py_str_or_empty, JValue};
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

/// 파일마다 줄 목록(읽는 순서)에서 짝 없는 `SubagentStart` 줄. JSON 이 아니거나 객체가 아닌 줄은 건너뛴다(깊이 상한을 넘는
/// 줄도 같다).
pub fn observation_misses(files: &[Vec<String>]) -> Vec<JValue> {
    let mut available: HashMap<String, u64> = HashMap::new();
    let mut seen: HashSet<[String; 3]> = HashSet::new();
    let mut misses = Vec::new();
    for line in files.iter().flatten() {
        let Ok(entry) = loads(line) else { continue };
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
    misses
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
