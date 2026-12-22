//! engine.manifest 읽기와 홈 꼴 판정 (Python `infra/manifest_store.py` 가운데 엔진이 쓰는 부분).

use crate::fs::{read_text, FsError};
use pm_core::manifest_rules::{parse_manifest_text, ManifestEntry};
use std::path::Path;

/// `read_manifest(path)` — 주석·빈 줄을 뺀 항목(파일 차례). 읽기 실패는 그대로 오류다.
pub fn read_manifest(path: &Path) -> Result<Vec<ManifestEntry>, FsError> {
    Ok(parse_manifest_text(&read_text(path)?))
}

/// `_is_board_separated(dest_root)` — `<dest>/.project_manager/board/tickets` 가 폴더인가.
pub fn is_board_separated(dest_root: &Path) -> Result<bool, FsError> {
    crate::fs::is_dir(&dest_root.join(".project_manager").join("board").join("tickets"))
}

/// 엄격한 `Path.exists()`(링크를 따라간다) — 없음·중간이 폴더 아님만 거짓, 그 밖의 OS 오류는 엔진 오류.
pub fn strict_exists(path: &Path) -> Result<bool, FsError> {
    match std::fs::metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if crate::fs::is_absent(&error) => Ok(false),
        Err(error) => Err(FsError::io(error, path)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// board 를 나눈 홈은 `.project_manager/board/tickets` 폴더가 있는 홈이다. 폴더가 없거나 `board/` 만 있으면 나누지 않은 홈이다(Python
    /// `test_is_board_separated_false_when_no_board_dir`, `test_is_board_separated_true_when_board_tickets_dir`,
    /// `test_is_board_separated_ignores_bare_board_without_tickets`).
    #[test]
    fn is_board_separated_needs_the_tickets_folder() {
        let dir = crate::tempdir::TempDir::new();
        let root = dir.path();
        assert!(!is_board_separated(root).unwrap());
        std::fs::create_dir_all(root.join(".project_manager").join("board")).unwrap();
        assert!(!is_board_separated(root).unwrap());
        std::fs::create_dir_all(root.join(".project_manager").join("board").join("tickets")).unwrap();
        assert!(is_board_separated(root).unwrap());
    }
}
