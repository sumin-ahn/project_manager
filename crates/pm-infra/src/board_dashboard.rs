//! `board.md` 다시 쓰기 (Python `app/board_dashboard.refresh_board`·`_refresh_board_locked`).
//!
//! 훑기·그리기·쓰기가 한 board 잠금 구간 안이다(마지막으로 쓰는 쪽이 앞선 모든 쓰기 뒤의 티켓 상태를 훑는다). 그리기는
//! `pm_core::board_dashboard::render_board` 이고, 쓰기는 Python `write_text` 와 같은 일반 쓰기(열어 자르고 한 번에 씀)다.

use crate::clock::{now_utc, Clock};
use crate::fnmatch::glob_names;
use crate::fs::FsError;
use crate::out::Out;
use crate::paths::{tickets_dir, wiki_dir};
use crate::ticket_store::{load_ticket_soft, name_order};
use pm_core::board_dashboard::{file_ticket_id, render_board, DashRow};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::platform::Os;
use pm_core::ticket_rules::STATUS_DIRS;

/// 대시보드 파일 이름(위키 폴더 아래).
pub const BOARD_FILE_NAME: &str = "board.md";
/// 훑는 티켓 파일 이름 꼴.
const TICKET_GLOB: &str = "T-*.md";

/// `refresh_board(home)` — board 잠금을 잡고 다시 쓴다. 잠금을 쥔 채로 부르지 않는다(재진입 금지).
pub fn refresh_board(home: &Home, clock: &dyn Clock, out: &Out) -> Result<(), PmError> {
    crate::fs::board_lock(home, || Ok(refresh_board_locked(home, clock, out)?))
}

/// `_refresh_board_locked(home)` — board 잠금 보유 전제. 손상 티켓은 경고 한 줄 뒤 건너뛴다.
pub fn refresh_board_locked(home: &Home, clock: &dyn Clock, out: &Out) -> Result<(), EngineError> {
    let mut sections: Vec<(&str, Vec<DashRow>)> = Vec::new();
    for status in STATUS_DIRS {
        let dir = tickets_dir(home).join(status);
        let mut names = glob_names(&dir, TICKET_GLOB)?;
        names.sort_by_key(|name| name_order(Os::CURRENT, name));
        let mut rows = Vec::new();
        for name in names {
            let Some((fm, _)) = load_ticket_soft(home, &dir.join(&name), out) else { continue };
            rows.push(DashRow { fm, file_id: file_ticket_id(&name) });
        }
        sections.push((status, rows));
    }
    let text = render_board(&now_utc(clock), &sections).map_err(|error| EngineError::new(error.kind, error.text))?;
    let path = wiki_dir(home).join(BOARD_FILE_NAME);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| FsError::io(error, parent))?;
    }
    std::fs::write(&path, text.as_bytes()).map_err(|error| FsError::io(error, &path))?;
    Ok(())
}
