//! 파이썬 대조: `tools/twoway/gen_upstream_rule_cases.py` 가 Python 판 upstream 값 규칙(분류·검증 사유 글)과 설치 쓰기의 순수 규칙
//! (`git status` 바뀐 경로, 카드 다시 열기 알림, 표기 대체 범위)을 입력마다 돌려 적은 결과와 Rust 결과가 같은가(R6-02).
//!
//! 자료 한 줄은 `함수 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. cargo 시험은 Python 을 띄우지 않는다.

use pm_core::install_rules::{is_notation_fallback_scope, parse_status_dirty, session_reopen_notice};
use pm_core::upstream_rules::{classify_upstream, validate_upstream_value};
use pm_pycompat::pyjson::{dumps_str, loads, JValue};

const FIXTURE: &str = include_str!("fixtures/upstream_rule_cases.hex");
const FUNCTIONS: [&str; 5] = ["classify_upstream", "validate_upstream_value", "parse_status_dirty", "session_reopen_notice", "is_notation_fallback_scope"];

fn unhex(text: &str) -> String {
    String::from_utf8((0..text.len()).step_by(2).map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap()).collect()).unwrap()
}

fn list(items: impl IntoIterator<Item = String>) -> String {
    format!("[{}]", items.into_iter().collect::<Vec<_>>().join(","))
}

fn text_arg(args: &JValue, index: usize) -> &str {
    match args {
        JValue::Arr(items) => items[index].as_str().unwrap(),
        other => panic!("인자 목록이 아니다: {other:?}"),
    }
}

/// Rust 결과를 Python `json.dumps(…, separators=(",", ":"), ensure_ascii=False)` 꼴로.
fn rust_result(name: &str, args: &JValue) -> String {
    match name {
        "classify_upstream" => dumps_str(classify_upstream(text_arg(args, 0)).name()),
        "validate_upstream_value" => match validate_upstream_value(text_arg(args, 0)) {
            Ok(()) => "[true,\"\"]".to_string(),
            Err(reason) => format!("[false,{}]", dumps_str(&reason)),
        },
        "parse_status_dirty" => list(parse_status_dirty(text_arg(args, 0)).iter().map(|path| dumps_str(path))),
        "session_reopen_notice" => {
            let JValue::Arr(items) = args else { panic!("인자 목록이 아니다") };
            let JValue::Arr(paths) = &items[0] else { panic!("경로 목록이 아니다") };
            let paths: Vec<&str> = paths.iter().map(|path| path.as_str().unwrap()).collect();
            session_reopen_notice(&paths).map_or("null".to_string(), dumps_str)
        }
        "is_notation_fallback_scope" => is_notation_fallback_scope(text_arg(args, 0)).to_string(),
        other => panic!("모르는 함수: {other}"),
    }
}

/// 자료의 사례마다 Rust 결과가 Python 결과와 같다. 함수마다 사례가 하나 이상이다.
#[test]
fn upstream_and_install_rules_match_python() {
    let mut counts = [0usize; FUNCTIONS.len()];
    let mut differences = Vec::new();
    for line in FIXTURE.lines().filter(|line| !line.is_empty()) {
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(fields.len(), 3, "{line}");
        let (name, args_text, expected) = (fields[0], unhex(fields[1]), unhex(fields[2]));
        let args = loads(&args_text).unwrap();
        let actual = rust_result(name, &args);
        counts[FUNCTIONS.iter().position(|known| *known == name).unwrap()] += 1;
        if actual != expected {
            differences.push(format!("{name} {args_text}: Python {expected} / Rust {actual}"));
        }
    }
    assert!(differences.is_empty(), "{} 다름:\n{}", differences.len(), differences.join("\n"));
    for (name, count) in FUNCTIONS.iter().zip(counts) {
        assert!(count > 0, "{name} 사례 0건");
    }
}
