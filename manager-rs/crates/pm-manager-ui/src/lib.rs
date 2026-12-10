//! 관리자 화면 (Dioxus 웹 방식, wasm) — 프로젝트 목록 · 머리글 · 새로고침 줄 · 탭 틀 · 현황 탭 · 설정 탭 · 구성 탭.
//!
//! 컴포넌트는 값만 받아 그린다(네이티브 문자열 그리기 시험이 돈다). 브라우저 API(뒤쪽 호출·시각·타이머·주소)는
//! wasm 에서만 빌드되는 `app`·`api` 모듈과 `start()` 에만 있다.

mod command_output;
mod config_tab;
mod confirm_dialog;
mod header;
mod icons;
mod project_list;
mod question_mode;
mod refresh_bar;
mod row_actions;
mod run;
mod settings_tab;
mod slot_remote;
mod status_dot;
mod status_tab;
mod tabs;

#[cfg(target_arch = "wasm32")]
mod api;
#[cfg(target_arch = "wasm32")]
mod app;

pub use command_output::CommandOutput;
pub use config_tab::ConfigTab;
pub use confirm_dialog::ConfirmDialog;
pub use header::Header;
pub use project_list::ProjectList;
pub use question_mode::QuestionMode;
pub use refresh_bar::{AreaState, RefreshBar};
pub use row_actions::{SlotRowActions, SlotTableAllocate, TaskRowActions, TaskSlotAllocate, TaskTodoList};
pub use run::{use_command, use_project_run, Command, Outcome, ProjectRun, ProjectRunProvider, Runner};
pub use settings_tab::{SettingsBridge, SettingsCalls, SettingsTab};
pub use slot_remote::SlotRemote;
pub use status_dot::StatusDot;
pub use status_tab::{SlotLine, StatusTab, TaskTabs};
pub use tabs::MainTabs;

/// 오류 글의 자세한 쪽 — 표준 오류가 있으면 그것, 없으면 메시지 (`stderr || message`).
pub(crate) fn error_detail(error: &pm_manager_model::BridgeError) -> String {
    if error.stderr.is_empty() { error.message.clone() } else { error.stderr.clone() }
}

/// wasm 진입 — `index.html` 의 `init()` 이 부른다. 붙는 자리는 지금 화면과 같은 `#root` 다.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    console_error_panic_hook::set_once();
    dioxus::LaunchBuilder::web().with_cfg(dioxus::web::Config::new().rootname("root")).launch(app::App);
}
