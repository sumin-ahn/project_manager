//! 파이썬 대조: `tools/twoway/gen_slot_ops_cases.py` 가 Python 판 슬롯·task 작업의 순수 규칙을 입력마다 돌려 적은 결과와 Rust 결과가
//! 같은가(거절 형의 형 이름과 글, 슬롯 번호, 경로 마디 판정, task 첫 pm_state, 보관 이름 판정). pm_state 틀의 명령 이름은 지금 표기로
//! 맞췄다.
//!
//! 자료 한 줄은 `묶음 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다.

use pm_core::identity_args::path_component_rejection;
use pm_core::task_rules::{archive_candidate_name, render_initial_task_pm_state};
use pm_core::worktree_records::{
    existing_slot_numbers, frozen_fallback_label, slot_for, slot_number_key, BareRepoMissing, CheckoutFailed, Lease, NeedsCreate,
    NotTaskOwner, RefreshRefused, ReleaseRefused, RemoveRefused, SlotResolutionError, SubmoduleNotInSlot, SwitchRefused,
    TaskArchived, TaskBranchRefused, TaskEndRefused, TaskReopenRefused,
};
use pm_pycompat::pyjson::{loads, JValue};
use std::path::PathBuf;

const FIXTURE: &str = include_str!("fixtures/slot_ops_cases.hex");
/// 대조하는 묶음(생성기의 `GROUPS`).
const GROUPS: [&str; 5] = ["refusal_text", "slot_numbers", "path_component", "pm_state_render", "archive_names"];

fn unhex(s: &str) -> String {
    let bytes: Vec<u8> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect();
    String::from_utf8(bytes).unwrap()
}

fn text(value: impl Into<String>) -> JValue {
    JValue::Str(value.into())
}

