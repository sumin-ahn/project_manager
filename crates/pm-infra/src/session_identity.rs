//! 홈 자료로 세션 정체성 풀기 (Python `app/session_identity.py` 의 `validate_task_name_engine`·`_is_within`와
//! `infra/session_store.py` 의 `_lease_slot_path`·`_active_tasks`)와 하네스 세션 ID 로 그 세션이 연 task 찾기(`resolve_session_task`).

use crate::fs::{is_absent, is_dir, FsError};
use crate::lease_store::{load_lease_record, LeaseReadError};
use crate::paths::{display, leases_file, tasks_dir};
use crate::stores::areas_rows;
use pm_core::areas_rules::registered_repos;
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_core::identity_args::InvalidTaskName;
use pm_core::platform::Os;
use pm_core::session_identity::{session_task, SessionTaskMiss};
use pm_core::task_rules::validate_task_name;
use pm_pycompat::pyfmt::py_strip;
use pm_pycompat::pyjson::{py_truthy, JValue};
use std::path::{Path, PathBuf};

/// 끝난 task 의 보관 폴더 이름(task_store 의 `ENDED_DIR_NAME` 과 같은 값, 나란한 티켓과 합칠 때 하나로).
const ENDED_DIR_NAME: &str = "_ended";
/// 숨은 보조 폴더의 첫 글자.
const HIDDEN_PREFIX: char = '.';

/// `validate_task_name_engine(home, task)` — 등록 저장소의 예약 이름까지 본 task 이름 검사. 바깥 `Err` 는 areas 읽기 실패(엔진 오류),
/// 안쪽 `Err` 는 이름 거절이다(글은 Python `task_rules._validate_task_name` 과 같다).
pub fn validate_task_name_engine(home: &Home, task: &str) -> Result<Result<(), InvalidTaskName>, EngineError> {
    let registered: Vec<String> = registered_repos(&areas_rows(home)?).into_iter().collect();
    Ok(validate_task_name(task, &registered, Os::CURRENT))
}

/// 대여 행의 글 칸 — 없음·거짓 값은 None, 글은 그 값, 참인 글 아닌 값은 대여 기록 형식 오류(Python 은 그 행을 건너뛴다, D4).
pub(crate) fn text_field<'a>(home: &Home, row: &'a JValue, index: usize, key: &str) -> Result<Option<&'a str>, EngineError> {
    match row.get(key) {
        Some(JValue::Str(text)) => Ok(Some(text)),
        Some(value) if py_truthy(value) => Err(LeaseReadError::Format {
            path: display(&leases_file(home)),
            detail: format!("leases[{index}].{key} 가 글이 아니다"),
        }
        .into()),
        _ => Ok(None),
    }
}

/// `_lease_slot_path` — 앞뒤 공백을 뗀 slot 이 비면 None, 절대 경로면 그대로, 아니면 홈 뿌리(`.local` 의 두 단계 위) 아래.
pub(crate) fn lease_slot_path(home: &Home, raw: &str) -> Option<PathBuf> {
    let slot = Path::new(py_strip(raw));
    if slot.as_os_str().is_empty() {
        return None;
    }
    if slot.is_absolute() {
        return Some(slot.to_path_buf());
    }
    let root = home.local_dir.parent().and_then(Path::parent).expect("local_dir 은 <홈>/.project_manager/.local 이다");
    Some(root.join(slot))
}

/// `_active_tasks` — `.local/tasks` 아래 폴더 가운데 `_ended` 와 `.` 로 시작하는 것을 뺀 이름(정렬). 폴더가 없거나 폴더가 아니면 빈
/// 목록. 그 밖의 읽기 실패는 엔진 오류(D8), 셀 이름이 UTF-8 이 아니면 엔진 오류(D15).
pub(crate) fn active_tasks(home: &Home) -> Result<Vec<String>, EngineError> {
    let dir = tasks_dir(home);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if is_absent(&error) => return Ok(Vec::new()),
        Err(error) => return Err(FsError::io(error, &dir).into()),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| EngineError::from(FsError::io(error, &dir)))?;
        let raw = entry.file_name();
        let lossy = raw.to_string_lossy();
        if lossy.starts_with(HIDDEN_PREFIX) || lossy == ENDED_DIR_NAME || !is_dir(&entry.path())? {
            continue;
        }
        match raw.into_string() {
            Ok(name) => names.push(name),
            Err(raw) => {
                return Err(EngineError::new(
                    "UTF-8 오류",
                    format!("task 폴더 이름이 UTF-8 이 아닙니다: {}", display(&dir.join(raw))),
                ))
            }
        }
    }
    names.sort();
    Ok(names)
}

