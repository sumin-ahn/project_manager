//! task 할 일 문서 읽기·쓰기와 할 일 잠금 (Python `infra/task_store.py` 의 할 일 문서 층).
//!
//! 할 일 문서(`.local/tasks/<task>/todo.json`)는 원 JSON 값 그대로 다룬다(모르는 키와 바이트를 남긴다). 고쳐 쓰는 쪽만 할 일
//! 잠금을 잡고, 조회는 잠금을 잡지 않으며 아무것도 만들지 않는다. 없는 파일만 빈 문서이고, 그 자리가 폴더이거나 그 밖의
//! OS 오류이면 오류다(Python 판은 `is_file()` 이 거짓인 모든 경우를 빈 문서로 본다. 설계 "Python 판과 다른 동작" 4·5).

use crate::fs::{exclusive_file_lock, is_absent, read_text, write_atomic, FsError, DEFAULT_LOCK_MODE};
use crate::paths::{display, task_todo_file, task_todo_lock_file};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::platform::Os;
use pm_core::task_rules::{validate_task_name, validate_todo_doc};
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonErrorKind, JsonLayout};

const TODOS_KEY: &str = "todos";
/// 할 일 문서가 없을 때의 첫 번호.
const FIRST_TODO_ID: i128 = 1;

/// `_task_todo_lock(home, name)` — task 폴더를 만들고 할 일 잠금(`fs::DEFAULT_LOCK_MODE`)을 잡은 동안 `body` 를 돌린다.
pub fn with_task_todo_lock<T>(home: &Home, name: &str, body: impl FnOnce() -> Result<T, PmError>) -> Result<T, PmError> {
    exclusive_file_lock(&task_todo_lock_file(home, name), DEFAULT_LOCK_MODE, body)
}

/// 할 일 문서를 읽지 못한 JSON 오류 — Python 예외 이름과 글.
fn json_error(kind: JsonErrorKind, message: String) -> EngineError {
    let name = match kind {
        JsonErrorKind::Invalid => "JSONDecodeError",
        JsonErrorKind::TooDeep => "RecursionError",
        // Python 은 읽고 다시 쓸 때 `UnicodeEncodeError` 로 끝난다(Rust 판은 읽기에서 멈춘다).
        JsonErrorKind::LoneSurrogate => "UnicodeEncodeError",
    };
    EngineError::new(name, message)
}

/// `_read_todo_doc(home, name)` — 파일이 없으면 `{"next_id": 1, "todos": []}`(아무것도 만들지 않는다), 있으면 읽고 검사한다.
pub fn read_todo_doc(home: &Home, name: &str) -> Result<JValue, EngineError> {
    let path = task_todo_file(home, name);
    let text = match read_text(&path) {
        Ok(text) => text,
        Err(FsError::Io { error, .. }) if is_absent(&error) => {
            return Ok(JValue::Obj(vec![
                ("next_id".to_string(), JValue::Int(FIRST_TODO_ID)),
                (TODOS_KEY.to_string(), JValue::Arr(Vec::new())),
            ]))
        }
        Err(error) => return Err(error.into()),
    };
    let doc = loads(&text).map_err(|error| json_error(error.kind, error.message))?;
    validate_todo_doc(&display(&path), &doc).map_err(|text| EngineError::new("ValueError", text))?;
    Ok(doc)
}

/// `_write_todo_doc(home, name, doc)` — 부모 폴더를 만들고 `json.dumps(indent=2, ensure_ascii=False) + "\n"` 을 원자 교체로
/// 쓴다. 할 일 잠금 보유 전제.
pub fn write_todo_doc(home: &Home, name: &str, doc: &JValue) -> Result<(), EngineError> {
    let path = task_todo_file(home, name);
    let parent = path.parent().expect("할 일 문서는 task 폴더 안에 있다");
    std::fs::create_dir_all(parent).map_err(|error| FsError::io(error, parent))?;
    Ok(write_atomic(&path, (dumps(doc, JsonLayout::Indent2) + "\n").as_bytes())?)
}

/// `read_task_todos(home, name)` — task 이름 검사(등록 저장소 없이) 뒤 할 일 문서의 `todos`. 잠금을 잡지 않고 아무것도 만들지 않는다.
pub fn read_task_todos(home: &Home, name: &str) -> Result<Vec<JValue>, EngineError> {
    validate_task_name(name, &[], Os::CURRENT).map_err(|error| EngineError::new("InvalidTaskName", error.to_string()))?;
    match read_todo_doc(home, name)?.get(TODOS_KEY) {
        Some(JValue::Arr(todos)) => Ok(todos.clone()),
        _ => unreachable!("validate_todo_doc 가 todos 배열을 확인했다"),
    }
}

#[cfg(test)]
mod tests {
    //! Python `test_worktree_pool_package.py` 의 2개(설계 시험 대응표)와 이 층의 오류·왕복 시험.
    use super::*;
    use crate::paths::{home_at, leases_file, task_dir};
    use crate::pool_store::read_records_raw;
    use crate::tempdir::TempDir;

    fn home() -> (TempDir, Home) {
        let d = TempDir::new();
        let home = home_at(d.path(), None, None).unwrap();
        (d, home)
    }

    fn put_todo(home: &Home, name: &str, bytes: &[u8]) {
        std::fs::create_dir_all(task_dir(home, name)).unwrap();
        std::fs::write(task_todo_file(home, name), bytes).unwrap();
    }

