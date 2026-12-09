//! 파이썬 대조: `tools/twoway/gen_rule_cases.py` 가 Python 판 순수 규칙을 입력마다 돌려 적은 결과와 Rust 결과가 같은가.
//!
//! 자료 한 줄은 `함수 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 결과가 `{"raise": 이름}` 이면 Python 이 예외로 끝난
//! 자리라 Rust 는 패닉해야 하고(`ticket_id_number` 는 오류), `{"around": [앞, 뒤]}` 면 PyYAML 오류 글 앞뒤만 비교한다.

use pm_core::cluster_rules::{cluster_id_for_name, ticket_cluster, CLUSTER_ID_PREFIX};
use pm_core::design_rules::{
    design_estimate_advisory, design_evidence_problem, design_issues, design_item_values, design_section_gaps,
    design_state, resolve_design, validate_design, DESIGN_REQUIRED_ESTIMATE, DESIGN_VALUE_FORMS,
};
use pm_core::round_rules::Round;
use pm_core::ticket_rules::{
    canonical_tier_touch, fold_key, fold_lookup, is_tier_document, is_tool_test_file, is_valid_ticket_id,
    normalized_touches, owner_session_fix, ownership_rejection, slugify, table_cell, ticket_id_number,
    tier_tool_module_touches, touch_notation, touch_paths_overlap, validate_prefix, OwnershipVerdict, TierSignals,
    DISPOSITION_KINDS, ENGINE_PACKAGE, ID_SCAN_STATUSES, IDEA_STATUS_DIRS, TICKET_TIERS,
};
use pm_pycompat::pyjson::{dumps_str, loads, JValue};
use pm_pycompat::pyyaml::{safe_load, Value};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Once;

const FIXTURE: &str = include_str!("fixtures/rule_cases.hex");

fn unhex(s: &str) -> String {
    String::from_utf8((0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()).unwrap()
}

/// 비교용 결과 값 — Python `json.dumps(..., separators=(",", ":"), ensure_ascii=False)` 와 같은 글로 바꾼다.
enum J {
    Null,
    Bool(bool),
    Int(i128),
    Str(String),
    List(Vec<J>),
}

impl J {
    fn dump(&self) -> String {
        match self {
            J::Null => "null".into(),
            J::Bool(b) => (if *b { "true" } else { "false" }).into(),
            J::Int(i) => i.to_string(),
            J::Str(s) => dumps_str(s),
            J::List(items) => format!("[{}]", items.iter().map(J::dump).collect::<Vec<_>>().join(",")),
        }
    }
}

fn s(text: impl Into<String>) -> J {
    J::Str(text.into())
}

fn opt(text: Option<String>) -> J {
    text.map(J::Str).unwrap_or(J::Null)
}

fn strs<S: AsRef<str>>(items: &[S]) -> J {
    J::List(items.iter().map(|x| s(x.as_ref())).collect())
}

fn triples(items: Vec<(String, String, String)>) -> J {
    J::List(items.into_iter().map(|(a, b, c)| J::List(vec![s(a), s(b), s(c)])).collect())
}

fn arg_str(arg: &JValue) -> &str {
    arg.as_str().unwrap_or_else(|| panic!("글 인자가 아니다: {arg:?}"))
}

fn arg_opt_str(arg: &JValue) -> Option<&str> {
    match arg {
        JValue::Null => None,
        other => Some(arg_str(other)),
    }
}

fn arg_yaml(arg: &JValue) -> Value {
    safe_load(arg_str(arg.get("yaml").expect("yaml 인자"))).expect("사례의 YAML 은 읽힌다")
}

fn arg_str_list(arg: &JValue) -> Vec<String> {
    match arg {
        JValue::Arr(items) => items.iter().map(|x| arg_str(x).to_string()).collect(),
        other => panic!("목록 인자가 아니다: {other:?}"),
    }
}

fn arg_bool(arg: &JValue) -> bool {
    match arg {
        JValue::Bool(b) => *b,
        other => panic!("참거짓 인자가 아니다: {other:?}"),
    }
}

fn arg_rounds(arg: &JValue) -> Vec<Round> {
    let JValue::Arr(items) = arg.get("rounds").expect("rounds 인자") else { panic!("rounds 꼴") };
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let JValue::Arr(pair) = item else { panic!("round 꼴") };
            Round {
                ordinal: index as u64 + 1,
                role: arg_str(&pair[0]).to_string(),
                file_name: String::new(),
                text: String::new(),
                pending: arg_bool(&pair[1]),
            }
        })
        .collect()
}

