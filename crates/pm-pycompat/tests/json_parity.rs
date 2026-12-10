//! 파이썬 대조: `tools/twoway/gen_json_cases.py` 가 `json.dumps(json.loads(글), ensure_ascii=False[, indent=2])` 로 적은 결과와
//! Rust `pyjson::dumps(loads(글))` 의 두 꼴이 바이트로 같은가.
//!
//! 자료 한 줄은 `묶음 이름<TAB>입력 글 hex<TAB>들여쓰기 2 결과 hex<TAB>한 줄 결과 hex` 다. Rust 판만 읽지 못하는 입력은 자료에 없다.

use pm_pycompat::pyjson::{dumps, loads, JsonLayout};

const FIXTURE: &str = include_str!("fixtures/json_dump_cases.txt");
/// 대조하는 묶음(생성기의 `GROUPS`).
const GROUPS: [&str; 6] = ["kinds", "strings", "nesting", "keys", "floats", "integers"];

fn unhex(s: &str) -> String {
    let bytes: Vec<u8> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect();
    String::from_utf8(bytes).unwrap()
}

/// (줄 번호, 묶음, 입력 글, 들여쓰기 2 결과, 한 줄 결과).
fn rows() -> Vec<(usize, &'static str, String, String, String)> {
    FIXTURE
        .lines()
        .enumerate()
        .map(|(index, line)| {
            let parts: Vec<&str> = line.split('\t').collect();
            assert_eq!(parts.len(), 4, "{}행 칸 수", index + 1);
            (index + 1, parts[0], unhex(parts[1]), unhex(parts[2]), unhex(parts[3]))
        })
        .collect()
}

#[test]
fn json_dump_matches_python_fixture() {
    let mut checked = 0;
    let mut failures = Vec::new();
    for (number, group, input, indent2, one_line) in rows() {
        if !GROUPS.contains(&group) {
            continue;
        }
        checked += 1;
        let value = loads(&input).unwrap_or_else(|error| panic!("{number}행 읽기 실패: {error}"));
        for (layout, expected) in [(JsonLayout::Indent2, &indent2), (JsonLayout::OneLine, &one_line)] {
            let got = dumps(&value, layout);
            if &got != expected {
                failures.push(format!("{number}행 {group} {layout:?} {input:.80}\n  Python: {expected:.200}\n  Rust:   {got:.200}"));
            }
        }
    }
    assert!(checked > 0);
    assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.join("\n"));
}

/// 자료의 모든 줄을 대조했는가. 모르는 묶음 이름이나 0건인 묶음이 있으면 실패다.
#[test]
fn every_fixture_row_is_checked() {
    let all = rows();
    let unowned: Vec<(usize, &str)> =
        all.iter().filter(|row| !GROUPS.contains(&row.1)).map(|row| (row.0, row.1)).collect();
    assert!(unowned.is_empty(), "대조하지 않은 줄 {}개: {:?}", unowned.len(), &unowned[..unowned.len().min(5)]);
    for group in GROUPS {
        assert!(all.iter().any(|row| row.1 == group), "자료에 0건인 묶음: {group}");
    }
    assert_eq!(all.len(), FIXTURE.lines().count());
    assert!(!all.is_empty(), "자료가 비었다");
}
