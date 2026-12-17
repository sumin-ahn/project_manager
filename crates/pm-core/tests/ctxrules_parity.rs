//! 파이썬 대조: `tools/twoway/gen_ctxrules_cases.py` 가 Python 판 ctx 순수 규칙(쓴 %·구간·안내 글·세션·경계 키·진행 중 작업 줄·snapshot
//! 상한·봉투·원칙 레지스트리 해석과 판정)을 입력마다 돌려 적은 결과와 Rust 결과가 같은가 (T-1146 설계 12장).
//!
//! 자료 한 줄은 `묶음 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 안내 글의 명령 표기는 생성기가 Rust 판 표기로 바꿔 적었다. 레지스트리 입력
//! `canonical` 은 저장소의 출하 레지스트리 파일이다(생성기와 같은 파일을 읽는다).

use pm_core::ctx_recovery::{
    build_ctx_guard_guidance, cap_snapshot_sections, claimed_tickets_line, classify, context_used_pct, fold_join, hook_envelope,
    inflight_capped_line, inflight_safe_text, safe_marker_key, safe_session_id, uncollected_copies_line, unfinished_raw_line,
    warn2_threshold, CtxThresholds, GuidanceLevel, CTX_GUARD_CONTINUITY_GUIDANCE, CTX_GUARD_REQUIRED_EXPRESSIONS,
    PRECOMPACT_BREADCRUMB, SNAPSHOT_HEARSAY_WARNING,
};
use pm_core::principle_rules::{judge_recall, merge_layers, parse_registry, RecallOn, RecallResult, RuleLayer};
use pm_pycompat::pyjson::{loads, JValue};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

const FIXTURE: &str = include_str!("fixtures/ctxrules_cases.hex");
/// 자료의 묶음 이름(생성기 `GROUPS` 와 같은 차례).
const GROUPS: [&str; 16] = [
    "used_pct", "classify", "guidance", "session_key", "marker_key", "safe_text", "fold_join", "capped", "uncollected", "unfinished",
    "claimed", "cap", "envelope", "constants", "parse", "judge",
];
/// 출하 레지스트리를 가리키는 입력 이름.
const CANONICAL: &str = "canonical";

