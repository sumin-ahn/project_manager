//! 세션 기록 관측과 대시보드 잠금 (Python `infra/session_store.py` 의 `_dashboard_lock`·`_claimed_tickets_for_session`).
//! 대여 행 읽기는 `lease_store::lease_dict_rows`, task 폴더 읽기는 `session_identity` 가 한다.

use crate::fnmatch::glob_names;
use crate::fs::{exclusive_file_lock, is_absent, is_dir, read_text, FsError, DEFAULT_LOCK_MODE};
use crate::paths::{dashboard_lock_file, tickets_dir};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_pycompat::pyfmt::py_strip;
use regex::Regex;
use std::sync::OnceLock;

/// claim 티켓의 머리말만 보는 앞부분 글자 수(바이트가 아니다).
const TICKET_HEAD_CHARS: usize = 2000;
/// 상태 폴더 레이아웃의 claim 폴더.
const CLAIMED_DIR_NAME: &str = "claimed";
const TICKET_GLOB: &str = "*.md";

fn ticket_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^id:\s*(\S+)").expect("상수 정규식"))
}

fn ticket_claimed_by_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^claimed_by:\s*(\S+)").expect("상수 정규식"))
}

/// `_dashboard_lock(home)` — 대시보드 읽기·고치기·쓰기를 한 구간으로 묶는 배타 잠금(`.local/dashboard.lock`, unix 0o644 에서
/// umask 를 뺀 권한). 잠금 파일은 남는다. 다시 들어가지 않는다.
pub fn dashboard_lock<T>(home: &Home, body: impl FnOnce() -> Result<T, PmError>) -> Result<T, PmError> {
    exclusive_file_lock(&dashboard_lock_file(home), DEFAULT_LOCK_MODE, body)
}

/// `_strip_yaml_scalar` — 앞뒤 공백을 떼고 같은 따옴표(`"`·`'`)로 둘러싸였으면 벗긴다.
fn strip_yaml_scalar(value: &str) -> &str {
    let value = py_strip(value);
    let mut chars = value.chars();
    match (chars.next(), chars.next_back()) {
        (Some(first), Some(last)) if first == last && (first == '"' || first == '\'') => &value[1..value.len() - 1],
        _ => value,
    }
}

/// Python `Path(name).stem` — 마지막 `.` 앞(첫 글자의 `.` 나 끝의 `.` 는 마디가 아니다).
fn stem(name: &str) -> &str {
    match name.rfind('.') {
        Some(dot) if dot > 0 && dot < name.len() - 1 => &name[..dot],
        _ => name,
    }
}

/// `_claimed_tickets_for_session(home, session)` — `tickets/claimed/*.md`(숨은 이름 포함, Windows 는 대소문자 무시) 가운데 앞 2000글자의
/// `claimed_by:` 값(따옴표를 벗김)의 마지막 `/` 뒤가 `session` 인 티켓의 `id:`(없으면 파일 이름 줄기), 정렬·중복 제거. `tickets/` 나
/// `claimed/` 가 폴더가 아니면 빈 목록이다(평면 board 갈래는 옮기지 않았다, D13). 티켓 읽기 실패는 엔진 오류다(D3).
pub fn claimed_tickets_for_session(home: &Home, session: &str) -> Result<Vec<String>, EngineError> {
    let tickets = tickets_dir(home);
    let claimed = tickets.join(CLAIMED_DIR_NAME);
    if !is_dir(&tickets)? || !is_dir(&claimed)? {
        return Ok(Vec::new());
    }
    let mut found = Vec::new();
    for name in glob_names(&claimed, TICKET_GLOB)? {
        // 나열 뒤 사라진 파일(다른 세션이 옮김, 끊어진 링크)은 더는 claim 이 아니라 건너뛴다. 그 밖의 읽기 실패는 엔진 오류다.
        let text = match read_text(&claimed.join(&name)) {
            Ok(text) => text,
            Err(FsError::Io { error, .. }) if is_absent(&error) => continue,
            Err(error) => return Err(error.into()),
        };
        let head: String = text.chars().take(TICKET_HEAD_CHARS).collect();
        let Some(claimed_by) = ticket_claimed_by_re().captures(&head) else { continue };
        let owner = strip_yaml_scalar(&claimed_by[1]);
        if owner.rsplit('/').next() != Some(session) {
            continue;
        }
        let id = ticket_id_re().captures(&head).map_or_else(|| stem(&name).to_string(), |caps| strip_yaml_scalar(&caps[1]).to_string());
        found.push(id);
    }
    found.sort();
    found.dedup();
    Ok(found)
}

