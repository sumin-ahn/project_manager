//! 파이썬 대조: `tools/twoway/gen_review_state_cases.py` 가 Python 판 리뷰 상태(요약, 수락한 지적, 선언 수집, 남은 리뷰
//! 건수, 완료 판정 사유, pm-verified 증거)와 라운드 검증 판정을 입력마다 돌려 적은 기록과 Rust 기록이 바이트까지 같은가.
//!
//! 자료 한 줄은 `묶음<TAB>입력 JSON hex<TAB>기록 JSON hex` 다. 기록은 대조 장치와 같은
//! `examples/review_state_records/record.rs` 가 만든다. 시험마다 맡은 묶음만 대조하고, 모든 줄이 어느 한 시험에
//! 맡겨졌는지는 `every_fixture_row_is_checked` 가 본다. 실패 글에는 입력의 첫 칸(시험·사례 이름)을 싣는다.

#[path = "../examples/review_state_records/record.rs"]
mod record;

const FIXTURE: &str = include_str!("fixtures/review_state_cases.hex");

/// 묶음을 맡는 시험 이름과 그 묶음.
const OWNERS: [(&str, &str); 3] = [
    ("tests_rows_match_python", "tests"),
    ("branch_rows_match_python", "branch"),
    ("round_problem_rows_match_python", "rounds"),
];

fn unhex(text: &str) -> String {
    String::from_utf8((0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect())
        .expect("UTF-8 자료")
}

/// 입력 JSON 의 첫 칸 — 시험 이름이나 사례 이름(rounds 묶음은 입력 전체의 앞부분).
fn input_name(input: &str) -> String {
    match pm_pycompat::pyjson::loads(input) {
        Ok(pm_pycompat::pyjson::JValue::Arr(items)) => match items.first() {
            Some(pm_pycompat::pyjson::JValue::Str(name)) => name.clone(),
            _ => input.chars().take(200).collect(),
        },
        _ => input.chars().take(200).collect(),
    }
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
            Ok(got) => failures.push(format!("{}번째 줄 {}\n  Python: {want}\n  Rust:   {got}", index + 1, input_name(&input))),
            Err(message) => failures.push(format!("{}번째 줄 {}\n  Rust 오류: {message}", index + 1, input_name(&input))),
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
fn tests_rows_match_python() {
    assert_group("tests");
}

#[test]
fn branch_rows_match_python() {
    assert_group("branch");
}

#[test]
fn round_problem_rows_match_python() {
    assert_group("rounds");
}

#[test]
fn every_fixture_row_is_checked() {
    let total = FIXTURE.lines().count();
    assert!(total > 0, "자료 0행");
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
