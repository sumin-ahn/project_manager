//! `delegate.*` 설정의 난이도와 시간 키, 모델 별칭 읽기.
//!
//! `delegate.model_alias.<이름>=m1, m2` 는 같은 기반 모델의 다른 표기 묶음이다. 안내(`pm config` 콘솔 `[m]`)는 그 멤버를 "이 환경에서
//! 쓰는 모델" 로 보일 뿐 뜻을 바꾸지 않는다. 같은 키가 여러 줄이면 뒤 줄이 이긴다(Python dict 와 같다).

use std::collections::BTreeMap;

/// 티켓의 난이도로 고르는 설정 묶음.
pub const TIER_CHOICES: [&str; 2] = ["normal", "hard"];
/// 하네스 공통 시간 키. 하네스별 키가 이긴다.
pub const DELEGATE_TIMEOUT_KEY: &str = "delegate.timeout";
pub const DELEGATE_IDLE_TIMEOUT_KEY: &str = "delegate.idle_timeout";

/// alias 선언 키의 앞.
pub const MODEL_ALIAS_CONF_PREFIX: &str = "delegate.model_alias.";

/// `{alias: [멤버]}` — 이름 차례. 쉼표로 나누고 앞뒤 공백을 떼며 빈 멤버를 버린다. 이름이나 멤버가 비면 그 선언은 없다.
pub fn model_alias_members(conf: &[(String, String)]) -> BTreeMap<String, Vec<String>> {
    let mut last: BTreeMap<&str, &str> = BTreeMap::new();
    for (key, value) in conf {
        last.insert(key.as_str(), value.as_str());
    }
    let mut members = BTreeMap::new();
    for (key, value) in last {
        let Some(name) = key.strip_prefix(MODEL_ALIAS_CONF_PREFIX) else { continue };
        let name = name.trim();
        let values: Vec<String> = value.split(',').map(str::trim).filter(|part| !part.is_empty()).map(str::to_string).collect();
        if !name.is_empty() && !values.is_empty() {
            members.insert(name.to_string(), values);
        }
    }
    members
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conf(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
    }

    /// Python `test_alias_members_parses_comma_list_and_ignores_blanks` — 쉼표 나눔, 공백 떼기, 빈 선언과 다른 키는 없다. 같은 키는 뒤
    /// 줄이 이긴다(뒤 줄이 비면 선언이 없다).
    #[test]
    fn alias_members_parses_comma_list_and_ignores_blanks() {
        let members = model_alias_members(&conf(&[
            ("delegate.model_alias.a", " x , y ,, "),
            ("delegate.model_alias.b", "   "),
            ("delegate.developer.model", "opus"),
            ("delegate.model_alias.", "z"),
        ]));
        assert_eq!(members, BTreeMap::from([("a".to_string(), vec!["x".to_string(), "y".to_string()])]));
        let overridden = model_alias_members(&conf(&[("delegate.model_alias.a", "x"), ("delegate.model_alias.a", " ")]));
        assert!(overridden.is_empty(), "{overridden:?}");
        let later = model_alias_members(&conf(&[("delegate.model_alias.a", " "), ("delegate.model_alias.a", "y")]));
        assert_eq!(later["a"], ["y"]);
    }
}
