//! task 이름과 할 일 문서 검사 (Python `domain/task_rules.py` 의 `_validate_task_name`·`_validate_todo_doc`).
//!
//! task 이름 검사 순서는 `identity_args::validate_task_name` 과 한 벌이고 이유 글 둘(공백, 예약 이름)만 다르다.

use crate::identity_args::{
    task_name_problem, InvalidTaskName, TaskNameProblem, TASK_NAME_EMPTY, TASK_NAME_LEADING_DOT, TASK_NAME_NOT_SINGLE_COMPONENT,
    TASK_NAME_PAREN, TASK_NAME_SEPARATOR,
};
use crate::platform::Os;
use pm_pycompat::pyjson::JValue;
use std::cmp::Ordering;

/// `_validate_task_name(name, registered_repos)`. `os` 는 `Path(name).name != name` 판정의 경로 규칙이다.
pub fn validate_task_name(name: &str, registered_repos: &[String], os: Os) -> Result<(), InvalidTaskName> {
    let Some(problem) = task_name_problem(name, registered_repos, os) else { return Ok(()) };
    let reason = match problem {
        TaskNameProblem::Empty => TASK_NAME_EMPTY.to_string(),
        TaskNameProblem::Whitespace => "공백·탭 등 whitespace 불가 (CLI/relay `--task <task>` slash 인자 경계 파손 방지)".to_string(),
        TaskNameProblem::Paren => TASK_NAME_PAREN.to_string(),
        TaskNameProblem::Separator => TASK_NAME_SEPARATOR.to_string(),
        TaskNameProblem::LeadingDot => TASK_NAME_LEADING_DOT.to_string(),
        TaskNameProblem::NotSingleComponent => TASK_NAME_NOT_SINGLE_COMPONENT.to_string(),
        TaskNameProblem::Reserved(repo) => format!("슬롯 폴더 이름 패턴(<{repo}>_<N>)"),
    };
    Err(InvalidTaskName { name: name.to_string(), reason })
}

/// Python `isinstance(value, int) and not isinstance(value, bool)`.
fn is_py_int(value: Option<&JValue>) -> bool {
    value.is_some_and(JValue::is_int)
}

/// Python 정수 비교(`Int`·`BigInt` 섞임). 두 값은 정수다.
fn compare_py_int(left: &JValue, right: &JValue) -> Ordering {
    match (left, right) {
        (JValue::Int(a), JValue::Int(b)) => a.cmp(b),
        // `BigInt` 는 i128 밖의 값이라 부호만으로 `Int` 와 견준다.
        (JValue::BigInt(a), JValue::Int(_)) => if a.starts_with('-') { Ordering::Less } else { Ordering::Greater },
        (JValue::Int(_), JValue::BigInt(b)) => if b.starts_with('-') { Ordering::Greater } else { Ordering::Less },
        (JValue::BigInt(a), JValue::BigInt(b)) => compare_big(a, b),
        _ => unreachable!("정수만 견준다"),
    }
}

/// 10진 글 두 개(앞 0 없음, 음수는 `-`)의 크기 비교.
fn compare_big(a: &str, b: &str) -> Ordering {
    match (a.strip_prefix('-'), b.strip_prefix('-')) {
        (Some(a), Some(b)) => compare_magnitude(b, a),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => compare_magnitude(a, b),
    }
}

fn compare_magnitude(a: &str, b: &str) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// Python `str(int)`.
fn py_int_text(value: &JValue) -> String {
    match value {
        JValue::Int(number) => number.to_string(),
        JValue::BigInt(text) => text.clone(),
        _ => unreachable!("정수만 쓴다"),
    }
}

