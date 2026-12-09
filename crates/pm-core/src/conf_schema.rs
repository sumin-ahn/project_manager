//! local.conf 문법과 구표기 키 판정 (Python `domain/conf_schema.py` 의 2단계 읽기 부분).
//!
//! 값은 모두 글이다. 키는 앞뒤 공백만 떼고(대소문자·점은 그대로) 같은 키는 뒤 값이 이긴다(첫 자리 유지).
//! 구표기 키 가운데 막는 키가 남으면 값을 쓰는 자리가 `LegacyConfKeyError` 로 멈춘다.

use pm_pycompat::pyfmt::{py_splitlines, py_strip};

/// `parse` — `키=값` 줄. 뒤 값이 이긴다(파이썬 dict 대입: 첫 자리 유지).
pub fn parse(text: &str) -> Vec<(String, String)> {
    let mut conf: Vec<(String, String)> = Vec::new();
    for line in py_splitlines(text, false) {
        let stripped = py_strip(line);
        if stripped.is_empty() || stripped.starts_with('#') || !stripped.contains('=') {
            continue;
        }
        let (key, value) = stripped.split_once('=').expect("= 가 있다");
        let (key, value) = (py_strip(key).to_string(), py_strip(value).to_string());
        match conf.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => conf.push((key, value)),
        }
    }
    conf
}

/// `_PER_HARNESS_WINDOW_DISPLAY` — 공통 한도 옛 키 둘이 가는 자리의 표시 이름.
pub const PER_HARNESS_WINDOW_DISPLAY: &str = "harness.<name>.ctx_window_tokens";

/// `LEGACY_KEY_MAP` — 구표기 키와 새 이름(None 은 대체 없이 제거). 선언 순서 그대로.
pub const LEGACY_KEY_MAP: &[(&str, Option<&str>)] = &[
    ("delegate_enabled", Some("delegate.enabled")),
    ("delegate_timeout", Some("delegate.timeout")),
    ("delegate_idle_timeout", Some("delegate.idle_timeout")),
    ("additional_reviewer.enabled", None),
    ("additional_reviewer_enabled", None),
    ("external_review_enabled", None),
    ("additional_reviewer_round_limit", None),
    ("external_review_round_limit", None),
    ("external_review_incomplete_round_limit", Some("additional_reviewer.incomplete_rounds_max")),
    ("additional_reviewer_incomplete_round_limit", Some("additional_reviewer.incomplete_rounds_max")),
    ("external_review_wave_budget", Some("additional_reviewer.session_budget")),
    ("additional_reviewer_wave_budget", Some("additional_reviewer.session_budget")),
    ("additional_reviewer.wave_budget", Some("additional_reviewer.session_budget")),
    ("review_rounds_max", Some("additional_reviewer.rounds_max")),
    ("review_paths", Some("additional_reviewer.paths")),
    ("review_denylist_extra", None),
    ("external_review_timeout", Some("additional_reviewer.timeout")),
    ("external_review_idle_timeout", Some("additional_reviewer.idle_timeout")),
    ("external_review_progress_signal", Some("additional_reviewer.progress_signal")),
    ("reviewer_env_keep_extra", None),
    ("reviewer_home_artifacts_extra", None),
    ("reviewer_cmd", None),
    ("opencode_pro_model", Some("harness.opencode.pro_model")),
    ("ctx_nudge_pct", Some("ctx.checkpoint_at_pct")),
    ("ctx_stop_pct", Some("ctx.precompact_at_pct")),
    ("ctx_window_tokens", Some(PER_HARNESS_WINDOW_DISPLAY)),
    ("ctx.nudge_pct", Some("ctx.checkpoint_at_pct")),
    ("ctx.stop_pct", Some("ctx.precompact_at_pct")),
    ("ctx.checkpoint_pct", Some("ctx.checkpoint_at_pct")),
    ("ctx.precompact_pct", Some("ctx.precompact_at_pct")),
    ("ctx.window_tokens", Some(PER_HARNESS_WINDOW_DISPLAY)),
    ("regression_min_collected", None),
    ("upstream", Some("upstream.path")),
    ("upstream_rev", Some("upstream.rev")),
    ("upstream_seen_rev", Some("upstream.seen_rev")),
    ("project_name", Some("project.name")),
    ("project_tagline", Some("project.tagline")),
    ("project_root", None),
    ("project.root", None),
    ("date", Some("project.date")),
    ("py", Some("runtime.py")),
    ("user", Some("identity.user")),
    ("session", None),
    ("prefix", None),
    ("delegate.code-reviewer.rounds_max", None),
    ("diff_cap.small", None),
    ("diff_cap.medium", None),
    ("diff_cap.large", None),
];
/// 안내만 하고 막지 않는 구키(읽는 코드가 이미 없는 키).
pub const NON_BLOCKING_LEGACY_KEYS: [&str; 4] = ["session", "prefix", "project_root", "project.root"];
/// 하네스 이름이 붙는 옛 접미 표기(`ctx_window_tokens_<harness>`).
pub const LEGACY_SUFFIX_PREFIX: &str = "ctx_window_tokens_";
/// 채택자 소유라 갱신이 고치지 않는 파일과 고칠 것.
pub const ADOPTER_OWNED_POINTERS: &[(&str, &str)] =
    &[(".codex/config.toml", "`delegate.enabled` 문구(위임 허용 스위치 서술)")];