fn ticket_rule(name: &str, a: &[JValue]) -> Option<J> {
    Some(match name {
        "is_valid_ticket_id" => J::Bool(is_valid_ticket_id(arg_str(&a[0]))),
        "ticket_id_number" => match ticket_id_number(arg_str(&a[0])) {
            Ok(number) => number.map(|n| J::Int(n.into())).unwrap_or(J::Null),
            Err(error) => panic!("{}: {}", error.kind, error.detail),
        },
        "fold_lookup" => {
            let pool = arg_str_list(a[1].get("set").expect("set 인자"));
            opt(fold_lookup(arg_str(&a[0]), pool.iter().map(String::as_str)).map(str::to_string))
        }
        "normalized_touches" => normalized_touches(&arg_yaml(&a[0])).map(|v| strs(&v)).unwrap_or(J::Null),
        "touch_notation" => opt(touch_notation(arg_str(&a[0]))),
        "canonical_tier_touch" => s(canonical_tier_touch(arg_str(&a[0]))),
        "is_tool_test_file" => J::Bool(is_tool_test_file(arg_str(&a[0]))),
        "is_tier_document" => J::Bool(is_tier_document(arg_str(&a[0]))),
        "touch_paths_overlap" => J::Bool(touch_paths_overlap(arg_str(&a[0]), arg_str(&a[1]))),
        "validate_prefix" => opt(validate_prefix(arg_str(&a[0]))),
        "fold_key" => opt(fold_key(arg_opt_str(&a[0]))),
        "owner_session_fix" => s(owner_session_fix(arg_str(&a[0]))),
        "ownership_rejection" => {
            let JValue::Arr(v) = &a[2] else { panic!("verdict 꼴") };
            let verdict = OwnershipVerdict {
                ok: arg_bool(&v[0]),
                owner: arg_opt_str(&v[1]).map(str::to_string),
                session: arg_opt_str(&v[2]).map(str::to_string),
                unresolved: arg_bool(&v[3]),
            };
            s(ownership_rejection(arg_str(&a[0]), arg_str(&a[1]), &verdict))
        }
        "slugify" => s(slugify(arg_str(&a[0]))),
        "table_cell" => s(table_cell(&arg_yaml(&a[0]))),
        "tier_tool_module_touches" => strs(&tier_tool_module_touches(&arg_str_list(&a[0]))),
        "tier_signals_h1" => {
            let JValue::Arr(v) = &a[0] else { panic!("signals 꼴") };
            let signals = TierSignals {
                tool_modules: arg_str_list(&v[0]),
                shared_code: arg_str_list(&v[1]),
                docs_only: arg_bool(&v[2]),
                unresolved_directories: arg_str_list(&v[3]),
            };
            J::Bool(signals.h1())
        }
        _ => return None,
    })
}

fn design_rule(name: &str, a: &[JValue]) -> Option<J> {
    Some(match name {
        "design_state" => s(design_state(&arg_yaml(&a[0]))),
        "validate_design" => opt(validate_design(arg_str(&a[0]))),
        "design_issues" => triples(design_issues(arg_str(&a[0]), arg_str(&a[1]), &arg_yaml(&a[2]))),
        "design_item_values" => {
            J::List(design_item_values(arg_str(&a[0])).into_iter().map(|(k, v)| J::List(vec![s(k), s(v)])).collect())
        }
        "design_section_gaps" => strs(&design_section_gaps(arg_str(&a[0]))),
        "design_estimate_advisory" => {
            triples(design_estimate_advisory(arg_str(&a[0]), &arg_yaml(&a[1]), &arg_yaml(&a[2])))
        }
        "resolve_design" => s(resolve_design(arg_opt_str(&a[0]), arg_opt_str(&a[1]))),
        "design_evidence_problem" => opt(design_evidence_problem(arg_str(&a[0]), arg_str(&a[1]), &arg_rounds(&a[2]))),
        _ => return None,
    })
}

fn cluster_rule(name: &str, a: &[JValue]) -> Option<J> {
    Some(match name {
        "cluster_id_for_name" => s(cluster_id_for_name(arg_str(&a[0]))),
        "ticket_cluster" => {
            let fm = match &a[1] {
                JValue::Null => None,
                other => Some(arg_yaml(other)),
            };
            s(ticket_cluster(arg_str(&a[0]), fm.as_ref()))
        }
        _ => return None,
    })
}

fn quiet_panics() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| std::panic::set_hook(Box::new(|_| {})));
}

/// 패닉 글(`panic!` 의 String 이나 `expect` 의 글).
fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    match (payload.downcast_ref::<String>(), payload.downcast_ref::<&str>()) {
        (Some(text), _) => text.clone(),
        (None, Some(text)) => (*text).to_string(),
        (None, None) => String::new(),
    }
}

