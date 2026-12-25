//! 파이썬 대조: `tools/twoway/gen_logrule_cases.py` 가 Python 판 기록·세션 순수 규칙(부트스트랩 출력 해석, 슬롯 대조 판정, 신선도, log 항목)을 입력마다 돌려 적은 결과와 Rust 결과가 같은가 (T-1121 설계 12장). 지운 함수의
//! 줄은 자료에서 뺐다.
//!
//! 자료 한 줄은 `묶음 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 결과는 반환값 JSON 또는 `{"raise": 예외 이름, "text": 글}` 이다.
//! 모든 줄과 묶음이 대조됐는지는 두 시험이 본다.

use pm_core::bootstrap_rules::{
    bounded_warning_with_details, parse_claimed_tickets, clip_utf8, handoff_entry_owned, handoff_headers, is_blocking_lint_line, lint_issue_lines,
    parse_board_counts, parse_git_branch, parse_git_log, parse_git_status, parse_lint_counts, parse_open_tickets,
    phase0_diverge_reason, LINT_REPRESENTATIVE_LIMIT,
};
use pm_core::bootstrap_history::{last_handoff_header_line, parse_log_last_entry, task_handoff_entry, LogEntry};
use pm_core::bootstrap_report::{
    blocking_lint_warning, board_counts_line, board_git_line, lint_result, BoardGit,
};
use pm_core::git_freshness::{freshness_decision, Scope};
use pm_core::log_entries::split_entries;
use pm_core::worktree_records::{head_relation, GitCompareResult, HeadRelation, TaskActiveElsewhere};
use pm_pycompat::pyjson::{loads, JValue};
use std::collections::BTreeMap;

const FIXTURE: &str = include_str!("fixtures/logrule_cases.hex");
/// 자료의 묶음 이름(생성기 `GROUPS` 와 같은 순서).
const GROUPS: [&str; 12] = [
    "board",
    "lint",
    "clip",
    "bounded",
    "git_out",
    "handoff_header",
    "phase0",
    "head_relation",
    "freshness",
    "split",
    "errors",
    "bootstrap",
];
/// 생성기 `builder` 의 대표 줄 상한(`_LINT_REPRESENTATIVE_LIMIT + 2`).
const BUILDER_LIMIT: usize = LINT_REPRESENTATIVE_LIMIT + 2;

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
            let expected = loads(&unhex(parts.next().unwrap())).unwrap();
            assert!(parts.next().is_none(), "{line}");
            (group, args, expected)
        })
        .collect()
}

// ── 값 꼴 ────────────────────────────────────────────────────────────────

fn s(text: &str) -> JValue {
    JValue::Str(text.to_string())
}

fn int(value: u64) -> JValue {
    JValue::Int(i128::from(value))
}

fn strings<S: AsRef<str>>(items: &[S]) -> JValue {
    JValue::Arr(items.iter().map(|item| s(item.as_ref())).collect())
}

fn opt_str(value: Option<&str>) -> JValue {
    value.map_or(JValue::Null, s)
}

fn raised(name: &str, text: String) -> JValue {
    JValue::Obj(vec![("raise".to_string(), s(name)), ("text".to_string(), JValue::Str(text))])
}

// ── 입력 꼴 ──────────────────────────────────────────────────────────────

fn arg(args: &JValue, index: usize) -> &JValue {
    let JValue::Arr(items) = args else { panic!("입력은 목록: {args:?}") };
    &items[index]
}

fn text(args: &JValue, index: usize) -> &str {
    arg(args, index).as_str().unwrap_or_else(|| panic!("{index} 번째 입력은 글: {args:?}"))
}

fn opt_text(args: &JValue, index: usize) -> Option<&str> {
    match arg(args, index) {
        JValue::Null => None,
        value => Some(value.as_str().unwrap()),
    }
}

fn number(args: &JValue, index: usize) -> u64 {
    u64::try_from(arg(args, index).as_int().unwrap()).unwrap()
}

fn opt_number(args: &JValue, index: usize) -> Option<i64> {
    match arg(args, index) {
        JValue::Null => None,
        value => Some(i64::try_from(value.as_int().unwrap()).unwrap()),
    }
}

fn flag(args: &JValue, index: usize) -> bool {
    matches!(arg(args, index), JValue::Bool(true))
}

fn opt_flag(args: &JValue, index: usize) -> Option<bool> {
    match arg(args, index) {
        JValue::Null => None,
        JValue::Bool(value) => Some(*value),
        other => panic!("참거짓: {other:?}"),
    }
}

