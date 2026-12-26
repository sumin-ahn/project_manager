//! 색 점 하나 (`StatusDot.tsx`) — 문장으로 풀지 않고 점 + 짧은 배지로만 표현한다.

use dioxus::prelude::*;
use pm_manager_model::Dot;

fn color_class(dot: Dot) -> &'static str {
    match dot {
        Dot::Blue => "bg-sky-500",
        Dot::Gray => "bg-slate-300",
        Dot::Orange => "bg-amber-500",
        Dot::Red => "bg-red-500",
    }
}

#[component]
pub fn StatusDot(dot: Dot, label: String, testid: Option<String>) -> Element {
    rsx! {
        span { "data-testid": testid, "data-dot": dot.name(), title: "{label}", "aria-label": "{label}",
               class: "inline-block h-2 w-2 shrink-0 rounded-full {color_class(dot)}" }
    }
}
