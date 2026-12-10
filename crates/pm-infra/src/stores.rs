//! 설정·등록부·라운드 읽기 (Python `infra/conf_store.py`·`areas_store.py`·`round_store.py`·
//! `app/round_form.load_rounds` 일부). 대여 기록 읽기는 `lease_store` 에 있다.

use crate::fs::{is_dir, is_file, read_text, read_text_keep_newlines, FsError};
use crate::paths::areas_file;
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_core::areas_rules::parse_areas_text;
use pm_core::conf_schema;
use pm_core::round_form::text_is_pending;
use pm_core::round_rules::{parse_round_filename, safe_ticket_id, Round, RoundsError};
use pm_core::ticket_access::AreaRow;
use std::path::{Path, PathBuf};

// 실패는 Python 이 잡지 않는 예외(traceback, rc 1)에 대응하는 엔진 오류다.

/// 설정 읽기 실패 — 파일을 읽지 못함(`OSError`·`UnicodeDecodeError`)과 막는 구표기 키(`LegacyConfKeyError`).
#[derive(Debug)]
pub enum ConfError {
    Fs(crate::fs::FsError),
    Legacy(conf_schema::LegacyConfKeyError),
}

impl ConfError {
    pub fn type_name(&self) -> &'static str {
        match self {
            ConfError::Fs(error) => error.type_name(),
            ConfError::Legacy(_) => conf_schema::LegacyConfKeyError::TYPE_NAME,
        }
    }
}

impl std::fmt::Display for ConfError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfError::Fs(error) => write!(f, "{error}"),
            ConfError::Legacy(error) => write!(f, "{error}"),
        }
    }
}

impl From<ConfError> for EngineError {
    fn from(error: ConfError) -> Self {
        match error {
            ConfError::Fs(error) => error.into(),
            ConfError::Legacy(error) => error.into(),
        }
    }
}

/// `conf_store.load_strict(path)` — 읽기 실패(없음 포함)를 그대로 올린다.
pub fn load_strict(path: &Path) -> Result<conf_schema::ConfResult, crate::fs::FsError> {
    let values = conf_schema::parse(&read_text(path)?);
    let legacy = conf_schema::legacy_keys(&values);
    Ok(conf_schema::ConfResult { values, legacy, path: Some(crate::paths::display(path)) })
}

/// `conf_store.local_config(home)` — 없음·중간이 폴더 아님은 빈 값, 그 밖의 읽기 실패와 막는 구표기 키는 오류.
pub fn local_config(home: &Home) -> Result<Vec<(String, String)>, ConfError> {
    let result = match load_strict(&home.local_conf) {
        Ok(result) => result,
        Err(crate::fs::FsError::Io { error, .. }) if crate::fs::is_absent(&error) => return Ok(Vec::new()),
        Err(error) => return Err(ConfError::Fs(error)),
    };
    conf_schema::assert_no_legacy(&result).map_err(ConfError::Legacy)?;
    Ok(result.values)
}

