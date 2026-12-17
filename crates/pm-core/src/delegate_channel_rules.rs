//! 위임 채널 판정이 쓰는 이름과 카드 model 값 규칙 (Python `domain/delegate_channel_rules.py` 의 R4-01 몫).
//!
//! 판정 표(`app/delegate_channel.py::decide`)와 훅 응답 꼴(`_result`)은 R4-10 이 옮긴다. 같은 값 상수 넷(`DELEGATE_ROLES`,
//! `DELEGATE_TIERS`, `_DELEGATE_SWITCH_KEY`, `_REVIEW_ROLE`)은 두지 않고 `conf_schema::ROLE_CHOICES`,
//! `delegate_run_rules::{TIER_CHOICES, DELEGATE_ENABLED_KEY}`, `review::INTERNAL_REVIEW_ROLE` 를 쓴다.

use crate::conf_schema::get;
use crate::exit::EngineError;
use crate::platform::Os;
use crate::shell_render::render_shell_token;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use pm_pycompat::pyyaml::{safe_load, LoadError, Value};
use regex::Regex;
use std::sync::OnceLock;

/// hard 티어 developer 카드의 에이전트 이름.
pub const HARD_TIER_AGENT_NAME: &str = "developer-hard";
/// 사람이 채워 넣을 자리(`_WORKTREE_PLACEHOLDER`, `_TICKET_PLACEHOLDER`, `_CLUSTER_PLACEHOLDER`).
pub const WORKTREE_PLACEHOLDER: &str = "<worktree>";
pub const TICKET_PLACEHOLDER: &str = "<T-NNNN>";
pub const CLUSTER_PLACEHOLDER: &str = "C-<ticket-group>";
/// `_CODEX_PROMPT_DIR` — codex 위임 프롬프트 파일 폴더(POSIX 표기).
pub const CODEX_PROMPT_DIR: &str = ".project_manager/.local/delegate";
/// Codex `SubagentStart` 관측의 이름 필드(세션·턴·에이전트, `CODEX_CORRELATION_FIELDS`).
pub const CODEX_CORRELATION_FIELDS: [&str; 3] = ["session_id", "turn_id", "agent_id"];

const DELEGATE_KEY_PREFIX: &str = "delegate.";
const HARD_TIER: &str = "hard";
const HARD_KEY_SEGMENT: &str = ".hard";
const MAPPING_FIELDS: [&str; 2] = ["harness", "model"];
const MODEL_KEY: &str = "model";

/// `_mapping_is_unset(role, tier, conf)` — `delegate.<role>[.hard].{harness,model}` 두 값이 모두 비었는가(Python strip 기준).
pub fn mapping_is_unset(role: &str, tier: &str, conf: &[(String, String)]) -> bool {
    let key = format!("{DELEGATE_KEY_PREFIX}{role}{}", if tier == HARD_TIER { HARD_KEY_SEGMENT } else { "" });
    !MAPPING_FIELDS.iter().any(|field| !py_strip(get(conf, &format!("{key}.{field}")).unwrap_or("")).is_empty())
}

/// `_FRONTMATTER_MODEL_RE` (`^model\s*:\s*(.*)$`). `\s` 는 regex crate 의 표(공통 규칙, D7).
fn frontmatter_model_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^model\s*:\s*(.*)$").expect("model 줄 정규식"))
}

/// `_FRONTMATTER_MODEL_RE.fullmatch(line).group(1)` — 카드 머리말 한 줄이 `model:` 줄이면 값 자리.
pub fn frontmatter_model_value(line: &str) -> Option<&str> {
    frontmatter_model_re().captures(line).and_then(|captures| captures.get(1)).map(|value| value.as_str())
}

/// `_frontmatter_model_scalar` 의 실패: YAML 읽기 오류(Python 예외 이름은 `LoadError::kind`)와 값 오류(`ValueError`).
#[derive(Clone, Debug, PartialEq)]
pub enum ModelScalarError {
    Yaml(LoadError),
    Value(&'static str),
}

impl ModelScalarError {
    /// Python 예외 이름.
    pub fn type_name(&self) -> &'static str {
        match self {
            ModelScalarError::Yaml(error) => error.kind,
            ModelScalarError::Value(_) => "ValueError",
        }
    }
}

