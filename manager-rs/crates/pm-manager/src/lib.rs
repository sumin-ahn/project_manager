//! 관리자 창 실행 파일 `pm-desktop` (Python `manager/__main__.py`, `window.py`, `smoke.py`, `deps.py` 의 화면 판정, `desktop_entry.py`).
//!
//! - `args`: 인자 해석과 사용법
//! - `renderer`: 화면(Linux GTK)·WebView2(Windows) 판정과 그 글
//! - `data_dir`: 사용자 자료 폴더와 웹뷰 자료 폴더
//! - `log_file`: `--log` 기록 파일(출력 줄과 패닉 글)
//! - `embedded`: 실행 파일에 넣은 화면 산출물 표
//! - `icon`: 아이콘 자료
//! - `smoke`: 창 확인 실행의 결과 판정과 글
//! - `desktop_entry`: Linux 독 아이콘 등록
//! - `navigation`: 창 웹뷰가 옮겨 가도 되는 주소 판정
//! - `window`: 서버·창·웹뷰·폴더 대화·끝내기 길
//!
//! 실행 차례(`run`): 인자 → (`--log` 면) 기록 파일 → 렌더러·화면 판정 → 웹뷰 자료 폴더 → 서버 → 주소 줄 → (Linux 창 실행) 데스크톱 등록 → 창. 각 단계의
//! 실패는 그 단계에서 끝나고 뒤 단계(포트, 파일, 창)를 하지 않는다. 종료 코드는 0(닫음·통과·판·도움말), 1(화면 없음·자료 폴더·
//! 서버·창·창 확인 실패), 2(인자 오류), 3(WebView2 없음)이다.

pub mod args;
pub mod data_dir;
#[cfg(target_os = "linux")]
pub mod desktop_entry;
pub mod embedded;
pub mod icon;
pub mod log_file;
mod navigation;
mod output;
pub mod renderer;
pub mod smoke;
pub mod window;

use args::{Command, UsageError};
use output::{complain, say, say_lines, OUTPUT_FAILED_RC};
use pm_core::platform::Os;
use pm_infra::env::Env;
use std::ffi::OsString;
use window::Mode;

const USAGE_RC: i32 = 2;
const DONE_RC: i32 = 0;
const FAILED_RC: i32 = 1;

/// `--version` 줄 — 데스크톱 앱 정체(`pm-desktop <판> (<커밋>)`). 판은 엔진 판이고 커밋은 빌드 때의 checkout 이다. `pm desktop` 이
/// 이 줄을 이 pm 의 정체와 맞댄다.
pub fn version_line() -> String {
    pm_core::engine_pin::EngineIdentity { version: pm_core::ENGINE_REV.to_string(), commit: env!("PM_BUILD_COMMIT").to_string() }.desktop_line()
}

/// 줄을 다 썼으면 그 코드, 쓰지 못했으면 `OUTPUT_FAILED_RC`.
fn finish(written: Result<(), ()>, code: i32) -> i32 {
    if written.is_ok() {
        code
    } else {
        OUTPUT_FAILED_RC
    }
}

/// 창을 붙일 수 없으면 그 안내를 내고 종료 코드. 포트·파일을 건드리기 전이다.
fn renderer_failure() -> Option<i32> {
    #[cfg(target_os = "linux")]
    if renderer::prepare_linux_display().is_err() {
        return Some(finish(say_lines(&renderer::no_display_lines()), renderer::NO_DISPLAY_RC));
    }
    #[cfg(windows)]
    if let Err(error) = renderer::webview2_version() {
        return Some(finish(say_lines(&renderer::missing_webview2_lines(&error)), renderer::MISSING_RENDERER_RC));
    }
    None
}

/// 인자(실행 파일 이름 뺌)로 한 번 실행한다. 창을 띄운 뒤에는 돌아오지 않는다(이벤트 고리가 프로세스를 끝낸다).
pub fn run(argv: Vec<OsString>) -> i32 {
    let (options, mode) = match args::parse(&argv) {
        Err(UsageError(reason)) => {
            let first_usage_line = args::USAGE.lines().next().unwrap_or_default();
            complain(&format!("error: {reason}\n{first_usage_line}"));
            return USAGE_RC;
        }
        Ok(Command::Help) => return finish(say(args::USAGE), DONE_RC),
        Ok(Command::Version) => return finish(say(&version_line()), DONE_RC),
        Ok(Command::Open(options)) => (options, Mode::Open),
        Ok(Command::Smoke(options)) => (options, Mode::Smoke),
    };
    if let Some(path) = &options.log {
        match log_file::LogFile::open(path) {
            Ok(log) => log_file::install(log),
            Err(error) => {
                complain(&format!("[중단] 기록 파일을 열지 못했다: {} ({error})", path.display()));
                return FAILED_RC;
            }
        }
    }
    if let Some(code) = renderer_failure() {
        return code;
    }
    #[cfg(windows)]
    pm_infra::process::hide_child_console_windows();
    let env = Env::capture();
    let webview_dir = match data_dir::webview_dir(Os::CURRENT, &env) {
        Ok(folder) => folder,
        Err(error) => return finish(say(&format!("[중단] {error}")), FAILED_RC),
    };
    window::run_window(&options, mode, webview_dir, env)
}
