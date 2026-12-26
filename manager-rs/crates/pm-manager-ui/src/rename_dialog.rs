//! 이름 바꾸기 창: task, 세션과 모듈, 티켓 번호, 접두. 미리보기를 본 뒤에만 바꾼다.
//!
//! 미리보기의 글과 실행할 낱말은 엔진이 준다. 칸을 고치면 앞의 미리보기를 지워 [바꾸기] 가 꺼진다. 새 접두가 생기는 때의 `--user-ack` 도
//! 엔진이 준 낱말에 들어 있고, 그 글을 보고 [바꾸기] 를 누르는 것이 사용자의 확인이다.

use crate::command_output::CommandOutput;
use crate::icons::X;
use crate::run::{use_project_run, Outcome};
use crate::{call_and_reread, error_detail};
use dioxus::prelude::*;
use pm_manager_model::{rename_argv, renamed_text, trim_input, RenamePreview, RenameTarget};

const FIELD: &str = "w-56 rounded border border-slate-200 px-1 font-mono text-[11px] disabled:bg-slate-50";
const BUTTON: &str = "rounded border border-slate-200 px-2 py-0.5 disabled:opacity-40";
/// 고르는 칸의 접두 값.
const BY_PREFIX: &str = "prefix";

/// 바꾸기 한 번의 결과와 그때의 짝.
#[derive(Clone, PartialEq)]
struct Applied {
    outcome: Outcome,
    changes: Vec<(String, String)>,
}

