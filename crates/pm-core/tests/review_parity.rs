//! 파이썬 대조: `tools/twoway/gen_review_cases.py` 가 Python 판 리뷰 기록 읽기(review_form 의 읽기 쪽, review_verdict
//! 전부)를 입력마다 돌려 적은 기록과 Rust 기록이 바이트까지 같은가.
//!
//! 자료 한 줄은 `묶음<TAB>입력 JSON hex<TAB>기록 JSON hex` 다. 기록은 대조 장치와 같은 `examples/review_records/record.rs`
//! 가 만든다. 시험마다 맡은 묶음만 대조하고, 모든 줄이 어느 한 시험에 맡겨졌는지는 `every_fixture_row_is_checked` 가 본다.

#[path = "../examples/review_records/record.rs"]
mod record;

const FIXTURE: &str = include_str!("fixtures/review_cases.hex");

/// 묶음을 맡는 시험 이름과 그 묶음.
const OWNERS: [(&str, &str); 6] = [
    ("json_rows_match_python", "json"),
    ("form_rows_match_python", "form"),
    ("marker_rows_match_python", "marker"),
    ("verdict_rows_match_python", "verdict"),
    ("verify_row_rows_match_python", "verify_row"),
    ("expected_match_rows_match_python", "expected_match"),
];

fn unhex(text: &str) -> String {
    String::from_utf8((0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect())
        .expect("UTF-8 자료")
}

/// `group` 줄을 모두 대조해 (맡은 줄 번호, 불일치 글) 을 돌려준다.
fn check(group: &str) -> (Vec<usize>, Vec<String>) {
    let mut owned = Vec::new();
    let mut failures = Vec::new();
    for (index, line) in FIXTURE.lines().enumerate() {
        let parts: Vec<&str> = line.split('\t').collect();
        assert_eq!(parts.len(), 3, "{}번째 줄의 칸 수", index + 1);
        if parts[0] != group {
            continue;
        }
        owned.push(index);
        let (input, want) = (unhex(parts[1]), unhex(parts[2]));
        match record::record_for(group, &input) {
            Ok(got) if got == want => {}
            Ok(got) => failures.push(format!("{}번째 줄 {input}\n  Python: {want}\n  Rust:   {got}", index + 1)),
            Err(message) => failures.push(format!("{}번째 줄 {input}\n  Rust 오류: {message}", index + 1)),
        }
    }
    (owned, failures)
}

fn assert_group(group: &str) {
    let (owned, failures) = check(group);
    assert!(!owned.is_empty(), "{group} 묶음 0행");
    assert!(failures.is_empty(), "{group} {}건 불일치:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn json_rows_match_python() {
    assert_group("json");
}

#[test]
fn form_rows_match_python() {
    assert_group("form");
}

#[test]
fn marker_rows_match_python() {
    assert_group("marker");
}

#[test]
fn verdict_rows_match_python() {
    assert_group("verdict");
}

#[test]
fn verify_row_rows_match_python() {
    assert_group("verify_row");
}

#[test]
fn expected_match_rows_match_python() {
    assert_group("expected_match");
}

#[test]
fn every_fixture_row_is_checked() {
    let total = FIXTURE.lines().count();
    let mut owned: Vec<usize> = Vec::new();
    for (test, group) in OWNERS {
        let (rows, _) = check(group);
        assert!(!rows.is_empty(), "{test} 이 맡은 {group} 묶음이 0행");
        owned.extend(rows);
    }
    owned.sort();
    let before = owned.len();
    owned.dedup();
    assert_eq!(owned.len(), before, "두 시험이 같은 줄을 맡았다");
    let unowned: Vec<String> = FIXTURE
        .lines()
        .enumerate()
        .filter(|(index, _)| owned.binary_search(index).is_err())
        .map(|(index, line)| format!("{}번째 줄 묶음 {}", index + 1, line.split('\t').next().unwrap()))
        .collect();
    assert!(unowned.is_empty(), "어느 시험도 대조하지 않은 줄 {}개: {unowned:?}", unowned.len());
    assert_eq!(owned.len(), total);
}
