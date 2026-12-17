//! 설정의 추론 값 열거 (Python `app/conf_apply.py` 의 `_reasoning_values`, `_is_reasoning_profile_key`, `contract.PER_MODEL_REASONING_HARNESSES`).
//!
//! 키 표에서 끝 조각 종류가 `reasoning` 인 키(위임 세트·대체 세트·추가 리뷰어) 가운데 값이 있는(공백만이 아닌) 것을 local.conf 차례로
//! 낸다. 같은 세트의 `.harness`·`.model` 은 앞뒤 공백을 뗀 값이고 같은 키가 둘이면 뒤 값이다(Python dict).

use crate::conf_schema::{key_spec, ROLE_SUFFIXES};
use pm_pycompat::pyfmt::py_strip;

/// 추론 강도가 모델마다 다른 하네스(모델 목록 조회로 판정).
pub const PER_MODEL_REASONING_HARNESSES: [&str; 1] = ["opencode"];
const REASONING_CHOICES: &str = "reasoning";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReasoningValue {
    pub key: String,
    pub value: String,
    pub harness: String,
    pub model: Option<String>,
}

fn last_value<'a>(values: &'a [(String, String)], key: &str) -> Option<&'a str> {
    values.iter().rev().find(|(name, _)| name == key).map(|(_, value)| value.as_str())
}

/// `_reasoning_values(conf)`.
pub fn reasoning_values(values: &[(String, String)]) -> Vec<ReasoningValue> {
    let mut found = Vec::new();
    for (key, value) in values {
        if py_strip(value).is_empty() || key_spec(key).and_then(|spec| spec.choices) != Some(REASONING_CHOICES) {
            continue;
        }
        let profile = key.rsplit_once('.').map_or(key.as_str(), |(head, _)| head);
        let harness = py_strip(last_value(values, &format!("{profile}.harness")).unwrap_or("")).to_string();
        let model = Some(py_strip(last_value(values, &format!("{profile}.model")).unwrap_or("")).to_string()).filter(|model| !model.is_empty());
        found.push(ReasoningValue { key: key.clone(), value: value.clone(), harness, model });
    }
    found
}

/// `_is_reasoning_profile_key(key)` — 추론 값이 있는 세트의 `.harness`·`.model`·`.reasoning` 키인가.
pub fn is_reasoning_profile_key(key: &str) -> bool {
    let Some(choices) = key_spec(key).and_then(|spec| spec.choices) else { return false };
    if !ROLE_SUFFIXES.contains(&choices) {
        return false;
    }
    let profile = key.rsplit_once('.').map_or(key, |(head, _)| head);
    key_spec(&format!("{profile}.reasoning")).and_then(|spec| spec.choices) == Some(REASONING_CHOICES)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
    }

    /// 공백만인 값은 대상이 아니고, 대체 세트·추가 리뷰어 키가 들고, 차례는 local.conf 차례다. codex 는 모델별 하네스가 아니다.
    #[test]
    fn enumerates_reasoning_values() {
        let conf = pairs(&[
            ("additional_reviewer.reasoning", "high"),
            ("additional_reviewer.harness", " opencode "),
            ("delegate.developer.reasoning", "   "),
            ("delegate.developer.harness", "opencode"),
            ("delegate.developer.fallback.reasoning", "max"),
            ("delegate.developer.fallback.model", "prov/m1"),
            ("delegate.developer.fallback.model", "prov/m2"),
            ("project.name", "x"),
        ]);
        let found = reasoning_values(&conf);
        assert_eq!(
            found,
            vec![
                ReasoningValue { key: "additional_reviewer.reasoning".into(), value: "high".into(), harness: "opencode".into(), model: None },
                ReasoningValue {
                    key: "delegate.developer.fallback.reasoning".into(),
                    value: "max".into(),
                    harness: String::new(),
                    model: Some("prov/m2".into())
                },
            ]
        );
        assert!(is_reasoning_profile_key("delegate.developer.model") && is_reasoning_profile_key("additional_reviewer.harness"));
        assert!(!is_reasoning_profile_key("project.name") && !is_reasoning_profile_key("nope.reasoning"));
        assert_eq!(PER_MODEL_REASONING_HARNESSES, ["opencode"]);
    }
}
