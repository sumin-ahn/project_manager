//! 창 (Python `window.py` 의 `ManagerWindow`·`open_window`, `smoke.run`). 같은 프로세스의 뒤쪽 서버를 먼저 열고, 창의 웹뷰는 그
//! 주소의 손님(`?client=window`)으로 붙는다 — 창도 브라우저와 같은 값을 본다.
//!
//! - 차례: 이벤트 고리 → 서버 시작 → 주소 줄(표준 출력 첫 줄) → (Linux 창 실행) 데스크톱 등록 → 창 → 부모 손잡이 → 웹뷰 → 고리.
//!   창·웹뷰를 만들기 전 실패만 돌아오고, 그 뒤의 모든 끝(창 닫기, 창 확인 결과, 시간 초과)은 `shutdown` 하나를 지난다.
//! - 폴더 대화는 뒤쪽의 요청 스레드에서만 연다. Linux 의 이벤트 고리는 GLib 기본 문맥을 쥐고 있어 그 스레드에서 열면 멈춘다.
//! - 앱 이름(`with_app_id`)을 주지 않는다. tao 는 그 이름으로 D-Bus 에 등록해 두 번째 실행을 창 없이 끝내고, 세션 버스가 없으면
//!   panic 한다.

use crate::args::Options;
use crate::embedded::FILES;
use crate::navigation::navigable;
use crate::output::{say, OUTPUT_FAILED_RC};
use crate::smoke::{outcome_of, report, SmokeOutcome, SMOKE_TIMEOUT};
use pm_infra::env::Env;
use pm_manager_backend::{Assets, CallObserver, FolderPicker, Limits, Server, ServerOptions};
use serde_json::Value;
use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::rwh_06::{DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle, WindowHandle};
use tao::window::{Window, WindowBuilder};

pub const WINDOW_TITLE: &str = "Project Manager";
const WINDOW_WIDTH: f64 = 1180.0;
const WINDOW_HEIGHT: f64 = 760.0;
/// 창이 자기를 밝히는 주소 질의(화면이 이 값을 보고 손님 표시 머리를 단다).
const WINDOW_QUERY: &str = "/?client=window";
/// 창 확인이 기다리는 호출과 손님 표시.
const SMOKE_CALL: &str = "list_projects";
const WINDOW_CLIENT: &str = "window";
const FAILED_RC: i32 = 1;
const CLOSED_RC: i32 = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Open,
    Smoke,
}

/// 창 닫기 요청의 처리.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloseStep {
    /// 창 실행: 닫기 0 으로 끝낸다.
    Exit,
    /// 창 확인 실행에서 결과보다 먼저 온 닫기: 실패 결과(`SmokeOutcome::WindowClosed`)로 끝낸다.
    Fail,
    /// 창 확인 결과가 이미 나와 끝나는 중이다: 그 결과의 종료 코드를 그대로 둔다.
    Ignore,
}

fn close_step(mode: Mode, finished: bool) -> CloseStep {
    match (mode, finished) {
        (Mode::Open, _) => CloseStep::Exit,
        (Mode::Smoke, false) => CloseStep::Fail,
        (Mode::Smoke, true) => CloseStep::Ignore,
    }
}

/// 창 확인 결과 한 줄을 표준 출력에 내고 그 코드로 끝낸다. 줄을 쓰지 못하면 `OUTPUT_FAILED_RC`.
fn finish_smoke(outcome: &SmokeOutcome, webview: &mut Option<wry::WebView>, control_flow: &mut ControlFlow) {
    let (line, code) = report(outcome);
    let code = if say(&line).is_ok() { code } else { OUTPUT_FAILED_RC };
    shutdown(webview, control_flow, code);
}

/// 이벤트 고리로 넘기는 사건 — 창 확인의 결과(응답 또는 시간 초과) 하나.
#[derive(Debug)]
enum UserEvent {
    Smoke(SmokeOutcome),
}

/// 창의 raw 손잡이 값을 요청 스레드로 넘기는 값(폴더 대화의 부모). 창은 이벤트 고리 스레드에서 프로세스 끝까지 산다.
#[derive(Clone, Copy)]
struct ParentHandle {
    window: RawWindowHandle,
    display: RawDisplayHandle,
}

// SAFETY: 손잡이 값만 옮긴다. 창은 이벤트 고리 닫힘이 쥐고 프로세스가 끝날 때까지 버리지 않는다. rfd 는 그 값으로 창을 찾을 뿐
// 창을 다른 스레드에서 고치지 않는다(GTK 는 대화를 이벤트 고리 스레드에서 연다).
unsafe impl Send for ParentHandle {}
// SAFETY: 위와 같다 — 값은 만든 뒤 바뀌지 않는다.
unsafe impl Sync for ParentHandle {}

impl HasWindowHandle for ParentHandle {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // SAFETY: 창이 프로세스 끝까지 살아 손잡이가 가리키는 창이 유효하다.
        Ok(unsafe { WindowHandle::borrow_raw(self.window) })
    }
}

