//! `pm desktop` — 이 pm 과 같은 빌드의 데스크톱 앱(`pm-desktop`)을 이 pm 의 폴더에 맞춰 띄운다 (T-1182 설계 S2절, 확정 설계 5.7절).
//!
//! 차례: 대상 → 자리(쓰기 없음: 이 pm 의 폴더, PC 자료 자리) → Ctrl+C 처리기 → 설치 잠금(기다리는 동안 깃발을 본다) → Windows 옛 옆
//! 이름 지우기 → 데스크톱 앱 판 확인(없거나 다른 빌드면 기본 받는 곳의 이 판 자산을 받아 sha256·정체 확인 뒤 교체) → 띄우기와 주소 줄.
//! 받는 곳은 기본 받는 곳 하나이고 판은 이 pm 의 `ENGINE_REV` 다. 홈을 찾지 않고 어떤 홈의 파일도 읽거나 쓰지 않는다. git 을 부르지 않는다.
//!
//! 줄은 모두 표준 출력이다(엔진 오류만 표준 오류). 종료 코드 0(주소 줄을 읽음)·1·3(라이브러리 부족, 관리자의 rc 3)·130(깃발, 어느
//! 갈래로 끝나든). 종료 코드는 이 파일의 `run` 한 곳에서 정한다.

use clap::Command;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::manager_launch_rules::{interrupted_lines, launched_line, manager_target, not_desktop_line, no_target_line, DesktopCopy, DESKTOP_OLD_PREFIX, MANAGER_WAIT};
use pm_core::release_rules::DEFAULT_RELEASE_BASE;
use pm_core::ENGINE_REV;
use pm_infra::env::Env;
use pm_infra::manager_launch::{desktop_copy, fetch_desktop, launch_and_wait, manager_place, missing_library_stop, ManagerPlace, ManagerStop};
use pm_infra::out::Out;
use pm_infra::paths::display;
use pm_infra::pc_install::{remove_old_binaries, with_install_lock};
use pm_infra::process::InterruptGuard;
use pm_infra::session_harness::watch_env;
use std::path::Path;

/// 최상위 명령 이름.
pub const DESKTOP_COMMAND: &str = "desktop";

/// `pm desktop` — 인자가 없다.
pub fn desktop_command() -> Command {
    Command::new(DESKTOP_COMMAND).about("이 pm 과 같은 빌드의 관리자 앱(pm-desktop)을 띄운다. 없거나 빌드가 다르면 릴리즈에서 받아 바꾼다.")
}

/// 명령 진입 — 종료 코드는 여기서 정한다. 깃발이 섰으면 어느 갈래로 끝나든(줄·엔진 오류를 낸 뒤) 130.
pub fn run(cwd: &Path, env: &Env, out: &Out) -> Result<Exit, PmError> {
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    let Some(target) = manager_target(os, arch) else {
        out.line(&no_target_line(os, arch));
        return Ok(Exit::Rejected);
    };
    let this_pm = std::env::current_exe().map_err(|error| EngineError::new("OS 오류", format!("이 pm 의 자리를 읽지 못했다: {error}")))?;
    let place = match manager_place(env, &this_pm, target) {
        Ok(place) => place,
        Err(stop) => return report(out, stop, false),
    };
    let guard = InterruptGuard::install().map_err(|error| EngineError::new("OS 오류", error.to_string()))?;
    let interrupted = || guard.interrupted();
    let locked = with_install_lock(&place.places, &interrupted, || Ok(prepare_and_launch(&place, cwd, env, out, &guard)));
    let raised = guard.interrupted();
    match locked {
        Ok(None) => report(out, ManagerStop::Interrupted { lines: interrupted_lines(false) }, raised),
        // 주소 줄을 읽은 뒤에 선 깃발: 창은 이미 떴다(줄을 낸다). 종료 코드는 깃발 규칙대로 130 이다.
        Ok(Some(Ok(address))) => {
            out.line(&launched_line(ENGINE_REV, &address, &display(&place.log)));
            Ok(if raised { Exit::Interrupted } else { Exit::Success })
        }
        Ok(Some(Err(stop))) => report(out, stop, raised),
        Err(error) => report_error(out, error, raised),
    }
}

/// 잠금 안의 일 — Windows 옛 옆 이름 지우기, 판 확인(없거나 다른 빌드면 받아 바꾸기), 띄우기와 주소 줄.
fn prepare_and_launch(place: &ManagerPlace, cwd: &Path, env: &Env, out: &Out, guard: &InterruptGuard) -> Result<String, ManagerStop> {
    remove_old_binaries(&place.dir, DESKTOP_OLD_PREFIX, place.os, out)?;
    let running = crate::engine_identity();
    match desktop_copy(place, &running, env, cwd, Some(guard))? {
        Some(DesktopCopy::Same) => {}
        None | Some(DesktopCopy::Other(_)) => fetch_desktop(place, DEFAULT_RELEASE_BASE, ENGINE_REV, &running, env, cwd, Some(guard))?,
        Some(DesktopCopy::MissingLibrary(library)) => return Err(missing_library_stop(&library)),
        Some(DesktopCopy::NotDesktop(reason)) => {
            return Err(ManagerStop::Lines { lines: vec![not_desktop_line(&display(&place.desktop), &reason)], exit: Exit::Rejected })
        }
    }
    // 앱은 이 명령을 부른 세션보다 오래 산다. 그 세션의 번호와 접속 열쇠를 주지 않는다.
    launch_and_wait(place, &Env::from_pairs(watch_env(env)), cwd, MANAGER_WAIT, Some(guard))
}

/// 멈춤 → 줄과 종료 코드. 깃발이 섰으면 130.
fn report(out: &Out, stop: ManagerStop, raised: bool) -> Result<Exit, PmError> {
    let (lines, exit) = match stop {
        ManagerStop::Lines { lines, exit } => (lines, exit),
        ManagerStop::Interrupted { lines } => (lines, Exit::Interrupted),
        ManagerStop::Engine(error) => return report_error(out, PmError::Engine(error), raised),
    };
    for line in &lines {
        out.line(line);
    }
    Ok(if raised { Exit::Interrupted } else { exit })
}

/// 잠금·엔진 오류 — 깃발이 섰으면 줄을 쓰고 130, 아니면 그대로 올린다.
fn report_error(out: &Out, error: PmError, raised: bool) -> Result<Exit, PmError> {
    if !raised {
        return Err(error);
    }
    match error {
        PmError::Reject(text) => out.err_line(&text),
        PmError::Engine(error) => error.lines().iter().for_each(|line| out.err_line(line)),
    }
    Ok(Exit::Interrupted)
}
