//! 탭 틀 (`Tabs.tsx`) — 가운데 칸 탭 넷(현황·설정·구성·갱신)과 탭 단추.
//! Radix Tabs 대신 직접 만든 단추다. 역할·`aria-selected`·`data-state` 와 누름(왼쪽 단추 mousedown)은 Radix 와 같고
//! 화살표 키 이동은 없다. 탭 내용은 고른 프로젝트마다 새로 만드는 부품(`ProjectPanel`) 안에 있고, 설정 탭 어댑터 절이 받아 온 판정
//! (설정 탭 배너·행 표시와 갱신 탭 한 줄이 함께 보는 값)도 그 부품이 든다. `start_asking`(갓 적용한 프로젝트)이 참이 되면
//! 설정 탭을 고르고 설정 탭을 질문형으로 연다. 갱신 탭을 누르면(다른 탭에서 옮길 때) `on_open_update` 를 부른다(App 이 그 홈의
//! 새 판을 확인한다).

use crate::config_tab::ConfigTab;
use crate::run::{ProjectRun, ProjectRunProvider};
use crate::settings_tab::{SettingsBridge, SettingsTab};
use crate::status_tab::StatusTab;
use crate::update_tab::{UpdateBridge, UpdateTab};
use dioxus::html::input_data::MouseButton;
use dioxus::prelude::*;
use pm_manager_model::{CheckEntry, ConfSection, Entry, SettingsEntry};

const TRIGGER: &str = "px-3 py-1 border-b-2 border-transparent data-[state=active]:border-slate-800";

/// 가운데 탭 넷의 값과 이름.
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
                check: Option<CheckEntry>, update_bridge: UpdateBridge, on_applied: EventHandler<String>,
                on_open_update: EventHandler<()>, start_asking: bool) -> Element {
    let mut tab = use_signal(|| STATUS_TAB);
    // 새 프로젝트를 적용하면 그 프로젝트의 설정 탭이 열린다(처음 그릴 때와 거짓에서 참이 될 때. 참에서 거짓이 되면 탭은 그대로다).
    use_effect(use_reactive!(|start_asking| {
        if start_asking {
            tab.set(SETTINGS_TAB);
        }
    }));
    let current = tab();
    // 탭 내용은 고른 프로젝트마다 새로 만든다 — 프로젝트를 바꾸면 앞 프로젝트의 입력 값·산출 칸·열린 확인 대화·고른 task 탭·어댑터
    // 판정이 남지 않고, 도는 호출의 답도 새 화면에 들어가지 않는다(쓰는 호출이 성공하면 호출한 프로젝트를 다시 읽는 일만 남는다).
    // 고른 가운데 탭(`tab`)은 이 부품의 상태라 그대로다.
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
                        // Dioxus 는 목록 자리(`{…}`·`if`·`for`)의 key 만 본다. 부품 그림의 뿌리에 단 key 는 무시되므로(dioxus-core
                        // 0.7.10 `diff/node.rs`) 묶음 부품을 식 자리에 둔다.
                        {rsx! {
                            ProjectPanel { key: "{project}", current, light, heavy, remote, settings, settings_bridge,
                                           on_reload_settings, check, update_bridge, on_applied, start_asking }
                        }}
                    }
                }
            }
        }
    }
}

/// 고른 프로젝트 하나의 탭 내용. 설정 탭 [불러오기] 가 받아 온 판정을 들고, 탭을 바꿔도 남기며 프로젝트를 바꾸면 버린다.
#[component]
fn ProjectPanel(current: &'static str, light: Option<Entry>, heavy: Option<Entry>, remote: Option<Entry>,
                settings: Option<SettingsEntry>, settings_bridge: SettingsBridge, on_reload_settings: EventHandler<String>,
                check: Option<CheckEntry>, update_bridge: UpdateBridge, on_applied: EventHandler<String>,
                start_asking: bool) -> Element {
    let mut adapter_conf = use_signal(|| None::<ConfSection>);
    rsx! {
        if current == STATUS_TAB {
            StatusTab { light, heavy, remote }
        } else if current == SETTINGS_TAB {
            SettingsTab { light, settings, bridge: settings_bridge, on_reload: on_reload_settings, update_bridge,
                          adapter_conf: adapter_conf(), on_adapter_conf: move |conf: ConfSection| adapter_conf.set(Some(conf)),
                          start_asking }
        } else if current == CONFIG_TAB {
            ConfigTab { remote }
        } else {
            UpdateTab { light, check, adapter_conf: adapter_conf(), bridge: update_bridge, on_applied }
        }
    }
}
