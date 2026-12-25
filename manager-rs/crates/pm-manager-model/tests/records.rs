//! 시험 기록 한 줄의 표시.

use pm_manager_model::{live_test_line, regression_line};
use serde_json::{json, Map, Value};

fn record(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("기록은 JSON 객체다: {other}"),
    }
}

/// 엔진의 시험 기록 한 줄.
fn row() -> Map<String, Value> {
    record(json!({
        "tree": "4b825dc642cb6eb9a060e54bf8d69288fbee4904", "head": "e4f2436f55d79f70147d19fd65187f88fd3650be",
        "command": "python3 -m pytest tests/ -q -n auto", "status": "pass", "rc": 0, "seconds": 262,
        "place": "work/app_1", "after_failure": null, "at": "2026-09-04T07:34:00+00:00",
    }))
}

#[test]
fn regression_line_is_status_command_and_time() {
    assert_eq!(regression_line(&row()), "pass · python3 -m pytest tests/ -q -n auto · 2026-09-04T07:34:00+00:00");
}

#[test]
fn live_test_line_is_status_and_time_only() {
    assert_eq!(live_test_line(&row()), "pass · 2026-09-04T07:34:00+00:00");
}
