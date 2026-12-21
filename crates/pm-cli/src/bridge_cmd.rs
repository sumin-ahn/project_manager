//! `pm [--home <홈>] bridge` — v1.10.x 홈을 v2 로 올리는 다리 명령(R9-02, 다리 갱신기가 부른다). 인자는 없고 도움말에 보이지 않는다.
//! 차례는 pm-infra `bridge::run_bridge` 다. 종료 코드: 0(끝·바꿀 것 없음), 1(거절·엔진 오류), 2(인자 오류, clap), 130(Ctrl+C 깃발이 선
//! 뒤에는 어느 갈래로 끝나든). v2.1.0 에서 다리 갱신기와 함께 지운다.

use clap::Command;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_infra::bridge::{interrupted_lines, run_bridge};
use pm_infra::ctx::Ctx;
use pm_infra::process::InterruptGuard;

/// 최상위 명령 이름.
pub const BRIDGE_COMMAND: &str = "bridge";

pub fn bridge_command() -> Command {
    Command::new(BRIDGE_COMMAND).hide(true).about("v1.10.x 홈을 이 판으로 올린다(다리 갱신기가 부른다).")
}

/// 명령 진입 — 처리기를 걸고 다리를 돈다. 종료 코드는 여기 한 곳에서 정한다.
pub fn run(ctx: &Ctx) -> Result<Exit, PmError> {
    let guard = InterruptGuard::install().map_err(|error| EngineError::new("OSError", error.to_string()))?;
    let result = run_bridge(ctx, &crate::engine_identity(), &guard);
    if !guard.interrupted() && result.as_ref().map_or(true, |exit| *exit != Exit::Interrupted) {
        return result;
    }
    match result {
        Err(PmError::Reject(text)) => ctx.out.err_line(&text),
        Err(PmError::Engine(error)) => error.lines().iter().for_each(|line| ctx.out.err_line(line)),
        Ok(_) => {}
    }
    ctx.out.err_line(&interrupted_lines());
    Ok(Exit::Interrupted)
}
