//! 파이썬 대조: `tools/twoway/gen_body_lint_cases.py` 가 Python 판 본문 검사(형식, `파일:줄` 인용, 펜스·코드 지우기)를 입력마다
//! 돌려 적은 결과와 Rust 결과가 같은가.
//!
//! 자료 한 줄은 `묶음 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. `citations` 묶음은 Python 이 임시 트리 하나에 파일을 두고 판정한
//! 결과이고, 여기서는 그 파일 목록으로 같은 해소(뿌리 기준, 하위 폴더 기준 꼬리 맞춤, 줄 수)를 흉내 내 `pm_core::body_lint` 의
//! 인용 찾기와 글을 맞댄다. 모든 줄이 세 묶음 가운데 하나에 맡겨졌는지는 `format_issues_match_python` 이 본다.

use pm_core::body_lint::{
    citation_missing_issue, citation_range_issue, citations, format_issues, LintIssue, CITATION_INDEX_PRUNE_DIRS,
};
use pm_core::markdown_text::{strip_code, strip_fenced};
use pm_pycompat::pyfmt::py_splitlines;
use pm_pycompat::pyjson::{loads, JValue};
use pm_pycompat::pyyaml::{safe_load, Value};

const FIXTURE: &str = include_str!("fixtures/body_lint_cases.hex");
const GROUPS: [&str; 3] = ["format", "citations", "fence"];
const TID: &str = "T-0001";

fn unhex(s: &str) -> String {
    String::from_utf8((0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()).unwrap()
}

/// (묶음, 입력, 결과).
fn rows() -> Vec<(String, JValue, JValue)> {
    FIXTURE
        .lines()
        .map(|line| {
            let parts: Vec<&str> = line.split('\t').collect();
            assert_eq!(parts.len(), 3, "자료 줄 꼴: {line}");
            (parts[0].to_string(), loads(&unhex(parts[1])).unwrap(), loads(&unhex(parts[2])).unwrap())
        })
        .collect()
}

fn text(value: &JValue) -> &str {
    value.as_str().expect("글")
}

fn items(value: &JValue) -> &[JValue] {
    match value {
        JValue::Arr(items) => items,
        other => panic!("목록이 아니다: {other:?}"),
    }
}

/// Python 이슈 목록 `[[tid, 종류, 글], …]` 과 Rust 이슈 목록이 같은가.
fn same_issues(want: &JValue, got: &[LintIssue]) -> bool {
    let want: Vec<(String, String, String)> = items(want)
        .iter()
        .map(|issue| {
            let parts = items(issue);
            (text(&parts[0]).to_string(), text(&parts[1]).to_string(), text(&parts[2]).to_string())
        })
        .collect();
    let got: Vec<(String, String, String)> =
        got.iter().map(|issue| (issue.tid.clone(), issue.kind.to_string(), issue.detail.clone())).collect();
    want == got
}

#[test]
fn format_issues_match_python() {
    let rows = rows();
    assert!(rows.iter().all(|(group, _, _)| GROUPS.contains(&group.as_str())), "모르는 묶음");
    let mut checked = 0;
    let mut failures = Vec::new();
    for (_, input, want) in rows.iter().filter(|(group, _, _)| group == "format") {
        let args = items(input);
        let (body, strict, design_yaml) = (text(&args[0]), matches!(args[1], JValue::Bool(true)), text(&args[2]));
        let fm = safe_load(design_yaml).unwrap();
        let design = match &fm {
            Value::Map(_) => fm.get("design"),
            _ => None,
        };
        let got = format_issues(TID, body, strict, design);
        if !same_issues(want, &got) {
            failures.push(format!("strict={strict} design={design_yaml:?}\n{body}\nwant {want:?}\ngot {got:?}"));
        }
        checked += 1;
    }
    assert!(checked > 0, "format 묶음 0건");
    assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.join("\n----\n"));
}

/// Python `_citation_issues(tid, prose, [임시 트리])` 를 파일 목록으로 흉내 낸다.
fn judge(prose: &str, files: &[(String, String)]) -> (Vec<LintIssue>, usize) {
    let mut unverifiable = 0;
    let mut scanned = Vec::new();
    for citation in citations(prose) {
        if !citation.checkable {
            unverifiable += 1;
            continue;
        }
        let exact = files.iter().find(|(rel, _)| *rel == citation.path).map(|(_, content)| content.clone());
        scanned.push((citation, exact));
    }
    let mut issues = Vec::new();
    for (citation, exact) in scanned {
        let content = match exact {
            Some(content) => content,
            None => {
                let tail = format!("/{}", citation.path);
                let matches: Vec<&String> = files
                    .iter()
                    .filter(|(rel, _)| !rel.split('/').any(|part| CITATION_INDEX_PRUNE_DIRS.contains(&part)))
                    .filter(|(rel, _)| rel.ends_with(&tail))
                    .map(|(_, content)| content)
                    .collect();
                match matches[..] {
                    [] => {
                        issues.push(citation_missing_issue(TID, &citation.text));
                        continue;
                    }
                    [only] => only.clone(),
                    _ => {
                        unverifiable += 1;
                        continue;
                    }
                }
            }
        };
        let total = py_splitlines(&content, false).len();
        if citation.line.out_of_range(total) {
            issues.push(citation_range_issue(TID, &citation.text, total));
        }
    }
    (issues, unverifiable)
}

#[test]
fn citations_match_python() {
    let mut checked = 0;
    let mut failures = Vec::new();
    for (_, input, want) in rows().iter().filter(|(group, _, _)| group == "citations") {
        let args = items(input);
        let prose = text(&args[0]);
        let JValue::Obj(entries) = &args[1] else { panic!("파일 목록") };
        let files: Vec<(String, String)> = entries.iter().map(|(rel, content)| (rel.clone(), text(content).to_string())).collect();
        let want = items(want);
        let (issues, unverifiable) = judge(prose, &files);
        if !same_issues(&want[0], &issues) || want[1].as_int() != Some(unverifiable as i128) {
            failures.push(format!("{prose}\nwant {want:?}\ngot {issues:?} {unverifiable}"));
        }
        checked += 1;
    }
    assert!(checked > 0, "citations 묶음 0건");
    assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.join("\n----\n"));
}

#[test]
fn fence_strips_match_python() {
    let mut checked = 0;
    for (_, input, want) in rows().iter().filter(|(group, _, _)| group == "fence") {
        let body = text(input);
        let want = items(want);
        assert_eq!(strip_fenced(body), text(&want[0]), "펜스 지우기: {body:?}");
        assert_eq!(strip_code(body), text(&want[1]), "코드 지우기: {body:?}");
        checked += 1;
    }
    assert!(checked > 0, "fence 묶음 0건");
}