/// `_validate_todo_doc(path, doc)`. 오류는 Python `ValueError` 글 그대로다(`path` 는 `paths::display` 글).
pub fn validate_todo_doc(path: &str, doc: &JValue) -> Result<(), String> {
    if !matches!(doc, JValue::Obj(_)) {
        return Err(format!("할 일 파일이 object 가 아니다: {path}"));
    }
    let Some(JValue::Arr(todos)) = doc.get("todos") else {
        return Err(format!("할 일 파일의 'todos' 값이 list 가 아니다: {path}"));
    };
    for (index, todo) in todos.iter().enumerate() {
        let shaped = matches!(todo, JValue::Obj(_))
            && is_py_int(todo.get("id"))
            && matches!(todo.get("text"), Some(JValue::Str(_)))
            && matches!(todo.get("created"), Some(JValue::Str(_)));
        if !shaped {
            return Err(format!("할 일 파일의 todos[{index}] 형식이 어긋난다: {path}"));
        }
    }
    let next_id = doc.get("next_id").filter(|value| value.is_int());
    let Some(next_id) = next_id else {
        return Err(format!("할 일 파일의 'next_id' 값이 정수가 아니다: {path}"));
    };
    // Python `max((todo["id"] for todo in todos), default=0)` — 행이 있으면 그 가운데 가장 큰 값(음수일 수 있다).
    let zero = JValue::Int(0);
    let highest = todos
        .iter()
        .map(|todo| todo.get("id").expect("검사한 행"))
        .reduce(|high, id| if compare_py_int(id, high).is_gt() { id } else { high })
        .unwrap_or(&zero);
    if compare_py_int(next_id, highest).is_le() {
        return Err(format!(
            "할 일 파일의 next_id({})가 이미 쓴 ID({}) 이하다 — 그대로 두면 한 번 쓴 번호를 다시 내준다: {path}",
            py_int_text(next_id),
            py_int_text(highest)
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_pycompat::pyjson::loads;

    fn repos(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn reasons_follow_task_rules_text() {
        let reason = |name: &str, registered: &[String], os: Os| validate_task_name(name, registered, os).unwrap_err().reason;
        assert_eq!(reason("a b", &[], Os::Other), "공백·탭 등 whitespace 불가 (CLI/relay `--task <task>` slash 인자 경계 파손 방지)");
        assert_eq!(reason("C:x", &[], Os::Windows), "단일 path 컴포넌트가 아님");
        assert_eq!(validate_task_name("C:x", &[], Os::Other), Ok(()));
        // 예약 이름 글에는 맞은 저장소 이름이 들어간다(등록 순서대로 첫 저장소).
        assert_eq!(reason("pay_3", &repos(&["other", "pay", "pay_3"]), Os::Other), "슬롯 폴더 이름 패턴(<pay>_<N>)");
        assert_eq!(
            validate_task_name("pay_3", &repos(&["pay"]), Os::Other).unwrap_err().to_string(),
            "부적합 task 명 'pay_3' — 슬롯 폴더 이름 패턴(<pay>_<N>)"
        );
        assert_eq!(validate_task_name("pay_3", &[], Os::Other), Ok(()));
        for (name, text) in [("", "빈 이름(공백 포함)"), ("x(y", "괄호 `(`·`)` 불가 (log 헤더 태그 `(task:<task>)` delimiter 파손 방지)"),
                             ("a\\b", "path separator(`/`·`\\`) 불가 — 단일 이름이어야"),
                             (".x", "선행 `.` 불가(숨김/`.`/`..` 상대경로 traversal 방지)")] {
            assert_eq!(reason(name, &[], Os::Other), text, "{name:?}");
        }
    }

    #[test]
    fn todo_doc_checks_follow_python_order_and_text() {
        let check = |text: &str| validate_todo_doc("P", &loads(text).unwrap());
        assert_eq!(check(r#"{"next_id": 1, "todos": []}"#), Ok(()));
        assert_eq!(check(r#"{"next_id": 3, "todos": [{"id": 2, "text": "가", "created": "c"}], "x": 1}"#), Ok(()));
        let cases = [
            ("[]", "할 일 파일이 object 가 아니다: P"),
            (r#"{"next_id": 1}"#, "할 일 파일의 'todos' 값이 list 가 아니다: P"),
            (r#"{"todos": {}}"#, "할 일 파일의 'todos' 값이 list 가 아니다: P"),
            (r#"{"todos": [1]}"#, "할 일 파일의 todos[0] 형식이 어긋난다: P"),
            (r#"{"todos": [{"id": 1, "text": "t", "created": "c"}, {"id": true, "text": "t", "created": "c"}]}"#,
             "할 일 파일의 todos[1] 형식이 어긋난다: P"),
            (r#"{"todos": [{"id": 1.0, "text": "t", "created": "c"}]}"#, "할 일 파일의 todos[0] 형식이 어긋난다: P"),
            (r#"{"todos": [{"id": 1, "text": null, "created": "c"}]}"#, "할 일 파일의 todos[0] 형식이 어긋난다: P"),
            (r#"{"todos": [{"id": 1, "text": "t"}]}"#, "할 일 파일의 todos[0] 형식이 어긋난다: P"),
            (r#"{"todos": [], "next_id": true}"#, "할 일 파일의 'next_id' 값이 정수가 아니다: P"),
            (r#"{"todos": [], "next_id": "1"}"#, "할 일 파일의 'next_id' 값이 정수가 아니다: P"),
            (r#"{"todos": [], "next_id": 0}"#, "할 일 파일의 next_id(0)가 이미 쓴 ID(0) 이하다 — 그대로 두면 한 번 쓴 번호를 다시 내준다: P"),
            (r#"{"todos": [{"id": -5, "text": "t", "created": "c"}], "next_id": -5}"#,
             "할 일 파일의 next_id(-5)가 이미 쓴 ID(-5) 이하다 — 그대로 두면 한 번 쓴 번호를 다시 내준다: P"),
        ];
        for (text, error) in cases {
            assert_eq!(check(text).unwrap_err(), error, "{text}");
        }
        // 음수만 있는 행은 0 이 아니라 그 가운데 가장 큰 값과 견준다(Python max).
        assert_eq!(check(r#"{"todos": [{"id": -5, "text": "t", "created": "c"}, {"id": -2, "text": "t", "created": "c"}], "next_id": -1}"#), Ok(()));
        // i128 을 넘는 정수도 정수다(Python int).
        let big = "1".repeat(45);
        assert_eq!(check(&format!(r#"{{"todos": [{{"id": {big}, "text": "t", "created": "c"}}], "next_id": {big}9}}"#)), Ok(()));
        assert_eq!(
            check(&format!(r#"{{"todos": [{{"id": {big}, "text": "t", "created": "c"}}], "next_id": 5}}"#)).unwrap_err(),
            format!("할 일 파일의 next_id(5)가 이미 쓴 ID({big}) 이하다 — 그대로 두면 한 번 쓴 번호를 다시 내준다: P")
        );
        assert_eq!(check(&format!(r#"{{"todos": [{{"id": -{big}, "text": "t", "created": "c"}}], "next_id": 1}}"#)), Ok(()));
    }
}
