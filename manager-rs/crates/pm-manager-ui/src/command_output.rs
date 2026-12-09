//! 사본 명령 하나의 산출 (`CommandOutput.tsx`) — rc≠0 이면 표준 오류 원문이 빨간 칸으로 그대로 보이고, rc 0 이면
//! 표준 출력이 접힌 채 붙는다. 줄을 지우거나 요약하지 않는다(엔진의 거부 문구가 화면의 답이다).

use crate::run::Outcome;
use dioxus::prelude::*;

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
