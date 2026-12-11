//! PM 홈 기준 touches 경로를 소유 저장소 상대 좌표로 바꾼다 (Python `infra/repo_coordinates.py` 의 `workspace` 없는 갈래).
//!
//! `work/<repo>_<N>/` 접두는 대여 기록의 지속 slot↔repo 매핑과 실제 폴더로 확인한 뒤에만 뗀다. 접두가 없으면 입력 그대로다.
//! 대여 기록을 읽지 못한 실패는 좌표 오류(부르는 쪽이 항목을 버리는 자리)가 아니라 엔진 오류로 간다.

use crate::fs::{is_dir, FsError};
use crate::lease_store::{load_lease_rows, LeaseReadError};
use crate::paths::{display, resolve_lenient, slot_folder};
use pm_core::exit::EngineError;
use pm_pycompat::pyfmt::py_repr_str;
use pm_pycompat::pyjson::JValue;
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// 슬롯 경로를 이루는 구분자(입력 표기는 `canonicalize_path_notation` 이 이 글자로 모은다).
const SLOT_SEPARATOR: char = '/';
/// 슬롯 번호가 0 인 접두는 슬롯이 아니다(번호는 1 부터).
const ZERO_DIGIT: char = '0';

/// 정규화 결과. `Plain` 은 접두가 없어 입력 그대로다. `Slot` 은 Python `NormalizedRepoPath`(owner 는 언제나 `upstream`).
#[derive(Debug, Clone, PartialEq)]
pub enum RepoPath {
    Plain(String),
    Slot { relative: String, repo: String, workspace: PathBuf },
}

impl RepoPath {
    /// Python 값의 글(`str(normalized)`).
    pub fn as_str(&self) -> &str {
        match self {
            RepoPath::Plain(text) => text,
            RepoPath::Slot { relative, .. } => relative,
        }
    }
}

/// 정규화 실패.
#[derive(Debug)]
pub enum RepoCoordError {
    /// Python `RepoCoordinateError` — 선언한 좌표를 확인한 슬롯에 붙일 수 없다(부르는 쪽이 받는다).
    Coordinate(String),
    /// 대여 기록·슬롯 폴더를 읽지 못했다. 부르는 쪽은 좌표 오류 자리로 보내지 않고 올린다.
    Engine(EngineError),
}

impl From<LeaseReadError> for RepoCoordError {
    fn from(error: LeaseReadError) -> Self {
        RepoCoordError::Engine(error.into())
    }
}

impl From<FsError> for RepoCoordError {
    fn from(error: FsError) -> Self {
        RepoCoordError::Engine(error.into())
    }
}

impl From<EngineError> for RepoCoordError {
    fn from(error: EngineError) -> Self {
        RepoCoordError::Engine(error)
    }
}

/// `_WORKTREE_PREFIX` — Python `re.match` 의 끝 `$` 는 끝 줄바꿈 하나 앞에서도 맞으므로 `\n?\z` 로 쓴다.
fn worktree_prefix() -> &'static Regex {
    static PREFIX: OnceLock<Regex> = OnceLock::new();
    PREFIX.get_or_init(|| {
        Regex::new(r"\A(?P<slot>work/(?P<repo>[^/]+)_(?P<number>\d+))(?:/(?P<relative>.*))?\n?\z").expect("고정 정규식")
    })
}

/// `canonicalize_path_notation` — `\` 를 `/` 로 바꾸고 앞의 `./` 를 모두 뗀다.
pub fn canonicalize_path_notation(path: &str) -> String {
    let mut norm = path.replace('\\', "/");
    while let Some(rest) = norm.strip_prefix("./") {
        norm = rest.to_string();
    }
    norm
}

/// `_WINDOWS_DRIVE_PREFIX.match` — ASCII 글자 하나와 `:` 로 시작한다.
fn has_drive_prefix(text: &str) -> bool {
    let mut chars = text.chars();
    matches!((chars.next(), chars.next()), (Some(letter), Some(':')) if letter.is_ascii_alphabetic())
}