/// (키, 새 이름) 목록 — Python `dict[str, str | None]` 을 넣은 순서대로.
pub type LegacyKeys = Vec<(String, Option<String>)>;

/// `legacy_replacement` — 구표기 키의 새 이름(대체 없는 키와 구표기가 아닌 키는 None).
pub fn legacy_replacement(key: &str) -> Option<String> {
    if let Some((_, new)) = LEGACY_KEY_MAP.iter().find(|(old, _)| *old == key) {
        return new.map(str::to_string);
    }
    let harness = py_strip(key.strip_prefix(LEGACY_SUFFIX_PREFIX)?);
    (!harness.is_empty()).then(|| format!("harness.{harness}.ctx_window_tokens"))
}

/// `is_legacy_key`.
pub fn is_legacy_key(key: &str) -> bool {
    LEGACY_KEY_MAP.iter().any(|(old, _)| *old == key)
        || (key.starts_with(LEGACY_SUFFIX_PREFIX) && key.len() > LEGACY_SUFFIX_PREFIX.len())
}

/// `legacy_keys` — 값에 남은 구표기 키와 새 이름(값의 순서).
pub fn legacy_keys(values: &[(String, String)]) -> LegacyKeys {
    values.iter().filter(|(k, _)| is_legacy_key(k)).map(|(k, _)| (k.clone(), legacy_replacement(k))).collect()
}

/// `blocking_legacy` — 막는 구표기 키만(안내 전용 키를 뺀다).
pub fn blocking_legacy(legacy: &[(String, Option<String>)]) -> LegacyKeys {
    legacy.iter().filter(|(k, _)| !NON_BLOCKING_LEGACY_KEYS.contains(&k.as_str())).cloned().collect()
}

/// `migration_lines` — 키마다 `  · \`옛\` → \`새\``(대체 없으면 `제거(대체 키 없음)`).
pub fn migration_lines(legacy: &[(String, Option<String>)]) -> Vec<String> {
    legacy
        .iter()
        .map(|(key, new)| match new {
            None => format!("  · `{key}` → 제거(대체 키 없음)"),
            Some(new) => format!("  · `{key}` → `{new}`"),
        })
        .collect()
}

/// `adopter_pointer_lines`.
pub fn adopter_pointer_lines() -> Vec<String> {
    ADOPTER_OWNED_POINTERS
        .iter()
        .map(|(path, what)| format!("{path} 는 채택자 소유라 갱신되지 않습니다 — {what} 를 직접 고치세요."))
        .collect()
}

/// `legacy_error_message` — `path` 는 Python `str(path)` 와 같은 표시 글이다.
pub fn legacy_error_message(legacy: &[(String, Option<String>)], path: Option<&str>) -> String {
    let place = path.map(|p| format!(" ({p})")).unwrap_or_default();
    let mut lines = vec![format!(
        "local.conf 에 구표기 키가 남아 있습니다{place} — 값이 조용히 엔진 기본값으로 떨어지지 않도록 여기서 멈춥니다."
    )];
    lines.extend(migration_lines(legacy));
    lines.push(
        "모델 값은 자동으로 옮기지 않습니다 — 하네스·모델 조합은 환경마다 다르므로 PM 과 합의해 수동으로 설정하십시오."
            .to_string(),
    );
    lines.extend(adopter_pointer_lines());
    lines.join("\n")
}

/// `ConfResult` 의 2단계 부분 — 읽은 값, 구표기 키, 읽은 파일의 표시 글.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfResult {
    pub values: Vec<(String, String)>,
    pub legacy: LegacyKeys,
    pub path: Option<String>,
}

/// `LegacyConfKeyError` — 막는 구표기 키가 남은 conf 를 값을 쓰는 자리가 만났다.
#[derive(Debug, Clone, PartialEq)]
pub struct LegacyConfKeyError {
    pub legacy: LegacyKeys,
    pub path: Option<String>,
}

impl LegacyConfKeyError {
    pub const TYPE_NAME: &'static str = "LegacyConfKeyError";
}

impl std::fmt::Display for LegacyConfKeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&legacy_error_message(&self.legacy, self.path.as_deref()))
    }
}

impl From<LegacyConfKeyError> for crate::exit::EngineError {
    fn from(error: LegacyConfKeyError) -> Self {
        crate::exit::EngineError::new(LegacyConfKeyError::TYPE_NAME, error.to_string())
    }
}

/// `assert_no_legacy`.
pub fn assert_no_legacy(result: &ConfResult) -> Result<(), LegacyConfKeyError> {
    let blocking = blocking_legacy(&result.legacy);
    if blocking.is_empty() {
        return Ok(());
    }
    Err(LegacyConfKeyError { legacy: blocking, path: result.path.clone() })
}

pub fn get<'a>(values: &'a [(String, String)], key: &str) -> Option<&'a str> {
    values.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_legacy() {
        let v = parse("# c\nidentity.user = me \nx=1\nx=2\nsession=s\nuser=old\n");
        assert_eq!(get(&v, "identity.user"), Some("me"));
        assert_eq!(get(&v, "x"), Some("2"));
        let legacy = legacy_keys(&v);
        assert_eq!(blocking_legacy(&legacy), vec![("user".to_string(), Some("identity.user".to_string()))]);
        assert!(is_legacy_key("ctx_window_tokens_claude"));
        assert!(!is_legacy_key("ctx_window_tokens_"));
    }
}