impl std::fmt::Display for ModelScalarError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ModelScalarError::Yaml(error) => error.fmt(f),
            ModelScalarError::Value(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ModelScalarError {}

const MODEL_NOT_ONE_MAPPING: &str = "model frontmatter 파싱 결과가 mapping 하나가 아님";
const MODEL_EMPTY: &str = "model 값이 비어 있음";
const MODEL_NOT_STRING: &str = "model 값이 string scalar가 아님";

/// `_frontmatter_model_scalar(value)` — `model: <값>` 한 줄을 YAML 로 읽어 다듬은 글 값.
pub fn frontmatter_model_scalar(value: &str) -> Result<String, ModelScalarError> {
    let parsed = safe_load(&format!("{MODEL_KEY}: {value}\n")).map_err(ModelScalarError::Yaml)?;
    let candidate = match &parsed {
        Value::Map(entries) if entries.len() == 1 && entries[0].0 == Value::Str(MODEL_KEY.to_string()) => &entries[0].1,
        _ => return Err(ModelScalarError::Value(MODEL_NOT_ONE_MAPPING)),
    };
    let text = match candidate {
        Value::Null => return Err(ModelScalarError::Value(MODEL_EMPTY)),
        Value::Str(text) => py_strip(text),
        _ => return Err(ModelScalarError::Value(MODEL_NOT_STRING)),
    };
    if text.is_empty() {
        return Err(ModelScalarError::Value(MODEL_EMPTY));
    }
    Ok(text.to_string())
}

/// `_is_unrendered_model_token` — 다듬은 값이 `{{[A-Z][A-Z0-9_]*}}` 전체인가(렌더되지 않은 토큰).
pub fn is_unrendered_model_token(value: &str) -> bool {
    let Some(name) = py_strip(value).strip_prefix("{{").and_then(|rest| rest.strip_suffix("}}")) else { return false };
    let mut chars = name.chars();
    chars.next().is_some_and(|first| first.is_ascii_uppercase()) && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

// ── 판정 결과 (R4-10: Python `_result` 와 `decide` 의 행) ─────────────────────

/// `decide` 가 멈춘 행. 0.5 스위치 꺼짐, 2 매핑 미설정, 3 설정 오류, 4 같은 하네스(카드 경고 있음·없음), 5 다른 하네스.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelRow {
    SwitchOff,
    MappingUnset,
    ConfigError,
    NativeMatch,
    NativeCardWarning,
    Cross,
}

/// 판정 한 건(Python `_result` 의 `{"verdict", "reason", "harness", "model"}`). 판정 글(`verdict`)은 행에서 나온다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelDecision {
    pub row: ChannelRow,
    pub reason: String,
    pub harness: String,
    pub model: String,
}

const VERDICT_ALLOW: &str = "allow";
const VERDICT_DENY: &str = "deny";

impl ChannelDecision {
    /// 훅 응답 칸의 글: SwitchOff·ConfigError·Cross 는 "deny", 그 밖은 "allow".
    pub fn verdict(&self) -> &'static str {
        match self.row {
            ChannelRow::SwitchOff | ChannelRow::ConfigError | ChannelRow::Cross => VERDICT_DENY,
            ChannelRow::MappingUnset | ChannelRow::NativeMatch | ChannelRow::NativeCardWarning => VERDICT_ALLOW,
        }
    }
}

// ── 훅 입력의 에이전트 이름과 해결 방법의 cwd (R7-03: Python `normalize_agent_name`·`_materialize_cwd`) ─────

/// Codex spawn 입력에서 사용자 에이전트 이름이 든 칸(multi-agent v1·v2 모두 `tool_input.agent_type`).
pub const CODEX_ROLE_INPUT_FIELD: &str = "agent_type";
/// 에이전트 이름표(세 하네스 같음, Python `AGENT_NAME_PROFILES`): (이름, 역할, 등급).
pub const AGENT_NAMES: [(&str, &str, &str); 5] = [
    ("developer", "developer", NORMAL_TIER),
    ("code-reviewer", "code-reviewer", NORMAL_TIER),
    ("researcher", "researcher", NORMAL_TIER),
    ("architect", "architect", NORMAL_TIER),
    (HARD_TIER_AGENT_NAME, "developer", HARD_TIER),
];
/// 이름표를 쓰는 하네스(Python `AGENT_NAME_PROFILES` 의 키).
const AGENT_NAME_HARNESSES: [&str; 3] = ["claude", "opencode", "codex"];
const NORMAL_TIER: &str = "normal";
const DEVELOPER_ROLE: &str = "developer";

