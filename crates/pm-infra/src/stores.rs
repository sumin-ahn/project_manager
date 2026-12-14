//! 설정·등록부·라운드 읽기 (Python `infra/conf_store.py`·`areas_store.py`·`round_store.py`·
//! `app/round_form.load_rounds` 일부). 대여 기록 읽기는 `lease_store` 에 있다.

use crate::fs::{is_dir, is_file, read_text, read_text_keep_newlines, FsError};
use crate::paths::areas_file;
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_core::areas_rules::parse_areas_text;
use pm_core::conf_schema;
use pm_core::round_form::text_is_pending;
use pm_core::round_rules::{parse_round_filename, round_problems, safe_ticket_id, Round, RoundProblem, RoundsError};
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
    local_config_file(&home.local_conf)
}

/// `conf_store.local_config(home, repo)` 의 경로 몫 — 그 파일(`<트리>/.project_manager/local.conf`)을 `local_config` 와 같은 규칙으로 읽는다.
pub fn local_config_file(path: &Path) -> Result<Vec<(String, String)>, ConfError> {
    let result = match load_strict(path) {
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

/// 라운드 폴더의 항목 (이름, 경로, 파일인가) — 이름 글자 순, 점 접두 뺌. 폴더가 없으면 빈 목록이고 폴더·항목 확인과
/// 목록 읽기의 그 밖의 OS 오류는 Python 과 같은 이름·글의 엔진 오류다. `scan_round_files` 와 `verify_rounds` 가 함께 쓴다.
fn round_dir_entries(directory: &Path) -> Result<Vec<(String, PathBuf, bool)>, EngineError> {
    if !is_dir(directory)? {
        return Ok(Vec::new());
    }
    let entries = std::fs::read_dir(directory).map_err(|error| FsError::io(error, directory))?;
    let mut names: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| FsError::io(error, directory))?;
        names.push((entry.file_name().to_string_lossy().into_owned(), entry.path()));
    }
    names.sort_by(|a, b| a.0.cmp(&b.0));
    let mut found = Vec::new();
    for (name, path) in names {
        if is_engine_temporary(&name) {
            continue;
        }
        let is_file = is_file(&path)?;
        found.push((name, path, is_file));
    }
    Ok(found)
}