impl HasDisplayHandle for ParentHandle {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        // SAFETY: 위와 같다.
        Ok(unsafe { DisplayHandle::borrow_raw(self.display) })
    }
}

/// 창의 OS 폴더 대화. 손잡이가 아직 없으면(창보다 먼저 온 바깥 요청) 부모 없이 연다. 취소와 rfd 안의 실패는 rfd 가 가르지 않아
/// 둘 다 `None` 이다.
struct WindowFolderPicker {
    parent: Arc<OnceLock<ParentHandle>>,
}

impl FolderPicker for WindowFolderPicker {
    fn pick(&self) -> Result<Option<PathBuf>, String> {
        let dialog = rfd::FileDialog::new();
        let dialog = match self.parent.get() {
            Some(parent) => dialog.set_parent(parent),
            None => dialog,
        };
        Ok(dialog.pick_folder())
    }
}

/// 창 확인 실행의 관찰자 — 창 손님의 `list_projects` 응답을 이벤트 고리로 넘긴다.
struct SmokeObserver {
    proxy: Mutex<EventLoopProxy<UserEvent>>,
}

impl CallObserver for SmokeObserver {
    fn answered(&self, name: &str, client: Option<&str>, reply: &Value) {
        if name != SMOKE_CALL || client != Some(WINDOW_CLIENT) {
            return;
        }
        let proxy = self.proxy.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // 고리가 이미 끝났으면 받을 쪽이 없다(프로세스가 끝나는 중이다).
        let _loop_already_closed = proxy.send_event(UserEvent::Smoke(outcome_of(reply)));
    }
}

/// 실패 한 줄을 내고 1. 그 줄마저 쓰지 못하면 `OUTPUT_FAILED_RC`.
fn stop(line: &str) -> i32 {
    match say(line) {
        Ok(()) => FAILED_RC,
        Err(()) => OUTPUT_FAILED_RC,
    }
}

/// 창을 만든 뒤의 유일한 끝 — Linux 는 WebKit 웹 프로세스를 먼저 끝내고(끝내지 않으면 약 10초 남는다), 웹뷰를 버린 뒤 고리를
/// 그 코드로 끝낸다. 이벤트 고리 안에서 프로세스를 직접 끝내지 않는다.
fn shutdown(webview: &mut Option<wry::WebView>, control_flow: &mut ControlFlow, code: i32) {
    #[cfg(target_os = "linux")]
    if let Some(view) = webview.as_ref() {
        use webkit2gtk::WebViewExt;
        use wry::WebViewExtUnix;
        view.webview().terminate_web_process();
    }
    webview.take();
    *control_flow = ControlFlow::ExitWithCode(code);
}

fn screen_assets() -> Result<Assets, String> {
    let files = FILES.iter().map(|(name, bytes)| (name.to_string(), Cow::Borrowed(*bytes))).collect();
    Assets::from_files(files).map_err(|error| error.to_string())
}

fn build_window(event_loop: &tao::event_loop::EventLoop<UserEvent>) -> Result<Window, String> {
    let icon = crate::icon::window_icon().map_err(|error| error.to_string())?;
    let builder = WindowBuilder::new()
        .with_title(WINDOW_TITLE)
        .with_inner_size(tao::dpi::LogicalSize::new(WINDOW_WIDTH, WINDOW_HEIGHT));
    #[cfg(windows)]
    let builder = {
        use tao::platform::windows::WindowBuilderExtWindows;
        let taskbar = crate::icon::window_icon().map_err(|error| error.to_string())?;
        builder.with_taskbar_icon(Some(taskbar))
    };
    builder.with_window_icon(Some(icon)).build(event_loop).map_err(|error| error.to_string())
}

fn parent_of(window: &Window) -> Result<ParentHandle, String> {
    let handle = window.window_handle().map_err(|error| error.to_string())?.as_raw();
    let display = window.display_handle().map_err(|error| error.to_string())?.as_raw();
    Ok(ParentHandle { window: handle, display })
}

/// 웹뷰는 서버 주소의 창 손님 주소로 열고, 서버 주소 밖으로 옮겨 가는 최상위 이동과 새 창 요청을 거절한다.
fn build_webview(window: &Window, context: &mut wry::WebContext, server_url: String) -> Result<wry::WebView, String> {
    let builder = wry::WebViewBuilder::new_with_web_context(context)
        .with_url(format!("{server_url}{WINDOW_QUERY}"))
        .with_navigation_handler(move |url| navigable(&server_url, &url))
        .with_new_window_req_handler(|_url, _features| wry::NewWindowResponse::Deny);
    #[cfg(target_os = "linux")]
    {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let vbox = window.default_vbox().ok_or_else(|| "창에 GTK 상자가 없다".to_string())?;
        builder.build_gtk(vbox).map_err(|error| error.to_string())
    }
    #[cfg(not(target_os = "linux"))]
    {
        builder.build(window).map_err(|error| error.to_string())
    }
}

