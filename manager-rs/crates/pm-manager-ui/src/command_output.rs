//! 사본 명령 하나의 산출 (`CommandOutput.tsx`) — rc≠0 이면 표준 오류 원문이 빨간 칸으로 그대로 보이고, rc 0 이면
//! 표준 출력이 접힌 채 붙는다. 줄을 지우거나 요약하지 않는다(엔진의 거부 문구가 화면의 답이다).

use crate::run::Outcome;
use dioxus::prelude::*;
use pm_manager_model::{BridgeError, ErrorKind};

/// 시간 상한에 걸려 끊긴 호출이 그때까지 받은 출력(뒤쪽이 오류의 `stderr` 칸에 싣는다). 다른 오류이거나 받은 것이 없으면 그리지 않는다.
#[component]
pub fn ReceivedOutput(failure: BridgeError) -> Element {
    if failure.kind != ErrorKind::Timeout.as_str() || failure.stderr.is_empty() {
        return rsx! {};
    }
    rsx! {
        div { "data-testid": "received-output", class: "space-y-1",
            p { class: "text-[11px] text-slate-500", "끊기 전까지 받은 출력" }
            pre { class: "whitespace-pre-wrap bg-slate-50 p-2 font-mono text-[11px]", "{failure.stderr}" }
        }
    }
}

#[component]
pub fn CommandOutput(outcome: Option<Outcome>) -> Element {
    match outcome {
        None => rsx! {},
        Some(Err(error)) => rsx! {
            div { "data-testid": "command-error", role: "alert", class: "rounded border border-red-300 bg-red-50 p-2 text-red-700",
                p { "{error.message}" }
                if !error.stderr.is_empty() {
                    pre { class: "whitespace-pre-wrap font-mono text-[11px]", "{error.stderr}" }
                }
            }
        },
        Some(Ok(result)) if result.rc != 0 => rsx! {
            div { "data-testid": "command-failed", role: "alert", class: "rounded border border-red-300 bg-red-50 p-2",
                p { class: "text-red-700", "rc {result.rc}" }
                pre { "data-testid": "command-stderr", class: "whitespace-pre-wrap font-mono text-[11px] text-red-700",
                      "{result.stderr}{result.stdout}" }
            }
        },
        Some(Ok(result)) => rsx! {
            details { "data-testid": "command-ok", class: "rounded border border-slate-200 p-1",
                summary { class: "cursor-pointer text-slate-600", "rc 0" }
                pre { class: "whitespace-pre-wrap bg-slate-50 p-2 font-mono text-[11px]", "{result.stdout}{result.stderr}" }
            }
        },
    }
}
