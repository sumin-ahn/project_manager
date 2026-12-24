//! `pm config init` — 클론마다 한 번의 준비(board init)와 에이전트 카드 그리기 (Python `cli/config_cmd.cmd_init`).
//!
//! 인자는 `pm board init` 과 같은 clap 정의(`InitArgs`)다. 설치 기록 읽기와 카드 자리 확인을 board init 앞에 하므로 기록이 깨졌거나
//! 카드 자리가 링크·폴더면 board init 도 돌지 않고 홈이 그대로다(Python 은 board init 뒤에 읽어 경고 뒤 카드 없이 끝나거나 링크를
//! 따라 쓴다, 설계 D2·D6·D20). board init 은 같은 프로세스에서 부른다(6단계 P7).

use crate::board_init::board_init;
use crate::cli::InitArgs;
use crate::config_cli::FACADE_PROG;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_infra::agent_cards::{card_targets, draw_agent_cards, session_reopen_notice, CardError};
use pm_infra::ctx::Ctx;
use pm_infra::install_files::DestRoot;

/// `cmd_init` — 기록 읽기·카드 자리 확인 → board init → 카드 그리기 → 다시 열기 알림. 그리기 오류는 `[중단]` 줄과 종료 코드 1
/// (카드 0), 그 밖의 실패는 엔진 오류다.
pub(crate) fn config_init(ctx: &Ctx, args: &InitArgs, importing: bool) -> Result<Exit, PmError> {
    let root = DestRoot::pin(&ctx.home.root).map_err(EngineError::from)?;
    let targets = card_targets(&root, ctx.out).map_err(EngineError::from)?;
    let exit = board_init(ctx, args, importing)?;
    if exit != Exit::Success {
        return Ok(exit);
    }
    match draw_agent_cards(ctx, &root, &targets) {
        Ok(drawn) => {
            if let Some(notice) = session_reopen_notice(&drawn) {
                ctx.out.line(notice);
            }
            Ok(Exit::Success)
        }
        Err(CardError::Render(error)) => {
            ctx.out.err_line(&format!("[중단] 에이전트 카드를 그리지 못했습니다: {error} 다시 그리는 명령: {FACADE_PROG} init"));
            Ok(Exit::Rejected)
        }
        Err(error) => Err(EngineError::from(error).into()),
    }
}
