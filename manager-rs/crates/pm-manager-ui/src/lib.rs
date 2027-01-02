//! 관리자 화면 (Dioxus 웹 방식, wasm) — 프로젝트 목록 · 머리글 · 새로고침 줄 · 탭 틀 · 현황 탭(티켓, 세션 표, 이름 바꾸기 창) · 설정 탭(어댑터 절) · 구성 탭 ·
//! 갱신 탭 · 어댑터 전체 보기 · 새 프로젝트 대화.
//!
//! 컴포넌트는 값만 받아 그린다(네이티브 문자열 그리기 시험이 돈다). 브라우저 API(뒤쪽 호출·시각·타이머·주소·서버 알림·창 보임·
//! 경로 입력 창)는 wasm 에서만 빌드되는 `app`·`api`·`browser_env` 모듈과 `start()` 에만 있다.

mod adapter_matrix;
mod adapter_section;
mod app_bridge;
mod command_output;
mod config_tab;
mod confirm_dialog;
mod fix_panel;
mod header;
mod icons;
mod new_project;
mod progress;
mod project_list;
mod question_mode;
mod refresh_bar;
mod rename_dialog;
mod row_actions;
mod run;
mod session_table;
mod settings_tab;
mod slot_remote;
mod status_dot;
mod status_tab;
mod tabs;
mod ticket_detail;
mod ticket_table;
mod update_tab;

#[cfg(target_arch = "wasm32")]
pub mod api;
#[cfg(target_arch = "wasm32")]
pub mod browser_env;
#[cfg(target_arch = "wasm32")]
mod app;

#[cfg(target_arch = "wasm32")]
pub use app::{App, AppView};

pub use adapter_matrix::AdapterMatrix;
pub use adapter_section::AdapterSection;
pub use app_bridge::{AppBridge, AppCalls, Subscription};
pub use command_output::{CommandOutput, ReceivedOutput};
pub use config_tab::ConfigTab;
pub use confirm_dialog::ConfirmDialog;
pub use fix_panel::FixPanel;
pub use header::Header;
pub use new_project::NewProjectDialog;
pub use progress::ProgressSection;
pub use project_list::ProjectList;
pub use question_mode::QuestionMode;
pub use refresh_bar::{AreaState, RefreshBar};
pub use rename_dialog::RenameDialog;
pub use row_actions::{SlotRowActions, SlotTableAllocate, TaskRowActions, TaskSlotAllocate, TaskTodoList};
pub use run::{use_command, use_project_run, Command, HomeBridge, HomeCalls, Outcome, ProjectRun, ProjectRunProvider, Runner};
pub use session_table::SessionTable;
pub use settings_tab::{SettingsBridge, SettingsCalls, SettingsTab};
pub use slot_remote::SlotRemote;
pub use status_dot::StatusDot;
pub use status_tab::{SlotLine, StatusTab, TaskTabs};
pub use tabs::MainTabs;
pub use ticket_detail::TicketDetail;
pub use ticket_table::TicketSection;
pub use update_tab::{UpdateBridge, UpdateCalls, UpdateTab};

pub(crate) use pm_manager_model::error_detail;

/// 새 판 확인 배지의 색 칸(목록 행·갱신 탭).
pub(crate) fn check_badge_class(tone: pm_manager_model::BadgeTone) -> &'static str {
    match tone {
        pm_manager_model::BadgeTone::Amber => "rounded bg-amber-100 px-1 text-[11px] text-amber-700",
        pm_manager_model::BadgeTone::Slate => "rounded bg-slate-100 px-1 text-[11px] text-slate-600",
    }
}

/// `data-testid` 가 그것인 자리에 초점을 둔다. 그린 뒤의 효과에서 부른다. 효과는 브라우저에서만 돈다.
pub(crate) fn focus(testid: &str) {
    #[cfg(target_arch = "wasm32")]
    browser_env::focus(testid);
    #[cfg(not(target_arch = "wasm32"))]
    unreachable!("브라우저 밖에서 초점을 두려 했다: {testid}");
}

/// 누른 자리가 꺼져 잃은 초점을 처음으로 켜져 있는 자리에 둔다.
pub(crate) fn restore_focus(testids: &[String]) {
    #[cfg(target_arch = "wasm32")]
    browser_env::restore_focus(testids);
    #[cfg(not(target_arch = "wasm32"))]
    unreachable!("브라우저 밖에서 초점을 두려 했다: {testids:?}");
}

/// 쓰는 호출 하나(설정 저장·되돌리기·원본 위치, 갱신 적용, 새 프로젝트 적용, 고치기와 이름 바꾸기)를 부른 화면 조각보다 오래 사는 작업에서 끝까지
/// 부른다. `reread` 가 답에서 다시 읽을 경로를 내면(성공) `on_reload` 에 그 경로를 넘긴다 — 답을 기다리는 동안 가운데 탭이나
/// 프로젝트를 바꾸거나 대화를 닫아 조각이 내려가도 뒤쪽은 이미 썼으므로 다시 읽는다(React 의 `await` 뒤 `onReload`·
/// `onApplied`). `on_reload` 는 App 이 만든 처리기라 조각이 내려가도 부를 수 있다. 답 자체(결과 칸·알림·편집 비움·실행 중
/// 표시·단계 로그)는 돌려준 받는 쪽으로만 가고, 그 받는 쪽은 조각의 작업이 기다리므로 조각이 내려가면 함께 버려진다.
pub(crate) fn call_and_reread<T: 'static>(call: futures::future::LocalBoxFuture<'static, T>,
                                          on_reload: dioxus::prelude::EventHandler<String>,
                                          reread: impl FnOnce(&T) -> Option<String> + 'static)
                                          -> futures::channel::oneshot::Receiver<T> {
    let (deliver, delivered) = futures::channel::oneshot::channel();
    dioxus::core::spawn_forever(async move {
        let reply = call.await;
        if let Some(path) = reread(&reply) {
            on_reload.call(path);
        }
        // 받는 쪽이 없으면(몸체가 내려감) 답은 여기서 끝난다 — 화면에 넣을 자리가 없다.
        if deliver.send(reply).is_err() {
            return;
        }
    });
    delivered
}

/// wasm 진입 — `index.html` 의 `init()` 이 부른다. 붙는 자리는 지금 화면과 같은 `#root` 다.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    console_error_panic_hook::set_once();
    dioxus::LaunchBuilder::web().with_cfg(dioxus::web::Config::new().rootname("root")).launch(app::App);
}
