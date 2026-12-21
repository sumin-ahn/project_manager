//! 틀린 저장소 가드·소유 홈 해석과 경로 해소 실패의 번역 (Python `cli/board_dispatch.py`·`board_cmd.main`, `ticket_finish.
//! _guard_worktree_wrong_repo`, `pm_bootstrap` 0단계).
//!
//! 가드와 소유 홈 해석은 맞춘 판 기록 확인보다 먼저 돈다(R6-07 PM 판단): 가드가 낼 글이 있으면 그 글이 이기고, 기록은 명령이 실제로
//! 기록을 읽고 쓰는 홈(풀린 홈)에서 본다.

use crate::cli::{BoardCommand, PmCommand};
use crate::hook_git::HookCommand;
use pm_core::board_command_rules::{MUTATION_SUBCOMMANDS, READ_SUBCOMMANDS};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::home::Home;
use pm_infra::ctx_hooks::{claim_notice, NoticeClaim};
use pm_infra::engine_pin_store::{hook_record_warning, record_check, slot_record_missing_line, RecordCheck};
use pm_infra::out::Out;
use pm_infra::paths::{
    display, pm_home_declaration, pm_home_worktree_wrong_repo, resolve_lenient, resolve_read_board, PathError, PmHomeResolutionError,
    TargetRepoResolutionError,
};
use std::path::{Path, PathBuf};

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

/// 맞춘 판 기록을 볼 홈 — 가드가 멈췄으면 그 종료 코드.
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

/// 가드와 소유 홈 해석 — 맞춘 판 기록을 볼 홈을 정한다.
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

/// 기록이 없는 코드 작업 폴더면 소유 PM 홈 안내로 거절한다(T-1154 리뷰 F-004). 기록을 볼 자리가 홈 뿌리이고, 기록이 없고, 뿌리의
/// `.git` 포인터가 뿌리 자신이 아닌 PM 홈을 지목할 때다. 포인터를 읽지 못하면 소유 홈 확정 실패(`[중단]` 과 1)다. 그 밖에는 Ok
/// (기록이 있으면 그 상태는 갈래 표가 다룬다).
pub(crate) fn refuse_pinless_slot(home: &Home, pinned: &Path) -> Result<(), PmError> {
    if pinned != home.root || !matches!(record_check(pinned, &crate::engine_identity())?, RecordCheck::Missing) {
        return Ok(());
    }
    let Some(owner) = pm_home_declaration(&home.root).map_err(path_failure)? else { return Ok(()) };
    if owner == resolve_lenient(&home.root)? {
        return Ok(());
    }
    Err(PmError::Reject(slot_record_missing_line(pinned, &owner)))
}

/// 훅 갈래의 기록 경고 — 기록이 새 판·없음·깨짐이어도 멈추지 않는다(사용자 결정 2026-12-16, PM 확인 T2-1). 옛 판은 경고하지 않는다.
/// 보이는 통로가 표준 오류인 진입만 낸다: git 훅은 매번, OpenCode `board hook-tool` 은 세션에 한 번(플러그인이 0 종료의 표준 오류를 경고
/// 채널에 싣는다). 그 밖의 기계 명령은 내지 않는다(표준 오류가 보이지 않거나 판정 출력만 읽는다). 기록 읽기의 OS 오류는 엔진 오류다.
pub(crate) fn warn_pin(command: &PmCommand, home: &Home, pinned: &Path, out: &Out) -> Result<(), PmError> {
    let session = match command {
        PmCommand::Hook(HookCommand::Git(_)) => None,
        PmCommand::Board(BoardCommand::HookTool { session }) => Some(session.as_str()),
        _ => return Ok(()),
    };
    let Some(warning) = hook_record_warning(pinned, &crate::engine_identity())? else { return Ok(()) };
    if session.is_some_and(|session| claim_notice(home, session, &warning) == NoticeClaim::Seen) {
        return Ok(());
    }
    out.err_line(&warning);
    Ok(())
}
