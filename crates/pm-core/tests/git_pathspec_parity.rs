//! git 대조: `tools/twoway/gen_git_pathspec_cases.py` 가 Linux git 으로 잰 경로 조건의 맞은 잎과 Rust `GlobSpec`·`LiteralSpec`
//! 의 맞은 잎이 같은가.
//!
//! 자료 한 줄은 `묶음 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. `leaves` 묶음이 잎 목록(경로 바이트 hex, 종류)이고 나머지
//! 묶음(`covers`, `random`, `prefix`, `literal`)은 줄마다 잎 목록 전체에 대해 맞춘 잎 집합을 단언한다. 이 자료는 Linux git 의 뜻이
//! 정답이고 Rust 는 OS 마다 같은 규칙이라 모든 OS 에서 같은 단언을 한다(T-1111 다른 동작 2·3).

use pm_core::git_pathspec::{GlobSpec, LiteralSpec};
use pm_pycompat::pyjson::{loads, JValue};

const FIXTURE: &str = include_str!("fixtures/git_pathspec_cases.hex");
const GROUPS: [&str; 5] = ["leaves", "covers", "random", "prefix", "literal"];
/// `random` 묶음의 바꿈 13가지(생성기 `RANDOM_KINDS`).
const RANDOM_KINDS: [&str; 13] = [
    "leaf", "dirprefix", "star_seg", "star_in_seg", "lead_ss", "mid_ss", "trail_ss", "case", "dot", "slash2", "trailing_slash",
    "two_star", "special",
];

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

struct Row {
    line: usize,
    group: String,
    args: Vec<JValue>,
    result: JValue,
}

fn rows() -> Vec<Row> {
    FIXTURE
        .lines()
        .enumerate()
        .map(|(index, line)| {
            let mut fields = line.split('\t');
            let group = fields.next().unwrap().to_string();
            let args = loads(&String::from_utf8(unhex(fields.next().unwrap())).unwrap()).unwrap();
            let result = loads(&String::from_utf8(unhex(fields.next().unwrap())).unwrap()).unwrap();
            assert!(fields.next().is_none(), "{}번 줄 칸 수", index + 1);
            let JValue::Arr(args) = args else { panic!("{}번 줄 입력이 목록이 아님", index + 1) };
            Row { line: index + 1, group, args, result }
        })
        .collect()
}

fn text(value: &JValue) -> &str {
    value.as_str().unwrap_or_else(|| panic!("글이 아님: {value:?}"))
}

/// 잎 목록(바이트, gitlink 인가).
fn leaves(rows: &[Row]) -> Vec<(Vec<u8>, bool)> {
    rows.iter()
        .filter(|row| row.group == "leaves")
        .map(|row| (unhex(text(&row.args[0])), text(&row.result) == "gitlink"))
        .collect()
}

/// 맞은 잎 hex 의 정렬 목록. 조건이 None 이면 None.
fn matched(leaves: &[(Vec<u8>, bool)], matches: Option<&dyn Fn(&[u8], bool) -> bool>) -> Option<Vec<String>> {
    let matches = matches?;
    let mut out: Vec<String> = leaves.iter().filter(|(leaf, gitlink)| matches(leaf, *gitlink)).map(|(leaf, _)| hex(leaf)).collect();
    out.sort();
    Some(out)
}

fn expected(result: &JValue) -> Option<Vec<String>> {
    match result {
        JValue::Null => None,
        JValue::Arr(items) => Some(items.iter().map(|item| text(item).to_string()).collect()),
        other => panic!("결과 꼴: {other:?}"),
    }
}

/// 줄 하나를 대조한다(맡은 묶음이 아니면 None).
fn check(leaves: &[(Vec<u8>, bool)], row: &Row) -> Option<Result<(), String>> {
    let got = match row.group.as_str() {
        "covers" | "random" | "prefix" => {
            let spec = GlobSpec::from_covers(text(&row.args[0]), text(&row.args[1]));
            let matcher = spec.as_ref().map(|spec| move |leaf: &[u8], gitlink: bool| spec.matches(leaf, gitlink));
            matched(leaves, matcher.as_ref().map(|m| m as &dyn Fn(&[u8], bool) -> bool))
        }
        "literal" => {
            let spec = LiteralSpec::new(text(&row.args[0]), text(&row.args[1]));
            let matcher = spec.as_ref().map(|spec| move |leaf: &[u8], gitlink: bool| spec.matches(leaf, gitlink));
            matched(leaves, matcher.as_ref().map(|m| m as &dyn Fn(&[u8], bool) -> bool))
        }
        _ => return None,
    };
    let want = expected(&row.result);
    Some(if got == want { Ok(()) } else { Err(format!("{}번 줄 {} {:?}: Rust {got:?} / git {want:?}", row.line, row.group, row.args)) })
}

#[test]
fn pathspec_matching_equals_git() {
    let rows = rows();
    let leaves = leaves(&rows);
    let mut failures = Vec::new();
    let mut checked = 0usize;
    for row in &rows {
        if let Some(result) = check(&leaves, row) {
            checked += 1;
            if let Err(message) = result {
                failures.push(message);
            }
        }
    }
    assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.join("\n"));
    assert_eq!(checked + leaves.len(), rows.len());
}

/// 모든 줄이 알려진 묶음이고 묶음 다섯이 모두 있으며 `leaves` 밖의 모든 줄이 대조된다. 무작위 묶음에는 바꿈 13가지가 모두
/// 있고 잎 목록에는 gitlink·심볼릭 링크·UTF-8 아닌 이름이 있다(입력 분포).
#[test]
fn every_fixture_row_is_checked() {
    let rows = rows();
    assert!(!rows.is_empty());
    let leaves = leaves(&rows);
    for group in GROUPS {
        assert!(rows.iter().any(|row| row.group == group), "0행 묶음: {group}");
    }
    for row in &rows {
        assert!(GROUPS.contains(&row.group.as_str()), "{}번 줄 모르는 묶음 {}", row.line, row.group);
        if row.group != "leaves" {
            assert!(check(&leaves, row).is_some(), "{}번 줄이 대조되지 않음", row.line);
        }
    }
    for kind in RANDOM_KINDS {
        let count = rows.iter().filter(|row| row.group == "random" && row.args.get(2).map(text) == Some(kind)).count();
        assert!(count >= 100, "무작위 바꿈 {kind}: {count}");
    }
    let kinds = |name: &str| rows.iter().filter(|row| row.group == "leaves" && text(&row.result) == name).count();
    assert!(kinds("gitlink") >= 2 && kinds("link") >= 2 && kinds("file") >= 50);
    assert!(leaves.iter().any(|(leaf, _)| std::str::from_utf8(leaf).is_err()), "UTF-8 아닌 잎이 없음");
    let with = |needle: &str| rows.iter().filter(|row| row.group != "leaves" && text(&row.args[0]).contains(needle)).count();
    assert!(with("[") > 20 && with("\\") > 20 && with("**") > 100 && with("?") > 20, "특수 글자 조건 분포");
    // 답이 한쪽뿐인 비교가 아니다.
    let nonempty = rows.iter().filter(|row| matches!(&row.result, JValue::Arr(items) if !items.is_empty())).count();
    let empty = rows.iter().filter(|row| matches!(&row.result, JValue::Arr(items) if items.is_empty())).count();
    assert!(nonempty > 1000 && empty > 100, "맞은 잎이 있는 줄 {nonempty}, 없는 줄 {empty}");
}
