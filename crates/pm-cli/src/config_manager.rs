//! `pm config manager` — 이 엔진 판의 관리자 앱을 릴리즈에서 받아(sha256 확인) 띄운다 (Python `cli/config_manager.cmd_manager`, T-1159 설계
//! 5장).
//!
//! 차례: 대상 → 자료 자리(쓰기 없음) → Ctrl+C 처리기 → 판 잠금(`<자료 자리>/<판>.lock`, 기다리는 동안 깃발을 본다) → 자산이 판 폴더에
//! 없으면 판 고정의 받는 곳에서 받기·확인·교체 → 실행 권한 → `pm` 사본 → 띄우기와 주소 줄. 받는 곳은 판 고정의 `release=` 뿐이다(R6-07
//! 릴리즈 자리). 자산이 판 폴더에 있으면 판 고정도 네트워크도 읽지 않는다. 이 명령은 git 을 부르지 않는다.
//!
//! 줄은 모두 표준 출력이다(엔진 오류만 표준 오류). 종료 코드 0(주소 줄을 읽음)·1·3(관리자의 rc 3, 라이브러리 없음)·130(깃발, 어느
//! 갈래로 끝나든). 종료 코드는 이 파일의 `run_manager` 한 곳에서 정한다.

use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::manager_launch_rules::{launched_line, manager_target, no_release_base_line, no_target_line, MANAGER_WAIT};
use pm_core::ENGINE_REV;
use pm_infra::ctx::Ctx;
use pm_infra::engine_pin_store::read_pin;
use pm_infra::fs::{exclusive_file_lock_interruptible, DEFAULT_LOCK_MODE};
use pm_infra::manager_launch::{
    asset_in_place, ensure_runnable, fetch_asset, launch_and_wait, manager_place, place_pm_copy, ManagerPlace, ManagerStop,
};
use pm_infra::paths::display;
use pm_infra::process::InterruptGuard;
use std::time::Duration;

/// 판 잠금을 다시 잡아 보는 간격(그 사이에 깃발을 본다).
const LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(100);

/// 명령 진입 — 종료 코드는 여기서 정한다. 깃발이 섰으면 어느 갈래로 끝나든(줄·엔진 오류를 낸 뒤) 130.
pub(crate) fn run_manager(ctx: &Ctx) -> Result<Exit, PmError> {
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    let Some(target) = manager_target(os, arch) else {
        ctx.out.line(&no_target_line(os, arch));
        return Ok(Exit::Rejected);
    };
    let place = match manager_place(ctx.env, ENGINE_REV, target) {
        Ok(place) => place,
        Err(stop) => return report(ctx, stop, false),
    };
    let guard = InterruptGuard::install().map_err(|error| EngineError::new("OSError", error.to_string()))?;
    let interrupted = || guard.interrupted();
    let locked = exclusive_file_lock_interruptible(&place.lock, DEFAULT_LOCK_MODE, LOCK_RETRY_INTERVAL, &interrupted, || {
        Ok(prepare_and_launch(ctx, &place, &guard))
    });
    let raised = guard.interrupted();
    match locked {
        Ok(None) => report(ctx, ManagerStop::Interrupted { lines: pm_core::manager_launch_rules::interrupted_lines(false) }, raised),
        // 주소 줄을 읽은 뒤에 선 깃발: 창은 이미 떴다(줄을 낸다). 종료 코드는 깃발 규칙대로 130 이다.
        Ok(Some(Ok(address))) => {
            ctx.out.line(&launched_line(ENGINE_REV, &address, &display(&place.log)));
            Ok(if raised { Exit::Interrupted } else { Exit::Success })
        }
        Ok(Some(Err(stop))) => report(ctx, stop, raised),
        Err(error) => report_error(ctx, error, raised),
    }
}

/// 잠금 안의 일 — 받기(없을 때만)·확인·교체, 실행 권한, `pm` 사본, 띄우기와 주소 줄.
fn prepare_and_launch(ctx: &Ctx, place: &ManagerPlace, guard: &InterruptGuard) -> Result<String, ManagerStop> {
    if !asset_in_place(place)? {
        let pin = read_pin(&ctx.home.root).map_err(|error| match error {
            PmError::Reject(text) => ManagerStop::Lines { lines: vec![text], exit: Exit::Rejected },
            PmError::Engine(error) => ManagerStop::Engine(error),
        })?;
        if pin.release.is_empty() {
            return Err(ManagerStop::Lines { lines: vec![no_release_base_line(&place.name, &display(&place.version_dir))], exit: Exit::Rejected });
        }
        fetch_asset(place, &pin.release, ENGINE_REV, ctx.env, ctx.cwd, Some(guard))?;
    }
    ensure_runnable(&place.asset)?;
    let this_pm = std::env::current_exe().map_err(|error| EngineError::new("OSError", format!("이 pm 의 자리를 읽지 못했다: {error}")))?;
    place_pm_copy(place, &this_pm)?;
    launch_and_wait(place, ctx.env, ctx.cwd, MANAGER_WAIT, Some(guard))
}

/// 멈춤 → 줄과 종료 코드. 깃발이 섰으면 130.
fn report(ctx: &Ctx, stop: ManagerStop, raised: bool) -> Result<Exit, PmError> {
    let (lines, exit) = match stop {
        ManagerStop::Lines { lines, exit } => (lines, exit),
        ManagerStop::Interrupted { lines } => (lines, Exit::Interrupted),
        ManagerStop::Engine(error) => return report_error(ctx, PmError::Engine(error), raised),
    };
    for line in &lines {
        ctx.out.line(line);
    }
    Ok(if raised { Exit::Interrupted } else { exit })
}

/// 잠금·엔진 오류 — 깃발이 섰으면 줄을 쓰고 130, 아니면 그대로 올린다.
fn report_error(ctx: &Ctx, error: PmError, raised: bool) -> Result<Exit, PmError> {
    if !raised {
        return Err(error);
    }
    match error {
        PmError::Reject(text) => ctx.out.err_line(&text),
        PmError::Engine(error) => error.lines().iter().for_each(|line| ctx.out.err_line(line)),
    }
    Ok(Exit::Interrupted)
}