/// `normalize_agent_name(agent_name, self_harness, tier)` — 하네스의 에이전트 이름을 (역할, 등급)으로. `Ok(None)` 은 프레임워크
/// 역할이 아님(하네스가 셋 밖이어도 None)이다. 명시 등급이 그 이름의 등급이 아니면 `ValueError`.
pub fn normalize_agent_name(
    agent_name: &str,
    self_harness: &str,
    tier: Option<&str>,
) -> Result<Option<(&'static str, &'static str)>, EngineError> {
    let name = py_strip(agent_name);
    let harness = py_strip(self_harness).to_lowercase();
    if !AGENT_NAME_HARNESSES.contains(&harness.as_str()) {
        return Ok(None);
    }
    let Some(&(_, role, encoded_tier)) = AGENT_NAMES.iter().find(|(label, _, _)| *label == name) else { return Ok(None) };
    let Some(tier) = tier else { return Ok(Some((role, encoded_tier))) };
    let explicit = py_strip(tier).to_lowercase();
    let (explicit_tier, known) = match explicit.as_str() {
        NORMAL_TIER => (NORMAL_TIER, true),
        HARD_TIER => (HARD_TIER, true),
        _ => ("", false),
    };
    if !known || (encoded_tier != NORMAL_TIER && explicit_tier != encoded_tier) || (explicit_tier == HARD_TIER && role != DEVELOPER_ROLE) {
        return Err(EngineError::new("ValueError", format!("에이전트 {} 의 티어가 아니다: {}", py_repr_str(name), py_repr_str(tier))));
    }
    Ok(Some((role, explicit_tier)))
}

/// `_materialize_cwd` — 사유의 `<worktree>` 를 다듬은 cwd 의 셸 표기(`render_shell_token(os, …)`)로 모두 바꾼다. cwd 가 없거나
/// 다듬어 비면, 또는 사유에 자리표시자가 없으면 그대로다.
pub fn materialize_cwd(os: Os, reason: &str, cwd: Option<&str>) -> String {
    let Some(cwd) = cwd.map(py_strip).filter(|cwd| !cwd.is_empty()) else { return reason.to_string() };
    if !reason.contains(WORKTREE_PLACEHOLDER) {
        return reason.to_string();
    }
    reason.replace(WORKTREE_PLACEHOLDER, &render_shell_token(os, cwd))
}

