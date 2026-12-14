//! task 할 일 문서 읽기·쓰기와 할 일 잠금 (Python `infra/task_store.py` 의 할 일 문서 층).
//!
//! 할 일 문서(`.local/tasks/<task>/todo.json`)는 원 JSON 값 그대로 다룬다(모르는 키와 바이트를 남긴다). 고쳐 쓰는 쪽만 할 일
//! 잠금을 잡고, 조회는 잠금을 잡지 않으며 아무것도 만들지 않는다. 없는 파일만 빈 문서이고, 그 자리가 폴더이거나 그 밖의
//! OS 오류이면 오류다(Python 판은 `is_file()` 이 거짓인 모든 경우를 빈 문서로 본다. 설계 "Python 판과 다른 동작" 4·5).

use crate::clock::{instant_of, today_local, utc_date_digits, Clock, UtcInstant};
use crate::fs::{exclusive_file_lock, is_absent, is_dir, read_bytes, read_text, write_atomic, FsError, DEFAULT_LOCK_MODE};
use crate::paths::{display, task_pm_state_file, task_pm_state_template_file, task_session_claim_file, task_todo_file, task_todo_lock_file, tasks_dir};
use crate::pool_store::with_lease_lock;
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::finish_rules::parse_utc_iso;
use pm_core::platform::Os;
use pm_core::task_rules::{archive_candidate_name, render_initial_task_pm_state, validate_task_name, validate_todo_doc};
use std::path::{Path, PathBuf};
use pm_pycompat::pyjson::{dumps, loads, py_str_value, JValue, JsonErrorKind, JsonLayout};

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

// ── 할 일 한 줄 표기 (R3-06) ─────────────────────────────────────────────

const MICROS_PER_DAY: i128 = 86_400_000_000;
const MICROS_PER_SECOND: i128 = 1_000_000;
/// 시각 끝 오프셋 `±HH:MM` 의 길이와 시·분 상한.
const OFFSET_TEXT_LENGTH: usize = "+HH:MM".len();
const OFFSET_HOURS_LIMIT: i64 = 24;
const OFFSET_MINUTES_LIMIT: i64 = 60;
/// 등록일로 보이는 `created` 앞 글자 수(`YYYY-MM-DD`).
const CREATED_DATE_CHARS: usize = 10;

/// 시각 끝의 오프셋(초)과 그 앞 글. `Z` 는 0, `±HH:MM` 은 그 값, 없으면 UTC(0)로 본다. 오프셋 꼴이 틀리면 None.
fn split_offset(text: &str) -> Option<(&str, i64)> {
    if let Some(body) = text.strip_suffix('Z') {
        return Some((body, 0));
    }
    let bytes = text.as_bytes();
    if text.len() <= OFFSET_TEXT_LENGTH || !text.is_ascii() {
        return Some((text, 0));
    }
    let zone = &text[text.len() - OFFSET_TEXT_LENGTH..];
    let sign = match zone.as_bytes()[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return Some((text, 0)),
    };
    if bytes[text.len() - 3] != b':' {
        return Some((text, 0));
    }
    let number = |part: &str| (part.len() == 2 && part.bytes().all(|b| b.is_ascii_digit())).then(|| part.parse::<i64>().ok()).flatten();
    let (hours, minutes) = (number(&zone[1..3])?, number(&zone[4..6])?);
    (hours < OFFSET_HOURS_LIMIT && minutes < OFFSET_MINUTES_LIMIT)
        .then_some((&text[..text.len() - OFFSET_TEXT_LENGTH], sign * (hours * 3_600 + minutes * 60)))
}

