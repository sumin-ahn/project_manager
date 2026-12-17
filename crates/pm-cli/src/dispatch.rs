//! 틀린 저장소 가드·소유 홈 해석과 경로 해소 실패의 번역 (Python `cli/board_dispatch.py`·`board_cmd.main`, `ticket_finish.
//! _guard_worktree_wrong_repo`, `pm_bootstrap` 0단계).
//!
//! 가드와 소유 홈 해석은 판 고정 확인보다 먼저 돈다(R6-07 PM 판단): 가드가 낼 글이 있으면 그 글이 이기고, 판 고정은 명령이 실제로 기록을
//! 읽고 쓰는 홈(풀린 홈)에서 본다.

use crate::cli::PmCommand;
use pm_core::board_command_rules::{MUTATION_SUBCOMMANDS, READ_SUBCOMMANDS};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::home::Home;
use pm_infra::out::Out;
use pm_infra::paths::{display, pm_home_worktree_wrong_repo, resolve_read_board, PathError, PmHomeResolutionError, TargetRepoResolutionError};
use std::path::PathBuf;

/// `board_cmd.main` 이 `PmHomeResolutionError` 만 잡아 `[중단]` 줄과 종료 코드 1 로 바꾼다. 그 밖의 해소 실패는 엔진 오류다.
pub(crate) fn path_failure(error: PathError) -> PmError {
    match error {
        PathError::PmHome(PmHomeResolutionError(text)) => {
            PmError::Reject(format!("[중단] 소유 PM 홈을 확정할 수 없습니다: {text}"))
        }
        PathError::TargetRepo(TargetRepoResolutionError(text)) => EngineError::new("TargetRepoResolutionError", text).into(),
        PathError::Engine(error) => error.into(),
    }
}

/// 판 고정을 볼 홈 — 가드가 멈췄으면 그 종료 코드.
pub(crate) enum PinHome {
    Stop(Exit),
    At(PathBuf),
}

/// 홈 뿌리에서 기록을 쓰는 명령의 틀린 저장소 가드 글(머리, 소유 홈이 하는 일, 잘못 만드는 것).
fn wrong_repo_text(command: &PmCommand) -> Option<(String, &'static str, &'static str)> {
    match command {
        PmCommand::Board(board) if MUTATION_SUBCOMMANDS.contains(&board.name()) => Some((
            format!("[중단] `board.py {}` 을(를)", board.name()),
            "board 상태는 PM 홈이 소유합니다",
            "이 worktree 에 stray 티켓/log 를 잘못 만듭니다",
        )),
        PmCommand::Finish(_) => {
            Some(("[중단] `ticket_finish` 를".to_string(), "완료 기록(log·board·git)는 PM 홈이 소유합니다", "이 worktree 에 stray log/티켓을 잘못 만듭니다"))
        }
        PmCommand::Bootstrap(_) => {
            Some(("[중단·0단계] 부트스트랩을".to_string(), "세션 상태는 PM 홈이 소유합니다", "이 worktree 를 세션 진실로 잘못 dump 합니다"))
        }
        _ => None,
    }
}

/// 가드와 소유 홈 해석 — 판 고정을 볼 홈을 정한다.
///
/// - 홈 뿌리에 기록을 쓰는 명령(board 쓰기, `finish`, `bootstrap`): 뿌리가 다른 PM 홈의 작업 폴더면 안내 세 줄과 1
///   (`_guard_worktree_wrong_repo`), 아니면 뿌리.
/// - board 읽기 명령: 뿌리가 다른 PM 홈의 작업 폴더면 그 소유 홈(읽기가 그 홈의 board·기록을 읽는다), 아니면 뿌리.
/// - 그 밖: 뿌리(명령이 뿌리의 기록을 읽고 쓴다).
///
/// 소유 홈을 정하지 못하면(깨진 `.git` 포인터 등) 가드를 가진 명령은 `[중단] 소유 PM 홈을 확정할 수 없습니다` 와 1 이다.
pub(crate) fn pin_home(command: &PmCommand, home: &Home, out: &Out) -> Result<PinHome, PmError> {
    if let Some((head, owns, stray)) = wrong_repo_text(command) {
        let Some(pm_home) = pm_home_worktree_wrong_repo(home).map_err(path_failure)? else { return Ok(PinHome::At(home.root.clone())) };
        out.err_line(&format!(
            "{head} worktree(코드 전용) 트리에서 실행했습니다 — {owns}. 이대로면 {stray}.\n  → PM 홈에서 실행하세요:  cd {}\n  (현재 대상 저장소: {})",
            display(&pm_home),
            display(&home.root)
        ));
        return Ok(PinHome::Stop(Exit::Rejected));
    }
    if let PmCommand::Board(board) = command {
        if READ_SUBCOMMANDS.contains(&board.name()) {
            let (_, data_home) = resolve_read_board(home).map_err(path_failure)?;
            return Ok(PinHome::At(data_home.unwrap_or_else(|| home.root.clone())));
        }
    }
    Ok(PinHome::At(home.root.clone()))
}