/// 프레임워크 역할이 아닌 에이전트의 허용 사유(기록 행). 두 값은 받은 원문 그대로 적는다.
pub fn not_role_reason(self_harness: &str, agent_name: &str) -> String {
    format!("[delegate-channel/record] 프레임워크 역할이 아닌 에이전트({self_harness}/{agent_name}) — 판정 대상 아님")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `test_agent_name_role_tier_normalization` — 이름표(세 하네스 같음), 다듬기, 하네스 대소문자, 명시 등급의 허용·거절.
    #[test]
    fn agent_name_normalization_table() {
        for harness in ["claude", "codex", "opencode", " OpenCode "] {
            assert_eq!(normalize_agent_name(" developer ", harness, None).unwrap(), Some(("developer", "normal")));
            assert_eq!(normalize_agent_name("developer-hard", harness, None).unwrap(), Some(("developer", "hard")));
            assert_eq!(normalize_agent_name("code-reviewer", harness, None).unwrap(), Some(("code-reviewer", "normal")));
        }
        assert_eq!(normalize_agent_name("developer", "gemini", None).unwrap(), None, "모르는 하네스는 역할 아님");
        assert_eq!(normalize_agent_name("developer", "gemini", Some("bogus")).unwrap(), None);
        assert_eq!(normalize_agent_name("general-purpose", "claude", Some("bogus")).unwrap(), None, "모르는 이름은 등급과 무관");
        assert_eq!(normalize_agent_name("Developer", "claude", None).unwrap(), None);
        assert_eq!(normalize_agent_name("developer", "codex", Some(" HARD ")).unwrap(), Some(("developer", "hard")));
        assert_eq!(normalize_agent_name("developer-hard", "codex", Some("hard")).unwrap(), Some(("developer", "hard")));
        assert_eq!(normalize_agent_name("architect", "codex", Some("normal")).unwrap(), Some(("architect", "normal")));
        let refused = |name: &str, tier: &str| normalize_agent_name(name, "opencode", Some(tier)).unwrap_err();
        let error = refused(" developer-hard ", "normal");
        assert_eq!((error.kind.as_str(), error.detail.as_str()), ("ValueError", "에이전트 'developer-hard' 의 티어가 아니다: 'normal'"));
        assert_eq!(refused("architect", "hard").detail, "에이전트 'architect' 의 티어가 아니다: 'hard'");
        assert_eq!(refused("developer", "").detail, "에이전트 'developer' 의 티어가 아니다: ''");
        assert_eq!(refused("developer", "x").kind, "ValueError");
    }

    /// `test_deny_remediation_uses_windows_quoting_when_running_on_windows`·`…keeps_posix_quoting_off_windows` 바꿔 옮김 — 두 OS
    /// 규칙을 한 PC 에서 본다. 다듬은 cwd 가 비면 바꾸지 않고, 자리표시자가 없는 사유는 그대로다.
    #[test]
    fn materialize_cwd_on_both_platforms() {
        let reason = "a --cwd <worktree> b <worktree>";
        assert_eq!(materialize_cwd(Os::Other, reason, Some(" /fixture/work tree ")), "a --cwd '/fixture/work tree' b '/fixture/work tree'");
        assert_eq!(materialize_cwd(Os::Other, reason, Some("/fixture/worktree")), "a --cwd /fixture/worktree b /fixture/worktree");
        assert_eq!(materialize_cwd(Os::Windows, reason, Some("C:\\fixture\\work tree")), "a --cwd \"C:\\fixture\\work tree\" b \"C:\\fixture\\work tree\"");
        assert_eq!(materialize_cwd(Os::Windows, reason, Some("C:\\fixture\\worktree")), "a --cwd C:\\fixture\\worktree b C:\\fixture\\worktree");
        for cwd in [None, Some(""), Some("  \t")] {
            assert_eq!(materialize_cwd(Os::Other, reason, cwd), reason);
        }
        assert_eq!(materialize_cwd(Os::Other, "[delegate-channel/allow] x", Some("/w")), "[delegate-channel/allow] x");
        assert_eq!(not_role_reason(" Codex", "x "), "[delegate-channel/record] 프레임워크 역할이 아닌 에이전트( Codex/x ) — 판정 대상 아님");
    }

    /// 판정 행마다 훅 응답의 판정 글(Python `_result(verdict, …)` 를 부르던 자리).
    #[test]
    fn channel_row_verdicts() {
        let decision = |row| ChannelDecision { row, reason: String::new(), harness: String::new(), model: String::new() };
        for row in [ChannelRow::SwitchOff, ChannelRow::ConfigError, ChannelRow::Cross] {
            assert_eq!(decision(row).verdict(), "deny", "{row:?}");
        }
        for row in [ChannelRow::MappingUnset, ChannelRow::NativeMatch, ChannelRow::NativeCardWarning] {
            assert_eq!(decision(row).verdict(), "allow", "{row:?}");
        }
    }

    /// D7: Python `\s` 는 U+001F 를 공백으로 보아 `model\x1f: x` 를 model 줄로 읽는다. Rust 는 regex crate 의 표라 읽지 않는다.
    #[test]
    fn frontmatter_model_line_whitespace_follows_regex_crate() {
        assert_eq!(frontmatter_model_value("model\u{1f}: x"), None);
        assert_eq!(frontmatter_model_value("model :  x "), Some("x "));
        assert_eq!(frontmatter_model_value("model\u{3000}: x"), Some("x"));
        assert_eq!(frontmatter_model_value("models: x"), None);
    }

    /// D6: 2단계 `pyyaml` 범위. `!!str 5` 는 ConstructorError(Python `'5'`), `sonnet` 뒤 탭은 `'sonnet'`(Python ScannerError),
    /// 없는 별칭 `*a` 는 ScannerError(Python ComposerError).
    #[test]
    fn model_scalar_yaml_subset_rows() {
        assert_eq!(frontmatter_model_scalar("!!str 5").unwrap_err().type_name(), "ConstructorError");
        assert_eq!(frontmatter_model_scalar("sonnet\t").unwrap(), "sonnet");
        assert_eq!(frontmatter_model_scalar("*a").unwrap_err().type_name(), "ScannerError");
        assert_eq!(frontmatter_model_scalar("\"claude-opus-4-1\"").unwrap(), "claude-opus-4-1");
        assert_eq!(frontmatter_model_scalar("~").unwrap_err().to_string(), "model 값이 비어 있음");
        assert_eq!(frontmatter_model_scalar("1.5").unwrap_err().to_string(), "model 값이 string scalar가 아님");
        assert_eq!(frontmatter_model_scalar("x\nmodel2: y").unwrap_err().to_string(), "model frontmatter 파싱 결과가 mapping 하나가 아님");
        assert_eq!(ModelScalarError::Value(MODEL_EMPTY).type_name(), "ValueError");
    }

    #[test]
    fn unrendered_token_and_unset_mapping() {
        assert!(is_unrendered_model_token(" {{X}} ") && is_unrendered_model_token("{{X}}\n"));
        assert!(!is_unrendered_model_token("{{x}}") && !is_unrendered_model_token("{{}}") && !is_unrendered_model_token("{{X}}}"));
        let conf = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>();
        assert!(mapping_is_unset("developer", "hard", &conf(&[("delegate.developer.hard.harness", "  ")])));
        assert!(mapping_is_unset("developer", "normal", &conf(&[("delegate.developer.harness", "\u{3000}")])));
        assert!(!mapping_is_unset("architect", "hard", &conf(&[("delegate.architect.hard.model", "x")])));
    }
}
