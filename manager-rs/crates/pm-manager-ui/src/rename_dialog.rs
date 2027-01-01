//! 이름 바꾸기 창: task, 세션과 모듈, 티켓 번호, 프리픽스. 미리보기를 본 뒤에만 바꾼다.
//!
//! 미리보기의 글과 실행할 낱말은 엔진이 준다. 칸을 고치면 앞의 미리보기를 지워 [바꾸기] 가 꺼진다. 새 프리픽스가 생기는 때의 `--user-ack` 도
//! 엔진이 준 낱말에 들어 있고, 그 글을 보고 [바꾸기] 를 누르는 것이 사용자의 확인이다.

use crate::fix_panel::FixPanel;
use crate::icons::X;
use dioxus::prelude::*;
use pm_manager_model::{rename_argv, trim_input, Preview, RenameTarget};

const FIELD: &str = "w-56 rounded border border-slate-200 px-1 font-mono text-[11px] disabled:bg-slate-50";
/// 고르는 칸의 프리픽스 값.
const BY_PREFIX: &str = "prefix";

#[component]
pub fn RenameDialog(target: RenameTarget, on_close: EventHandler<()>, on_task_renamed: EventHandler<String>) -> Element {
    let mut by_prefix = use_signal(|| false);
    let mut old = use_signal(|| match &target {
        RenameTarget::Task { name } | RenameTarget::Session { name, .. } => name.clone(),
        RenameTarget::Tickets { .. } => String::new(),
    });
    let mut new = use_signal(|| old.peek().clone());
    let mut locked = use_signal(|| false);
    let argv = rename_argv(&target, by_prefix(), &old(), &new());
    let on_done = use_callback({
        let target = target.clone();
        move |_: Preview| {
            let typed = trim_input(&new.peek()).to_string();
            if !matches!(target, RenameTarget::Tickets { .. }) {
                old.set(typed.clone());
            }
            if matches!(target, RenameTarget::Task { .. }) {
                on_task_renamed.call(typed);
            }
        }
    });

    let (title, noun) = match &target {
        RenameTarget::Task { .. } => ("task 이름 바꾸기", "이름"),
        RenameTarget::Session { .. } => ("세션 이름 바꾸기", "이름"),
        RenameTarget::Tickets { .. } if by_prefix() => ("티켓 번호와 프리픽스 바꾸기", "프리픽스"),
        RenameTarget::Tickets { .. } => ("티켓 번호와 프리픽스 바꾸기", "번호"),
    };
    let prefix = match &target {
        RenameTarget::Tickets { prefix } => Some(prefix.clone().unwrap_or_default()),
        _ => None,
    };
    let fixed = prefix.is_none();
    let hint = if noun == "번호" { "T-0012 또는 T-0012..T-0020" } else { "" };
    rsx! {
        div { "data-testid": "rename-dialog", role: "dialog",
              class: "absolute inset-8 z-10 space-y-2 overflow-auto rounded border border-slate-300 bg-white p-3 shadow-lg",
            div { class: "flex items-center gap-2",
                h2 { class: "font-medium", "{title}" }
                button { r#type: "button", "data-testid": "rename-close", "aria-label": "이름 바꾸기 닫기", disabled: locked(),
                         class: "ml-auto rounded p-1 hover:bg-slate-100 disabled:opacity-40", onclick: move |_| on_close.call(()), X { size: 14 } }
            }
            if let Some(prefix) = prefix {
                div { class: "flex items-center gap-2",
                    span { class: "text-slate-500", "바꿀 것" }
                    select { "data-testid": "rename-kind", "aria-label": "바꿀 것", disabled: locked(), class: "rounded border border-slate-200 px-1",
                             onchange: move |event: FormEvent| {
                                 let chosen = event.value() == BY_PREFIX;
                                 by_prefix.set(chosen);
                                 old.set(if chosen { prefix.clone() } else { String::new() });
                                 new.set(String::new());
                             },
                        option { value: "number", "티켓 번호" }
                        option { value: BY_PREFIX, "프리픽스" }
                    }
                }
            }
            FixPanel { name: "rename", argv, verb: "바꾸기", on_busy: move |busy| locked.set(busy), on_done,
                label { class: "flex items-center gap-1 text-slate-500", "지금 {noun}"
                    input { "data-testid": "rename-old", value: "{old}", placeholder: hint, disabled: locked() || fixed, class: FIELD,
                            oninput: move |event: FormEvent| old.set(event.value()) }
                }
                label { class: "flex items-center gap-1 text-slate-500", "새 {noun}"
                    input { "data-testid": "rename-new", value: "{new}", disabled: locked(), class: FIELD,
                            oninput: move |event: FormEvent| new.set(event.value()) }
                }
            }
        }
    }
}
