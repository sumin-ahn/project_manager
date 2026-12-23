//! 등록부 편집을 git 없이 파일에 쓰는 시험 도우미. 제품은 같은 편집을 board 잠금 안에서 짜 `push_record` 로 올린다.

use pm_core::exit::PmError;
use pm_core::home::Home;
use pm_infra::areas_store::{append_row, set_cell, CellOutcome, NewAreaRow};
use pm_infra::fs::board_lock;
use pm_infra::record_push::Edits;

pub fn append(home: &Home, row: &NewAreaRow) -> Result<(), PmError> {
    board_lock(home, || {
        let mut edits = Edits::in_repo(&home.root);
        append_row(&mut edits, home, row)?;
        edits.write_files()
    })
}

pub fn set(home: &Home, repo: &str, column: &str, value: &str) -> Result<CellOutcome, PmError> {
    board_lock(home, || {
        let mut edits = Edits::in_repo(&home.root);
        let outcome = set_cell(&mut edits, home, repo, column, value)?;
        edits.write_files()?;
        Ok(outcome)
    })
}
