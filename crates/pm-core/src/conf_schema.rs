//! local.conf 문법과 구표기 키 판정 (Python `domain/conf_schema.py` 일부).

/// `parse` — `키=값` 줄. 뒤 값이 이긴다(파이썬 dict 대입: 첫 자리 유지).
pub fn parse(text: &str) -> Vec<(String, String)> {
    let mut conf: Vec<(String, String)> = Vec::new();
    for line in pm_pycompat::pyfmt::py_splitlines(text, false) {
        let stripped = pm_pycompat::pyfmt::py_strip(line);
        if stripped.is_empty() || stripped.starts_with('#') || !stripped.contains('=') {
            continue;
        }
        let (key, value) = stripped.split_once('=').unwrap();
        let (key, value) = (pm_pycompat::pyfmt::py_strip(key).to_string(), pm_pycompat::pyfmt::py_strip(value).to_string());
        match conf.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => conf.push((key, value)),
        }
    }
    conf
}

const LEGACY_KEYS: &[&str] = &[
    "delegate_enabled", "delegate_timeout", "delegate_idle_timeout", "additional_reviewer.enabled",
    "additional_reviewer_enabled", "external_review_enabled", "additional_reviewer_round_limit",
    "external_review_round_limit", "external_review_incomplete_round_limit",
    "additional_reviewer_incomplete_round_limit", "external_review_wave_budget", "additional_reviewer_wave_budget",
    "additional_reviewer.wave_budget", "review_rounds_max", "review_paths", "review_denylist_extra",
    "external_review_timeout", "external_review_idle_timeout", "external_review_progress_signal",
    "reviewer_env_keep_extra", "reviewer_home_artifacts_extra", "reviewer_cmd", "opencode_pro_model",
    "ctx_nudge_pct", "ctx_stop_pct", "ctx_window_tokens", "ctx.nudge_pct", "ctx.stop_pct", "ctx.checkpoint_pct",
    "ctx.precompact_pct", "ctx.window_tokens", "regression_min_collected", "upstream", "upstream_rev",
    "upstream_seen_rev", "project_name", "project_tagline", "project_root", "project.root", "date", "py", "user",
    "session", "prefix", "delegate.code-reviewer.rounds_max", "diff_cap.small", "diff_cap.medium",
    "diff_cap.large",
];
const NON_BLOCKING_LEGACY_KEYS: [&str; 4] = ["session", "prefix", "project_root", "project.root"];
const LEGACY_SUFFIX_PREFIX: &str = "ctx_window_tokens_";

/// `is_legacy_key`.
pub fn is_legacy_key(key: &str) -> bool {
    LEGACY_KEYS.contains(&key)
        || (key.starts_with(LEGACY_SUFFIX_PREFIX) && key.len() > LEGACY_SUFFIX_PREFIX.len())
}

/// `blocking_legacy(legacy_keys(values))` — 값을 소비하는 지점을 멈추게 하는 구표기 키(선언 순서).
pub fn blocking_legacy_keys(values: &[(String, String)]) -> Vec<String> {
    values
        .iter()
        .map(|(k, _)| k)
        .filter(|k| is_legacy_key(k) && !NON_BLOCKING_LEGACY_KEYS.contains(&k.as_str()))
        .cloned()
        .collect()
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
        assert_eq!(blocking_legacy_keys(&v), vec!["user".to_string()]);
        assert!(is_legacy_key("ctx_window_tokens_claude"));
        assert!(!is_legacy_key("ctx_window_tokens_"));
    }
}
