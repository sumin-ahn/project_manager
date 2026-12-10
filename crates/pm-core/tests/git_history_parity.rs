//! git 대조: `tools/twoway/gen_git_history_cases.py` 가 Linux git 으로 잰 범위·날짜 질문의 답과 부모별 바뀐 잎이 Rust 이력
//! 단순화 흉내(`git_history`)의 답과 같은가.
//!
//! 자료 한 줄은 `묶음 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. `history` 묶음이 저장소마다 일괄 조회 출력 전체이고 나머지
//! 묶음(`limited`, `union`, `first`, `parse`)이 그 저장소의 질문이다. 경로 조건은 covers 글롭으로 적혀 있고 Rust 는
//! `GlobSpec::from_covers(글롭, "")` 로 맞춘다.

use pm_core::git_history::{first_shown, limited_nonempty, History};
use pm_core::git_pathspec::GlobSpec;
use pm_pycompat::pyjson::{loads, JValue};
use std::collections::HashMap;

const FIXTURE: &str = include_str!("fixtures/git_history_cases.hex");
const GROUPS: [&str; 5] = ["history", "limited", "union", "first", "parse"];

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
            let JValue::Arr(args) = args else { panic!("{}번 줄 입력이 목록이 아님", index + 1) };
            Row { line: index + 1, group, args, result }
        })
        .collect()
}

fn text(value: &JValue) -> &str {
    value.as_str().unwrap_or_else(|| panic!("글이 아님: {value:?}"))
}

fn number(value: &JValue) -> i128 {
    match value {
        JValue::Int(number) => *number,
        other => panic!("정수가 아님: {other:?}"),
    }
}

fn texts(value: &JValue) -> Vec<String> {
    let JValue::Arr(items) = value else { panic!("목록이 아님: {value:?}") };
    items.iter().map(|item| text(item).to_string()).collect()
}

/// 저장소 번호 → 받은 이력(끝까지).
fn histories(rows: &[Row]) -> HashMap<i128, History> {
    rows.iter()
        .filter(|row| row.group == "history")
        .map(|row| {
            let mut history = History::new();
            history.extend(text(&row.result)).unwrap_or_else(|reason| panic!("{}번 줄 이력 해석 실패: {reason}", row.line));
            history.finish();
            (number(&row.args[0]), history)
        })
        .collect()
}

fn matcher(globs: &[String]) -> impl Fn(&[u8], bool) -> bool {
    let specs: Vec<GlobSpec> =
        globs.iter().map(|glob| GlobSpec::from_covers(glob, "").unwrap_or_else(|| panic!("지원 밖 글롭: {glob}"))).collect();
    move |leaf: &[u8], gitlink: bool| specs.iter().any(|spec| spec.matches(leaf, gitlink))
}

/// 줄 하나를 대조한다(맡은 묶음이 아니면 None).
fn check(histories: &HashMap<i128, History>, row: &Row) -> Option<Result<(), String>> {
    let history = |row: &Row| &histories[&number(&row.args[0])];
    let (got, want) = match row.group.as_str() {
        "limited" | "union" => {
            let matches = matcher(&texts(&row.args[3]));
            let got = limited_nonempty(history(row), text(&row.args[1]), text(&row.args[2]), &matches);
            (format!("{got:?}"), format!("{:?}", Ok::<bool, ()>(matches!(row.result, JValue::Bool(true)))))
        }
        "first" => {
            let matches = matcher(&texts(&row.args[2]));
            let got = first_shown(history(row), text(&row.args[1]), &matches);
            (format!("{got:?}"), format!("{:?}", Ok::<Option<String>, ()>(row.result.as_str().map(str::to_string))))
        }
        "parse" => {
            let parent = row.args[2].as_str();
            let got = history(row).changed_leaves(text(&row.args[1]), parent).map(|leaves| {
                let mut leaves: Vec<(String, bool)> = leaves.iter().map(|(leaf, gitlink)| (hex(leaf), *gitlink)).collect();
                leaves.sort();
                leaves
            });
            let JValue::Arr(items) = &row.result else { panic!("parse 결과 꼴") };
            let want: Vec<(String, bool)> = items
                .iter()
                .map(|item| {
                    let JValue::Arr(pair) = item else { panic!("잎 꼴") };
                    (text(&pair[0]).to_string(), matches!(pair[1], JValue::Bool(true)))
                })
                .collect();
            (format!("{got:?}"), format!("{:?}", Ok::<Vec<(String, bool)>, ()>(want)))
        }
        _ => return None,
    };
    Some(if got == want { Ok(()) } else { Err(format!("{}번 줄 {} {:?}: Rust {got} / git {want}", row.line, row.group, row.args)) })
}