    #[test]
    fn corrupt_todo_and_strict_records_raise() {
        let (_d, home) = home();
        put_todo(&home, "job", b"{");
        let error = read_task_todos(&home, "job").unwrap_err();
        assert_eq!(
            (error.kind.as_str(), error.detail.as_str()),
            ("JSONDecodeError", "Expecting property name enclosed in double quotes: line 1 column 2 (char 1)")
        );
        std::fs::write(leases_file(&home), "[]").unwrap();
        let error = read_records_raw(&home).unwrap_err();
        assert_eq!(error.to_string(), format!("대여 기록 형식 오류: {}: 최상위 값이 객체가 아니다", display(&leases_file(&home))));
    }

    #[test]
    fn missing_todo_has_no_writes() {
        let (_d, home) = home();
        assert_eq!(read_task_todos(&home, "job").unwrap(), Vec::<JValue>::new());
        assert!(!home.local_dir.exists());
        assert_eq!(dumps(&read_todo_doc(&home, "job").unwrap(), JsonLayout::OneLine), r#"{"next_id": 1, "todos": []}"#);
        assert!(!home.local_dir.exists());
    }

    #[test]
    fn write_then_read_round_trips_bytes_and_unknown_keys() {
        let (_d, home) = home();
        let text = "{\n  \"next_id\": 3,\n  \"todos\": [\n    {\n      \"id\": 2,\n      \"text\": \"한글 \\\"따옴표\\\" \\\\ 탭\\t\",\n      \"created\": \"2026-12-10T00:00:00+00:00\",\n      \"extra\": [\n        1.5,\n        null,\n        true\n      ]\n    }\n  ],\n  \"future\": {}\n}\n";
        put_todo(&home, "job", text.as_bytes());
        let doc = read_todo_doc(&home, "job").unwrap();
        with_task_todo_lock(&home, "job", || Ok(write_todo_doc(&home, "job", &doc)?)).unwrap();
        assert_eq!(std::fs::read_to_string(task_todo_file(&home, "job")).unwrap(), text);
        assert!(task_todo_lock_file(&home, "job").is_file());
        assert!(!task_dir(&home, "job").join("todo.json.tmp").exists());
        assert_eq!(read_task_todos(&home, "job").unwrap().len(), 1);
    }

    #[test]
    fn todo_lock_creates_the_task_folder() {
        let (_d, home) = home();
        with_task_todo_lock(&home, "new", || Ok(())).unwrap();
        assert!(task_todo_lock_file(&home, "new").is_file());
        assert!(!task_todo_file(&home, "new").exists());
        write_todo_doc(&home, "other", &JValue::Obj(Vec::new())).unwrap();
        assert_eq!(std::fs::read_to_string(task_todo_file(&home, "other")).unwrap(), "{}\n");
    }

    /// 다른 동작 4: 할 일 문서 자리가 폴더면 빈 문서가 아니라 OS 오류다.
    #[test]
    fn folder_in_place_is_an_os_error() {
        let (_d, home) = home();
        std::fs::create_dir_all(task_todo_file(&home, "job")).unwrap();
        let error = read_task_todos(&home, "job").unwrap_err();
        #[cfg(unix)]
        assert_eq!(error.kind, "IsADirectoryError");
        #[cfg(windows)]
        assert_eq!(error.kind, "PermissionError");
        assert_eq!(read_todo_doc(&home, "job").unwrap_err().kind, error.kind);
    }

    /// 다른 동작 5: 자기를 가리키는 링크(ELOOP)도 없음이 아니다.
    #[cfg(unix)]
    #[test]
    fn symlink_loop_in_place_is_an_os_error() {
        let (_d, home) = home();
        std::fs::create_dir_all(task_dir(&home, "job")).unwrap();
        std::os::unix::fs::symlink(task_todo_file(&home, "job"), task_todo_file(&home, "job")).unwrap();
        assert_eq!(read_task_todos(&home, "job").unwrap_err().kind, "OSError");
    }

    #[test]
    fn name_check_comes_before_reading() {
        let (_d, home) = home();
        put_todo(&home, "a b", b"{");
        let error = read_task_todos(&home, "a b").unwrap_err();
        assert_eq!(error.kind, "InvalidTaskName");
        assert_eq!(error.detail, "부적합 task 명 'a b' — 공백·탭 등 whitespace 불가 (CLI/relay `--task <task>` slash 인자 경계 파손 방지)");
        let traversal = read_task_todos(&home, "..").unwrap_err();
        assert_eq!(traversal.kind, "InvalidTaskName");
        assert!(!home.local_dir.join("todo.json").exists());
    }

    #[test]
    fn schema_and_json_limits_are_errors() {
        let (_d, home) = home();
        put_todo(&home, "job", br#"{"todos": [], "next_id": 0}"#);
        let error = read_task_todos(&home, "job").unwrap_err();
        assert_eq!(error.kind, "ValueError");
        assert_eq!(
            error.detail,
            format!("할 일 파일의 next_id(0)가 이미 쓴 ID(0) 이하다 — 그대로 두면 한 번 쓴 번호를 다시 내준다: {}", display(&task_todo_file(&home, "job")))
        );
        put_todo(&home, "job", format!(r#"{{"todos": [], "next_id": 1, "x": {}{}}}"#, "[".repeat(129), "]".repeat(129)).as_bytes());
        assert_eq!(read_task_todos(&home, "job").unwrap_err().kind, "RecursionError");
        put_todo(&home, "job", br#"{"todos": [], "next_id": 1, "x": "\ud800"}"#);
        assert_eq!(read_task_todos(&home, "job").unwrap_err().kind, "UnicodeEncodeError");
        put_todo(&home, "job", b"{\"todos\": [], \"next_id\": 1, \"x\": \"\xff\"}");
        assert_eq!(read_task_todos(&home, "job").unwrap_err().kind, "UnicodeDecodeError");
    }
}
