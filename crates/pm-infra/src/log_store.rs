//! PM 운영 log 저장 (Python `infra/log_store.py`). 보관 순번·교체(R5-01)와 log 잠금·덧붙이기(R4-03). 글자 그대로 읽기
//! (`_read_text_exact`)는 `fs::read_text_keep_newlines` 다. 교체의 임시 파일 쓰기는 `fs::replace_via_temp` 를 함께 쓴다.

use crate::record_push::Edits;
use crate::fnmatch::glob_names;
use crate::fs::{append_atomic, exclusive_file_lock, read_text, replace_via_temp, FsError, DEFAULT_LOCK_MODE};
use crate::paths::log_file;
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::session_history::task_log_highest_session;
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// 보관 조각 이름 `NNNN-*.md`(숫자 넷과 `-` 로 시작).
const ARCHIVE_SLICE_PATTERN: &str = "[0-9][0-9][0-9][0-9]-*.md";
/// 새 log 교체 파일의 권한(Python `os.open(…, 0o644)`, unix 는 umask 적용).
const REPLACE_MODE: u32 = 0o644;

fn archive_index_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(\d{4})-").expect("상수 정규식"))
}

/// `next_archive_index` — 보관 폴더의 다음 조각 번호(조각 번호 최대 + 1, 최소 1. 0000 은 옛 판 몫). 폴더가 없거나 파일이면 1.
/// 폴더 읽기 실패는 엔진 오류다(Python 은 순번 1 로 넘어간다, D10).
pub fn next_archive_index(archive_dir: &Path) -> Result<u32, EngineError> {
    let mut highest = 0;
    for name in glob_names(archive_dir, ARCHIVE_SLICE_PATTERN)? {
        if let Some(caps) = archive_index_re().captures(&name) {
            // glob 이 ASCII 숫자 넷을 이미 골랐다.
            highest = highest.max(caps[1].parse::<u32>().expect("ASCII 숫자 넷"));
        }
    }
    Ok(highest + 1)
}

/// 보관 폴더 이름.
pub const ARCHIVE_DIR_NAME: &str = "archive";

/// 이 task(지금 이름과 지난 이름들)의 다음 차수 — `current` 와 보관 조각에 있는 인계 머리 가운데 가장 큰 차수 + 1. 없으면 1.
pub fn next_task_session(home: &Home, names: &[String], current: &str) -> Result<u64, PmError> {
    let mut highest = task_log_highest_session(current, names)?;
    for slice in archive_slices(home)? {
        highest = highest.max(task_log_highest_session(&read_text(&slice).map_err(EngineError::from)?, names)?);
    }
    Ok(highest.unwrap_or(0) + 1)
}

/// 보관한 log 파일들(이름 차례).
pub fn archive_slices(home: &Home) -> Result<Vec<PathBuf>, EngineError> {
    let archive = log_file(home).with_file_name(ARCHIVE_DIR_NAME);
    let mut names = glob_names(&archive, ARCHIVE_SLICE_PATTERN)?;
    names.sort();
    Ok(names.into_iter().map(|name| archive.join(name)).collect())
}

/// 같은 폴더의 교체 임시 파일 `.<이름>.tmp`(K10, D11).
fn replace_temp_path(path: &Path) -> PathBuf {
    let mut name = std::ffi::OsString::from(".");
    name.push(path.file_name().expect("교체 대상은 파일 이름을 가진다"));
    name.push(".tmp");
    path.with_file_name(name)
}

/// `_replace_atomic` — 같은 폴더의 임시 파일 `.<이름>.tmp` 에 글을 바이트 그대로(개행 번역 없음) 쓰고 `fs::atomic_replace` 로 바꿔
/// 끼운다(`fs::replace_via_temp`). 결과 권한은 unix 0o644 에서 umask 를 뺀 값이고(기존 파일 권한을 잇지 않는다), 부모 폴더는 만들지
/// 않는다. 실패하면 임시 파일을 지우고, 그것도 실패하면 `TempLeft` 다. 절대 경로만 받는다.
///
/// 부르는 쪽이 log 잠금을 쥔 채로 부른다(임시 이름이 고정이라 잠금 밖 동시 교체는 서로의 임시 파일을 지운다).
pub fn replace_atomic(path: &Path, text: &str) -> Result<(), FsError> {
    assert!(path.is_absolute(), "replace_atomic 은 절대 경로만 받는다: {}", crate::paths::display(path));
    replace_via_temp(path, &replace_temp_path(path), text.as_bytes(), REPLACE_MODE)
}

/// log 잠금 파일 이름.
const LOG_LOCK_NAME: &str = "log.lock";
/// 클론 로컬 폴더 이름.
const LOCAL_DIR_NAME: &str = ".local";