/// `_scan_round_files(directory)` — 순번·역할 순의 라운드 파일. 문법을 벗어난 항목은 `RoundsError`.
pub(crate) fn scan_round_files(directory: &Path) -> Result<Vec<(u64, String, String, PathBuf)>, RoundsLoadError> {
    let mut found = Vec::new();
    for (name, path, is_file) in round_dir_entries(directory).map_err(RoundsLoadError::Engine)? {
        let parsed = if is_file { parse_round_filename(&name) } else { None };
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

/// 라운드 글의 대기 판정. 블록 JSON 깊이 초과는 Rust 판만 읽지 못하는 입력이라 엔진 오류다(이름은 파이썬이 자기
/// 한계에서 내는 것).
fn pending_of(path: &Path, role: &str, text: &str) -> Result<bool, RoundsLoadError> {
    text_is_pending(role, text).map_err(|e| {
        let shown = pm_pycompat::pyfmt::py_repr_str(&crate::paths::display(path));
        RoundsLoadError::Engine(EngineError::new("RecursionError", format!("{e}: {shown}")))
    })
}

/// `round_form.load_rounds(tickets_dir, ticket_id)`.
pub fn load_rounds(tickets_dir: &Path, ticket_id: &str) -> Result<Vec<Round>, RoundsLoadError> {
    let directory = rounds_dir_for_ticket(ticket_id, tickets_dir).map_err(RoundsLoadError::Rounds)?;
    let mut rounds = Vec::new();
    for (ordinal, role, file_name, path) in scan_round_files(&directory)? {
        let text = read_text_keep_newlines(&path).map_err(|e| RoundsLoadError::Engine(e.into()))?;
        let pending = pending_of(&path, &role, &text)?;
        rounds.push(Round { ordinal, role, file_name, text, pending });
    }
    Ok(rounds)
}

/// `round_form.verify_rounds(tickets_dir, ticket_id)` — 라운드 폴더의 지금 상태만 보고 판정한다(기록 없음). 폴더가
/// 없으면 빈 목록. 안전하지 않은 ID 는 `Rounds`, 폴더·항목 확인과 목록·파일 읽기의 OS 오류, UTF-8 아님, 깊이 초과는
/// `Engine`.
pub fn verify_rounds(tickets_dir: &Path, ticket_id: &str) -> Result<Vec<RoundProblem>, RoundsLoadError> {
    let directory = rounds_dir_for_ticket(ticket_id, tickets_dir).map_err(RoundsLoadError::Rounds)?;
    let entries = round_dir_entries(&directory).map_err(RoundsLoadError::Engine)?;
    let names: Vec<(String, bool)> = entries.iter().map(|(name, _, is_file)| (name.clone(), *is_file)).collect();
    round_problems(&names, |name, role| {
        let (_, path, _) = entries.iter().find(|(entry, _, _)| entry == name).expect("판정이 받은 이름은 폴더 항목이다");
        let text = read_text_keep_newlines(path).map_err(|e| RoundsLoadError::Engine(e.into()))?;
        pending_of(path, role, &text)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::display;
    use crate::tempdir::TempDir;
    use pm_core::round_rules::{PROBLEM_DUPLICATE, PROBLEM_GAP, PROBLEM_NAME, PROBLEM_PENDING};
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

    fn write_round(tickets: &Path, name: &str, text: &str) -> PathBuf {
        let folder = rounds_dir_for_ticket("T-1", tickets).unwrap();
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    fn produced(role: &str) -> String {
        format!("## 산출 ({role} · 2026-01-03)\n\n내용\n")
    }

    /// 손대지 않은 architect 빈 양식(대기).
    fn architect_seed() -> String {
        format!("## 설계 (architect · 2026-01-02)\n\n{}", pm_core::round_form::render_plain_role_form("architect").unwrap())
    }

    /// 겹침 깊이 129 의 리뷰 블록이 든 code-reviewer 라운드.
    fn too_deep_review() -> String {
        format!("## 리뷰 (code-reviewer · 2026-01-02)\n\n```pm-review-v1\n{{\"a\":{}{}}}\n```\n", "[".repeat(128), "]".repeat(128))
    }

    fn problems(result: Result<Vec<RoundProblem>, RoundsLoadError>) -> Vec<(&'static str, String)> {
        match result {
            Ok(problems) => problems.into_iter().map(|problem| (problem.code, problem.detail)).collect(),
            Err(RoundsLoadError::Rounds(error)) => panic!("RoundsError {}", error.0),
            Err(RoundsLoadError::Engine(error)) => panic!("엔진 오류 {}: {}", error.kind, error.detail),
        }
    }

    fn verify_engine_error(result: Result<Vec<RoundProblem>, RoundsLoadError>) -> EngineError {
        match result {
            Err(RoundsLoadError::Engine(error)) => error,
            Err(RoundsLoadError::Rounds(error)) => panic!("엔진 오류여야 한다: RoundsError {}", error.0),
            Ok(problems) => panic!("엔진 오류여야 한다: 문제 {}건", problems.len()),
        }
    }

    /// 한 마디 경로가 아닌 티켓 ID 는 RoundsError(Python 123 의 매개 변수 전부).
    #[test]
    fn ticket_id_that_is_not_a_single_path_segment_is_refused() {
        let tickets = Path::new("tickets");
        for bad in ["", ".", "..", "../escape", "a/b", "a\\b", "C:x", "C:", "T-1:a", "CON", "nul", "LPT1", "T-0001 ", "T-0001."] {
            assert!(rounds_dir_for_ticket(bad, tickets).is_err(), "{bad:?}");
            assert!(matches!(verify_rounds(tickets, bad), Err(RoundsLoadError::Rounds(_))), "{bad:?}");
        }
        assert_eq!(rounds_dir_for_ticket("T-0001", tickets).unwrap(), tickets.join("rounds").join("T-0001"));
    }

    /// 폴더 없음·빈 폴더·산출만 있는 순번은 문제 0(Python 881, 888).
    #[test]
    fn verify_rounds_is_clean_for_absent_empty_and_collected_folders() {
        let (_d, tickets) = tickets_with(&[]);
        assert!(problems(verify_rounds(&tickets, "T-1")).is_empty(), "빈 폴더");
        assert!(problems(verify_rounds(&tickets, "T-404")).is_empty(), "폴더 없음");
        write_round(&tickets, "01-architect.md", &produced("architect"));
        write_round(&tickets, "02-developer.md", &produced("developer"));
        assert!(problems(verify_rounds(&tickets, "T-1")).is_empty());
    }

    /// 점 접두 항목(돌려받기 창의 임시 파일, 외부 부산물)은 라운드가 아니다 — 읽기와 검증 모두(Python 519, 578).
    #[test]
    fn dot_prefixed_entries_are_not_rounds() {
        let (_d, tickets) = tickets_with(&[]);
        write_round(&tickets, "01-developer.md", &architect_seed());
        write_round(&tickets, ".01-developer.md.tmp", "돌려받기 중");
        write_round(&tickets, ".DS_Store", "\0");
        let rounds = loaded(load_rounds(&tickets, "T-1"));
        assert_eq!(rounds.iter().map(|round| round.file_name.as_str()).collect::<Vec<_>>(), ["01-developer.md"]);
        assert!(problems(verify_rounds(&tickets, "T-1")).is_empty());
    }

    /// 빈틈(Python 892), 대기(903), 이름 위반(910), 중복(919), 마지막 대기 라운드에 뒤 빈틈 없음(929), 폴더 항목은 이름 위반.
    #[test]
    fn verify_rounds_reports_each_problem() {
        let (_d, tickets) = tickets_with(&[]);
        write_round(&tickets, "01-architect.md", &produced("architect"));
        write_round(&tickets, "03-code-reviewer.md", &produced("code-reviewer"));
        assert_eq!(problems(verify_rounds(&tickets, "T-1")), [(PROBLEM_GAP, "순번 빈틈(삭제 의심): 02".to_string())]);
        write_round(&tickets, "02-architect.md", &architect_seed());
        assert_eq!(
            problems(verify_rounds(&tickets, "T-1")),
            [(PROBLEM_PENDING, "산출 없음(빈 양식 그대로): 02-architect.md".to_string())]
        );
        write_round(&tickets, "notes.md", "메모\n");
        write_round(&tickets, "03-developer.md", &produced("developer"));
        let folder = rounds_dir_for_ticket("T-1", &tickets).unwrap();
        std::fs::create_dir(folder.join("04-developer.md")).unwrap();
        assert_eq!(
            problems(verify_rounds(&tickets, "T-1")),
            [
                (PROBLEM_NAME, "라운드 파일 이름 문법 위반: 04-developer.md".to_string()),
                (PROBLEM_NAME, "라운드 파일 이름 문법 위반: notes.md".to_string()),
                (PROBLEM_DUPLICATE, "순번 중복 03: code-reviewer, developer".to_string()),
                (PROBLEM_PENDING, "산출 없음(빈 양식 그대로): 02-architect.md".to_string()),
            ]
        );
    }

    /// 깊이 초과 라운드는 `load_rounds` 와 같은 이름·글의 엔진 오류다(대기 판정 글을 한 함수가 만든다).
    #[test]
    fn too_deep_round_is_the_same_engine_error_as_load_rounds() {
        let (_d, tickets) = tickets_with(&[]);
        let path = write_round(&tickets, "01-code-reviewer.md", &too_deep_review());
        let error = verify_engine_error(verify_rounds(&tickets, "T-1"));
        assert_eq!(
            (error.kind.as_str(), error.detail.as_str()),
            ("RecursionError", format!("JSON 겹침 깊이가 128 을 넘는다: {}", pm_pycompat::pyfmt::py_repr_str(&display(&path))).as_str())
        );
        let Err(RoundsLoadError::Engine(loaded_error)) = load_rounds(&tickets, "T-1") else { panic!("엔진 오류여야 한다") };
        assert_eq!((loaded_error.kind, loaded_error.detail), (error.kind, error.detail));
    }

    /// 상위 폴더를 지날 수 없으면 검증도 엔진 오류다(Python 판은 `is_dir` 거짓으로 보고 문제 0, 다른 동작 5).
    #[cfg(unix)]
    #[test]
    fn verify_rounds_untraversable_parent_is_an_engine_error() {
        let (_d, tickets) = tickets_with(&["01-architect.md"]);
        let rounds = rounds_dir(&tickets);
        set_mode(&rounds, 0o000);
        let result = verify_rounds(&tickets, "T-1");
        set_mode(&rounds, 0o755);
        let error = verify_engine_error(result);
        let folder = rounds.join("T-1");
        assert_eq!((error.kind.as_str(), error.detail),
                   ("PermissionError", format!("[Errno 13] Permission denied: {}", py_repr_str(&display(&folder)))));
    }

    /// 항목 링크 고리는 검증에서도 엔진 오류다(Python 판은 `is_file` 거짓으로 보고 `round-name`, 다른 동작 6).
    #[cfg(unix)]
    #[test]
    fn verify_rounds_entry_symlink_loop_is_an_engine_error() {
        let (_d, tickets) = tickets_with(&[]);
        let folder = rounds_dir_for_ticket("T-1", &tickets).unwrap();
        std::os::unix::fs::symlink("01-architect.md", folder.join("01-architect.md")).unwrap();
        let error = verify_engine_error(verify_rounds(&tickets, "T-1"));
        assert_eq!(error.kind, "OSError");
        assert!(error.detail.starts_with("[Errno 40] "), "{}", error.detail);
    }

    /// 대기 라운드와 산출 라운드를 순번 순으로 읽는다(Python 597). 이름 문법을 벗어난 항목은 RoundsError(610).
    #[test]
    fn load_rounds_marks_pending_and_refuses_a_stray_name() {
        let (_d, tickets) = tickets_with(&[]);
        write_round(&tickets, "02-developer.md", "## 구현 보충 (developer · 2026-01-03)\n\n실제 산출\n");
        write_round(&tickets, "01-architect.md", &architect_seed());
        let rounds = loaded(load_rounds(&tickets, "T-1"));
        let shape: Vec<(u64, &str, bool)> = rounds.iter().map(|round| (round.ordinal, round.role.as_str(), round.pending)).collect();
        assert_eq!(shape, [(1, "architect", true), (2, "developer", false)]);
        assert_eq!(rounds[1].text, "## 구현 보충 (developer · 2026-01-03)\n\n실제 산출\n");
        write_round(&tickets, "01-developer.md.bak", "사본\n");
        assert!(matches!(load_rounds(&tickets, "T-1"), Err(RoundsLoadError::Rounds(_))));
    }
}
