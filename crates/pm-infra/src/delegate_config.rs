//! 역할의 모델 설정 해소 (Python `infra/delegate_config.py` 의 `resolve_delegate`).
//!
//! `local.conf` 의 `delegate.<역할>[.hard].{harness,model,reasoning}` 를 원자 묶음으로 읽고, 설정이 없거나 반쯤이면 기본값으로 대신하지
//! 않고 `DelegateError` 다.

use crate::harness::contract::{known_harness, normalize_reasoning};
use pm_core::conf_schema::HARNESS_CHOICES;
use pm_core::delegate_errors::DelegateError;

/// 하네스·모델·추론 강도의 원자 묶음.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub harness: String,
    pub model: String,
    pub reasoning: Option<String>,
}

/// Python 사전 `conf.get(key)` — 같은 키가 여럿이면 마지막 값.
fn conf_get<'a>(conf: &'a [(String, String)], key: &str) -> Option<&'a str> {
    conf.iter().rev().find(|(name, _)| name == key).map(|(_, value)| value.as_str())
}

/// `_validate_harness` — 계약 오류 글을 `DelegateError` 로 옮긴다.
fn checked_harness(harness: &str) -> Result<String, DelegateError> {
    known_harness(harness, &HARNESS_CHOICES).map(str::to_string).map_err(|error| DelegateError::new(error.to_string()))
}

/// 역할과 난이도의 설정 묶음 이름. `resolve_delegate` 가 이 아래의 세 칸을 읽는다.
pub fn tier_key(role: &str, tier: &str) -> String {
    format!("delegate.{role}{}", if tier == "hard" { ".hard" } else { "" })
}

/// `resolve_delegate(conf, role, tier, cli_harness, cli_model, cli_reasoning)` — CLI 가 하네스와 모델을 둘 다 주면 설정을 보지 않는다.
/// 아니면 티어 키 묶음을 통째로 읽는다(hard 는 normal 을 섞지 않는다).
pub fn resolve_delegate(
    conf: &[(String, String)],
    role: &str,
    tier: &str,
    cli_harness: Option<&str>,
    cli_model: Option<&str>,
    cli_reasoning: Option<&str>,
) -> Result<Resolved, DelegateError> {
    let cli_harness = cli_harness.filter(|value| !value.is_empty());
    let cli_model = cli_model.filter(|value| !value.is_empty());
    if cli_harness.is_some() || cli_model.is_some() {
        let (Some(harness), Some(model)) = (cli_harness, cli_model) else {
            return Err(DelegateError::new("--harness 와 --model 은 동반 필수(부분 override 금지·원자 tuple)."));
        };
        return Ok(Resolved {
            harness: checked_harness(harness)?,
            model: model.to_string(),
            reasoning: normalize_reasoning(cli_reasoning).map(str::to_string),
        });
    }
    let key = tier_key(role, tier);
    let harness = pm_pycompat::pyfmt::py_strip(conf_get(conf, &format!("{key}.harness")).unwrap_or(""));
    let model = pm_pycompat::pyfmt::py_strip(conf_get(conf, &format!("{key}.model")).unwrap_or(""));
    let reasoning = conf_get(conf, &format!("{key}.reasoning"));
    if harness.is_empty() || model.is_empty() {
        let model = if tier == "hard" { "어려운 일에 쓸 모델" } else { "모델" };
        return Err(DelegateError::new(format!(
            "역할 {role} 의 {model}을 정하지 않았다: pm config apply --set {key}.harness=<하네스> --set {key}.model=<모델>"
        )));
    }
    Ok(Resolved { harness: checked_harness(harness)?, model: model.to_string(), reasoning: normalize_reasoning(reasoning).map(str::to_string) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conf(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
    }

    fn resolved(harness: &str, model: &str, reasoning: Option<&str>) -> Resolved {
        Resolved { harness: harness.into(), model: model.into(), reasoning: reasoning.map(str::to_string) }
    }

    /// Python `test_resolve_config_maps_role`·`test_resolve_cli_full_override_ignores_config`·`test_resolve_hard_tier_read_wholesale`·
    /// `test_resolve_colon_model_id_whole`.
    #[test]
    fn resolve_maps_role_tier_and_cli_override() {
        let normal = conf(&[("delegate.developer.harness", "codex"), ("delegate.developer.model", "gpt-x"), ("delegate.developer.reasoning", "high")]);
        assert_eq!(resolve_delegate(&normal, "developer", "normal", None, None, None).unwrap(), resolved("codex", "gpt-x", Some("high")));
        assert_eq!(resolve_delegate(&normal, "developer", "normal", Some("claude"), Some("opus"), None).unwrap(), resolved("claude", "opus", None));
        let hard = conf(&[
            ("delegate.developer.harness", "codex"),
            ("delegate.developer.model", "normal-m"),
            ("delegate.developer.hard.harness", "codex"),
            ("delegate.developer.hard.model", "hard-m"),
            ("delegate.developer.hard.reasoning", "high"),
        ]);
        assert_eq!(resolve_delegate(&hard, "developer", "hard", None, None, None).unwrap(), resolved("codex", "hard-m", Some("high")));
        let colon = conf(&[("delegate.developer.harness", "opencode"), ("delegate.developer.model", "ollama/glm-5.2:cloud")]);
        assert_eq!(resolve_delegate(&colon, "developer", "normal", None, None, None).unwrap().model, "ollama/glm-5.2:cloud");
    }

    /// Python `test_resolve_hard_missing_fail_loud`·`test_resolve_hard_incomplete_fail_loud`·`test_resolve_unmapped_fail_loud`·
    /// `test_resolve_cli_partial_override_rejected`·`test_resolve_bad_harness_fail_loud`.
    #[test]
    fn resolve_fails_loud_without_defaults() {
        let normal_only = conf(&[("delegate.developer.harness", "codex"), ("delegate.developer.model", "normal-m")]);
        assert!(resolve_delegate(&normal_only, "developer", "hard", None, None, None).unwrap_err().message().contains("hard"));
        assert!(resolve_delegate(&conf(&[("delegate.developer.hard.harness", "codex")]), "developer", "hard", None, None, None).is_err());
        assert!(resolve_delegate(&[], "researcher", "normal", None, None, None).unwrap_err().message().contains("pm config apply --set delegate.researcher.harness="));
        assert!(resolve_delegate(&[], "developer", "normal", Some("codex"), None, None).unwrap_err().message().contains("동반 필수"));
        let bad = conf(&[("delegate.developer.harness", "gemini"), ("delegate.developer.model", "m")]);
        assert!(resolve_delegate(&bad, "developer", "normal", None, None, None).unwrap_err().message().contains("미지원 harness"));
        // 역할 세션에 쓸 수 있는 하네스는 모두 읽힌다.
        assert_eq!(resolve_delegate(&[], "developer", "normal", Some("agy"), Some("m"), None).unwrap(), resolved("agy", "m", None));
    }
}