/// `_log_lock_path` — `.../.project_manager/wiki/log/<파일>` 이면 `.../.project_manager/.local/log.lock`, 그 밖은 log 폴더 아래
/// `.local/log.lock`(운영 자리가 아닌 log 를 격리한다).
pub fn log_lock_path(log_path: &Path) -> PathBuf {
    let log_dir = log_path.parent().unwrap_or(Path::new(""));
    let named = |path: Option<&Path>, name: &str| path.and_then(Path::file_name).is_some_and(|found| found == name);
    let wiki = log_dir.parent();
    let pm_dir = wiki.and_then(Path::parent);
    let local = if named(Some(log_dir), "log") && named(wiki, "wiki") && named(pm_dir, ".project_manager") {
        pm_dir.unwrap_or(log_dir).join(LOCAL_DIR_NAME)
    } else {
        log_dir.join(LOCAL_DIR_NAME)
    };
    local.join(LOG_LOCK_NAME)
}

/// `log_write_lock` — 모든 log writer 를 OS 잠금 하나로 줄 세운다. 겹쳐 잡지 않는다.
pub fn log_write_lock<T>(log_path: &Path, body: impl FnOnce() -> Result<T, PmError>) -> Result<T, PmError> {
    exclusive_file_lock(&log_lock_path(log_path), DEFAULT_LOCK_MODE, body)
}

/// 편집에 log 의 끝 항목을 더한다. 있던 글은 그대로 두고, 줄바꿈으로 끝나지 않으면 먼저 더한다.
pub fn append_entry(edits: &mut Edits, path: &Path, entry: &str) -> Result<(), PmError> {
    let mut bytes = edits.read(path)?.unwrap_or_default();
    if bytes.last().is_some_and(|last| *last != b'\n') {
        bytes.push(b'\n');
    }
    bytes.extend(entry.as_bytes());
    edits.write(path, bytes)
}

/// `append_log_locked` — 이미 `log_write_lock(path)` 를 쥔 쪽의 덧붙이기. 잠금을 잡지 않는다.
pub fn append_log_locked(path: &Path, text: &str) -> Result<(), FsError> {
    create_parent(path)?;
    append_atomic(path, text)
}

