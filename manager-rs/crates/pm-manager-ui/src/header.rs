//! 가운데 칸 머리글 (`Header.tsx`) — 고른 프로젝트의 이름·판·받는 곳의 최신 판·task·슬롯 요약.

use dioxus::prelude::*;
use pm_manager_model::{header_latest, slot_summary, CheckEntry, Entry};

#[component]
pub fn Header(name: String, entry: Option<Entry>, check: Option<CheckEntry>) -> Element {
    let latest = header_latest(check.as_ref());
    let document = entry.and_then(|last| last.status);
    let engine_rev = document.as_ref().map(|document| document.engine_rev.clone());
    let task_line = match document.as_ref().map(|document| &document.tasks) {
        Some(tasks) if !tasks.is_empty() => {
            format!("task {}", tasks.iter().map(|task| task.name.as_str()).collect::<Vec<_>>().join(" · "))
        }
        _ => "task 없음".to_string(),
    };
    let summary = document.as_ref().filter(|document| !document.slots.is_empty())
        .map(|document| slot_summary(&document.slots));
    rsx! {
        header { class: "flex items-baseline gap-3 border-b border-slate-200 px-4 py-2",
            h1 { class: "text-[15px] font-medium", "{name}" }
            span { class: "font-mono text-slate-600", {engine_rev.unwrap_or_else(|| "알 수 없음".to_string())} }
            if let Some(latest) = latest {
                span { "data-testid": "header-latest", class: "font-mono text-[11px] text-slate-500", "{latest}" }
            }
            span { class: "text-slate-500", "{task_line}" }
            if let Some(summary) = summary {
                span { class: "text-slate-500", "{summary}" }
            }
        }
    }
}