/// `_normalize_relative(relative, original)` — 슬롯 접두 뒤 상대부를 안전한 POSIX 저장소 상대 경로로.
fn normalize_relative(relative: &str, original: &str) -> Result<String, String> {
    let shown = py_repr_str(original);
    let segments: Vec<&str> = relative.split(SLOT_SEPARATOR).collect();
    if segments.contains(&"..") {
        return Err(format!("worktree touches 경로 traversal은 허용하지 않는다: {shown}"));
    }
    if relative.starts_with("//") {
        return Err(format!("worktree slot 상대부에 UNC 경로를 선언할 수 없다: {shown}"));
    }
    if relative.starts_with(SLOT_SEPARATOR) {
        return Err(format!("worktree slot 상대부에 절대경로를 선언할 수 없다: {shown}"));
    }
    let normalized =
        segments.into_iter().filter(|segment| !segment.is_empty() && *segment != ".").collect::<Vec<_>>().join("/");
    if normalized.is_empty() {
        return Err(format!("worktree slot 전체를 touches로 선언할 수 없다(소유 repo 상대 경로가 비어 있음): {shown}"));
    }
    if has_drive_prefix(&normalized) {
        return Err(format!("worktree slot 상대부에 drive 경로를 선언할 수 없다: {shown}"));
    }
    Ok(normalized)
}

/// `_registered_lease_slot` — 객체 행 가운데 slot 이 같은 행이 정확히 하나이고 그 repo 가 같은가(state 는 보지 않는다).
/// 기록이 없으면 None.
fn registered_lease_slot(slot: &str, repo: &str, leases: &Path) -> Result<Option<bool>, LeaseReadError> {
    let Some(rows) = load_lease_rows(leases)? else { return Ok(None) };
    let slot_value = JValue::Str(slot.to_string());
    let matches: Vec<&JValue> = rows.iter().filter(|row| row.get("slot") == Some(&slot_value)).collect();
    Ok(Some(matches.len() == 1 && matches[0].get("repo") == Some(&JValue::Str(repo.to_string()))))
}

/// 슬롯 폴더가 git 작업 폴더임을 보이는 항목.
pub const SLOT_GIT_MARKER: &str = ".git";

/// 슬롯 폴더에 `.git` 이 없을 때의 엔진 오류 글. 슬롯 폴더에서 git 을 부르기 전에 막는 자리(슬롯 조작, touches 좌표, promote
/// 사실 검사)가 함께 쓴다. `.git` 이 없는 폴더에서 git 을 부르면 git 이 위 폴더(PM 홈)의 저장소를 슬롯 저장소로 읽는다.
pub fn slot_without_git_detail(slot: &str, path: &Path) -> String {
    format!(
        "슬롯 {} 의 폴더 {} 에 `.git` 이 없다 — git 작업 폴더가 아니라 슬롯 git 을 돌리지 않는다(위 폴더의 저장소를 슬롯으로 \
         읽게 된다). 폴더를 확인하고 사용자가 정리한다.",
        py_repr_str(slot),
        display(path)
    )
}

/// `require_git_work_folder` — 있는 슬롯 폴더(`path`)에 `.git` 이 없으면 엔진 오류(`RuntimeError`). 없음 밖의 OS 오류도 엔진 오류.
pub fn require_slot_git(slot: &str, path: &Path) -> Result<(), EngineError> {
    match std::fs::metadata(path.join(SLOT_GIT_MARKER)) {
        Ok(_) => Ok(()),
        Err(error) if crate::fs::is_absent(&error) => Err(EngineError::new("RuntimeError", slot_without_git_detail(slot, path))),
        Err(error) => Err(FsError::io(error, &path.join(SLOT_GIT_MARKER)).into()),
    }
}