/// `areas_store._parse_areas(home)` 의 행 목록 — 없음·중간이 폴더 아님은 빈 목록, 그 밖의 읽기 실패는 엔진 오류.
pub fn areas_rows(home: &Home) -> Result<Vec<AreaRow>, EngineError> {
    let af = areas_file(home)?;
    match read_text(&af) {
        Ok(text) => Ok(parse_areas_text(&text).1),
        Err(crate::fs::FsError::Io { error, .. }) if crate::fs::is_absent(&error) => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

/// 라운드 읽기 실패 — 규약 위반(RoundsError: 조회는 계속)과 그 밖(잡지 않는 예외).
pub enum RoundsLoadError {
    Rounds(RoundsError),
    Engine(EngineError),
}

/// `ROUNDS_DIRNAME` — 라운드 폴더는 상태 폴더의 형제다.
pub const ROUNDS_DIRNAME: &str = "rounds";
/// `ROUND_TEMPORARY_PREFIX` — 점 접두 항목은 라운드가 아니다(엔진 임시 산출).
pub const ROUND_TEMPORARY_PREFIX: &str = ".";

/// `rounds_dir(tickets_dir)`.
pub fn rounds_dir(tickets_dir: &Path) -> PathBuf {
    tickets_dir.join(ROUNDS_DIRNAME)
}

/// `rounds_dir_for_ticket(ticket_id, tickets_dir)` — 안전하지 않은 ID 는 `RoundsError`.
pub fn rounds_dir_for_ticket(ticket_id: &str, tickets_dir: &Path) -> Result<PathBuf, RoundsError> {
    Ok(rounds_dir(tickets_dir).join(safe_ticket_id(ticket_id)?))
}

/// `_is_engine_temporary(name)`.
pub fn is_engine_temporary(name: &str) -> bool {
    name.starts_with(ROUND_TEMPORARY_PREFIX)
}

/// `_scan_round_files(directory)` — 순번·역할 순의 라운드 파일. 폴더가 없으면 빈 목록이고 폴더·항목 확인과 목록 읽기의
/// 그 밖의 OS 오류는 Python 과 같은 이름·글의 엔진 오류다. 문법을 벗어난 항목은 `RoundsError`.
fn scan_round_files(directory: &Path) -> Result<Vec<(u64, String, String, PathBuf)>, RoundsLoadError> {
    let engine = |error: FsError| RoundsLoadError::Engine(error.into());
    if !is_dir(directory).map_err(engine)? {
        return Ok(Vec::new());
    }
    let entries = std::fs::read_dir(directory).map_err(|error| engine(FsError::io(error, directory)))?;
    let mut names: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| engine(FsError::io(error, directory)))?;
        names.push((entry.file_name().to_string_lossy().into_owned(), entry.path()));
    }
    names.sort_by(|a, b| a.0.cmp(&b.0));
    let mut found = Vec::new();
    for (name, path) in names {
        if is_engine_temporary(&name) {
            continue;
        }
        let parsed = if is_file(&path).map_err(engine)? { parse_round_filename(&name) } else { None };
        let Some((ordinal, role)) = parsed else {
            return Err(RoundsLoadError::Rounds(RoundsError(format!(
                "라운드 디렉터리에 이름 문법을 벗어난 항목: {} (라운드 파일은 `NN-<role>.md` 뿐이다)",
                crate::paths::display(&path)
            ))));
        };
        found.push((ordinal, role, name, path));
    }
    found.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    Ok(found)
}