#[component]
pub fn RenameDialog(target: RenameTarget, on_close: EventHandler<()>, on_task_renamed: EventHandler<String>) -> Element {
    let run = use_project_run();
    let mut by_prefix = use_signal(|| false);
    let mut old = use_signal(|| match &target {
        RenameTarget::Task { name } | RenameTarget::Session { name, .. } => name.clone(),
        RenameTarget::Tickets { .. } => String::new(),
    });
    let mut new = use_signal(|| old.peek().clone());
    let mut preview = use_signal(|| None::<RenamePreview>);
    let mut refused = use_signal(|| None::<String>);
    let mut applied = use_signal(|| None::<Applied>);
    let mut checking = use_signal(|| false);
    let mut applying = use_signal(|| false);

    let mut forget = move || {
        preview.set(None);
        refused.set(None);
        applied.set(None);
    };
    let locked = checking() || applying();
    let argv = rename_argv(&target, by_prefix(), &old(), &new());
    let look = use_callback({
        let run = run.clone();
        move |argv: Vec<String>| {
            let run = run.clone();
            forget();
            checking.set(true);
            spawn(async move {
                match (run.sessions.0.rename_preview)(run.path.clone(), argv).await {
                    Ok(answer) => preview.set(Some(answer)),
                    Err(error) => refused.set(Some(error_detail(&error))),
                }
                checking.set(false);
            });
        }
    });
    let ask = {
        let argv = argv.clone();
        move || {
            if let Some(argv) = argv.clone().filter(|_| !locked) {
                look.call(argv);
            }
        }
    };
    let apply = use_callback({
        let target = target.clone();
        move |shown: RenamePreview| {
            let target = target.clone();
            applying.set(true);
            let reread = run.path.clone();
            let reply = call_and_reread(run.runner.run(run.path.clone(), shown.argv), run.on_changed, move |_| Some(reread));
            spawn(async move {
                let outcome = reply.await.expect("이름 바꾸기 작업은 답을 보낸다");
                preview.set(None);
                if matches!(&outcome, Ok(done) if done.rc == 0) {
                    let typed = trim_input(&new.peek()).to_string();
                    if !matches!(target, RenameTarget::Tickets { .. }) {
                        old.set(typed.clone());
                    }
                    if matches!(target, RenameTarget::Task { .. }) {
                        on_task_renamed.call(typed);
                    }
                }
                applied.set(Some(Applied { outcome, changes: shown.changes }));
                applying.set(false);
            });
        }
    });

    let (title, noun) = match &target {
        RenameTarget::Task { .. } => ("task 이름 바꾸기", "이름"),
        RenameTarget::Session { .. } => ("세션 이름 바꾸기", "이름"),
        RenameTarget::Tickets { .. } if by_prefix() => ("티켓 번호와 접두 바꾸기", "접두"),
        RenameTarget::Tickets { .. } => ("티켓 번호와 접두 바꾸기", "번호"),
    };
    let prefix = match &target {
        RenameTarget::Tickets { prefix } => Some(prefix.clone().unwrap_or_default()),
        _ => None,
    };
    let fixed = prefix.is_none();
    let hint = if noun == "번호" { "T-0012 또는 T-0012..T-0020" } else { "" };
    let ready = preview().filter(|shown| !shown.changes.is_empty() && !locked);
    let enter = move |event: KeyboardEvent, ask: &dyn Fn()| {
        if event.key() == Key::Enter {
            ask();
        }
    };
    rsx! {
        div { "data-testid": "rename-dialog", role: "dialog",
              class: "absolute inset-8 z-10 space-y-2 overflow-auto rounded border border-slate-300 bg-white p-3 shadow-lg",
            div { class: "flex items-center gap-2",
                h2 { class: "font-medium", "{title}" }
                button { r#type: "button", "data-testid": "rename-close", "aria-label": "이름 바꾸기 닫기", disabled: applying(),
                         class: "ml-auto rounded p-1 hover:bg-slate-100 disabled:opacity-40", onclick: move |_| on_close.call(()), X { size: 14 } }
            }
            if let Some(prefix) = prefix {
                div { class: "flex items-center gap-2",
                    span { class: "text-slate-500", "바꿀 것" }
                    select { "data-testid": "rename-kind", "aria-label": "바꿀 것", disabled: locked, class: "rounded border border-slate-200 px-1",
                             onchange: move |event: FormEvent| {
                                 let chosen = event.value() == BY_PREFIX;
                                 by_prefix.set(chosen);
                                 old.set(if chosen { prefix.clone() } else { String::new() });
                                 new.set(String::new());
                                 forget();
                             },
                        option { value: "number", "티켓 번호" }
                        option { value: BY_PREFIX, "접두" }
                    }
                }
            }
            div { class: "flex flex-wrap items-center gap-2",
                label { class: "flex items-center gap-1 text-slate-500", "지금 {noun}"
                    input { "data-testid": "rename-old", value: "{old}", placeholder: hint, disabled: locked || fixed, class: FIELD,
                            oninput: move |event: FormEvent| {
                                old.set(event.value());
                                forget();
                            },
                            onkeydown: {
                                let ask = ask.clone();
                                move |event: KeyboardEvent| enter(event, &ask)
                            } }
                }
                label { class: "flex items-center gap-1 text-slate-500", "새 {noun}"
                    input { "data-testid": "rename-new", value: "{new}", disabled: locked, class: FIELD,
                            oninput: move |event: FormEvent| {
                                new.set(event.value());
                                forget();
                            },
                            onkeydown: {
                                let ask = ask.clone();
                                move |event: KeyboardEvent| enter(event, &ask)
                            } }
                }
                button { r#type: "button", "data-testid": "rename-preview", disabled: locked || argv.is_none(), class: BUTTON,
                         onclick: move |_| ask(), "미리 보기" }
            }
            if let Some(shown) = preview() {
                pre { "data-testid": "rename-lines", class: "whitespace-pre-wrap bg-slate-50 p-2 font-mono text-[11px]", {shown.lines.join("\n")} }
            }
            if let Some(text) = refused() {
                pre { "data-testid": "rename-refused", role: "alert", class: "whitespace-pre-wrap font-mono text-[11px] text-red-700", "{text}" }
            }
            div { class: "flex items-center gap-2",
                button { r#type: "button", "data-testid": "rename-apply", disabled: ready.is_none(),
                         class: "rounded border border-slate-800 px-2 py-0.5 disabled:opacity-40",
                         onclick: move |_| {
                             if let Some(shown) = ready.clone() {
                                 apply.call(shown);
                             }
                         },
                         "바꾸기" }
                if applying() {
                    span { class: "text-[11px] text-slate-500", "바꾸는 중. 도는 제출이 있으면 끝나기를 기다린다" }
                }
            }
            if let Some(Applied { outcome, changes }) = applied() {
                div { "data-testid": "rename-done", class: "space-y-1",
                    if matches!(&outcome, Ok(done) if done.rc == 0) {
                        p { {renamed_text(&changes)} }
                    }
                    CommandOutput { outcome: Some(outcome) }
                }
            }
        }
    }
}