/// `todo_age_days(created, now=)` — 등록 시각에서 며칠 묵었는지(`timedelta.days` 내림, 음수는 0). 엔진이 쓰는 꼴
/// `YYYY-MM-DDTHH:MM:SS[.f{1,6}][Z|±HH:MM]` 만 읽고(오프셋 없으면 UTC), 그 밖은 나이 없음이다(Python `fromisoformat` 이 받는
/// 날짜만·공백 구분 등은 Rust 판이 읽지 않는다, R3-06 설계 D14).
pub fn todo_age_days(created: &str, now: UtcInstant) -> Option<i64> {
    let (body, offset) = split_offset(created)?;
    let stamp = parse_utc_iso(&format!("{body}Z"))?;
    let wall = instant_of(&stamp);
    let at = i128::from(wall.secs - offset) * MICROS_PER_SECOND + i128::from(wall.micros);
    let current = i128::from(now.secs) * MICROS_PER_SECOND + i128::from(now.micros);
    let days = (current - at).div_euclid(MICROS_PER_DAY);
    Some(i64::try_from(days.max(0)).expect("두 순간의 날 수는 i64 안이다"))
}

/// `format_todo_line(todo, now=)` — `#<ID> <내용> (등록 <앞 10글자> · N일째)`. 나이가 없으면 등록일만, 등록 시각이 비면
/// `(등록일 없음)`. 받는 행은 `read_task_todos` 가 검사한 것이다.
pub fn format_todo_line(todo: &JValue, now: UtcInstant) -> String {
    let head = format!("#{}", py_str_value(todo.get("id")));
    let text = todo.get("text").and_then(JValue::as_str).expect("검사한 할 일의 text 는 글이다");
    let created = todo.get("created").and_then(JValue::as_str).expect("검사한 할 일의 created 는 글이다");
    if created.is_empty() {
        return format!("{head} {text} (등록일 없음)");
    }
    let date: String = created.chars().take(CREATED_DATE_CHARS).collect();
    match todo_age_days(created, now) {
        Some(age) => format!("{head} {text} (등록 {date} · {age}일째)"),
        None => format!("{head} {text} (등록 {date})"),
    }
}

// ── task 보관 폴더와 첫 pm_state (R3-04) ─────────────────────────────────

/// `_ENDED_DIR_NAME` — 끝낸 task 서술 폴더의 보관 뿌리(`.local/tasks/_ended/`).
pub const ENDED_DIR_NAME: &str = "_ended";
/// 같은 날 같은 이름의 둘째 보관 폴더 순번.
const SECOND_ARCHIVE_ORDINAL: u32 = 2;

/// task 이름 검사(등록 저장소 없이)의 실패를 Python `InvalidTaskName` 엔진 오류로.
fn check_task_name(name: &str) -> Result<(), EngineError> {
    validate_task_name(name, &[], Os::CURRENT).map_err(|error| EngineError::new("InvalidTaskName", error.to_string()))
}

/// 링크가 아닌 실제 폴더인가(Python `is_dir() and not is_symlink()`). 없음·중간이 폴더 아님은 거짓, 그 밖의 OS 오류는 엔진
/// 오류다(Python 은 거짓).
fn real_dir(path: &Path) -> Result<bool, EngineError> {
    if !is_dir(path)? {
        return Ok(false);
    }
    let metadata = std::fs::symlink_metadata(path).map_err(|error| FsError::io(error, path))?;
    Ok(!metadata.file_type().is_symlink())
}

/// `task_archive_candidates(home, name)` — `_ended/<name>-YYYYMMDD[-N]` 꼴의 실제 폴더(링크·파일 제외)를 이름 순으로.
pub fn task_archive_candidates(home: &Home, name: &str) -> Result<Vec<PathBuf>, EngineError> {
    check_task_name(name)?;
    let ended_root = tasks_dir(home).join(ENDED_DIR_NAME);
    if !real_dir(&ended_root)? {
        return Ok(Vec::new());
    }
    let entries = std::fs::read_dir(&ended_root).map_err(|error| FsError::io(error, &ended_root))?;
    let mut candidates = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| FsError::io(error, &ended_root))?;
        let file_name = entry.file_name();
        let Some(entry_name) = file_name.to_str() else { continue };
        let path = entry.path();
        if archive_candidate_name(name, entry_name) && real_dir(&path)? {
            candidates.push((entry_name.to_string(), path));
        }
    }
    candidates.sort();
    Ok(candidates.into_iter().map(|(_, path)| path).collect())
}