/// `normalize_repo_path(path, pm_root=)` — 접두가 없으면 그대로, 있으면 대여 기록과 폴더로 확인한 뒤 뗀다.
/// `pm_root` 는 절대 경로다. 폴더가 있고 `.git` 이 없으면 git 을 부르기 전에 엔진 오류다(v1.10.1 Python 과 같음).
pub fn normalize_repo_path(path: &str, pm_root: &Path) -> Result<RepoPath, RepoCoordError> {
    let canonical = canonicalize_path_notation(path);
    let Some(found) = worktree_prefix().captures(&canonical) else { return Ok(RepoPath::Plain(path.to_string())) };
    let slot = &found["slot"];
    let repo = &found["repo"];
    if found["number"].chars().all(|digit| digit == ZERO_DIGIT) {
        return Err(RepoCoordError::Coordinate(format!("유효하지 않은 worktree slot 접두: {}", py_repr_str(slot))));
    }
    let relative = found.name("relative").map_or("", |relative| relative.as_str());
    let relative = normalize_relative(relative, path).map_err(RepoCoordError::Coordinate)?;
    let root = resolve_lenient(pm_root)?;
    let records = root.join(".project_manager").join(".local").join("worktree-leases.json");
    match registered_lease_slot(slot, repo, &records)? {
        None => return Err(RepoCoordError::Coordinate(format!("슬롯 대여 기록 파일이 없다: {}", display(&records)))),
        Some(false) => {
            return Err(RepoCoordError::Coordinate(format!(
                "touches slot 불일치: 선언={}, 슬롯 대여 기록의 지속 slot↔repo 매핑에 일치 항목 없음 ({})",
                py_repr_str(slot),
                display(&records)
            )))
        }
        Some(true) => {}
    }
    let slot_path = slot_folder(&root, slot);
    if !is_dir(&slot_path)? {
        return Err(RepoCoordError::Coordinate(format!(
            "touches slot lease는 있으나 workspace 디렉토리가 없다: {}",
            display(&slot_path)
        )));
    }
    require_slot_git(slot, &slot_path)?;
    Ok(RepoPath::Slot { relative, repo: repo.to_string(), workspace: resolve_lenient(&slot_path)? })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

    const SLOT: &str = "work/project_manager_1";

    /// 홈 뿌리에 대여 기록(행 하나)을 쓴다. Python 시험의 `_write_lease` 와 같은 행이다.
    fn write_lease(root: &Path, slot: &str, state: &str) -> PathBuf {
        let records = root.join(".project_manager/.local/worktree-leases.json");
        std::fs::create_dir_all(records.parent().unwrap()).unwrap();
        let text = format!(
            r#"{{"leases": [{{"slot": "{slot}", "repo": "project_manager", "session": "T-0473", "state": "{state}"}}]}}"#
        );
        std::fs::write(&records, text).unwrap();
        records
    }

    /// git 작업 폴더 꼴의 슬롯 폴더(`.git` 포인터 파일).
    fn make_slot(root: &Path, slot: &str) {
        std::fs::create_dir_all(root.join(slot)).unwrap();
        std::fs::write(root.join(slot).join(SLOT_GIT_MARKER), "gitdir: x\n").unwrap();
    }

    fn slot_home() -> TempDir {
        let d = TempDir::new();
        make_slot(d.path(), SLOT);
        write_lease(d.path(), SLOT, "leased");
        d
    }

    fn coordinate(result: Result<RepoPath, RepoCoordError>) -> String {
        match result {
            Err(RepoCoordError::Coordinate(text)) => text,
            other => panic!("좌표 오류여야 한다: {other:?}"),
        }
    }

    fn engine(result: Result<RepoPath, RepoCoordError>) -> EngineError {
        match result {
            Err(RepoCoordError::Engine(error)) => error,
            other => panic!("엔진 오류여야 한다: {other:?}"),
        }
    }

    // ── test_repo_coordinates.py 의 normalize_repo_path_* (옮김 8) ──

    #[test]
    fn normalize_repo_path_strips_only_registered_live_slot() {
        let d = slot_home();
        assert_eq!(normalize_repo_path(&format!("{SLOT}/src/change.py"), d.path()).unwrap().as_str(), "src/change.py");
    }

    #[test]
    fn normalize_repo_path_slot_mismatch_fails_loud() {
        let d = slot_home();
        let text = coordinate(normalize_repo_path("work/project_manager_2/src/change.py", d.path()));
        assert!(text.contains("slot 불일치"), "{text}");
    }

    #[test]
    fn normalize_repo_path_non_worktree_path_passes_unchanged() {
        let d = TempDir::new();
        for path in [".project_manager/wiki/domain/page.md", "src/change.py", ".project_manager/tools/domain.py"] {
            assert_eq!(normalize_repo_path(path, d.path()).unwrap(), RepoPath::Plain(path.to_string()));
        }
    }

    #[test]
    fn normalize_repo_path_idle_slot_keeps_persistent_repo_ownership() {
        let d = TempDir::new();
        let slot = "work/project_manager_2";
        make_slot(d.path(), slot);
        write_lease(d.path(), slot, "idle");
        let normalized = normalize_repo_path(&format!("{slot}/src/change.py"), d.path()).unwrap();
        assert_eq!(
            normalized,
            RepoPath::Slot {
                relative: "src/change.py".into(),
                repo: "project_manager".into(),
                workspace: d.path().join("work").join("project_manager_2").canonicalize().unwrap(),
            }
        );
    }

    #[test]
    fn normalize_repo_path_canonicalizes_separator_and_leading_dot() {
        let d = slot_home();
        for (written, expected) in [
            (r"work\project_manager_1\src\a.py", "src/a.py"),
            ("./work/project_manager_1/src/a.py", "src/a.py"),
            ("work/project_manager_1/src//./nested.py", "src/nested.py"),
        ] {
            assert_eq!(normalize_repo_path(written, d.path()).unwrap().as_str(), expected, "{written}");
        }
    }

    #[test]
    fn normalize_repo_path_rejects_whole_slot_with_or_without_trailing_slash() {
        let d = slot_home();
        for written in ["work/project_manager_1", "work/project_manager_1/", "work/project_manager_1/."] {
            let text = coordinate(normalize_repo_path(written, d.path()));
            assert_eq!(
                text,
                format!("worktree slot 전체를 touches로 선언할 수 없다(소유 repo 상대 경로가 비어 있음): {}", py_repr_str(written))
            );
        }
    }

    #[test]
    fn normalize_repo_path_rejects_traversal_at_coordinate_normalization() {
        let d = slot_home();
        let written = format!("{SLOT}/../../outside.py");
        let text = coordinate(normalize_repo_path(&written, d.path()));
        assert_eq!(text, format!("worktree touches 경로 traversal은 허용하지 않는다: {}", py_repr_str(&written)));
    }

    #[test]
    fn normalize_repo_path_rejects_non_relative_coordinates() {
        let d = slot_home();
        for (relative, word) in [("/abs/path.py", "절대경로"), ("C:/outside.py", "drive"), ("//server/share.py", "UNC")] {
            let written = format!("{SLOT}/{relative}");
            let text = coordinate(normalize_repo_path(&written, d.path()));
            assert!(text.contains(word) && text.ends_with(&py_repr_str(&written)), "{text}");
        }
    }

    // ── Rust 판 몫 ──

    /// 대여 기록 형식 실패와 OS 오류는 좌표 오류가 아니라 엔진 오류다(Python 판은 좌표 오류, 다른 동작 6).
    #[test]
    fn unreadable_record_is_an_engine_error() {
        let d = TempDir::new();
        std::fs::create_dir_all(d.path().join(SLOT)).unwrap();
        let records = d.path().join(".project_manager/.local/worktree-leases.json");
        std::fs::create_dir_all(records.parent().unwrap()).unwrap();
        for (bytes, kind) in [(&b"{broken"[..], "대여 기록"), (b"[]", "대여 기록"), (b"{\"leases\": {}}", "대여 기록")] {
            std::fs::write(&records, bytes).unwrap();
            assert_eq!(engine(normalize_repo_path(&format!("{SLOT}/a.py"), d.path())).kind, kind);
        }
        let deep = format!(r#"{{"leases": {}{}}}"#, "[".repeat(129), "]".repeat(129));
        std::fs::write(&records, deep).unwrap();
        assert_eq!(engine(normalize_repo_path(&format!("{SLOT}/a.py"), d.path())).kind, "RecursionError");
        std::fs::remove_file(&records).unwrap();
        std::fs::create_dir(&records).unwrap();
        let error = engine(normalize_repo_path(&format!("{SLOT}/a.py"), d.path()));
        assert_eq!(error.kind, if cfg!(windows) { "PermissionError" } else { "IsADirectoryError" });
        // 접두가 없는 경로는 기록을 읽지 않는다.
        assert_eq!(normalize_repo_path("src/a.py", d.path()).unwrap().as_str(), "src/a.py");
    }

    /// 기록 경로의 중간이 파일이면 없음과 같다(Python 판은 "읽을 수 없다", 다른 동작 7).
    #[test]
    fn record_path_through_a_file_is_absent() {
        let d = TempDir::new();
        std::fs::create_dir_all(d.path().join(".project_manager")).unwrap();
        std::fs::write(d.path().join(".project_manager/.local"), "x").unwrap();
        let text = coordinate(normalize_repo_path(&format!("{SLOT}/a.py"), d.path()));
        let records = d.path().join(".project_manager").join(".local").join("worktree-leases.json");
        assert_eq!(text, format!("슬롯 대여 기록 파일이 없다: {}", display(&records)));
    }

    /// 끝 줄바꿈 하나는 Python `$` 처럼 접두 판정에서 끝으로 본다.
    #[test]
    fn trailing_newline_follows_python_dollar() {
        let d = TempDir::new();
        make_slot(d.path(), "work/code_1");
        write_lease(d.path(), "work/code_1", "leased");
        let records = d.path().join(".project_manager/.local/worktree-leases.json");
        std::fs::write(&records, r#"{"leases": [{"slot": "work/code_1", "repo": "code"}]}"#).unwrap();
        assert_eq!(normalize_repo_path("work/code_1/a\n", d.path()).unwrap().as_str(), "a");
        assert_eq!(normalize_repo_path("work/code_1/a\nb", d.path()).unwrap(), RepoPath::Plain("work/code_1/a\nb".into()));
        assert!(coordinate(normalize_repo_path("work/code_1\n", d.path())).contains("slot 전체"));
        assert_eq!(coordinate(normalize_repo_path("work/code_0/a", d.path())), "유효하지 않은 worktree slot 접두: 'work/code_0'");
        assert_eq!(coordinate(normalize_repo_path("work/code_00/a", d.path())), "유효하지 않은 worktree slot 접두: 'work/code_00'");
    }

    /// 슬롯 경로 글은 OS 구분자만 쓴다(Windows 에서 `/` 가 섞이지 않는다).
    #[test]
    fn slot_path_text_uses_only_os_separators() {
        let d = TempDir::new();
        // Windows 의 `canonicalize` 결과는 `\\?\` 접두라 `join` 이 `/` 를 `\` 로 바꿔 버린다 — 보통 꼴 뿌리로 본다.
        let shown = display(d.path());
        let root = PathBuf::from(shown.strip_prefix(r"\\?\").unwrap_or(&shown));
        write_lease(&root, "work/code_1", "leased");
        let records = root.join(".project_manager").join(".local").join("worktree-leases.json");
        std::fs::write(&records, r#"{"leases": [{"slot": "work/code_1", "repo": "code"}]}"#).unwrap();
        let text = coordinate(normalize_repo_path("work/code_1/a", &root));
        let expected = resolve_lenient(&root).unwrap().join("work").join("code_1");
        assert_eq!(text, format!("touches slot lease는 있으나 workspace 디렉토리가 없다: {}", display(&expected)));
        if cfg!(windows) {
            assert!(!text.contains('/'), "{text}");
        }
    }

    /// 대여 기록에 있고 폴더가 있어도 `.git` 이 없으면 엔진 오류(git 을 부르는 쪽이 위 폴더 저장소를 슬롯으로 읽지 않게).
    /// 글은 슬롯 조작(`slot_worktree`)과 같은 한 곳에서 만든다.
    #[test]
    fn slot_folder_without_git_is_an_engine_error() {
        let d = slot_home();
        std::fs::remove_file(d.path().join(SLOT).join(SLOT_GIT_MARKER)).unwrap();
        let error = engine(normalize_repo_path(&format!("{SLOT}/src/change.py"), d.path()));
        assert_eq!(error.kind, "RuntimeError");
        let workspace = resolve_lenient(d.path()).unwrap().join("work").join("project_manager_1");
        assert_eq!(error.detail, slot_without_git_detail(SLOT, &workspace));
        assert!(error.detail.contains("`.git` 이 없다"), "{}", error.detail);
    }

    #[cfg(unix)]
    #[test]
    fn slot_folder_os_error_is_an_engine_error() {
        let d = TempDir::new();
        write_lease(d.path(), "work/code_1", "leased");
        std::fs::write(
            d.path().join(".project_manager/.local/worktree-leases.json"),
            r#"{"leases": [{"slot": "work/code_1", "repo": "code"}]}"#,
        )
        .unwrap();
        std::fs::create_dir_all(d.path().join("work")).unwrap();
        std::os::unix::fs::symlink("code_1", d.path().join("work/code_1")).unwrap();
        let error = engine(normalize_repo_path("work/code_1/a", d.path()));
        assert_eq!(error.kind, "OSError");
        assert!(error.detail.starts_with("[Errno 40] "), "{}", error.detail);
    }

    #[test]
    fn canonical_notation_strips_every_leading_dot_slash() {
        assert_eq!(canonicalize_path_notation("././work/x"), "work/x");
        assert_eq!(canonicalize_path_notation(".\\work\\x"), "work/x");
        assert_eq!(canonicalize_path_notation("../x"), "../x");
    }
}