/// `round_form.load_rounds(tickets_dir, ticket_id)`.
pub fn load_rounds(tickets_dir: &Path, ticket_id: &str) -> Result<Vec<Round>, RoundsLoadError> {
    let directory = rounds_dir_for_ticket(ticket_id, tickets_dir).map_err(RoundsLoadError::Rounds)?;
    let mut rounds = Vec::new();
    for (ordinal, role, file_name, path) in scan_round_files(&directory)? {
        let text = read_text_keep_newlines(&path).map_err(|e| RoundsLoadError::Engine(e.into()))?;
        // 블록 JSON 깊이 초과는 Rust 판만 읽지 못하는 입력이라 엔진 오류다(이름은 파이썬이 자기 한계에서 내는 것).
        let pending = text_is_pending(&role, &text).map_err(|e| {
            let shown = pm_pycompat::pyfmt::py_repr_str(&crate::paths::display(&path));
            RoundsLoadError::Engine(EngineError::new("RecursionError", format!("{e}: {shown}")))
        })?;
        rounds.push(Round { ordinal, role, file_name, text, pending });
    }
    Ok(rounds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::display;
    use crate::tempdir::TempDir;
    #[cfg(unix)]
    use pm_pycompat::pyfmt::py_repr_str;

    /// `tickets/rounds/T-1/` 에 이름마다 빈 파일을 둔 tickets 폴더.
    fn tickets_with(names: &[&str]) -> (TempDir, PathBuf) {
        let d = TempDir::new();
        let tickets = d.path().join("tickets");
        let folder = rounds_dir_for_ticket("T-1", &tickets).unwrap();
        std::fs::create_dir_all(&folder).unwrap();
        for name in names {
            std::fs::write(folder.join(name), "x").unwrap();
        }
        (d, tickets)
    }

    fn loaded(result: Result<Vec<Round>, RoundsLoadError>) -> Vec<Round> {
        match result {
            Ok(rounds) => rounds,
            Err(RoundsLoadError::Rounds(error)) => panic!("RoundsError {}", error.0),
            Err(RoundsLoadError::Engine(error)) => panic!("엔진 오류 {}: {}", error.kind, error.detail),
        }
    }

    #[cfg(unix)]
    fn engine(result: Result<Vec<Round>, RoundsLoadError>) -> EngineError {
        match result {
            Err(RoundsLoadError::Engine(error)) => error,
            Err(RoundsLoadError::Rounds(error)) => panic!("엔진 오류여야 한다: RoundsError {}", error.0),
            Ok(rounds) => panic!("엔진 오류여야 한다: 라운드 {}건", rounds.len()),
        }
    }

    #[test]
    fn rounds_folder_names_and_order() {
        let (_d, tickets) = tickets_with(&["03-code-reviewer.md", "01-architect.md", ".02-developer.md.tmp", "02-developer.md"]);
        assert_eq!(rounds_dir(&tickets), tickets.join("rounds"));
        let rounds = loaded(load_rounds(&tickets, "T-1"));
        let names: Vec<&str> = rounds.iter().map(|round| round.file_name.as_str()).collect();
        assert_eq!(names, ["01-architect.md", "02-developer.md", "03-code-reviewer.md"], "점 항목은 건너뛴다");
        assert!(loaded(load_rounds(&tickets, "T-2")).is_empty(), "폴더 없음");
        std::fs::create_dir_all(rounds_dir_for_ticket("T-3", &tickets).unwrap()).unwrap();
        assert!(loaded(load_rounds(&tickets, "T-3")).is_empty(), "빈 폴더");
        assert!(matches!(load_rounds(&tickets, "../x"), Err(RoundsLoadError::Rounds(_))));
        assert!(is_engine_temporary(".x") && !is_engine_temporary("x."));
    }

    #[test]
    fn folder_entry_is_outside_the_round_grammar() {
        let (_d, tickets) = tickets_with(&["01-architect.md"]);
        let folder = rounds_dir_for_ticket("T-1", &tickets).unwrap();
        std::fs::create_dir(folder.join("02-developer.md")).unwrap();
        let Err(RoundsLoadError::Rounds(error)) = load_rounds(&tickets, "T-1") else { panic!("RoundsError 여야 한다") };
        assert_eq!(
            error.0,
            format!(
                "라운드 디렉터리에 이름 문법을 벗어난 항목: {} (라운드 파일은 `NN-<role>.md` 뿐이다)",
                display(&folder.join("02-developer.md"))
            )
        );
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, bits: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(bits)).unwrap();
    }

    /// 라운드 폴더 목록을 읽지 못하면 Python 과 같은 `PermissionError` 이름·글이다(지금까지 고정 이름 `OSError` 와 std 글).
    #[cfg(unix)]
    #[test]
    fn unreadable_rounds_folder_is_the_python_error() {
        let (_d, tickets) = tickets_with(&["01-architect.md"]);
        let folder = rounds_dir_for_ticket("T-1", &tickets).unwrap();
        set_mode(&folder, 0o000);
        let result = load_rounds(&tickets, "T-1");
        set_mode(&folder, 0o755);
        let error = engine(result);
        assert_eq!((error.kind.as_str(), error.detail),
                   ("PermissionError", format!("[Errno 13] Permission denied: {}", py_repr_str(&display(&folder)))));
    }

    /// 상위 폴더를 지날 수 없으면 폴더 확인이 엔진 오류다(std `is_dir` 는 거짓으로 접어 빈 목록이었다).
    #[cfg(unix)]
    #[test]
    fn untraversable_parent_folder_is_the_python_error() {
        let (_d, tickets) = tickets_with(&["01-architect.md"]);
        let rounds = rounds_dir(&tickets);
        set_mode(&rounds, 0o000);
        let result = load_rounds(&tickets, "T-1");
        set_mode(&rounds, 0o755);
        let error = engine(result);
        let folder = rounds.join("T-1");
        assert_eq!((error.kind.as_str(), error.detail),
                   ("PermissionError", format!("[Errno 13] Permission denied: {}", py_repr_str(&display(&folder)))));
    }

    /// 항목 링크 고리는 엔진 오류다(Python 판은 `is_file` 거짓으로 보고 RoundsError, 다른 동작 17).
    #[cfg(unix)]
    #[test]
    fn entry_symlink_loop_is_an_engine_error() {
        let (_d, tickets) = tickets_with(&[]);
        let folder = rounds_dir_for_ticket("T-1", &tickets).unwrap();
        std::os::unix::fs::symlink("01-architect.md", folder.join("01-architect.md")).unwrap();
        let error = engine(load_rounds(&tickets, "T-1"));
        assert_eq!(error.kind, "OSError");
        assert!(error.detail.starts_with("[Errno 40] "), "{}", error.detail);
    }
}