fn obj(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

fn arg_str(arg: &JValue) -> String {
    arg.as_str().unwrap_or_else(|| panic!("글 인자가 아니다: {arg:?}")).to_string()
}

fn arg_opt(arg: &JValue) -> Option<String> {
    (arg != &JValue::Null).then(|| arg_str(arg))
}

fn arg_list(arg: &JValue) -> Vec<String> {
    match arg {
        JValue::Arr(items) => items.iter().map(arg_str).collect(),
        other => panic!("목록 인자가 아니다: {other:?}"),
    }
}

fn arg_paths(arg: &JValue) -> Vec<PathBuf> {
    arg_list(arg).into_iter().map(PathBuf::from).collect()
}

fn typed(type_name: &str, shown: String) -> JValue {
    obj(vec![("type", text(type_name)), ("text", text(shown))])
}

/// 거절 형을 인자로 만들어 `(형 이름, 글)`.
fn refusal(a: &[JValue]) -> JValue {
    let kind = arg_str(&a[0]);
    let s = |i: usize| arg_str(&a[i]);
    match kind.as_str() {
        "NeedsCreate" => typed(NeedsCreate::TYPE_NAME, NeedsCreate { repo: s(1) }.to_string()),
        "ReleaseRefused" => typed(ReleaseRefused::TYPE_NAME, ReleaseRefused { slot: s(1) }.to_string()),
        "SlotResolutionError" => typed(SlotResolutionError::TYPE_NAME, SlotResolutionError(s(1)).to_string()),
        "NotTaskOwner" => typed(NotTaskOwner::TYPE_NAME, NotTaskOwner { slot: s(1), task: s(2), holder: s(3) }.to_string()),
        "CheckoutFailed" => typed(CheckoutFailed::TYPE_NAME, CheckoutFailed { slot: s(1), branch: s(2), output: s(3) }.to_string()),
        "SubmoduleNotInSlot" => {
            typed(SubmoduleNotInSlot::TYPE_NAME, SubmoduleNotInSlot { slot: s(1), sub: s(2), known: arg_list(&a[3]) }.to_string())
        }
        "RemoveRefused" => typed(
            RemoveRefused::TYPE_NAME,
            RemoveRefused { slot: s(1), reason: s(2), state: arg_opt(&a[3]), path: arg_opt(&a[4]).map(PathBuf::from) }.to_string(),
        ),
        "SwitchRefused" => typed(SwitchRefused::TYPE_NAME, SwitchRefused { slot: s(1), reason: s(2), detail: s(3) }.to_string()),
        "TaskBranchRefused" => {
            typed(TaskBranchRefused::TYPE_NAME, TaskBranchRefused { slot: s(1), reason: s(2), detail: s(3) }.to_string())
        }
        "RefreshRefused" => typed(RefreshRefused::TYPE_NAME, RefreshRefused { slot: s(1), reason: s(2), detail: s(3) }.to_string()),
        "BareRepoMissing" => typed(
            BareRepoMissing::TYPE_NAME,
            BareRepoMissing { repo: s(1), bare_path: PathBuf::from(s(2)), broken: a[3] == JValue::Bool(true) }.to_string(),
        ),
        "TaskArchived" => typed(TaskArchived::TYPE_NAME, TaskArchived { name: s(1), archives: arg_paths(&a[2]) }.to_string()),
        "TaskEndRefused" => typed(TaskEndRefused::TYPE_NAME, TaskEndRefused { name: s(1), reason: s(2) }.to_string()),
        "TaskReopenRefused" => typed(
            TaskReopenRefused::TYPE_NAME,
            TaskReopenRefused {
                name: s(1),
                reason: s(2),
                archives: arg_paths(&a[3]),
                moved_from: arg_opt(&a[4]).map(PathBuf::from),
                moved_to: arg_opt(&a[5]).map(PathBuf::from),
            }
            .to_string(),
        ),
        other => panic!("모르는 거절 형: {other}"),
    }
}

fn lease(repo: &str, row: &JValue) -> Lease {
    let JValue::Arr(pair) = row else { panic!("행은 [slot, session] 이다: {row:?}") };
    let row = obj(vec![
        ("slot", pair[0].clone()),
        ("repo", text(repo)),
        ("session", pair[1].clone()),
        ("started", text("t")),
        ("state", text("idle")),
    ]);
    Lease::from_row(0, &row).unwrap()
}

fn numbers(values: impl IntoIterator<Item = u64>) -> JValue {
    JValue::Arr(values.into_iter().map(|n| JValue::Int(i128::from(n))).collect())
}

fn slot_numbers(a: &[JValue]) -> JValue {
    match arg_str(&a[0]).as_str() {
        "existing" => {
            let repo = arg_str(&a[1]);
            let JValue::Arr(rows) = &a[2] else { panic!("행 목록이 아니다") };
            // Python 은 repo="code" 로 만든 행을 쓴다(슬롯 번호는 repo 칸을 보지 않는다).
            let leases: Vec<Lease> = rows.iter().map(|row| lease("code", row)).collect();
            numbers(existing_slot_numbers(&repo, &leases).unwrap())
        }
        "key" => {
            let repo = arg_str(&a[1]);
            slot_number_key(&repo, &lease("code", &a[2])).unwrap().map_or(JValue::Null, |n| JValue::Int(i128::from(n)))
        }
        "slot_for" => {
            let number = u64::try_from(a[2].as_int().unwrap()).unwrap();
            text(slot_for(&arg_str(&a[1]), number))
        }
        "fallback" => text(frozen_fallback_label(&arg_str(&a[1]))),
        other => panic!("모르는 슬롯 번호 갈래: {other}"),
    }
}

fn pm_state_render(a: &[JValue]) -> JValue {
    match render_initial_task_pm_state(&arg_str(&a[0]), &arg_str(&a[1])) {
        Ok(rendered) => obj(vec![("text", text(rendered))]),
        Err(detail) => obj(vec![("raise", text("값 오류")), ("text", text(detail))]),
    }
}

/// `_ended/` 에 폴더 `entry` 하나만 있을 때 고른 이름 목록(null 이면 `_ended/` 가 없다).
fn archive_names(a: &[JValue]) -> JValue {
    let name = arg_str(&a[0]);
    match arg_opt(&a[1]) {
        Some(entry) if archive_candidate_name(&name, &entry) => JValue::Arr(vec![text(entry)]),
        _ => JValue::Arr(Vec::new()),
    }
}

fn rust_result(group: &str, a: &[JValue]) -> JValue {
    match group {
        "refusal_text" => refusal(a),
        "slot_numbers" => slot_numbers(a),
        "path_component" => path_component_rejection(&arg_str(&a[0])).map_or(JValue::Null, text),
        "pm_state_render" => pm_state_render(a),
        "archive_names" => archive_names(a),
        other => panic!("모르는 묶음: {other}"),
    }
}

fn rows() -> Vec<(usize, &'static str, Vec<JValue>, JValue)> {
    FIXTURE
        .lines()
        .enumerate()
        .map(|(index, line)| {
            let parts: Vec<&str> = line.split('\t').collect();
            assert_eq!(parts.len(), 3, "{}행 칸 수", index + 1);
            let args = match loads(&unhex(parts[1])).unwrap() {
                JValue::Arr(items) => items,
                other => panic!("인자는 목록이다: {other:?}"),
            };
            (index + 1, parts[0], args, loads(&unhex(parts[2])).unwrap())
        })
        .collect()
}

#[test]
fn slot_ops_cases_match_python_fixture() {
    let mut checked = 0;
    let mut failures = Vec::new();
    for (number, group, args, expected) in rows() {
        if !GROUPS.contains(&group) {
            continue;
        }
        checked += 1;
        let got = rust_result(group, &args);
        if got != expected {
            failures.push(format!("{number}행 {group}({args:?})\n  Python: {expected:?}\n  Rust:   {got:?}"));
        }
    }
    assert!(checked > 0);
    assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.join("\n"));
}

/// 자료의 모든 줄을 대조했는가. 모르는 묶음 이름이나 0건인 묶음이 있으면 실패다.
#[test]
fn every_fixture_row_is_checked() {
    let all = rows();
    let unowned: Vec<(usize, &str)> = all.iter().filter(|row| !GROUPS.contains(&row.1)).map(|row| (row.0, row.1)).collect();
    assert!(unowned.is_empty(), "대조하지 않은 줄 {}개: {:?}", unowned.len(), &unowned[..unowned.len().min(5)]);
    for group in GROUPS {
        assert!(all.iter().any(|row| row.1 == group), "자료에 0건인 묶음: {group}");
    }
    assert_eq!(all.len(), FIXTURE.lines().count());
    assert!(!all.is_empty(), "자료가 비었다");
}