fn text_list(value: &JValue) -> Vec<String> {
    let JValue::Arr(items) = value else { panic!("목록: {value:?}") };
    items.iter().map(|item| item.as_str().unwrap().to_string()).collect()
}

fn relation(name: &str) -> HeadRelation {
    match name {
        "match" => HeadRelation::Match,
        "descendant" => HeadRelation::Descendant,
        "diverged" => HeadRelation::Diverged,
        "unknown" => HeadRelation::Unknown,
        other => panic!("관계: {other}"),
    }
}

// ── 묶음별 계산 ──────────────────────────────────────────────────────────

fn board(output: &str) -> JValue {
    // Python 판에는 `draft` 상태가 없다. 자료에도 그 구역이 없어 언제나 0 이다.
    let counts = parse_board_counts(output).into_iter().filter(|(status, count)| *status != "draft" || *count != 0).map(|(status, count)| JValue::Arr(vec![s(status), int(count)])).collect();
    JValue::Arr(vec![JValue::Arr(counts), strings(&parse_open_tickets(output))])
}

fn lint(output: &str) -> JValue {
    let counts = match parse_lint_counts(output).unwrap() {
        None => JValue::Null,
        Some((total, blocking)) => JValue::Arr(vec![int(total), int(blocking)]),
    };
    let issues = lint_issue_lines(output);
    let blocking = issues.iter().map(|line| JValue::Bool(is_blocking_lint_line(line))).collect();
    JValue::Arr(vec![counts, strings(&issues), JValue::Arr(blocking)])
}

/// 생성기 `builder` — 머리, 고른 줄, 대표 상한 미만이면 생략 줄, 끝 줄.
fn builder(selected: &[String]) -> Vec<String> {
    let mut lines = vec![format!("[경고] 머리 {}", selected.len())];
    lines.extend(selected.iter().cloned());
    if selected.len() < BUILDER_LIMIT {
        lines.push(format!("  … 나머지 {}건 생략", BUILDER_LIMIT - selected.len()));
    }
    lines.push("전체 진단(opt-in)".into());
    lines
}

fn git_out(output: &str) -> JValue {
    let log = parse_git_log(output).into_iter().map(|(sha, subject)| strings(&[sha, subject])).collect();
    JValue::Arr(vec![JValue::Arr(log), s(parse_git_branch(output)), s(&parse_git_status(output))])
}

fn handoff_header(log: &str, task: &str) -> JValue {
    let bound = format!("task:{task}");
    JValue::Arr(
        handoff_headers(log)
            .into_iter()
            .map(|header| {
                JValue::Arr(vec![s(header.line), s(header.num), opt_str(header.tag), JValue::Bool(handoff_entry_owned(header.tag, &bound))])
            })
            .collect(),
    )
}

fn phase0(args: &JValue) -> JValue {
    match text(args, 0) {
        "reason" => {
            let result = GitCompareResult {
                slot: "work/a_1".into(),
                unrecorded: false,
                recorded_branch: arg(args, 1).clone(),
                live_branch: arg(args, 2).clone(),
                branch_match: flag(args, 3),
                head_relation: HeadRelation::Diverged,
            };
            s(&phase0_diverge_reason(&result))
        }
        other => panic!("phase0 종류: {other}"),
    }
}

fn head_relation_row(args: &JValue) -> JValue {
    match text(args, 0) {
        "relation" => {
            let answer = flag(args, 5);
            let mut calls = Vec::new();
            let result = head_relation(arg(args, 1), opt_text(args, 2), arg(args, 3), opt_text(args, 4), |ancestor: &str, descendant: &str| {
                calls.push(strings(&[ancestor, descendant]));
                Ok::<bool, ()>(answer)
            })
            .unwrap();
            JValue::Arr(vec![s(result.as_str()), JValue::Arr(calls)])
        }
        "fail_loud" => {
            let result = GitCompareResult {
                slot: "s".into(),
                unrecorded: flag(args, 1),
                recorded_branch: JValue::Null,
                live_branch: JValue::Null,
                branch_match: flag(args, 2),
                head_relation: relation(text(args, 3)),
            };
            JValue::Bool(result.fail_loud())
        }
        other => panic!("head_relation 종류: {other}"),
    }
}

fn freshness(args: &JValue) -> JValue {
    let scope = Scope {
        fetched: flag(args, 0),
        detached: flag(args, 1),
        dirty: opt_flag(args, 2),
        ahead: opt_number(args, 3),
        behind: opt_number(args, 4),
        note: None,
    };
    let (state, pull) = freshness_decision(&scope);
    JValue::Arr(vec![s(state), JValue::Bool(pull)])
}

