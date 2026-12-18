//! 새로고침 줄 (`RefreshBar.tsx`) — 영역별 마지막 조회 시각 · 조회 중 흐림 · 실패 시 마지막 값 유지 + 빨간 경고. `최신 판` 영역(새 판
//! 확인)은 시각과 흐림만 보인다(확인 못 함은 목록 행과 갱신 탭이 보인다).

use crate::error_detail;
use crate::icons::RefreshCw;
use dioxus::prelude::*;
use pm_manager_model::BridgeError;

/// 영역 하나의 상태. 시각 글(`clock`)은 브라우저 시각을 쓰는 App 이 만들어 넘긴다.
#[derive(Clone, Debug, PartialEq)]
pub struct AreaState {
    pub clock: String,
    pub error: Option<BridgeError>,
    pub busy: bool,
}

#[component]
fn Area(kind: &'static str, label: &'static str, state: AreaState) -> Element {
    rsx! {
        span { "data-testid": "area-{kind}", "data-busy": if state.busy { "true" } else { "false" },
               class: if state.busy { "opacity-50" },
            "{label} {state.clock}"
            if let Some(error) = state.error {
                span { role: "alert", title: error_detail(&error), class: "ml-1 text-red-600",
                       "조회 실패 (마지막 값 유지)" }
            }
        }
    }
}

#[component]
pub fn RefreshBar(light: AreaState, heavy: AreaState, check: AreaState, on_refresh: EventHandler<()>) -> Element {
    rsx! {
        div { class: "flex items-center gap-4 border-b border-slate-200 px-4 py-1 text-[11px] text-slate-500",
            Area { kind: "light", label: "현황", state: light }
            Area { kind: "heavy", label: "보드", state: heavy }
            Area { kind: "check", label: "최신 판", state: check }
            button { r#type: "button", "aria-label": "새로고침",
                     class: "ml-auto flex items-center gap-1 rounded px-1 py-0.5 hover:bg-slate-100",
                     onclick: move |_| on_refresh.call(()),
                RefreshCw { size: 12 }
                " 새로고침"
            }
        }
    }
}