/// 대여 기록 최상위의 세션 기록 키.
const SESSIONS_KEY: &str = "sessions";

/// `resolve_session_task(home, session_id)` — 압축 경로(checkpoint·snapshot)의 정체성. 하네스 세션 ID 로 그 세션이 연 task 를
/// 찾는다(규칙은 pm-core `session_task`). 세션 ID 가 없으면 기록을 읽지 않는다. 기록 파일이 없을 때만 "task 없음" 이고, 읽기
/// 실패·JSON 아님·최상위가 객체 아님·`sessions` 가 배열 아님은 대여 기록 오류다(D9). `sessions` 키가 없으면 행이 없는 것과 같다.
pub fn resolve_session_task(home: &Home, session_id: Option<&str>) -> Result<Result<String, SessionTaskMiss>, LeaseReadError> {
    if let Err(SessionTaskMiss::NoSession) = session_task(&[], session_id) {
        return Ok(Err(SessionTaskMiss::NoSession));
    }
    let path = leases_file(home);
    let Some(top) = load_lease_record(&path)? else { return Ok(session_task(&[], session_id)) };
    let rows = match top.into_iter().find(|(key, _)| key == SESSIONS_KEY).map(|(_, value)| value) {
        None => Vec::new(),
        Some(JValue::Arr(rows)) => rows,
        Some(_) => return Err(LeaseReadError::Format { path: display(&path), detail: "sessions 가 배열이 아니다".into() }),
    };
    Ok(session_task(&rows, session_id))
}

#[cfg(test)]
mod tests {
    //! Python `test_pm_handoff.py` 1개·`test_pm_log.py` 1개와 저장 측정 `identity.*`·D4·D8·D9·D15.
    use super::*;
    use crate::paths::{home_at, task_dir};
    use crate::tempdir::TempDir;

    fn home(d: &TempDir) -> Home {
        home_at(d.path(), None, None).unwrap()
    }

    fn leases(home: &Home, text: &str) {
        std::fs::create_dir_all(&home.local_dir).unwrap();
        std::fs::write(leases_file(home), text).unwrap();
    }

    fn tasks(home: &Home, names: &[&str]) {
        for name in names {
            std::fs::create_dir_all(task_dir(home, name)).unwrap();
        }
    }

    #[test]
    fn validate_task_name_engine_rejects_and_accepts() {
        let d = TempDir::new();
        let home = home(&d);
        let rejected = validate_task_name_engine(&home, "my task").unwrap().unwrap_err();
        assert_eq!(rejected.to_string(), "부적합 task 명 'my task' — 공백·탭 등 whitespace 불가 (CLI/relay `--task <task>` slash 인자 경계 파손 방지)");
        assert_eq!(validate_task_name_engine(&home, "mytask").unwrap(), Ok(()));
        assert_eq!(validate_task_name_engine(&home, "a/b").unwrap().unwrap_err().to_string(), "부적합 task 명 'a/b' — path separator(`/`·`\\`) 불가 — 단일 이름이어야");
    }