#[test]
fn history_walk_equals_git() {
    let rows = rows();
    let histories = histories(&rows);
    let mut failures = Vec::new();
    for row in &rows {
        if let Some(Err(message)) = check(&histories, row) {
            failures.push(message);
        }
    }
    assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.iter().take(20).cloned().collect::<Vec<_>>().join("\n"));
}

/// 모든 줄이 알려진 묶음이고 묶음 다섯이 모두 있으며 `history` 밖의 모든 줄이 대조된다. 이력에는 병합, 부모보다 이른 커밋
/// 시각, 지움, gitlink, 고아 뿌리, 인용 이름이 있고 범위 답은 참·거짓이 모두 있다(입력 분포).
#[test]
fn every_fixture_row_is_checked() {
    let rows = rows();
    assert!(!rows.is_empty());
    let histories = histories(&rows);
    for group in GROUPS {
        assert!(rows.iter().any(|row| row.group == group), "0행 묶음: {group}");
    }
    for row in &rows {
        assert!(GROUPS.contains(&row.group.as_str()), "{}번 줄 모르는 묶음 {}", row.line, row.group);
        if row.group != "history" {
            assert!(check(&histories, row).is_some(), "{}번 줄이 대조되지 않음", row.line);
        }
    }
    let (mut merges, mut skewed, mut deletions, mut gitlinks, mut quoted, mut orphan_repos) = (0, 0, 0, 0, 0, 0);
    for row in rows.iter().filter(|row| row.group == "history") {
        let mut times: HashMap<&str, i64> = HashMap::new();
        let mut parents: Vec<(&str, Vec<&str>)> = Vec::new();
        for line in text(&row.result).split('\n') {
            if let Some(header) = line.strip_prefix('\x01') {
                let (head, parent_text) = header.split_once('\x01').unwrap();
                let fields: Vec<&str> = head.split(' ').collect();
                times.insert(fields[0], fields[2].parse().unwrap());
                parents.push((fields[0], parent_text.split(' ').filter(|p| !p.is_empty()).collect()));
            } else if let Some(raw) = line.strip_prefix(':') {
                let (meta, name) = raw.split_once('\t').unwrap();
                deletions += usize::from(meta.ends_with(" D"));
                gitlinks += usize::from(meta.contains("160000"));
                quoted += usize::from(name.starts_with('"'));
            }
        }
        merges += parents.iter().filter(|(_, ps)| ps.len() > 1).count();
        skewed += parents.iter().filter(|(c, ps)| ps.iter().any(|p| times[p] > times[c])).count();
        orphan_repos += usize::from(parents.iter().filter(|(_, ps)| ps.is_empty()).count() > 1);
    }
    assert!(merges >= 50 && skewed >= 50 && deletions >= 20 && gitlinks >= 20 && quoted >= 50 && orphan_repos >= 5,
        "분포: 병합 {merges}, 이른 시각 {skewed}, 지움 {deletions}, gitlink {gitlinks}, 인용 {quoted}, 고아 뿌리 저장소 {orphan_repos}");
    let answers = |value: bool| rows.iter().filter(|row| row.group == "limited" && matches!(row.result, JValue::Bool(b) if b == value)).count();
    assert!(answers(true) > 100 && answers(false) > 100, "범위 답 참 {} 거짓 {}", answers(true), answers(false));
    let shown = rows.iter().filter(|row| row.group == "first" && !matches!(row.result, JValue::Null)).count();
    let unshown = rows.iter().filter(|row| row.group == "first" && matches!(row.result, JValue::Null)).count();
    assert!(shown > 50 && unshown > 10, "날짜 답 있음 {shown} 없음 {unshown}");
}
