//! 탭 틀 (`Tabs.tsx`) — 가운데 칸 탭 넷(현황·설정·구성·갱신)과 탭 단추.
//! Radix Tabs 대신 직접 만든 단추다. 역할·`aria-selected`·`data-state` 와 누름(왼쪽 단추 mousedown)은 Radix 와 같고
//! 화살표 키 이동은 없다. 갱신 탭의 내용은 뒤 화면 티켓(UI-5)이 채운다.

use crate::config_tab::ConfigTab;
use crate::run::{ProjectRun, ProjectRunProvider};
use crate::settings_tab::{SettingsBridge, SettingsTab};
use crate::status_tab::StatusTab;
use dioxus::html::input_data::MouseButton;
use dioxus::prelude::*;
use pm_manager_model::{Entry, SettingsEntry};

const TRIGGER: &str = "px-3 py-1 border-b-2 border-transparent data-[state=active]:border-slate-800";

/// 가운데 탭 넷의 값과 이름. 갱신 탭을 열면 최신 태그를 다시 읽는다.
const MAIN_TABS: [(&str, &str); 4] = [("status", "현황"), ("settings", "설정"), ("config", "구성"), ("update", "갱신")];
const STATUS_TAB: &str = "status";
const SETTINGS_TAB: &str = "settings";
const CONFIG_TAB: &str = "config";
const UPDATE_TAB: &str = "update";

/// 탭 단추 하나. Radix 처럼 Ctrl 없는 왼쪽 단추 mousedown 에 고른다.
#[component]
pub(crate) fn TabTrigger(active: bool, label: String, testid: Option<String>, on_pick: EventHandler<()>) -> Element {
    rsx! {
        button { r#type: "button", role: "tab", "data-testid": testid, class: TRIGGER,
                 "aria-selected": if active { "true" } else { "false" },
                 "data-state": if active { "active" } else { "inactive" },
                 onmousedown: move |event: MouseEvent| {
                     if event.trigger_button() == Some(MouseButton::Primary) && !event.modifiers().ctrl() {
                         on_pick.call(());
                     }
                 },
            "{label}"
        }
    }
}

#[component]
pub fn MainTabs(light: Option<Entry>, heavy: Option<Entry>, remote: Option<Entry>, run: Option<ProjectRun>,
                settings: Option<SettingsEntry>, settings_bridge: SettingsBridge, on_reload_settings: EventHandler<String>,
                on_open_update: EventHandler<()>) -> Element {
    let mut tab = use_signal(|| STATUS_TAB);
    let current = tab();
    // 탭 내용은 고른 프로젝트마다 새로 만든다 — 프로젝트를 바꾸면 앞 프로젝트의 입력 값·산출 칸·열린 확인 대화·고른 task 탭이
    // 남지 않는다. 고른 가운데 탭(`tab`)은 이 부품의 상태라 그대로다.
    let project = run.as_ref().map(|run| run.path.clone()).unwrap_or_default();
    rsx! {
        div { class: "flex min-h-0 flex-1 flex-col",
            div { role: "tablist", class: "flex border-b border-slate-200 px-2",
                for (value, label) in MAIN_TABS {
                    TabTrigger {
                        key: "{value}",
                        active: current == value,
                        label,
                        on_pick: move |_| {
                            // 고른 탭을 다시 눌러도 바뀌지 않는다(Radix 의 값 바뀜 알림과 같음).
                            if tab() != value {
                                tab.set(value);
                                if value == UPDATE_TAB {
                                    on_open_update.call(());
                                }
                            }
                        },
                    }
                }
            }
            div { class: "min-h-0 flex-1 overflow-y-auto",
                ProjectRunProvider { run,
                    div { role: "tabpanel", "data-state": "active",
                        if current == STATUS_TAB {
                            StatusTab { key: "{project}", light, heavy, remote }
                        } else if current == SETTINGS_TAB {
                            SettingsTab { key: "{project}", light, settings, bridge: settings_bridge, on_reload: on_reload_settings }
                        } else if current == CONFIG_TAB {
                            ConfigTab { key: "{project}", remote }
                        }
                    }
                }
            }
        }
    }
}