    #[test]
    fn active_tasks_skip_ended_hidden_and_files() {
        let d = TempDir::new();
        let home = home(&d);
        assert_eq!(active_tasks(&home).unwrap(), Vec::<String>::new());
        tasks(&home, &["b", "a", "_ended", ".hidden"]);
        std::fs::write(crate::paths::tasks_dir(&home).join("file"), "").unwrap();
        assert_eq!(active_tasks(&home).unwrap(), ["a", "b"]);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_tasks_are_engine_errors() {
        use std::os::unix::fs::PermissionsExt;
        let d = TempDir::new();
        let home = home(&d);
        tasks(&home, &["a"]);
        let dir = crate::paths::tasks_dir(&home);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = active_tasks(&home);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(result.unwrap_err().kind, "OS 오류", "D8");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn non_utf8_task_folder_is_engine_error() {
        // D15: Python 은 대체 글자 이름으로 센다.
        use std::os::unix::ffi::OsStrExt;
        let d = TempDir::new();
        let home = home(&d);
        tasks(&home, &["a"]);
        std::fs::create_dir(crate::paths::tasks_dir(&home).join(std::ffi::OsStr::from_bytes(b"b\xff"))).unwrap();
        assert_eq!(active_tasks(&home).unwrap_err().kind, "UTF-8 오류");
        std::fs::create_dir(crate::paths::tasks_dir(&home).join(std::ffi::OsStr::from_bytes(b".h\xff"))).unwrap();
        std::fs::remove_dir(crate::paths::tasks_dir(&home).join(std::ffi::OsStr::from_bytes(b"b\xff"))).unwrap();
        assert_eq!(active_tasks(&home).unwrap(), ["a"], "숨은 이름은 건너뛴다");
    }

    fn task_records(home: &Home, tasks: &[(&str, &str)]) {
        leases(home, &format!(r#"{{"leases": [], {}}}"#, crate::session_store::testclaim::open_tasks(tasks)));
    }

    fn session(home: &Home, id: Option<&str>) -> Result<String, String> {
        resolve_session_task(home, id).unwrap().map_err(|miss| miss.reason())
    }

    const T0953_TASKS: [(&str, &str); 4] = [("main", "s-main"), ("hermes", "s-hermes"), ("guard-check", "ses_guard"), ("closed", "")];

    /// Python 시험 `test_pm_log.py::test_t0953_session_task_lookup_rules` 와 `test_worktree_pool.py::
    /// test_bind_task_moves_the_session_off_its_other_task` 의 세션 찾기 절반(같은 세션 행을 옮긴 기록을 손으로 쓴다).
    #[test]
    fn session_task_lookup_reads_task_records() {
        let d = TempDir::new();
        let home = home(&d);
        task_records(&home, &T0953_TASKS);
        assert_eq!(session(&home, Some("s-main")), Ok("main".into()));
        assert_eq!(session(&home, Some("  s-main \n")), Ok("main".into()));
        assert_eq!(session(&home, Some("s-zzz")), Err("이 세션이 연 task 없음 (세션 s-zzz)".into()));
        for missing in [None, Some(""), Some("   ")] {
            assert_eq!(session(&home, missing), Err("세션 ID 없음".into()));
        }
        task_records(&home, &[&T0953_TASKS[..], &[("x", "s-hermes")]].concat());
        assert_eq!(session(&home, Some("s-hermes")), Err("이 세션이 연 task 여럿 (세션 s-hermes: hermes, x)".into()));
        // 한 세션이 다른 task 를 열면 앞 task 의 `pm` 행이 비고 새 task 의 행이 그 세션을 갖는다(bind_task 가 쓰는 꼴).
        task_records(&home, &[("a", ""), ("b", "s-1")]);
        assert_eq!(session(&home, Some("s-1")), Ok("b".into()));
        task_records(&home, &[("a", "s-1"), ("b", ""), ("c", "s-2")]);
        assert_eq!(session(&home, Some("s-1")), Ok("a".into()));
        // `sessions` 키가 없으면 행이 없다. 기록 파일이 없으면 task 없음이다.
        leases(&home, r#"{"leases": []}"#);
        assert_eq!(session(&home, Some("s-1")), Err("이 세션이 연 task 없음 (세션 s-1)".into()));
        std::fs::remove_file(leases_file(&home)).unwrap();
        assert_eq!(session(&home, Some("s-main")), Err("이 세션이 연 task 없음 (세션 s-main)".into()));
    }

    #[test]
    fn broken_task_records_are_errors_unless_no_session() {
        // D9: 실패 갈래는 Python 과 같고(엔진 오류) 글은 대여 기록 오류 글이다.
        let d = TempDir::new();
        let home = home(&d);
        for (text, detail) in [
            ("[1]", "최상위 값이 객체가 아니다"),
            (r#"{"sessions": {}}"#, "sessions 가 배열이 아니다"),
            ("{", "Expecting property name enclosed in double quotes: line 1 column 2 (char 1)"),
        ] {
            leases(&home, text);
            let error = EngineError::from(resolve_session_task(&home, Some("s-main")).unwrap_err());
            assert_eq!(error.kind, "대여 기록", "{text}");
            assert!(error.detail.ends_with(detail), "{text}: {}", error.detail);
            // 세션 ID 가 없으면 깨진 기록을 읽지 않는다.
            assert_eq!(resolve_session_task(&home, Some(" ")).unwrap(), Err(SessionTaskMiss::NoSession));
        }
    }

}