fn split(log: &str) -> JValue {
    let (preamble, entries) = split_entries(log);
    JValue::Arr(vec![s(preamble), JValue::Arr(entries.into_iter().map(|(date, entry)| strings(&[date, entry])).collect())])
}

fn errors(args: &JValue) -> JValue {
    match text(args, 0) {
        "TaskActiveElsewhere" => {
            let error = TaskActiveElsewhere { name: text(args, 1).into(), started: text(args, 2).into() };
            strings(&[TaskActiveElsewhere::TYPE_NAME, &error.to_string()])
        }
        other => panic!("errors 종류: {other}"),
    }
}

fn evaluate(group: &str, args: &JValue) -> JValue {
    match group {
        "board" => board(text(args, 0)),
        "lint" => lint(text(args, 0)),
        "clip" => s(&clip_utf8(text(args, 0), number(args, 1) as usize)),
        "bounded" => {
            let candidates = text_list(arg(args, 0));
            let refs: Vec<&str> = candidates.iter().map(String::as_str).collect();
            s(&bounded_warning_with_details(&refs, builder))
        }
        "git_out" => git_out(text(args, 0)),
        "handoff_header" => handoff_header(text(args, 0), text(args, 1)),
        "phase0" => phase0(args),
        "head_relation" => head_relation_row(args),
        "freshness" => freshness(args),
        "split" => split(text(args, 0)),
        "errors" => errors(args),
        "bootstrap" => bootstrap(args),
        other => panic!("모르는 묶음: {other}"),
    }
}

// ── 부트스트랩 글 (T-1140) ───────────────────────────────────────────────

/// Python dict 를 `plain` 이 적은 꼴(키·값 쌍 목록).
fn pairs(entries: Vec<(&str, JValue)>) -> JValue {
    JValue::Arr(entries.into_iter().map(|(key, value)| JValue::Arr(vec![s(key), value])).collect())
}

fn log_entry(entry: Option<LogEntry>) -> JValue {
    entry.map_or(JValue::Null, |entry| {
        let mut fields = vec![("date", s(entry.date)), ("type", s(entry.kind)), ("title", s(entry.title))];
        if let Some(body) = entry.body {
            fields.push(("body", s(body)));
        }
        pairs(fields)
    })
}

fn engine_result(result: Result<String, pm_core::exit::EngineError>) -> JValue {
    result.map_or_else(|error| raised(&error.kind, error.detail), |text| s(&text))
}

fn status_name(name: &str) -> &'static str {
    ["open", "claimed", "blocked", "done", "discarded"].into_iter().find(|known| *known == name).expect("상태 이름")
}

fn bootstrap(args: &JValue) -> JValue {
    match text(args, 0) {
        "lint_result" => engine_result(lint_result(text(args, 1))),
        "blocking" => engine_result(blocking_lint_warning(text(args, 1))),
        "counts" => {
            let JValue::Arr(items) = arg(args, 1) else { panic!() };
            let counts: Vec<(&'static str, u64)> = items
                .iter()
                .map(|item| (status_name(text(item, 0)), number(item, 1)))
                .collect();
            s(&board_counts_line(&counts, text(args, 2)))
        }
        "board_git" => {
            let board = BoardGit {
                head: text(args, 1).to_string(),
                dirty: flag(args, 2),
                ahead: opt_number(args, 3),
                behind: opt_number(args, 4),
            };
            s(&board_git_line(&board))
        }
        "log_last" => log_entry(parse_log_last_entry(text(args, 1))),
        "task_entry" => log_entry(task_handoff_entry(text(args, 1), &[text(args, 2).to_string()])),
        "last_header" => opt_str(last_handoff_header_line(text(args, 1), &[text(args, 2).to_string()])),
        "claimed" => strings(&parse_claimed_tickets(text(args, 1))),
        other => panic!("모르는 부트스트랩 입력: {other}"),
    }
}

#[test]
fn rows_match_python() {
    let mut mismatches = Vec::new();
    let mut compared = 0usize;
    let all = rows();
    for (group, args, expected) in &all {
        compared += 1;
        let got = evaluate(group, args);
        if &got != expected {
            mismatches.push(format!("{group} {args:?}\n  Python {expected:?}\n  Rust   {got:?}"));
        }
    }
    assert!(compared > 0 && compared == FIXTURE.lines().count(), "자료의 모든 줄을 대조한다: {compared}");
    assert!(mismatches.is_empty(), "{}건 다름(대조 {compared}건):\n{}", mismatches.len(), mismatches.join("\n"));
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
