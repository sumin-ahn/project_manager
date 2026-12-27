//! 출하 Claude Code 설정의 Bash 시간 상한·자동 압축 토글과 엔진의 여유 상수(T-1160 R9-04).
//!
//! Python `tests/test_settings_hygiene.py` 의 출하 설정 몫과 `tests/test_idle_progress_watchdog.py::test_pm_env_cards_match_shipped_bash_cap`
//! 을 옮겼다. 저장소의 `templates/` 를 읽는다.

use pm_infra::harness::watchdog::{process_cleanup_budget_per_attempt, HARNESS_CAP_MARGIN_SEC, HARNESS_CAP_MEASURED_AUX_BUDGET_SEC};
use pm_pycompat::pyjson::{loads, JValue};
use std::path::PathBuf;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn read(parts: &[&str]) -> String {
    let path = parts.iter().fold(repo(), |path, part| path.join(part));
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn claude_settings() -> JValue {
    loads(&read(&["templates", "claude_code", ".claude", "settings.json"])).expect("출하 settings.json 은 JSON 이다")
}

/// 출하 설정의 (Bash 기본 시간, Bash 상한) 밀리초.
fn bash_timeouts_ms() -> (u64, u64) {
    let settings = claude_settings();
    let value = |key: &str| -> u64 {
        settings.get("env").and_then(|env| env.get(key)).and_then(JValue::as_str).unwrap_or_else(|| panic!("env.{key} 없음")).parse().unwrap()
    };
    (value("BASH_DEFAULT_TIMEOUT_MS"), value("BASH_MAX_TIMEOUT_MS"))
}

/// 출하 settings.json 이 JSON 으로 읽히고 Bash 시간 노브 둘을 모두 가진다(Python `test_settings_json_valid`, `test_ship_template_has_critical_env`).
#[test]
fn ship_template_is_json_with_both_bash_timeouts() {
    let settings = claude_settings();
    for key in ["BASH_DEFAULT_TIMEOUT_MS", "BASH_MAX_TIMEOUT_MS"] {
        assert!(settings.get("env").and_then(|env| env.get(key)).is_some(), "env.{key} 없음");
    }
}

/// 자동 압축 토글은 맨 위 `autoCompactEnabled: true` 하나이고 env 의 겹친 토글이 없다(Python `test_ship_template_autocompact_canonical_toggle_only`).
#[test]
fn ship_template_autocompact_canonical_toggle_only() {
    let settings = claude_settings();
    assert_eq!(settings.get("autoCompactEnabled"), Some(&JValue::Bool(true)));
    assert!(settings.get("env").and_then(|env| env.get("DISABLE_AUTO_COMPACT")).is_none());
}

/// Bash 기본 시간은 상한보다 작다(Python `test_claude_default_timeout_is_tight_and_not_a_delegation_budget`).
#[test]
fn claude_default_timeout_is_below_the_cap() {
    let (default_ms, max_ms) = bash_timeouts_ms();
    assert!(default_ms < max_ms, "{default_ms} >= {max_ms}");
}

/// 정리 예산은 시도마다 10초이고 여유는 실측 보조 단계를 10초 경계로 올린 10초다.
/// (Python `test_harness_bash_cap_margin_is_positive`).
#[test]
fn harness_bash_cap_margin_is_positive() {
    assert_eq!(process_cleanup_budget_per_attempt(), 10.0);
    assert_eq!(HARNESS_CAP_MARGIN_SEC, HARNESS_CAP_MEASURED_AUX_BUDGET_SEC.div_ceil(10) * 10);
    assert_eq!(HARNESS_CAP_MARGIN_SEC, 10);
}