/// `_archive_dest(home, name)` — `_ended/<name>-<UTC 날짜>`, 이미 있으면 `-2`·`-3`… 을 붙인다. 있음 확인의 OS 오류는 엔진
/// 오류다(Python 은 없음).
pub fn archive_dest(home: &Home, name: &str, clock: &dyn Clock) -> Result<PathBuf, EngineError> {
    let date = utc_date_digits(clock);
    let ended_root = tasks_dir(home).join(ENDED_DIR_NAME);
    let mut dest = ended_root.join(format!("{name}-{date}"));
    let mut ordinal = SECOND_ARCHIVE_ORDINAL;
    while exists(&dest)? {
        dest = ended_root.join(format!("{name}-{date}-{ordinal}"));
        ordinal += 1;
    }
    Ok(dest)
}

/// Python `Path.exists()`(링크는 따라간다) — 없음·중간이 폴더 아님만 거짓, 그 밖의 OS 오류는 엔진 오류.
fn exists(path: &Path) -> Result<bool, EngineError> {
    match std::fs::metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(FsError::io(error, path).into()),
    }
}

/// `ensure_task_pm_state(home, name)` — task pm_state 가 있으면 그대로, 없으면 공용 틀을 task 첫 세션 꼴로 바꿔 원자 교체로
/// 쓴다(날짜는 현지 오늘). 틀이 없으면 `FileNotFoundError`, 틀 형식이 어긋나면 `ValueError` 엔진 오류.
pub fn ensure_task_pm_state(home: &Home, name: &str, clock: &dyn Clock) -> Result<PathBuf, EngineError> {
    check_task_name(name)?;
    let target = task_pm_state_file(home, name);
    if exists(&target)? {
        return Ok(target);
    }
    let template = task_pm_state_template_file(home);
    if !exists(&template)? {
        return Err(EngineError::new(
            "FileNotFoundError",
            format!("task pm_state template 부재: {} — task state를 만들 수 없다", display(&template)),
        ));
    }
    let rendered = render_initial_task_pm_state(&read_text(&template)?, &today_local(clock)?)
        .map_err(|detail| EngineError::new("ValueError", detail))?;
    let parent = target.parent().expect("pm_state 는 task 폴더 안에 있다");
    std::fs::create_dir_all(parent).map_err(|error| FsError::io(error, parent))?;
    write_atomic(&target, rendered.as_bytes())?;
    Ok(target)
}

// ── 세션 기록 (가드 훅이 쓰고 부트스트랩이 가져간다) ─────────────────────────

/// 세션 기록의 칸.
const CLAIM_TASK_KEY: &str = "task";
const CLAIM_SESSION_KEY: &str = "session";

/// 깨진 세션 기록 — `ValueError: 세션 기록 형식이 틀렸다: <경로> — <사유>`(Python 은 지우고 "기록 없음" 이거나 traceback, D3).
fn malformed_claim(path: &Path, reason: &str) -> EngineError {
    EngineError::new("ValueError", format!("세션 기록 형식이 틀렸다: {} — {reason}", display(path)))
}

