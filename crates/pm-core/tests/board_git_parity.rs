//! 파이썬 대조: `tools/twoway/gen_board_git_cases.py` 가 Python 판 board git 동기의 순수 규칙·안내 글을 입력마다 돌려 적은
//! 결과와 Rust 결과가 같은가.
//!
//! 자료 한 줄은 `묶음 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 바이트 입력·결과는 hex 글이다. 안내 글 묶음의 결과는
//! Python 이 표준 오류에 찍은 글(줄마다 `\n`)이다. 모든 줄이 어느 한 대조에 맡겨졌는지는 `every_fixture_row_is_checked` 가 본다.

use pm_core::board_git_rules::{gitattributes_block, parse_porcelain_z, ticket_status_in_tree};
use pm_core::gitattributes_rules::{areas_union_declared, gitattributes_merge_attr, gitattributes_pattern_matches};
use pm_pycompat::pyjson::{dumps_str, loads, JValue};

const FIXTURE: &str = include_str!("fixtures/board_git_cases.hex");
/// 판정·해석 규칙 묶음(`rule` 이 맡는다).
const RULE_GROUPS: [&str; 5] = [
    "gitattributes_pattern_matches",
    "gitattributes_merge_attr",
    "areas_union_declared",
    "parse_porcelain_z",
    "ticket_status_in_tree",
];
/// 안내 글 묶음(`text` 가 맡는다).
const TEXT_GROUPS: [&str; 1] = [
    "blocks",
];

fn unhex_bytes(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn unhex(s: &str) -> String {
    String::from_utf8(unhex_bytes(s)).unwrap()
}

/// 비교용 결과 값 — Python `json.dumps(..., separators=(",", ":"), ensure_ascii=False)` 와 같은 글로 바꾼다.
enum J {
    Null,
    Bool(bool),
    Str(String),
    List(Vec<J>),
}

impl J {
    fn dump(&self) -> String {
        match self {
            J::Null => "null".into(),
            J::Bool(b) => (if *b { "true" } else { "false" }).into(),
            J::Str(s) => dumps_str(s),
            J::List(items) => format!("[{}]", items.iter().map(J::dump).collect::<Vec<_>>().join(",")),
        }
    }
}

fn s(text: impl Into<String>) -> J {
    J::Str(text.into())
}

fn opt(text: Option<impl Into<String>>) -> J {
    text.map(s).unwrap_or(J::Null)
}

fn pairs(entries: &[(String, String)]) -> J {
    J::List(entries.iter().map(|(a, b)| J::List(vec![s(a), s(b)])).collect())
}

fn arg_str(arg: &JValue) -> &str {
    arg.as_str().unwrap_or_else(|| panic!("글 인자가 아니다: {arg:?}"))
}

fn arg_strs(arg: &JValue) -> Vec<String> {
    let JValue::Arr(items) = arg else { panic!("목록 인자가 아니다: {arg:?}") };
    items.iter().map(|item| arg_str(item).to_string()).collect()
}

fn refs(items: &[String]) -> Vec<&str> {
    items.iter().map(String::as_str).collect()
}

/// 판정·해석 규칙.
fn rule(name: &str, a: &[JValue]) -> Option<J> {
    let targets = |arg: &JValue| arg_strs(arg);
    Some(match name {
        "gitattributes_pattern_matches" => {
            let t = targets(&a[1]);
            J::Bool(gitattributes_pattern_matches(arg_str(&a[0]), &refs(&t)))
        }
        "gitattributes_merge_attr" => {
            let t = targets(&a[1]);
            opt(gitattributes_merge_attr(arg_str(&a[0]), &refs(&t)))
        }
        "areas_union_declared" => {
            let t = targets(&a[1]);
            J::Bool(areas_union_declared(arg_str(&a[0]), &refs(&t)))
        }
        "parse_porcelain_z" => pairs(&parse_porcelain_z(arg_str(&a[0]))),
        "ticket_status_in_tree" => opt(ticket_status_in_tree(arg_str(&a[0]), arg_str(&a[1]))),
        _ => return None,
    })
}

/// 배포하는 글.
fn text(name: &str, a: &[JValue]) -> Option<J> {
    (name == "blocks" && arg_str(&a[0]) == "gitattributes").then(|| s(gitattributes_block()))
}

/// `check` 가 맡는 줄을 모두 돌려 (맡은 줄 번호, 불일치 글).
fn check(check: fn(&str, &[JValue]) -> Option<J>) -> (Vec<usize>, Vec<String>) {
    let mut owned = Vec::new();
    let mut failures = Vec::new();
    for (index, line) in FIXTURE.lines().enumerate() {
        let parts: Vec<&str> = line.split('\t').collect();
        let (name, input, want) = (parts[0], unhex(parts[1]), unhex(parts[2]));
        let JValue::Arr(args) = loads(&input).expect("입력 JSON") else { panic!("입력은 목록") };
        let Some(got) = check(name, &args) else { continue };
        owned.push(index);
        if got.dump() != want {
            failures.push(format!("{name} {input}\n  Python: {want}\n  Rust:   {}", got.dump()));
        }
    }
    (owned, failures)
}

#[test]
fn rules_match_python() {
    let (owned, failures) = check(rule);
    assert!(!owned.is_empty());
    assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn texts_match_python() {
    let (owned, failures) = check(text);
    assert!(!owned.is_empty());
    assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn every_fixture_row_is_checked() {
    let rows: Vec<usize> = (0..FIXTURE.lines().count()).collect();
    let mut owned: Vec<usize> = Vec::new();
    for checker in [rule as fn(&str, &[JValue]) -> Option<J>, text] {
        owned.extend(check(checker).0);
    }
    owned.sort();
    let before = owned.len();
    owned.dedup();
    assert_eq!(owned.len(), before, "두 대조가 같은 줄을 맡았다");
    let unowned: Vec<&str> = rows
        .iter()
        .filter(|index| owned.binary_search(index).is_err())
        .map(|index| FIXTURE.lines().nth(*index).unwrap().split('\t').next().unwrap())
        .collect();
    assert!(unowned.is_empty(), "어느 대조도 맡지 않은 줄 {}개: {unowned:?}", unowned.len());
    assert_eq!(owned, rows);
    for group in RULE_GROUPS.iter().chain(TEXT_GROUPS.iter()) {
        assert!(FIXTURE.lines().any(|line| line.split('\t').next() == Some(*group)), "자료에 0건인 묶음: {group}");
    }
}