/// `rule` 이 맡는 줄을 모두 돌려 (맡은 줄 번호, 불일치 글) 을 돌려준다. 맡지 않은 줄은 번호에 넣지 않는다 —
/// 모든 줄이 어느 한 규칙에 맡겨졌는지는 `every_fixture_row_is_checked` 가 본다.
fn check(rule: fn(&str, &[JValue]) -> Option<J>) -> (Vec<usize>, Vec<String>) {
    quiet_panics();
    let mut owned = Vec::new();
    let mut failures = Vec::new();
    for (index, line) in FIXTURE.lines().enumerate() {
        let parts: Vec<&str> = line.split('\t').collect();
        let (name, input, want) = (parts[0], unhex(parts[1]), unhex(parts[2]));
        let JValue::Arr(args) = loads(&input).expect("입력 JSON") else { panic!("입력은 목록") };
        let expected = loads(&want).expect("결과 JSON");
        let outcome = catch_unwind(AssertUnwindSafe(|| rule(name, &args)));
        let got = match outcome {
            Ok(None) => continue,
            Ok(Some(got)) => Ok(got),
            Err(payload) => Err(panic_text(&*payload)),
        };
        owned.push(index);
        let verdict = match (expected.get("raise"), expected.get("around"), &got) {
            // Python 이 예외로 끝난 자리 — 같은 예외 이름으로 시작하는 패닉이어야 한다.
            (Some(JValue::Str(exception)), _, Err(text)) => text.starts_with(&format!("{exception}:")),
            (Some(_), _, _) => false,
            (None, Some(JValue::Arr(around)), Ok(J::Str(text))) => {
                text.starts_with(arg_str(&around[0])) && text.ends_with(arg_str(&around[1]))
            }
            (None, None, Ok(got)) => got.dump() == want,
            _ => false,
        };
        if !verdict {
            let shown = match &got {
                Ok(got) => got.dump(),
                Err(text) => format!("패닉: {text}"),
            };
            failures.push(format!("{name} {input}\n  Python: {want}\n  Rust:   {shown}"));
        }
    }
    (owned, failures)
}

#[test]
fn ticket_rules_match_python() {
    let constants = FIXTURE.lines().find(|l| l.starts_with("const\t")).expect("상수 줄");
    let mut tiers = TICKET_TIERS.to_vec();
    tiers.sort();
    let JValue::Arr(values) = loads(&unhex(constants.split('\t').nth(2).unwrap())).unwrap() else { panic!("상수 꼴") };
    let as_list = |v: &JValue| arg_str_list(v);
    assert_eq!(as_list(&values[0]), DISPOSITION_KINDS);
    assert_eq!(as_list(&values[1]), IDEA_STATUS_DIRS);
    assert_eq!(as_list(&values[2]), ID_SCAN_STATUSES);
    assert_eq!(as_list(&values[3]), tiers);
    assert_eq!(arg_str(&values[4]), ENGINE_PACKAGE);
    let (_, failures) = check(ticket_rule);
    assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn design_rules_match_python() {
    let constants = FIXTURE.lines().find(|l| l.starts_with("const\t")).expect("상수 줄");
    let JValue::Arr(values) = loads(&unhex(constants.split('\t').nth(2).unwrap())).unwrap() else { panic!("상수 꼴") };
    assert_eq!(arg_str(&values[5]), DESIGN_VALUE_FORMS);
    assert_eq!(arg_str(&values[6]), DESIGN_REQUIRED_ESTIMATE);
    // `_DESIGN_EVIDENCE_FIX` 는 거부 글 꼬리로 비교된다(아래 design_evidence_problem 줄).
    let (_, failures) = check(design_rule);
    assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn cluster_rules_match_python() {
    let constants = FIXTURE.lines().find(|l| l.starts_with("const\t")).expect("상수 줄");
    let JValue::Arr(values) = loads(&unhex(constants.split('\t').nth(2).unwrap())).unwrap() else { panic!("상수 꼴") };
    assert_eq!(arg_str(&values[7]), CLUSTER_ID_PREFIX);
    let (_, failures) = check(cluster_rule);
    assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn every_fixture_row_is_checked() {
    let rows: Vec<usize> =
        FIXTURE.lines().enumerate().filter(|(_, line)| !line.starts_with("const\t")).map(|(index, _)| index).collect();
    let mut owned: Vec<usize> = Vec::new();
    for rule in [ticket_rule as fn(&str, &[JValue]) -> Option<J>, design_rule, cluster_rule] {
        owned.extend(check(rule).0);
    }
    owned.sort();
    let before = owned.len();
    owned.dedup();
    assert_eq!(owned.len(), before, "두 규칙이 같은 줄을 맡았다");
    let unowned: Vec<&str> = rows
        .iter()
        .filter(|index| owned.binary_search(index).is_err())
        .map(|index| FIXTURE.lines().nth(*index).unwrap().split('\t').next().unwrap())
        .collect();
    assert!(unowned.is_empty(), "어느 규칙도 대조하지 않은 줄 {}개: {unowned:?}", unowned.len());
    assert_eq!(owned, rows);
}
