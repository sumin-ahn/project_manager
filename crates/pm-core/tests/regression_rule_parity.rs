//! 파이썬 대조: `tools/twoway/gen_regression_rule_cases.py` 가 Python 판 회귀·라이브 시험 기록 순수 판정(R4-04)을 입력마다 돌린
//! 결과와 Rust 판 결과가 바이트까지 같은가.
//!
//! 자료 한 줄은 `묶음<TAB>Rust 공개 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 묶음마다 시험 하나가 그 묶음 줄을 모두 대조하고,
//! `every_bundle_has_rows` 가 묶음마다 줄이 있는지와 목록 밖 묶음이 없는지 본다. 모르는 이름 줄은 실패다.

use pm_core::regression_rules::{
    core_record_green, core_record_stale, live_test_rev_matches, platform_cell_verdict, platform_marker, platform_record_problem,
    slot_state_label,
};
use pm_pycompat::pyjson::{dumps_str, loads, JValue};

const FIXTURE: &str = include_str!("fixtures/regression_rule_cases.hex");
const BUNDLES: [&str; 7] = ["stale", "green", "label", "marker", "cell", "record", "rev"];

fn unhex(text: &str) -> String {
    String::from_utf8((0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex")).collect()).expect("UTF-8 자료")
}

/// `json.dumps(value, ensure_ascii=False, separators=(",", ":"))`.
fn compact(value: &JValue) -> String {
    match value {
        JValue::Null => "null".into(),
        JValue::Bool(flag) => flag.to_string(),
        JValue::Int(number) => number.to_string(),
        JValue::Str(text) => dumps_str(text),
        JValue::Arr(items) => format!("[{}]", items.iter().map(compact).collect::<Vec<_>>().join(",")),
        JValue::Obj(pairs) => format!("{{{}}}", pairs.iter().map(|(k, v)| format!("{}:{}", dumps_str(k), compact(v))).collect::<Vec<_>>().join(",")),
        JValue::Float(number) => pm_pycompat::pyyaml::py_float_repr(*number),
        JValue::BigInt(digits) => digits.clone(),
    }
}

fn text(value: &JValue) -> &str {
    value.as_str().expect("글 인자")
}

fn opt_text(value: Option<&str>) -> JValue {
    value.map_or(JValue::Null, |text| JValue::Str(text.to_string()))
}

fn fields(value: &JValue) -> Vec<(String, JValue)> {
    match value {
        JValue::Obj(pairs) => pairs.clone(),
        other => panic!("객체 인자가 아니다: {other:?}"),
    }
}

fn run(name: &str, inputs: &[JValue]) -> JValue {
    match name {
        "core_record_stale" => opt_text(
            core_record_stale(&fields(&inputs[0]), text(&inputs[1]), text(&inputs[2]), text(&inputs[3]), inputs[4].as_str()).as_deref(),
        ),
        "core_record_green" => JValue::Bool(core_record_green(&fields(&inputs[0]))),
        "slot_state_label" => {
            let rc = (!matches!(inputs[2], JValue::Null)).then_some(&inputs[2]);
            JValue::Str(slot_state_label(text(&inputs[0]), text(&inputs[1]), rc))
        }
        "platform_marker" => match platform_marker(text(&inputs[0])) {
            Ok(payload) => JValue::Arr(vec![JValue::Obj(payload), JValue::Null]),
            Err(problem) => JValue::Arr(vec![JValue::Null, JValue::Str(problem)]),
        },
        "platform_cell_verdict" => {
            let JValue::Int(rc) = inputs[2] else { panic!("rc 는 정수") };
            let verdict = platform_cell_verdict(text(&inputs[0]), text(&inputs[1]), rc as i64, text(&inputs[3]), text(&inputs[4]));
            JValue::Arr(vec![
                JValue::Bool(verdict.passed),
                JValue::Str(verdict.status.to_string()),
                verdict.rc,
                verdict.head,
                verdict.collected,
                JValue::Str(verdict.note),
            ])
        }
        "platform_record_problem" => {
            let JValue::Arr(items) = &inputs[3] else { panic!("선언 목록") };
            let commands: Vec<(String, String)> = items
                .iter()
                .map(|item| match item {
                    JValue::Arr(pair) => (text(&pair[0]).to_string(), text(&pair[1]).to_string()),
                    other => panic!("선언 쌍이 아니다: {other:?}"),
                })
                .collect();
            opt_text(platform_record_problem(&fields(&inputs[0]), text(&inputs[1]), text(&inputs[2]), &commands).as_deref())
        }
        "live_test_rev_matches" => {
            let head = (!matches!(inputs[1], JValue::Null)).then_some(&inputs[1]);
            JValue::Bool(live_test_rev_matches(text(&inputs[0]), head))
        }
        other => panic!("모르는 이름: {other}"),
    }
}

fn rows(bundle: &str) -> Vec<(String, Vec<JValue>, String)> {
    FIXTURE
        .lines()
        .filter(|line| line.split('\t').next() == Some(bundle))
        .map(|line| {
            let parts: Vec<&str> = line.split('\t').collect();
            let JValue::Arr(inputs) = loads(&unhex(parts[2])).expect("입력 JSON") else { panic!("입력은 목록") };
            (parts[1].to_string(), inputs, unhex(parts[3]))
        })
        .collect()
}

fn check(bundle: &str) {
    let rows = rows(bundle);
    assert!(!rows.is_empty(), "{bundle} 묶음 줄이 없다");
    for (name, inputs, expected) in rows {
        assert_eq!(compact(&run(&name, &inputs)), expected, "{bundle} {name} {inputs:?}");
    }
}

#[test]
fn every_bundle_has_rows() {
    for line in FIXTURE.lines() {
        let bundle = line.split('\t').next().unwrap();
        assert!(BUNDLES.contains(&bundle), "목록 밖 묶음: {bundle}");
    }
    for bundle in BUNDLES {
        assert!(FIXTURE.lines().any(|line| line.starts_with(&format!("{bundle}\t"))), "{bundle} 묶음 줄이 없다");
    }
}

#[test]
fn stale_matches_python() {
    check("stale");
}

#[test]
fn green_matches_python() {
    check("green");
}

#[test]
fn label_matches_python() {
    check("label");
}

#[test]
fn marker_matches_python() {
    check("marker");
}

#[test]
fn cell_matches_python() {
    check("cell");
}

#[test]
fn record_matches_python() {
    check("record");
}

#[test]
fn rev_matches_python() {
    check("rev");
}