/// 세션 기록 한 파일을 엄격히 읽는다. 없으면 None. UTF-8 아님·JSON 아님·객체 아님·`task` 가 이름과 다름·`session` 이 비었거나 글
/// 아님은 엔진 오류이고 파일을 건드리지 않는다.
fn read_claim_file(path: &Path, name: &str) -> Result<Option<String>, EngineError> {
    let bytes = match read_bytes(path) {
        Ok(bytes) => bytes,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let text = String::from_utf8(bytes).map_err(|_| malformed_claim(path, "UTF-8 이 아니다"))?;
    let value = loads(&text).map_err(|error| malformed_claim(path, &format!("JSON 이 아니다 ({})", error.message)))?;
    if !matches!(value, JValue::Obj(_)) {
        return Err(malformed_claim(path, "객체가 아니다"));
    }
    if value.get(CLAIM_TASK_KEY) != Some(&JValue::Str(name.to_string())) {
        return Err(malformed_claim(path, &format!("task 칸이 {} 가 아니다", pm_pycompat::pyfmt::py_repr_str(name))));
    }
    match value.get(CLAIM_SESSION_KEY) {
        Some(JValue::Str(session)) if !session.is_empty() => Ok(Some(session.clone())),
        _ => Err(malformed_claim(path, "session 칸이 비지 않은 글이 아니다")),
    }
}

/// `record_task_session_claim(home, name, session)` — 가드 훅 전용(7단계 훅이 같은 프로세스에서 부른다, P9). `name` task 를
/// `session` 이 부트스트랩하려 한다는 기록을 대여 기록 잠금 안 원자 교체로 쓴다(`{"task": …, "session": …}` 와 LF, Python 과 같은
/// 바이트). 쓴 경로를 돌려준다.
pub fn record_task_session_claim(home: &Home, name: &str, session: &str) -> Result<PathBuf, PmError> {
    check_task_name(name)?;
    if session.is_empty() {
        return Err(EngineError::new(
            "ValueError",
            format!("task {} 세션 기록에 쓸 세션 ID 가 비어 있다", pm_pycompat::pyfmt::py_repr_str(name)),
        )
        .into());
    }
    let path = task_session_claim_file(home, name);
    let record = JValue::Obj(vec![
        (CLAIM_TASK_KEY.to_string(), JValue::Str(name.to_string())),
        (CLAIM_SESSION_KEY.to_string(), JValue::Str(session.to_string())),
    ]);
    let text = dumps(&record, JsonLayout::OneLine) + "\n";
    with_lease_lock(home, || {
        let parent = path.parent().expect("세션 기록은 폴더 안에 있다");
        std::fs::create_dir_all(parent).map_err(|error| EngineError::from(FsError::io(error, parent)))?;
        write_atomic(&path, text.as_bytes()).map_err(EngineError::from)?;
        Ok(())
    })?;
    Ok(path)
}

/// 세션 기록의 세션 ID(지우지 않는다). 없으면 None, 깨졌으면 엔진 오류.
pub fn read_task_session_claim(home: &Home, name: &str) -> Result<Option<String>, PmError> {
    check_task_name(name)?;
    let path = task_session_claim_file(home, name);
    with_lease_lock(home, || Ok(read_claim_file(&path, name)?))
}

/// `take_task_session_claim(home, name)` — 부트스트랩 전용. 대여 기록 잠금 안에서 엄격히 읽고 맞으면 지운 뒤 세션 ID 를 돌려준다.
/// 없으면 None(부르는 쪽이 `[중단]` 글), 깨졌으면 지우지 않고 엔진 오류.
pub fn take_task_session_claim(home: &Home, name: &str) -> Result<Option<String>, PmError> {
    check_task_name(name)?;
    let path = task_session_claim_file(home, name);
    with_lease_lock(home, || {
        let Some(session) = read_claim_file(&path, name)? else { return Ok(None) };
        std::fs::remove_file(&path).map_err(|error| EngineError::from(FsError::io(error, &path)))?;
        Ok(Some(session))
    })
}

#[cfg(test)]
mod tests {
    //! Python `test_worktree_pool_package.py` 의 2개(설계 시험 대응표)와 이 층의 오류·왕복 시험.
    use super::*;
    use crate::paths::{home_at, leases_file, task_dir};
    use crate::pool_store::read_records_raw;
    use crate::tempdir::TempDir;

    /// R3-02 가 넘긴 할 일 줄 둘(R3-06 설계 6.2절, D14). 나이는 UTC 순간 차의 내림 날 수이고 음수는 0, 엔진 꼴 밖은 나이 없음,
    /// 빈 등록 시각은 `(등록일 없음)`, 앞 10글자는 글자 단위다.
    #[test]
    fn todo_age_and_line() {
        // 2026-12-10T00:00:00+00:00
        let now = UtcInstant { secs: 1_796_860_800, micros: 0 };
        assert_eq!(todo_age_days("2026-12-01T00:00:00+00:00", now), Some(9));
        assert_eq!(todo_age_days("2026-12-09T00:00:00.000001Z", now), Some(0));
        assert_eq!(todo_age_days("2026-12-09T00:00:00", now), Some(1));
        assert_eq!(todo_age_days("2026-12-09T09:00:00+09:00", now), Some(1));
        assert_eq!(todo_age_days("2026-12-08T23:00:00-05:00", now), Some(0));
        assert_eq!(todo_age_days("2026-12-11T00:00:00+00:00", now), Some(0));
        for text in ["2026-12-01", "20261201", "2026-12-01 00:00:00", "", "2026-12-01T00:00:00+0900", "2026-02-30T00:00:00", "nope"] {
            assert_eq!(todo_age_days(text, now), None, "{text:?}");
        }
        let todo = |created: &str| {
            JValue::Obj(vec![
                ("id".to_string(), JValue::Int(3)),
                ("text".to_string(), JValue::Str("문서 고치기".to_string())),
                ("created".to_string(), JValue::Str(created.to_string())),
            ])
        };
        assert_eq!(format_todo_line(&todo("2026-12-01T00:00:00+00:00"), now), "#3 문서 고치기 (등록 2026-12-01 · 9일째)");
        assert_eq!(format_todo_line(&todo("2026-12-01"), now), "#3 문서 고치기 (등록 2026-12-01)");
        assert_eq!(format_todo_line(&todo(""), now), "#3 문서 고치기 (등록일 없음)");
        assert_eq!(format_todo_line(&todo("가나다라마바사아자차카"), now), "#3 문서 고치기 (등록 가나다라마바사아자차)");
    }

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

    use crate::worktree_git::slot_fixture::FIXED_CLOCK;

    /// Python `test_task_archive_candidates_only_exact_real_directories` — 정확한 꼴의 실제 폴더만, 이름 순.
    #[test]
    fn task_archive_candidates_only_exact_real_directories() {
        let (_d, home) = home();
        let ended = tasks_dir(&home).join(ENDED_DIR_NAME);
        for name in ["job-20260827", "job-20260827-2", "job-20260827.txt", "other-20260827"] {
            std::fs::create_dir_all(ended.join(name)).unwrap();
        }
        std::fs::write(ended.join("job-20260828"), "file").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(ended.join("job-20260827"), ended.join("job-20260829")).unwrap();
        let names: Vec<String> = task_archive_candidates(&home, "job")
            .unwrap()
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["job-20260827", "job-20260827-2"]);
        assert_eq!(task_archive_candidates(&home, "none").unwrap(), Vec::<PathBuf>::new());
        assert_eq!(task_archive_candidates(&home, "a b").unwrap_err().kind, "InvalidTaskName");
    }

    /// 같은 날 둘째 종료는 `-2`, 셋째는 `-3`. 날짜는 시계의 UTC 날짜다.
    #[test]
    fn archive_dest_adds_ordinal_on_same_day() {
        let (_d, home) = home();
        let first = archive_dest(&home, "job", &FIXED_CLOCK).unwrap();
        assert_eq!(first, tasks_dir(&home).join("_ended/job-20261210"));
        std::fs::create_dir_all(&first).unwrap();
        let second = archive_dest(&home, "job", &FIXED_CLOCK).unwrap();
        assert_eq!(second, tasks_dir(&home).join("_ended/job-20261210-2"));
        std::fs::create_dir_all(&second).unwrap();
        assert_eq!(archive_dest(&home, "job", &FIXED_CLOCK).unwrap(), tasks_dir(&home).join("_ended/job-20261210-3"));
    }

    /// 있으면 바이트 그대로, 없으면 틀로 만든다(현지 날짜). 틀이 없으면 `FileNotFoundError`.
    #[test]
    fn ensure_task_pm_state_renders_once() {
        let (_d, home) = home();
        let missing = ensure_task_pm_state(&home, "job", &FIXED_CLOCK).unwrap_err();
        assert_eq!(missing.kind, "FileNotFoundError");
        assert!(!task_dir(&home, "job").exists());
        let template = task_pm_state_template_file(&home);
        std::fs::create_dir_all(template.parent().unwrap()).unwrap();
        std::fs::write(&template, "{{DATE}}\n## 세션 식별 (현재까지 사용된 이름)\n최근 N 차 (sliding window, 기본 3 차):\n").unwrap();
        let target = ensure_task_pm_state(&home, "job", &FIXED_CLOCK).unwrap();
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "2026-12-10\n## 세션 식별 (현재까지 사용된 이름)\n최근 N 차 (sliding window, 기본 3 차):\n  - (아직 완료된 task 세션 없음)\n"
        );
        std::fs::write(&target, "손댄 글").unwrap();
        ensure_task_pm_state(&home, "job", &FIXED_CLOCK).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "손댄 글");
        std::fs::write(&template, "절 없음").unwrap();
        assert_eq!(ensure_task_pm_state(&home, "other", &FIXED_CLOCK).unwrap_err().kind, "ValueError");
    }

    // ── 세션 기록 (R5-04, 설계 19장 N08) ──

    fn claim_path(home: &Home) -> PathBuf {
        task_session_claim_file(home, "t1")
    }

    /// N08 — 쓰기 바이트는 Python 과 같은 `{"task": "t1", "session": "sess-A"}` 와 LF, 읽기는 지우지 않고 가져가기는 지운다.
    #[test]
    fn claim_bytes_and_take() {
        let (_d, home) = home();
        let path = record_task_session_claim(&home, "t1", "sess-A").unwrap();
        assert_eq!(path, claim_path(&home));
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"task\": \"t1\", \"session\": \"sess-A\"}\n");
        record_task_session_claim(&home, "t1", "세션-B").unwrap();
        assert_eq!(read_task_session_claim(&home, "t1").unwrap().as_deref(), Some("세션-B"));
        assert!(path.exists());
        assert_eq!(take_task_session_claim(&home, "t1").unwrap().as_deref(), Some("세션-B"));
        assert!(!path.exists());
        assert_eq!(take_task_session_claim(&home, "t1").unwrap(), None);
    }

    /// N08 — 깨진 기록 다섯 꼴(UTF-8 아님, JSON 아님, 객체 아님, 다른 task, 빈 세션)은 없음이 아니라 엔진 오류이고 파일이 남는다(D3).
    #[test]
    fn claim_strict_shapes_keep_the_file() {
        let (_d, home) = home();
        let path = claim_path(&home);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let broken: [&[u8]; 6] = [
            b"\xff\xfe",
            b"{broken",
            b"[\"t1\", \"s\"]",
            b"{\"task\": \"t2\", \"session\": \"s\"}",
            b"{\"task\": \"t1\", \"session\": \"\"}",
            b"{\"task\": \"t1\", \"session\": 5}",
        ];
        for bytes in broken {
            std::fs::write(&path, bytes).unwrap();
            let error = take_task_session_claim(&home, "t1").unwrap_err();
            let PmError::Engine(error) = error else { panic!() };
            assert_eq!(error.kind, "ValueError");
            assert!(error.detail.starts_with(&format!("세션 기록 형식이 틀렸다: {} — ", display(&path))), "{}", error.detail);
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
    }

    /// 빈 세션 ID 와 부적합 이름은 쓰기 전에 거절한다(파일을 만들지 않는다).
    #[test]
    fn claim_record_refuses_empty_session_and_bad_name() {
        let (_d, home) = home();
        let PmError::Engine(error) = record_task_session_claim(&home, "t1", "").unwrap_err() else { panic!() };
        assert_eq!((error.kind.as_str(), error.detail.as_str()), ("ValueError", "task 't1' 세션 기록에 쓸 세션 ID 가 비어 있다"));
        let PmError::Engine(error) = record_task_session_claim(&home, "../evil", "s").unwrap_err() else { panic!() };
        assert_eq!(error.kind, "InvalidTaskName");
        assert!(!claim_path(&home).parent().unwrap().exists());
    }
}
