//! 홈 뿌리 찾기 — `--home <경로>`, 없으면 현재 폴더에서 위로 `.project_manager/install.json` 이 파일인 첫 폴더.

use crate::fs::{is_dir, is_file};
use crate::paths::{display, resolve_lenient};
use pm_core::exit::{EngineError, PmError};
use std::path::{Path, PathBuf};

pub(crate) const PM_DIR: &str = ".project_manager";
/// 홈 표지. 라이브 시험 기록 자리 판정(`regression_store`)도 보호 훅 폴더 꼴의 뿌리를 이 표지로 확인한다.
pub(crate) const HOME_MARKER: &str = "install.json";

/// 홈 뿌리를 정한다. `cwd` 는 절대 경로(물리 경로)다.
pub fn locate_root(cwd: &Path, home_arg: Option<&Path>) -> Result<PathBuf, PmError> {
    match home_arg {
        Some(given) => given_root(cwd, given),
        None => search_upward(cwd),
    }
}

fn given_root(cwd: &Path, given: &Path) -> Result<PathBuf, PmError> {
    let root = resolve_lenient(&cwd.join(given))?;
    if is_dir(&root.join(PM_DIR)).map_err(EngineError::from)? {
        return Ok(root);
    }
    Err(PmError::Reject(format!(
        "[중단] PM 홈이 아니다: {} 에 .project_manager 가 없다. --home 에는 PM 홈을 지정하라",
        display(&root)
    )))
}

fn search_upward(cwd: &Path) -> Result<PathBuf, PmError> {
    for folder in cwd.ancestors() {
        if is_file(&folder.join(PM_DIR).join(HOME_MARKER)).map_err(EngineError::from)? {
            return Ok(resolve_lenient(folder)?);
        }
    }
    Err(PmError::Reject(format!(
        "[중단] PM 홈을 찾지 못했다: {} 에서 위로 .project_manager/install.json 이 없다. --home 으로 지정하라",
        display(cwd)
    )))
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
        resolve_lenient(&home).unwrap()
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
    fn given_home_needs_only_the_pm_dir() {
        let dir = TempDir::new();
        let slot = dir.path().join("slot");
        fs::create_dir_all(slot.join(PM_DIR)).unwrap();
        let slot = resolve_lenient(&slot).unwrap();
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
}