fn create_parent(path: &Path) -> Result<(), FsError> {
    match path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        Some(parent) => std::fs::create_dir_all(parent).map_err(|error| FsError::io(error, parent)),
        None => Ok(()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    //! Python `test_pm_log.py` 의 보관 순번 시험 3개와 교체의 바이트·권한·남은 임시·실패(저장 측정 `measure_store.json` 값).
    use super::*;
    use crate::tempdir::TempDir;

    fn touch(dir: &Path, names: &[&str]) {
        std::fs::create_dir_all(dir).unwrap();
        for name in names {
            std::fs::write(dir.join(name), "").unwrap();
        }
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    /// 차수는 보관 조각까지 센다. 다른 task 의 것과 채우지 않은 옛 항목은 각각 빼고 센다. 읽지 못하는 조각은 오류다.
    #[test]
    fn session_numbers_count_archived_entries() {
        let d = TempDir::new();
        let home = crate::paths::home_at(d.path(), None, None).unwrap();
        let head = |number: u64, task: &str| format!("## [2026-12-01] handoff | PM {number}차 (task:{task}) → 다음 PM 세션\n");
        assert_eq!(next_task_session(&home, &["main".to_string()], "").unwrap(), 1);
        assert_eq!(next_task_session(&home, &["main".to_string()], &format!("{}{}", head(3, "main"), head(9, "doc"))).unwrap(), 4);
        let archive = log_file(&home).with_file_name(ARCHIVE_DIR_NAME);
        std::fs::create_dir_all(&archive).unwrap();
        std::fs::write(archive.join("0001-a.md"), head(12, "main")).unwrap();
        assert_eq!(next_task_session(&home, &["main".to_string()], &head(3, "main")).unwrap(), 13);
        std::fs::write(archive.join("0002-b.md"), b"\xff").unwrap();
        assert!(next_task_session(&home, &["main".to_string()], "").is_err());
    }

    #[test]
    fn next_archive_index_empty_dir_reserves_legacy() {
        let d = TempDir::new();
        let archive = d.path().join("archive");
        assert_eq!(next_archive_index(&archive).unwrap(), 1, "없음");
        std::fs::create_dir(&archive).unwrap();
        assert_eq!(next_archive_index(&archive).unwrap(), 1, "빈 폴더");
        let file = d.path().join("file");
        std::fs::write(&file, "x").unwrap();
        assert_eq!(next_archive_index(&file).unwrap(), 1, "파일");
    }

    #[test]
    fn next_archive_index_after_existing() {
        let d = TempDir::new();
        let archive = d.path().join("archive");
        touch(&archive, &["0000-legacy.md", "0001-2026-06-01_to_2026-06-05.md", "0002-2026-06-06_to_2026-06-10.md"]);
        assert_eq!(next_archive_index(&archive).unwrap(), 3);
    }

    #[test]
    fn next_archive_index_handles_gaps() {
        let d = TempDir::new();
        let archive = d.path().join("archive");
        touch(&archive, &["0001-a.md", "0005-b.md", "current.md", "README.md"]);
        assert_eq!(next_archive_index(&archive).unwrap(), 6);
        // 저장 측정 `mixed`: `0004-.md`, 폴더 `0006-dir.md`, 다섯 자리·아라비아 숫자·숨은 이름은 조각이 아니다. `0010-x.MD` 는 Windows 만 받는다.
        touch(&archive, &["0004-.md", "12345-x.md", "٠٠٠٩-x.md", ".0008-h.md", "0010-x.MD"]);
        std::fs::create_dir(archive.join("0006-dir.md")).unwrap();
        assert_eq!(next_archive_index(&archive).unwrap(), if cfg!(windows) { 11 } else { 7 });
    }

    #[cfg(unix)]
    #[test]
    fn next_archive_index_unreadable_folder_is_engine_error() {
        // D10: Python 은 glob 이 권한 오류를 삼켜 1 이다.
        use std::os::unix::fs::PermissionsExt;
        let d = TempDir::new();
        let archive = d.path().join("archive");
        touch(&archive, &["0001-a.md"]);
        std::fs::set_permissions(&archive, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = next_archive_index(&archive);
        std::fs::set_permissions(&archive, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(result.unwrap_err().kind, "OS 오류");
        let looped = d.path().join("loop");
        std::os::unix::fs::symlink(&looped, &looped).unwrap();
        assert_eq!(next_archive_index(&looped).unwrap_err().kind, "OS 오류", "고리 링크(ELOOP)");
    }

    #[test]
    fn replace_atomic_keeps_bytes_and_leaves_no_temp() {
        let d = TempDir::new();
        let target = d.path().join("current.md");
        replace_atomic(&target, "a\r\nb\nc\r").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"a\r\nb\nc\r");
        assert_eq!(names(d.path()), ["current.md"]);
        // 남은 임시 파일은 지우고 새로 만든다.
        std::fs::write(d.path().join(".current.md.tmp"), "옛 찌꺼기").unwrap();
        replace_atomic(&target, "새 글\n").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "새 글\n");
        assert_eq!(names(d.path()), ["current.md"]);
        // 부모 폴더는 만들지 않는다.
        let missing = d.path().join("none").join("current.md");
        let error = EngineError::from(replace_atomic(&missing, "x").unwrap_err());
        assert_eq!(error.kind, "OS 오류");
        assert!(!d.path().join("none").exists());
    }

    /// 자식 프로세스 표시 환경 변수(있으면 이 프로세스가 umask 0002 자식이다).
    #[cfg(unix)]
    const UMASK_CHILD_VAR: &str = "PM_TEST_UMASK_0002_CHILD";
    /// 자식의 umask. 흔한 0022 에서는 권한을 주지 않고 만든 파일(0o666 - 0022)도 0o644 라 권한 지정이 빠져도 드러나지 않는다.
    #[cfg(unix)]
    const CHILD_UMASK: &str = "0002";

    /// 이 시험 실행 파일의 시험 `test` 하나를 umask 0002 자식 프로세스로 다시 돌린다. 이 프로세스의 umask 는 바꾸지 않는다(다른
    /// 시험 스레드가 같은 umask 를 쓴다). 이미 자식이면 아무것도 하지 않는다. 자식이 그 시험 하나를 통과해야 한다.
    #[cfg(unix)]
    pub(crate) fn rerun_under_umask_0002(test: &str) {
        if std::env::var_os(UMASK_CHILD_VAR).is_some() {
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("umask {CHILD_UMASK} && exec \"$0\" --exact \"$1\" --test-threads=1"))
            .arg(&exe)
            .arg(test)
            .env(UMASK_CHILD_VAR, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains("test result: ok. 1 passed"), "umask {CHILD_UMASK} 자식: {stdout}{}", String::from_utf8_lossy(&output.stderr));
    }

    #[cfg(unix)]
    #[test]
    fn replace_atomic_permission_is_0644_minus_umask() {
        use std::os::unix::fs::PermissionsExt;
        rerun_under_umask_0002("log_store::tests::replace_atomic_permission_is_0644_minus_umask");
        let d = TempDir::new();
        let target = d.path().join("current.md");
        let expected = REPLACE_MODE & !current_umask();
        replace_atomic(&target, "x").unwrap();
        assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, expected);
        // 기존 0o600 파일도 교체 뒤에는 새 권한이다. 남은 임시 파일의 권한도 잇지 않는다.
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        let temp = d.path().join(".current.md.tmp");
        std::fs::write(&temp, "").unwrap();
        std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600)).unwrap();
        replace_atomic(&target, "y").unwrap();
        assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, expected);
        // 읽기 전용 폴더: PermissionError, 대상은 그대로.
        let ro = d.path().join("ro");
        std::fs::create_dir(&ro).unwrap();
        std::fs::write(ro.join("current.md"), "old").unwrap();
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();
        let result = replace_atomic(&ro.join("current.md"), "new");
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(EngineError::from(result.unwrap_err()).kind, "OS 오류");
        assert_eq!(std::fs::read_to_string(ro.join("current.md")).unwrap(), "old");
        assert_eq!(names(&ro), ["current.md"]);
    }

    #[cfg(unix)]
    #[test]
    fn replace_atomic_failure_after_temp_removes_temp() {
        // 임시 파일을 쓴 뒤 교체가 실패하는 갈래(대상 자리가 폴더): 오류, 남은 임시 0, 대상 폴더와 그 안은 그대로.
        let d = TempDir::new();
        let target = d.path().join("current.md");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("keep"), "k").unwrap();
        let error = EngineError::from(replace_atomic(&target, "new").unwrap_err());
        assert_eq!(error.kind, "OS 오류", "{}", error.detail);
        assert_eq!(names(d.path()), ["current.md"]);
        assert_eq!(names(&target), ["keep"]);
        assert_eq!(std::fs::read_to_string(target.join("keep")).unwrap(), "k");
    }

    /// 측정 `log.lock_path.*`: 운영 자리 log 는 `.project_manager/.local/log.lock`, 그 밖은 log 폴더의 `.local/log.lock` 이다.
    #[test]
    fn pm_log_lock_path_stays_in_project_local() {
        let d = TempDir::new();
        let current = d.path().join(".project_manager").join("wiki").join("log").join("current.md");
        assert_eq!(log_lock_path(&current), d.path().join(".project_manager").join(".local").join("log.lock"));
        assert_eq!(log_lock_path(&d.path().join("x").join("current.md")), d.path().join("x").join(".local").join("log.lock"));
        assert_eq!(log_lock_path(&d.path().join("wiki").join("log").join("current.md")), d.path().join("wiki").join("log").join(".local").join("log.lock"));
        log_write_lock(&current, || Ok(())).unwrap();
        assert!(d.path().join(".project_manager").join(".local").join("log.lock").is_file());
    }

    /// 바이트 그대로(CRLF) 끝에 더한다. 편집의 덧붙이기는 줄바꿈으로 끝나지 않은 글에 줄바꿈을 먼저 더하고, 잠금 쥔 쪽의 덧붙이기는 잠금
    /// 파일을 만들지 않는다.
    #[test]
    fn appending_keeps_the_bytes() {
        let d = TempDir::new();
        let current = d.path().join(".project_manager").join("wiki").join("log").join("current.md");
        append_log_locked(&current, "## 줄\r\n본문").unwrap();
        let mut edits = Edits::in_repo(d.path());
        append_entry(&mut edits, &current, "\n둘\n").unwrap();
        append_entry(&mut edits, &current, "셋\n").unwrap();
        edits.write_files().unwrap();
        assert_eq!(std::fs::read(&current).unwrap(), "## 줄\r\n본문\n\n둘\n셋\n".as_bytes());
        let other = d.path().join("other").join("current.md");
        append_log_locked(&other, "a").unwrap();
        append_log_locked(&other, "b\r\n").unwrap();
        assert_eq!(std::fs::read(&other).unwrap(), b"ab\r\n");
        assert_eq!(names(&d.path().join("other")), ["current.md"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let expected = crate::fs::DEFAULT_APPEND_MODE & !current_umask();
            assert_eq!(std::fs::metadata(&other).unwrap().permissions().mode() & 0o777, expected);
        }
    }

    #[cfg(unix)]
    pub(crate) fn current_umask() -> u32 {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let d = TempDir::new();
        let probe = d.path().join("probe");
        std::fs::OpenOptions::new().write(true).create(true).mode(0o777).open(&probe).unwrap();
        0o777 & !(std::fs::metadata(&probe).unwrap().permissions().mode() & 0o777)
    }

    #[cfg(windows)]
    #[test]
    fn replace_atomic_windows_has_no_readonly_attribute() {
        let d = TempDir::new();
        let target = d.path().join("current.md");
        replace_atomic(&target, "a\r\nb\n").unwrap();
        assert!(!std::fs::metadata(&target).unwrap().permissions().readonly());
        assert_eq!(names(d.path()), ["current.md"]);
    }
}
