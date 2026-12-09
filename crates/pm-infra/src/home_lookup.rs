//! 홈 뿌리 찾기 — `--home <경로>`, 없으면 현재 폴더에서 위로 `.project_manager/install.json` 이 파일인 첫 폴더.

use crate::paths::{display, resolve_lenient};
use pm_core::exit::{EngineError, PmError};
use std::io;
use std::path::{Path, PathBuf};

const PM_DIR: &str = ".project_manager";
const HOME_MARKER: &str = "install.json";

/// 홈 뿌리를 정한다. `cwd` 는 절대 경로(물리 경로)다.
pub fn locate_root(cwd: &Path, home_arg: Option<&Path>) -> Result<PathBuf, PmError> {
    match home_arg {
        Some(given) => given_root(cwd, given),
        None => search_upward(cwd),
    }
}

fn given_root(cwd: &Path, given: &Path) -> Result<PathBuf, PmError> {
    let root = resolve_lenient(&cwd.join(given));
    if is_kind(&root.join(PM_DIR), |metadata| metadata.is_dir())? {
        return Ok(root);
    }
    Err(PmError::Reject(format!(
        "[중단] PM 홈이 아니다: {} 에 .project_manager 가 없다. --home 에는 PM 홈을 지정하라",
        display(&root)
    )))
}

fn search_upward(cwd: &Path) -> Result<PathBuf, PmError> {
    for folder in cwd.ancestors() {
        if is_kind(&folder.join(PM_DIR).join(HOME_MARKER), |metadata| metadata.is_file())? {
            return Ok(resolve_lenient(folder));
        }
    }
    Err(PmError::Reject(format!(
        "[중단] PM 홈을 찾지 못했다: {} 에서 위로 .project_manager/install.json 이 없다. --home 으로 지정하라",
        display(cwd)
    )))
}

/// `path` 가 있고 `kind` 를 만족하는가. 없음(`NotFound`)·중간이 폴더 아님(`NotADirectory`)만 거짓이고 그 밖의 오류는
/// 엔진 오류다. Python 3.12 `Path.is_file`·`is_dir` 보다 좁다: 그쪽은 `EBADF`·`ELOOP`(고리 심볼릭 링크)와 Windows
/// 오류 21·123·1921 도 거짓으로 보지만, 여기서는 처리하지 못하는 실패를 없음으로 바꾸지 않는다.
fn is_kind(path: &Path, kind: impl Fn(&std::fs::Metadata) -> bool) -> Result<bool, EngineError> {
    match std::fs::metadata(path) {
        Ok(metadata) => Ok(kind(&metadata)),
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Ok(false),
        Err(error) => Err(EngineError::new("홈 찾기", format!("{} 를 읽지 못했다", display(path))).caused_by(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;
    use std::fs;

    /// 표지를 둔 시험 홈. 돌려주는 경로는 `resolve_lenient` 표기(Windows `\\?\` 없음)다.
    fn home_with_marker(dir: &Path) -> PathBuf {
        let home = dir.join("home");
        fs::create_dir_all(home.join(PM_DIR)).unwrap();
        fs::write(home.join(PM_DIR).join(HOME_MARKER), "{}").unwrap();
        resolve_lenient(&home)
    }

    fn rejected(result: Result<PathBuf, PmError>) -> String {
        match result {
            Err(PmError::Reject(text)) => text,
            other => panic!("거절이 아니다: {other:?}"),
        }
    }

    #[test]
    fn given_home_absolute_and_relative() {
        let dir = TempDir::new();
        let home = home_with_marker(dir.path());
        assert_eq!(locate_root(dir.path(), Some(&home)).unwrap(), home);
        assert_eq!(locate_root(dir.path(), Some(Path::new("home"))).unwrap(), home);
        assert_eq!(locate_root(&home.join(PM_DIR), Some(Path::new(".."))).unwrap(), home);
    }

    #[test]
    fn given_home_without_pm_dir_is_rejected_with_the_exact_text() {
        let dir = TempDir::new();
        let plain = dir.path().join("plain");
        fs::create_dir_all(&plain).unwrap();
        let plain = resolve_lenient(&plain);
        assert_eq!(
            rejected(locate_root(dir.path(), Some(Path::new("plain")))),
            format!("[중단] PM 홈이 아니다: {} 에 .project_manager 가 없다. --home 에는 PM 홈을 지정하라", display(&plain))
        );
    }

    #[test]
    fn given_home_needs_only_the_pm_dir() {
        let dir = TempDir::new();
        let slot = dir.path().join("slot");
        fs::create_dir_all(slot.join(PM_DIR)).unwrap();
        let slot = resolve_lenient(&slot);
        assert_eq!(locate_root(dir.path(), Some(&slot)).unwrap(), slot);
    }

    #[test]
    fn upward_search_finds_the_marker_three_levels_up() {
        let dir = TempDir::new();
        let home = home_with_marker(dir.path());
        let deep = home.join("a").join("b").join("c");
        fs::create_dir_all(&deep).unwrap();
        assert_eq!(locate_root(&deep, None).unwrap(), home);
        assert_eq!(locate_root(&home, None).unwrap(), home);
    }

    #[test]
    fn upward_search_skips_a_slot_shaped_folder_without_the_marker() {
        let dir = TempDir::new();
        let home = home_with_marker(dir.path());
        let slot_inside = home.join("work").join("x_1").join(PM_DIR).join("tools");
        fs::create_dir_all(&slot_inside).unwrap();
        assert_eq!(locate_root(&slot_inside, None).unwrap(), home);
        assert_eq!(locate_root(&home.join("work").join("x_1"), None).unwrap(), home);
    }

    #[test]
    fn marker_that_is_a_folder_is_not_a_home() {
        let dir = TempDir::new();
        let home = home_with_marker(dir.path());
        let inner = home.join("inner");
        fs::create_dir_all(inner.join(PM_DIR).join(HOME_MARKER)).unwrap();
        assert_eq!(locate_root(&inner, None).unwrap(), home);
    }

    #[test]
    fn not_found_from_the_file_system_root_has_the_exact_text() {
        let root = Path::new(if cfg!(windows) { r"C:\" } else { "/" });
        assert_eq!(
            rejected(locate_root(root, None)),
            format!(
                "[중단] PM 홈을 찾지 못했다: {} 에서 위로 .project_manager/install.json 이 없다. --home 으로 지정하라",
                display(root)
            )
        );
    }
}
