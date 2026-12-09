//! 한 실행이 기준으로 삼는 경로 묶음 (Python `domain/home.py` 의 `Home`). 만드는 곳은 `pm_infra::paths::home_at`.

use std::path::PathBuf;

/// root: 홈 뿌리(상대 경로 표시와 git 작업 위치의 기준). board_root: board(tickets·areas) 뿌리.
/// local_dir: 클론별 작업 폴더(`.project_manager/.local`). local_conf: 클론별 설정 파일(`.project_manager/local.conf`).
#[derive(Debug, Clone, PartialEq)]
pub struct Home {
    pub root: PathBuf,
    pub board_root: PathBuf,
    pub local_dir: PathBuf,
    pub local_conf: PathBuf,
}
