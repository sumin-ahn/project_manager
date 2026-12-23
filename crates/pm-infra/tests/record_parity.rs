//! 파이썬 대조: `tools/twoway/gen_record_cases.py` 가 Python 판 기록 규칙을 입력마다 돌려 적은 결과와 Rust 결과가 같은가.
//!
//! 자료 한 줄은 `묶음 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 파일을 쓰는 묶음(대여 기록 다시 쓰기, 할 일 문서)은 같은 바이트를
//! 시험 홈에 써서 실제 읽기·쓰기 함수로 다시 쓰고 결과 파일 글을 비교한다. 대여 기록 다시 쓰기는 오류 여부만, 할 일 문서는 오류
//! 이름과 글까지(경로는 `{todo}` 자리 글) 비교한다. Python 판과 다르게 가는 입력은 자료에 없고 모듈별 단위 시험이 단언한다.

use pm_core::exit::{EngineError, PmError};
use pm_core::identity_args::{normalize_slot_value, row_slot_numbers, slot_number_for_repo};
use pm_core::platform::Os;
use pm_core::task_rules::validate_task_name;
use pm_infra::clock::{iso_seconds, UtcInstant};
use pm_infra::paths::{display, home_at, leases_file, task_todo_file};
use pm_infra::pool_store::{read_leases, read_records, with_lease_lock, write_leases};
use pm_infra::task_store::{read_todo_doc, with_task_todo_lock, write_todo_doc};
use pm_pycompat::pyjson::{loads, py_str_or_empty, JValue};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const FIXTURE: &str = include_str!("fixtures/record_cases.txt");
const TODO_MARK: &str = "{todo}";
const TASK: &str = "job";
/// 대조하는 묶음(생성기의 `GROUPS`).
const GROUPS: [&str; 5] = ["record_rewrite", "todo_doc", "task_name", "slot_numbers", "iso_time"];

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn unhex_bytes(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn unhex(s: &str) -> String {
    String::from_utf8(unhex_bytes(s)).unwrap()
}

fn text(value: impl Into<String>) -> JValue {
    JValue::Str(value.into())
}

fn obj(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

fn raised(name: &str, detail: impl Into<String>) -> JValue {
    obj(vec![("raise", text(name)), ("text", text(detail))])
}

fn arg_str(arg: &JValue) -> &str {
    arg.as_str().unwrap_or_else(|| panic!("글 인자가 아니다: {arg:?}"))
}

fn arg_int(arg: &JValue) -> i128 {
    arg.as_int().unwrap_or_else(|| panic!("정수 인자가 아니다: {arg:?}"))
}

/// 파일 바이트 인자 — null 이면 파일이 없다.
fn arg_bytes(arg: &JValue) -> Option<Vec<u8>> {
    match arg {
        JValue::Null => None,
        other => Some(unhex_bytes(arg_str(other))),
    }
}

/// 사례 하나의 시험 홈 뿌리(실경로). `.project_manager/.local` 을 만든다.
fn fresh_root() -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("record-parity-{}-{n}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(dir.join(".project_manager/.local")).unwrap();
    dir.canonicalize().unwrap()
}

fn file_result(path: &Path) -> JValue {
    obj(vec![("file", text(std::fs::read_to_string(path).unwrap()))])
}

/// 잠금 안에서 기록을 엄격히 읽고 `leases` 를 그대로 다시 쓴다(Python `_write_records(_read_records_strict)`). task 행이 든 자료는 두 판의
/// 꼴이 달라 뺐다(Rust 는 연 세션을 `pm` 행에 둔다).
fn rewrite_record(a: &[JValue]) -> JValue {
    let root = fresh_root();
    let home = home_at(&root, None, None).unwrap();
    if let Some(bytes) = arg_bytes(&a[0]) {
        std::fs::write(leases_file(&home), bytes).unwrap();
    }
    let result = with_lease_lock(&home, || {
        read_records(&home).map_err(EngineError::from)?;
        Ok(write_leases(&home, &read_leases(&home).map_err(EngineError::from)?)?)
    });
    let value = match result {
        Ok(()) => file_result(&leases_file(&home)),
        // 오류 여부만 대조한다(이름은 Python 예외 이름과 다르다).
        Err(PmError::Engine(_)) => JValue::Null,
        Err(PmError::Reject(text)) => panic!("거절이 아니다: {text}"),
    };
    std::fs::remove_dir_all(&root).unwrap();
    value
}

/// 할 일 잠금 안에서 할 일 문서를 읽어 그대로 다시 쓴다(Python `_write_todo_doc(_read_todo_doc)`).
fn rewrite_todo(a: &[JValue]) -> JValue {
    let root = fresh_root();
    let home = home_at(&root, None, None).unwrap();
    let path = task_todo_file(&home, TASK);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    if let Some(bytes) = arg_bytes(&a[0]) {
        std::fs::write(&path, bytes).unwrap();
    }
    let result = with_task_todo_lock(&home, TASK, || Ok(write_todo_doc(&home, TASK, &read_todo_doc(&home, TASK)?)?));
    let value = match result {
        Ok(()) => file_result(&path),
        Err(PmError::Engine(error)) => raised(&error.kind, error.detail.replace(&display(&path), TODO_MARK)),
        Err(PmError::Reject(text)) => panic!("거절이 아니다: {text}"),
    };
    std::fs::remove_dir_all(&root).unwrap();
    value
}

fn task_name(a: &[JValue]) -> JValue {
    let repos: Vec<String> = match &a[1] {
        JValue::Null => Vec::new(),
        JValue::Arr(items) => items.iter().map(|item| arg_str(item).to_string()).collect(),
        other => panic!("저장소 목록이 아니다: {other:?}"),
    };
    match validate_task_name(arg_str(&a[0]), &repos, Os::CURRENT) {
        Ok(()) => JValue::Null,
        Err(error) => raised("InvalidTaskName", error.to_string()),
    }
}

fn slot_numbers(a: &[JValue]) -> JValue {
    let repo = arg_str(&a[0]);
    let slot = (a[1] != JValue::Null).then_some(&a[1]);
    let session = (a[2] != JValue::Null).then_some(&a[2]);
    let slot_text = py_str_or_empty(slot);
    let number = slot_number_for_repo(repo, &slot_text).unwrap();
    let row = row_slot_numbers(repo, slot, session).unwrap();
    obj(vec![
        ("slot_number", number.map_or(JValue::Null, |n| JValue::Int(i128::from(n)))),
        ("normalized", text(normalize_slot_value(&slot_text))),
        ("row", JValue::Arr(row.into_iter().map(|n| JValue::Int(i128::from(n))).collect())),
    ])
}

fn iso_time(a: &[JValue]) -> JValue {
    let at = UtcInstant {
        secs: i64::try_from(arg_int(&a[0])).unwrap(),
        micros: u32::try_from(arg_int(&a[1])).unwrap(),
    };
    text(iso_seconds(at, i32::try_from(arg_int(&a[2])).unwrap()))
}

/// 묶음의 Rust 결과. 대여 기록 다시 쓰기의 오류는 Null(기대 값의 `raise` 와 짝짓는다).
fn rust_result(group: &str, a: &[JValue]) -> JValue {
    match group {
        "record_rewrite" => rewrite_record(a),
        "todo_doc" => rewrite_todo(a),
        "task_name" => task_name(a),
        "slot_numbers" => slot_numbers(a),
        "iso_time" => iso_time(a),
        other => panic!("모르는 묶음: {other}"),
    }
}

/// 비교용 기대 값 — 대여 기록 다시 쓰기의 `{"raise": 이름}` 은 Null(오류 여부만 대조).
fn expected_result(group: &str, expected: JValue) -> JValue {
    if group == "record_rewrite" && expected.get("raise").is_some() {
        return JValue::Null;
    }
    expected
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
fn record_cases_match_python_fixture() {
    let mut checked = 0;
    let mut failures = Vec::new();
    for (number, group, args, expected) in rows() {
        if !GROUPS.contains(&group) {
            continue;
        }
        checked += 1;
        let expected = expected_result(group, expected);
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
