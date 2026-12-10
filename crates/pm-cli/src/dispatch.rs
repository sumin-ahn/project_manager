//! 쓰는 명령의 틀린 저장소 가드와 경로 해소 실패의 번역 (Python `cli/board_dispatch.py`·`board_cmd.main`).

use pm_core::exit::{EngineError, PmError};
use pm_infra::ctx::Ctx;
use pm_infra::paths::{display, pm_home_worktree_wrong_repo, PathError, PmHomeResolutionError, TargetRepoResolutionError};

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

/// `_guard_worktree_wrong_repo(home, "board.py {name}")` — 홈 뿌리가 다른 PM 홈의 작업 폴더면 안내 세 줄을 쓰고 참.
pub(crate) fn guard_worktree_wrong_repo(ctx: &Ctx, name: &str) -> Result<bool, PmError> {
    let Some(pm_home) = pm_home_worktree_wrong_repo(&ctx.home).map_err(path_failure)? else { return Ok(false) };
    ctx.out.err_line(&format!(
        "[중단] `board.py {name}` 을(를) worktree(코드 전용) 트리에서 실행했습니다 — board 상태는 PM 홈이 소유합니다. 이대로면 이 worktree 에 stray 티켓/log 를 잘못 만듭니다.\n  → PM 홈에서 실행하세요:  cd {}\n  (현재 대상 저장소: {})",
        display(&pm_home),
        display(&ctx.home.root)
    ));
    Ok(true)
}