fn unhex(text: &str) -> String {
    let bytes: Vec<u8> = (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect();
    String::from_utf8(bytes).unwrap()
}

fn rows() -> Vec<(&'static str, JValue, JValue)> {
    FIXTURE
        .lines()
        .map(|line| {
            let mut parts = line.split('\t');
            let group = parts.next().unwrap();
            let args = loads(&unhex(parts.next().unwrap())).unwrap();
            let result = loads(&unhex(parts.next().unwrap())).unwrap();
            (group, args, result)
        })
        .collect()
}

fn arg(args: &JValue, index: usize) -> &JValue {
    match args {
        JValue::Arr(items) => &items[index],
        _ => panic!("입력은 목록이다"),
    }
}

fn text(args: &JValue, index: usize) -> &str {
    arg(args, index).as_str().unwrap()
}

fn int(args: &JValue, index: usize) -> i128 {
    match arg(args, index) {
        JValue::Int(number) => *number,
        other => panic!("정수가 아니다: {other:?}"),
    }
}

fn opt_int(args: &JValue, index: usize) -> Option<i64> {
    match arg(args, index) {
        JValue::Null => None,
        _ => Some(i64::try_from(int(args, index)).unwrap()),
    }
}

fn strings(value: &JValue) -> Vec<String> {
    match value {
        JValue::Arr(items) => items.iter().map(|item| item.as_str().unwrap().to_string()).collect(),
        _ => panic!("글 목록이 아니다"),
    }
}

fn list(value: &JValue) -> Vec<JValue> {
    match value {
        JValue::Arr(items) => items.clone(),
        _ => panic!("목록이 아니다"),
    }
}

fn s(value: &str) -> JValue {
    JValue::Str(value.to_string())
}

fn registry(name: &str) -> String {
    if name != CANONICAL {
        return name.to_string();
    }
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join(".project_manager").join("wiki").join("pm_principles.md");
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn recall_value(result: Option<RecallResult>) -> JValue {
    let Some(result) = result else { return JValue::Null };
    let mut pairs = vec![
        ("count".to_string(), JValue::Int(result.count as i128)),
        ("keys".to_string(), JValue::Arr(result.keys.iter().map(|key| s(key)).collect())),
        ("text".to_string(), s(&result.text)),
    ];
    if let Some(broken) = result.broken {
        pairs.push(("broken".to_string(), JValue::Int(broken as i128)));
    }
    JValue::Obj(pairs)
}

fn evaluate(group: &str, args: &JValue) -> JValue {
    match group {
        "used_pct" => {
            let tokens = u64::try_from(int(args, 0)).unwrap();
            JValue::Int(i128::from(context_used_pct(tokens, i64::try_from(int(args, 1)).unwrap())))
        }
        "classify" => {
            let thresholds = CtxThresholds { checkpoint_at_pct: opt_int(args, 1).unwrap(), precompact_at_pct: opt_int(args, 2).unwrap() };
            let used = opt_int(args, 0).unwrap();
            JValue::Arr(vec![s(classify(used, thresholds).as_str()), JValue::Int(i128::from(warn2_threshold(thresholds)))])
        }
        "guidance" => {
            let level: GuidanceLevel = text(args, 0).parse().unwrap();
            s(&build_ctx_guard_guidance(level, opt_int(args, 1), opt_int(args, 2)))
        }
        "session_key" => s(&safe_session_id(text(args, 0))),
        "marker_key" => s(&safe_marker_key(text(args, 0))),
        "safe_text" => s(&inflight_safe_text(text(args, 0))),
        "fold_join" => s(&fold_join(&strings(arg(args, 0)), usize::try_from(int(args, 1)).unwrap(), text(args, 2))),
        "capped" => s(&inflight_capped_line(text(args, 0), text(args, 1), text(args, 2))),
        "uncollected" => s(&uncollected_copies_line(&list(arg(args, 0)))),
        "unfinished" => s(&unfinished_raw_line(&list(arg(args, 0)), text(args, 1))),
        "claimed" => s(&claimed_tickets_line(&strings(arg(args, 0)))),
        "cap" => s(&cap_snapshot_sections(text(args, 0), &strings(arg(args, 1)), usize::try_from(int(args, 2)).unwrap())),
        "envelope" => s(&hook_envelope(text(args, 0), *arg(args, 1) == JValue::Bool(true))),
        "constants" => match text(args, 0) {
            "CTX_GUARD_CONTINUITY_GUIDANCE" => s(CTX_GUARD_CONTINUITY_GUIDANCE),
            "_PRECOMPACT_BREADCRUMB" => s(PRECOMPACT_BREADCRUMB),
            "SNAPSHOT_HEARSAY_WARNING" => s(SNAPSHOT_HEARSAY_WARNING),
            "CTX_GUARD_REQUIRED_EXPRESSIONS" => JValue::Arr(CTX_GUARD_REQUIRED_EXPRESSIONS.iter().map(|text| s(text)).collect()),
            other => panic!("모르는 상수: {other}"),
        },
        "parse" => {
            let (rules, broken) = parse_registry(&registry(text(args, 0)), RuleLayer::Shipped);
            let rules = rules
                .into_iter()
                .map(|rule| {
                    let optional = |value: Option<&str>| value.map_or(JValue::Null, s);
                    JValue::Arr(vec![s(&rule.bundle), optional(rule.on.map(RecallOn::as_str)), optional(rule.source.as_deref()), s(&rule.text)])
                })
                .collect();
            JValue::Arr(vec![JValue::Arr(rules), JValue::Int(broken as i128)])
        }
        "judge" => {
            let (rules, broken) = parse_registry(&registry(text(args, 0)), RuleLayer::Shipped);
            let rules = merge_layers(rules, Vec::new());
            let on: RecallOn = text(args, 1).parse().unwrap();
            let seen: BTreeSet<String> = strings(arg(args, 3)).into_iter().collect();
            recall_value(judge_recall(&rules, broken, on, text(args, 2), &seen))
        }
        other => panic!("모르는 묶음: {other}"),
    }
}

#[test]
fn rows_match_python() {
    let all = rows();
    let mut mismatches = Vec::new();
    for (group, args, expected) in &all {
        let got = evaluate(group, args);
        if &got != expected {
            let shown = |value: &JValue| format!("{value:?}").chars().take(400).collect::<String>();
            mismatches.push(format!("{group} {}\n  Python {}\n  Rust   {}", shown(args), shown(expected), shown(&got)));
        }
    }
    assert!(!all.is_empty() && all.len() == FIXTURE.lines().count(), "자료의 모든 줄을 대조한다: {}", all.len());
    assert!(mismatches.is_empty(), "{}건 다름(대조 {}건):\n{}", mismatches.len(), all.len(), mismatches.join("\n"));
}

#[test]
fn every_group_has_rows_and_no_unknown_group() {
    let mut per_group: BTreeMap<&str, usize> = BTreeMap::new();
    for (group, _, _) in rows() {
        assert!(GROUPS.contains(&group), "모르는 묶음: {group}");
        *per_group.entry(group).or_default() += 1;
    }
    for group in GROUPS {
        assert!(per_group.get(group).copied().unwrap_or(0) > 0, "줄이 없는 묶음: {group}");
    }
}