#[cfg(test)]
mod tests {
    //! Python `test_file_lock.py` 1개(바꿔 옮김)와 `test_slot_dashboard.py` 4개, claim 수집의 저장 측정 값과 D3·D13.
    use super::*;
    use crate::paths::{dashboard_lock_file, home_at};
    use crate::tempdir::TempDir;
    use std::path::Path;

    const SESSION: &str = "project_manager_1";

    fn home() -> (TempDir, Home) {
        let d = TempDir::new();
        let home = home_at(d.path(), None, None).unwrap();
        (d, home)
    }

    /// Python `_write_ticket`. 메일은 예시 주소다.
    fn ticket(path: &Path, id: &str, status: &str, claimed_by: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("---\nid: {id}\ntitle: t\nstatus: {status}\nclaimed_by: {claimed_by}\n---\n# body\n")).unwrap();
    }

    fn claimed(home: &Home) -> std::path::PathBuf {
        tickets_dir(home).join("claimed")
    }

    #[test]
    fn handoff_dashboard_lock_keeps_its_path_and_permission_convention() {
        #[cfg(unix)]
        crate::log_store::tests::rerun_under_umask_0002("session_store::tests::handoff_dashboard_lock_keeps_its_path_and_permission_convention");
        let (d, home) = home();
        let lock = d.path().join(".project_manager").join(".local").join("dashboard.lock");
        assert!(!lock.exists());
        dashboard_lock(&home, || Ok(())).unwrap();
        assert!(lock.is_file(), "잠금 파일은 남는다");
        assert_eq!(dashboard_lock_file(&home), lock);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let umask = crate::log_store::tests::current_umask();
            assert_eq!(std::fs::metadata(&lock).unwrap().permissions().mode() & 0o777, 0o644 & !umask);
        }
    }

    #[test]
    fn dashboard_lock_creates_lock_file() {
        let (_d, home) = home();
        let seen = dashboard_lock(&home, || Ok(dashboard_lock_file(&home).exists())).unwrap();
        assert!(seen);
        dashboard_lock(&home, || Ok(())).unwrap();
        // 몸통의 실패는 그대로 올라온다.
        let error = dashboard_lock(&home, || Err::<(), _>(PmError::Reject("x".into()))).unwrap_err();
        assert!(matches!(error, PmError::Reject(text) if text == "x"));
    }

    #[test]
    fn claimed_tickets_status_subdir_layout() {
        let (_d, home) = home();
        ticket(&claimed(&home).join("T-0260.md"), "T-0260", "claimed", "alice@example.com/project_manager_1");
        ticket(&claimed(&home).join("T-0299.md"), "T-0299", "claimed", "bob@example.com/billing_2");
        assert_eq!(claimed_tickets_for_session(&home, SESSION).unwrap(), ["T-0260"]);
    }

    #[test]
    fn claimed_tickets_absent_dir_failsoft() {
        let (_d, home) = home();
        assert!(claimed_tickets_for_session(&home, SESSION).unwrap().is_empty());
        // D13: `claimed/` 없는 평면 board 는 빈 목록이다(Python 은 `status: claimed` 파일을 센다).
        ticket(&tickets_dir(&home).join("T-0001.md"), "T-0001", "claimed", "alice@example.com/project_manager_1");
        assert!(claimed_tickets_for_session(&home, SESSION).unwrap().is_empty());
    }

    #[test]
    fn claimed_tickets_quoted_claimed_by() {
        let (_d, home) = home();
        ticket(&claimed(&home).join("T-0260.md"), "\"T-0260\"", "claimed", "\"alice@example.com/project_manager_1\"");
        assert_eq!(claimed_tickets_for_session(&home, SESSION).unwrap(), ["T-0260"]);
    }

    #[test]
    fn claimed_tickets_reads_head_and_keys_like_python() {
        // 저장 측정 `claimed.subdir`(Python 실측과 같은 목록): ID 없음은 줄기, `\\s*` 가 줄을 넘어 다음 줄 값을 읽음, 앞 2000글자 안의
        // claimed_by 만 읽음(T-0263 은 2,000바이트 밖·2,000글자 안이라 글자로 세야 읽힌다, T-0264 는 2,000글자 밖), 다른 세션·들여 쓴
        // 키·`.txt` 는 아님, `/` 없는 값은 같음, 숨은 `.md` 는 읽음, CRLF 는 범용 개행, 같은 ID 는 하나.
        let (_d, home) = home();
        let dir = claimed(&home);
        std::fs::create_dir_all(&dir).unwrap();
        let w = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
        w("T-0261.md", "---\ntitle: id 없음\nclaimed_by: alice@example.com/project_manager_1\n---\n");
        w("T-0262.md", "---\nid: T-0262\nclaimed_by:\n  project_manager_1\n---\n");
        w("T-0263.md", &format!("---\nid: T-0263\ntitle: {}\nclaimed_by: a/project_manager_1\n---\n", "가".repeat(700)));
        w("T-0264.md", &format!("---\nid: T-0264\ntitle: {}\nclaimed_by: a/project_manager_1\n---\n", "가".repeat(2000)));
        w("T-0265.md", "---\nid: T-0265\nclaimed_by: a/project_manager_12\n---\n");
        w("T-0266.md", "---\nid: T-0266\n  claimed_by: a/project_manager_1\n---\n");
        w("T-0267.txt", "---\nid: T-0267\nclaimed_by: a/project_manager_1\n---\n");
        w("T-0268.md", "---\nid: T-0268\nclaimed_by: project_manager_1\n---\n");
        w(".hidden.md", "---\nid: T-0269\nclaimed_by: a/project_manager_1\n---\n");
        w("T-0270.md", "---\r\nid: T-0270\r\nclaimed_by: a/project_manager_1\r\n---\r\n");
        w("T-0271.md", "---\nid: T-0260\nclaimed_by: a/project_manager_1\n---\n");
        ticket(&dir.join("T-0260.md"), "T-0260", "claimed", "a/project_manager_1");
        assert_eq!(
            claimed_tickets_for_session(&home, SESSION).unwrap(),
            ["T-0260", "T-0261", "T-0262", "T-0263", "T-0268", "T-0269", "T-0270"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn claimed_ticket_read_failure_is_engine_error() {
        // D3: Python 은 읽지 못한 티켓을 건너뛴다(측정 `claimed.unreadable`·`claimed.dir_named_md`).
        use std::os::unix::fs::PermissionsExt;
        let (_d, home) = home();
        let dir = claimed(&home);
        ticket(&dir.join("T-0260.md"), "T-0260", "claimed", "a/project_manager_1");
        let locked = dir.join("T-0300.md");
        ticket(&locked, "T-0300", "claimed", "a/project_manager_1");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = claimed_tickets_for_session(&home, SESSION);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(result.unwrap_err().kind, "PermissionError");
        std::fs::remove_file(&locked).unwrap();
        std::fs::create_dir(dir.join("T-0301.md")).unwrap();
        assert_eq!(claimed_tickets_for_session(&home, SESSION).unwrap_err().kind, "IsADirectoryError");
        std::fs::remove_dir(dir.join("T-0301.md")).unwrap();
        std::fs::write(dir.join("T-0302.md"), b"---\nid: T-0302\n\xff\n").unwrap();
        assert_eq!(claimed_tickets_for_session(&home, SESSION).unwrap_err().kind, "UnicodeDecodeError");
    }

    #[cfg(unix)]
    #[test]
    fn claimed_ticket_vanished_after_listing_is_skipped() {
        // 나열 뒤 사라진 티켓(끊어진 링크로 재현)은 건너뛴다(Python 과 같다). 권한·폴더·UTF-8 실패는 그대로 엔진 오류(D3).
        let (d, home) = home();
        let dir = claimed(&home);
        ticket(&dir.join("T-0001.md"), "T-0001", "claimed", "a/s1");
        std::os::unix::fs::symlink(d.path().join("moved").join("T-0002.md"), dir.join("T-0002.md")).unwrap();
        assert_eq!(claimed_tickets_for_session(&home, "s1").unwrap(), ["T-0001"]);
    }

    #[cfg(windows)]
    #[test]
    fn claimed_tickets_windows_folds_suffix_case() {
        // VM 측정: `T-0001.MD`(CRLF)도 읽는다.
        let (_d, home) = home();
        let dir = claimed(&home);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("T-0001.MD"), "---\r\nid: T-0001\r\nclaimed_by: a/project_manager_1\r\n---\r\n").unwrap();
        assert_eq!(claimed_tickets_for_session(&home, SESSION).unwrap(), ["T-0001"]);
    }

    #[test]
    fn yaml_scalar_and_stem_follow_python() {
        assert_eq!(strip_yaml_scalar("\"a\""), "a");
        assert_eq!(strip_yaml_scalar("'a'"), "a");
        assert_eq!(strip_yaml_scalar("\"a'"), "\"a'");
        assert_eq!(strip_yaml_scalar("\""), "\"");
        assert_eq!(strip_yaml_scalar("\"\""), "");
        assert_eq!(stem("T-0001.md"), "T-0001");
        assert_eq!(stem(".hidden.md"), ".hidden");
        assert_eq!(stem(".md"), ".md");
        assert_eq!(stem("a.b.md"), "a.b");
    }
}
