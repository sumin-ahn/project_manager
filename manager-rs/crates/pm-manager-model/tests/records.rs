//! `StatusTab.test.tsx` 의 "기계 기록 한 줄" 시험 3개를 옮긴 것.

use pm_manager_model::{live_test_line, regression_line};
use serde_json::{json, Map, Value};

fn record(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("기록은 JSON 객체다: {other}"),
    }
}

/// `StatusTab.test.tsx` 의 `REGRESSION` (이 PM 홈 기록 원문, 경로만 일반화).
fn regression() -> Map<String, Value> {
    record(json!({
        "head": "e4f2436f55d79f70147d19fd65187f88fd3650be", "status": "pass", "rc": 0, "scope": "full",
        "collected": 12882, "command": "python3 -m pytest tests/ -q -n auto",
        "conf_anchor": "/projects/framework",
        "ts": "2026-09-04T07:34:00+00:00",
        "platforms": [{ "name": "windows", "command": "/projects/ops/win-qa", "status": "pass", "rc": 0 }],
    }))
}

/// `StatusTab.test.tsx` 의 `LIVE_TEST`.
fn live_test() -> Map<String, Value> {
    record(json!({
        "head": "e4f2436f55d79f70147d19fd65187f88fd3650be", "status": "pass", "rc": 0,
        "ts": "2026-09-06T10:42:33+00:00", "conf_anchor": "/projects/framework",
        "platforms": [{ "name": "windows", "command": "/projects/ops/win-qa", "status": "pass", "rc": 0 }],
    }))
}

#[test]
fn regression_line_is_status_command_and_time_without_collected_count() {
    let line = regression_line(&regression());
    assert_eq!(line, "pass · python3 -m pytest tests/ -q -n auto · 2026-09-04T07:34:00+00:00");
    assert!(!line.contains("수집"));
    assert!(!line.contains("12882"));
}

#[test]
fn live_test_line_is_status_and_time_only() {
    assert_eq!(live_test_line(&live_test()), "pass · 2026-09-06T10:42:33+00:00");
    let mut extended = live_test();
    extended.insert("n".to_string(), json!(22));
    extended.insert("command".to_string(), json!("make live"));
    extended.insert("collected".to_string(), json!(99));
    assert_eq!(live_test_line(&extended), "pass · 2026-09-06T10:42:33+00:00");
}

#[test]
fn old_regression_record_without_command_leaves_that_place_out() {
    let old = record(json!({ "head": "abc", "status": "pass", "rc": 0, "scope": "full",
                             "ts": "2026-07-22T03:35:31+00:00" }));
    assert_eq!(regression_line(&old), "pass · 2026-07-22T03:35:31+00:00");
}
