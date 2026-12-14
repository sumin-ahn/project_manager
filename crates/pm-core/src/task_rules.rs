//! task 이름과 할 일 문서 검사 (Python `domain/task_rules.py` 의 `_validate_task_name`·`_validate_todo_doc`).
//!
//! task 이름 검사 순서는 `identity_args::validate_task_name` 과 한 벌이고 이유 글 둘(공백, 예약 이름)만 다르다.

use crate::identity_args::{
    task_name_problem, InvalidTaskName, TaskNameProblem, TASK_NAME_EMPTY, TASK_NAME_LEADING_DOT, TASK_NAME_NOT_SINGLE_COMPONENT,
    TASK_NAME_PAREN, TASK_NAME_SEPARATOR, TASK_PM_STATE_EMPTY_MARKER,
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

/// pm_state 틀에서 바꾸는 머리 글과 그 자리 글.
const TEMPLATE_ORIGIN_LINE: &str = "`pm_state.template.md` 에서 `pm-init` 이 생성.";
const TASK_ORIGIN_LINE: &str = "`pm_state.template.md` 에서 task 생성/재개 시 자동 생성.";
/// 세션 식별 절 제목.
const SESSION_SECTION_MARKER: &str = "## 세션 식별 (현재까지 사용된 이름)";
/// 세션 항목이 없을 때 표시를 넣을 목록 머리 글.
const SESSION_LIST_LINE: &str = "최근 N 차 (sliding window, 기본 3 차):";
/// 날짜 자리.
const DATE_PLACEHOLDER: &str = "{{DATE}}";

/// `_render_initial_task_pm_state(template_text, date_str)` — 공용 pm_state 틀을 task 첫 세션용으로 바꾼다(세션 항목·이전 차
/// 줄을 지우고 빈 표시를 둔다). 절 제목이나 목록 머리 글이 없으면 Python `ValueError` 글.
pub fn render_initial_task_pm_state(template: &str, today: &str) -> Result<String, String> {
    let rendered = template.replace(DATE_PLACEHOLDER, today).replacen(TEMPLATE_ORIGIN_LINE, TASK_ORIGIN_LINE, 1);
    let Some(start) = rendered.find(SESSION_SECTION_MARKER) else {
        return Err(format!("pm_state template에 세션 식별 절 제목이 없다: {SESSION_SECTION_MARKER}"));
    };
    let after_marker = start + SESSION_SECTION_MARKER.len();
    // Python `^##(?!#) ` — `##` 뒤가 공백이면 `#` 가 아님은 저절로 맞다.
    let next_header = regex::Regex::new(r"(?m)^## ").expect("절 제목 식");
    let end = next_header.find(&rendered[after_marker..]).map_or(rendered.len(), |found| after_marker + found.start());
    let mut section = rendered[start..end].to_string();
    let session_entry = regex::Regex::new(r"(?m)^  - \*\*\d+차\*\*.*(?:\n|$)").expect("세션 항목 식");
    if let Some(first) = session_entry.find(&section) {
        section = format!("{}{}\n{}", &section[..first.start()], TASK_PM_STATE_EMPTY_MARKER, &section[first.end()..]);
    } else {
        let Some(marker_at) = section.find(SESSION_LIST_LINE) else {
            return Err(format!("pm_state template에 세션 목록 문구가 없다: {SESSION_LIST_LINE}"));
        };
        let insert_at = marker_at + SESSION_LIST_LINE.len();
        section = format!("{}\n{}{}", &section[..insert_at], TASK_PM_STATE_EMPTY_MARKER, &section[insert_at..]);
    }
    let section = session_entry.replace_all(&section, "");
    let previous = regex::Regex::new(r"(?m)^  - 이전 차 .*?(?:\n|$)").expect("이전 차 식");
    let section = previous.replace_all(&section, "");
    Ok(format!("{}{}{}", &rendered[..start], section, &rendered[end..]))
}

/// 보관 이름의 날짜 자릿수(`YYYYMMDD`).
const ARCHIVE_DATE_DIGITS: usize = 8;
/// `%Y` 가 네 자리로 되돌아오는 가장 작은 해(Linux `strftime` 은 앞 0 을 붙이지 않는다).
const FOUR_DIGIT_YEAR_MIN: u32 = 1000;

/// `YYYYMMDD` 가 달력에 있는 날짜이고 `strptime`·`strftime("%Y%m%d")` 으로 같은 글로 돌아오는가(ASCII 숫자만).
fn calendar_date_digits(text: &str) -> bool {
    if text.len() != ARCHIVE_DATE_DIGITS || !text.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let number = |range: std::ops::Range<usize>| text[range].parse::<u32>().expect("ASCII 숫자");
    let (year, month, day) = (number(0..4), number(4..6), number(6..8));
    if year < FOUR_DIGIT_YEAR_MIN || !(1..=12).contains(&month) || day == 0 {
        return false;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    day <= days
}

/// `task_archive_candidates` 의 이름 판정 — `entry` 가 `<name>-YYYYMMDD[-N]` 이고 날짜가 달력에 있으며, 순번 N 이 8자리이면서
/// 달력 날짜가 아닌가(그 꼴은 짧은 이름의 재종료와 긴 이름의 보관 양쪽으로 읽혀 받지 않는다).
pub fn archive_candidate_name(name: &str, entry: &str) -> bool {
    let pattern = regex::Regex::new(&format!(r"\A{}-(?P<date>\d{{8}})(?:-(?P<ordinal>\d+))?\z", regex::escape(name)))
        .expect("보관 이름 식");
    let Some(found) = pattern.captures(entry) else { return false };
    if !calendar_date_digits(&found["date"]) {
        return false;
    }
    match found.name("ordinal") {
        Some(ordinal) if ordinal.as_str().chars().count() == ARCHIVE_DATE_DIGITS => !calendar_date_digits(ordinal.as_str()),
        _ => true,
    }
}

/// Python `task_store.NoTaskSessionClaim` 의 글 — 부트스트랩할 task 의 하네스 세션 기록이 없다. `claim_path` 는 기록 경로의 표시 글이다.
pub fn no_task_session_claim_text(task: &str, claim_path: &str) -> String {
    format!(
        "task {} 의 하네스 세션 기록이 없다. 부트스트랩은 하네스(claude·codex·opencode) 안에서 셸 도구로 실행해야 가드 훅이 세션 ID 를 남긴다.\n  \
         가드 훅은 명령을 실행하기 전에 판단하므로, 부트스트랩 호출의 실행 위치와 인자를 확정하지 못하거나 명령에 셸 확장(`$`·백틱)이 하나라도 \
         보이면 기록을 남기지 않는다. 셸 확장은 부트스트랩과 상관없는 자리에 있어도 그렇다(예: 뒤에 붙인 `; echo rc=$?`).\n  → 셸 확장 없이 \
         부트스트랩 호출만 따로 다시 실행하라. 그래도 같으면 가드 훅 설치와 하네스가 그 훅을 실행하는지 확인하라 (기록 경로: {claim_path}).",
        pm_pycompat::pyfmt::py_repr_str(task)
    )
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

    /// 보관 이름: 달력 날짜만, 8자리 달력 날짜 순번은 거부, 해 1~999 는 Linux `strftime` 꼴로 거부(Windows Python 은 받는다).
    #[test]
    fn archive_candidate_names() {
        assert!(archive_candidate_name("t1", "t1-20261210"));
        assert!(archive_candidate_name("t1", "t1-20240229-3"));
        assert!(!archive_candidate_name("t1", "t1-20260229"));
        assert!(!archive_candidate_name("t1", "t1-20261210-20261211"));
        assert!(archive_candidate_name("t1", "t1-20261210-20261332"));
        assert!(!archive_candidate_name("t1", "t1-09991210"));
        assert!(!archive_candidate_name("t1", "t1x-20261210"));
        assert!(!archive_candidate_name("t.1", "tx1-20261210"));
    }

    #[test]
    fn render_requires_section_and_list() {
        let template = "머리 {{DATE}}\n## 세션 식별 (현재까지 사용된 이름)\n최근 N 차 (sliding window, 기본 3 차):\n  - **1차** a\n  - 이전 차 b\n## 끝\n";
        assert_eq!(
            render_initial_task_pm_state(template, "2026-12-10").unwrap(),
            "머리 2026-12-10\n## 세션 식별 (현재까지 사용된 이름)\n최근 N 차 (sliding window, 기본 3 차):\n  - (아직 완료된 task 세션 없음)\n## 끝\n"
        );
        assert!(render_initial_task_pm_state("없음", "d").unwrap_err().contains("세션 식별 절 제목이 없다"));
    }
}