/// 서버·창·웹뷰를 열고 이벤트 고리를 돈다. 창이나 웹뷰를 만들기 전의 실패만 돌아온다(그 뒤는 고리가 프로세스를 끝낸다).
pub fn run_window(options: &Options, mode: Mode, webview_dir: PathBuf, env: Env) -> i32 {
    let assets = match screen_assets() {
        Ok(assets) => assets,
        Err(error) => return stop(&format!("[중단] {error}")),
    };
    #[cfg(target_os = "linux")]
    let entry_home = (mode == Mode::Open).then(|| crate::data_dir::user_data_home(pm_core::platform::Os::CURRENT, &env));
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let parent = Arc::new(OnceLock::new());
    let observer: Option<Arc<dyn CallObserver>> = match mode {
        Mode::Smoke => Some(Arc::new(SmokeObserver { proxy: Mutex::new(event_loop.create_proxy()) })),
        Mode::Open => None,
    };
    // 새 프로젝트는 이 실행 파일 옆의 pm 으로 만든다(없으면 적용이 띄우기 전에 거절된다).
    let new_home_pm = match std::env::current_exe() {
        Ok(exe) => pm_manager_backend::pm_beside(&exe),
        Err(error) => return stop(&format!("[중단] 실행 파일 자리를 읽지 못했다 ({error})")),
    };
    let server_options = ServerOptions {
        port: options.port,
        registry: options.registry.clone(),
        assets,
        folder_picker: Some(Arc::new(WindowFolderPicker { parent: Arc::clone(&parent) })),
        env,
        limits: Limits::DEFAULT,
        observer,
        new_home_pm,
    };
    let server = match Server::start(server_options) {
        Ok(server) => server,
        Err(error) => return stop(&format!("[중단] {error}")),
    };
    if say(&server.address_line()).is_err() {
        return OUTPUT_FAILED_RC;
    }
    #[cfg(target_os = "linux")]
    if let Some(home) = entry_home {
        if let Some(warning) = crate::desktop_entry::register_for_window(home) {
            if say(&warning).is_err() {
                return OUTPUT_FAILED_RC;
            }
        }
    }
    let window = match build_window(&event_loop) {
        Ok(window) => window,
        Err(error) => return stop(&format!("[중단] 창을 만들지 못했다: {error}")),
    };
    match parent_of(&window) {
        Ok(handle) => {
            let _first_and_only_set = parent.set(handle);
        }
        Err(error) => return stop(&format!("[중단] 창을 만들지 못했다: {error}")),
    }
    let mut context = wry::WebContext::new(Some(webview_dir));
    let mut webview = match build_webview(&window, &mut context, server.url()) {
        Ok(webview) => Some(webview),
        Err(error) => return stop(&format!("[중단] 웹뷰를 만들지 못했다: {error}")),
    };
    let timeout_proxy = event_loop.create_proxy();
    let mut finished = false;
    event_loop.run(move |event, _, control_flow| {
        // 서버·창·문맥은 프로세스 끝까지 이 닫힘이 쥔다.
        let _keep = (&server, &window, &context);
        *control_flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) if mode == Mode::Smoke => {
                let proxy = timeout_proxy.clone();
                let spawned = std::thread::Builder::new().name("manager-smoke-timeout".to_string()).spawn(move || {
                    std::thread::sleep(SMOKE_TIMEOUT);
                    let _loop_already_closed = proxy.send_event(UserEvent::Smoke(SmokeOutcome::TimedOut));
                });
                if let Err(error) = spawned {
                    finished = true;
                    let code = stop(&format!("[중단] 창 확인의 시간 재기 스레드를 만들지 못했다: {error}"));
                    shutdown(&mut webview, control_flow, code);
                }
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => match close_step(mode, finished) {
                CloseStep::Exit => shutdown(&mut webview, control_flow, CLOSED_RC),
                CloseStep::Fail => {
                    finished = true;
                    finish_smoke(&SmokeOutcome::WindowClosed, &mut webview, control_flow);
                }
                CloseStep::Ignore => {}
            },
            Event::UserEvent(UserEvent::Smoke(outcome)) if !finished => {
                finished = true;
                finish_smoke(&outcome, &mut webview, control_flow);
            }
            _ => {}
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 창 실행의 닫기는 0 으로 끝내고, 창 확인 실행에서 결과보다 먼저 온 닫기는 실패 결과로, 결과가 나온 뒤의 닫기는 그 결과를 바꾸지
    /// 않는다.
    #[test]
    fn a_close_request_ends_the_run_by_its_mode() {
        assert_eq!(close_step(Mode::Open, false), CloseStep::Exit);
        assert_eq!(close_step(Mode::Smoke, false), CloseStep::Fail);
        assert_eq!(close_step(Mode::Smoke, true), CloseStep::Ignore);
    }
}
