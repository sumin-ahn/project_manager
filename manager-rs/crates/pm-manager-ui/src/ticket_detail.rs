//! 티켓 하나의 창: 다섯 칸의 고치기, 이어진 티켓, 본문, 적은 곳.
//!
//! 저절로 다시 읽지 않는다(고치는 중인 칸을 덮지 않는다). 번호가 바뀌거나 고친 뒤에만 읽는다.

use crate::{error_detail, focus};
use crate::fix_panel::FixPanel;
use crate::icons::X;
use crate::run::use_project_run;
use crate::ticket_table::{FIELD, LINK};
use dioxus::prelude::*;
use pm_manager_model::{edit_argv, ticket_form, Mention, TicketDocument, TicketForm, TicketLink};

const LABEL: &str = "flex min-w-0 items-center gap-1 whitespace-nowrap text-slate-500";
const BUTTON: &str = "rounded border border-slate-200 px-2 py-0.5 disabled:opacity-40";

/// 번호 하나의 마지막 답.
#[derive(Clone, PartialEq)]
struct Read {
    id: String,
    document: Option<TicketDocument>,
    error: Option<String>,
}

/// 티켓 하나의 창. 번호가 바뀌면 새로 읽는다. 지나온 번호를 쌓아 [뒤로] 로 돌아간다.
#[component]
pub fn TicketDetail(id: String, tasks: Vec<String>, on_open: EventHandler<String>, on_close: EventHandler<()>) -> Element {
    let run = use_project_run();
    let mut form = use_signal(TicketForm::default);
    let mut read = use_signal(|| None::<Read>);
    // 적은 곳은 펼칠 때 읽는다. 답이 오기 전에는 안쪽이 None 이다.
    let mut links = use_signal(|| None::<Option<Result<TicketDocument, String>>>);
    let mut passed = use_signal(Vec::<String>::new);
    let mut busy = use_signal(|| false);
    // 답을 기다리는 사이 다른 번호로 갔는지 본다.
    let mut wanted = use_hook(|| CopyValue::new(String::new()));
    wanted.set(id.clone());

    let load = use_callback({
        let run = run.clone();
        move |id: String| {
            let reply = (run.home.0.ticket)(run.path.clone(), id.clone(), false);
            links.set(None);
            spawn(async move {
                let reply = reply.await;
                if *wanted.peek() != id {
                    return;
                }
                let before = read.peek().as_ref().filter(|last| last.id == id).and_then(|last| last.document.clone());
                let next = match reply {
                    Ok(document) => {
                        form.set(ticket_form(&document.row));
                        Read { id, document: Some(document), error: None }
                    }
                    Err(error) => Read { id, document: before, error: Some(error_detail(&error)) },
                };
                read.set(Some(next));
            });
        }
    });
    use_effect(use_reactive!(|id| {
        focus("ticket-detail");
        load.call(id);
    }));
    let look_for = use_callback({
        let run = run.clone();
        move |id: String| {
            let reply = (run.home.0.ticket)(run.path.clone(), id.clone(), true);
            links.set(Some(None));
            spawn(async move {
                let reply = reply.await;
                if *wanted.peek() == id {
                    links.set(Some(Some(reply.map_err(|error| error_detail(&error)))));
                }
            });
        }
    });

    let go = use_callback({
        let id = id.clone();
        move |to: String| {
            passed.write().push(id.clone());
            on_open.call(to);
        }
    });
    let now = read().filter(|last| last.id == id);
    let document = now.as_ref().and_then(|last| last.document.clone());
    let error = now.as_ref().and_then(|last| last.error.clone());
    let head = document.as_ref().map(|document| [&document.row.status, &document.row.task, &document.row.created].map(String::as_str).join("  "));
    rsx! {
        div { "data-testid": "ticket-detail", role: "dialog", "aria-label": "티켓 {id}", tabindex: "-1",
              class: "absolute inset-2 z-10 space-y-2 overflow-auto rounded border border-slate-300 bg-white p-3 shadow-lg outline-none sm:inset-8",
              onkeydown: move |event: KeyboardEvent| {
                  if event.key() == Key::Escape && !busy() {
                      on_close.call(());
                  }
              },
            div { class: "flex items-center gap-2",
                h2 { class: "font-mono font-medium", "{id}" }
                if let Some(head) = head {
                    span { "data-testid": "ticket-head", class: "whitespace-pre-wrap text-slate-500", "{head}" }
                }
                span { class: "ml-auto flex items-center gap-2",
                    if !passed.read().is_empty() {
                        button { r#type: "button", "data-testid": "ticket-back", disabled: busy(), class: BUTTON,
                                 onclick: move |_| {
                                     if let Some(back) = passed.write().pop() {
                                         on_open.call(back);
                                     }
                                 },
                                 "뒤로" }
                    }
                    button { r#type: "button", "data-testid": "ticket-close", "aria-label": "티켓 닫기", disabled: busy(),
                             class: "rounded p-1 hover:bg-slate-100 disabled:opacity-40", onclick: move |_| on_close.call(()), X { size: 14 } }
                }
            }
            if let Some(error) = error {
                pre { "data-testid": "ticket-error", role: "alert", class: "whitespace-pre-wrap break-words font-mono text-[11px] text-red-700", "{error}" }
            } else if document.is_none() {
                p { role: "status", class: "text-slate-500", "티켓을 읽는 중" }
            }
            if let Some(document) = &document {
                if !document.row.ended.is_empty() {
                    p { "data-testid": "ticket-ended", class: "break-words text-red-700", "버린 티켓이다: {document.row.ended}" }
                }
                Related { name: "이어받은 티켓", links: document.taken_by.clone(), busy: busy(), on_open: go }
            }
            if let Some(document) = now.as_ref().and_then(|last| last.document.as_ref()) {
                FixPanel {
                    // 번호마다 새것이다. 앞 티켓의 미리보기와 결과를 물려받지 않는다.
                    key: "{id}",
                    name: "ticket",
                    argv: edit_argv(&document.row, &form()),
                    verb: "고치기",
                    on_busy: move |now| busy.set(now),
                    on_done: {
                        let id = id.clone();
                        move |_| load.call(id.clone())
                    },
                    label { class: "{LABEL} w-full", "제목"
                        input { "data-testid": "ticket-title", value: "{form.read().title}", disabled: busy(), class: "{FIELD} flex-1",
                                oninput: move |event: FormEvent| form.write().title = event.value() }
                    }
                    label { class: LABEL, "task"
                        select { "data-testid": "ticket-task", disabled: busy(), class: FIELD, onchange: move |event: FormEvent| form.write().task = event.value(),
                            if !tasks.contains(&document.row.task) {
                                option { value: "{document.row.task}", selected: form.read().task == document.row.task,
                                         if document.row.task.is_empty() { "없음" } else { "{document.row.task}" } }
                            }
                            for name in tasks.iter() {
                                option { key: "{name}", value: "{name}", selected: form.read().task == *name, "{name}" }
                            }
                        }
                    }
                    label { class: LABEL, "먼저 끝낼 티켓"
                        input { "data-testid": "ticket-depends", value: "{form.read().depends}", placeholder: "쉼표로 나눈다", disabled: busy(),
                                class: "{FIELD} w-48 font-mono", oninput: move |event: FormEvent| form.write().depends = event.value() }
                    }
                    label { class: LABEL, "고칠 파일"
                        input { "data-testid": "ticket-touches", value: "{form.read().touches}", placeholder: "쉼표로 나눈다", disabled: busy(),
                                class: "{FIELD} w-64 font-mono", oninput: move |event: FormEvent| form.write().touches = event.value() }
                    }
                    label { class: LABEL, "태그"
                        input { "data-testid": "ticket-tags", value: "{form.read().tags}", placeholder: "쉼표로 나눈다", disabled: busy(),
                                class: "{FIELD} w-40", oninput: move |event: FormEvent| form.write().tags = event.value() }
                    }
                }
            }
            if let Some(document) = document {
                Related { name: "먼저 끝낼 티켓", links: document.waits_for.clone(), busy: busy(), on_open: go }
                Related { name: "이 티켓을 기다리는 티켓", links: document.waited_by.clone(), busy: busy(), on_open: go }
                if !document.cluster_members.is_empty() {
                    div { class: "flex flex-wrap items-baseline gap-2",
                        span { class: "text-slate-500", "묶음 {document.row.cluster}" }
                        for member in document.cluster_members.iter().filter(|member| **member != document.row.id) {
                            Number { key: "{member}", id: member.clone(), busy: busy(), on_open: go }
                        }
                    }
                }
                details {
                    summary { class: "cursor-pointer text-slate-600", "본문" }
                    pre { "data-testid": "ticket-body", class: "whitespace-pre-wrap break-words bg-slate-50 p-2 font-mono text-[11px]", "{document.body}" }
                }
                div { class: "space-y-1",
                    button { r#type: "button", "data-testid": "ticket-links", "aria-expanded": links().is_some(), disabled: links() == Some(None), class: BUTTON,
                             onclick: {
                                 let id = id.clone();
                                 move |_| if links().is_some() { links.set(None) } else { look_for.call(id.clone()) }
                             },
                             "이 티켓을 적은 곳" }
                    match links() {
                        None => rsx! {},
                        Some(None) => rsx! { p { role: "status", class: "text-slate-500", "읽는 중" } },
                        Some(Some(Err(text))) => rsx! { p { role: "alert", class: "whitespace-pre-wrap break-words text-red-700", "{text}" } },
                        Some(Some(Ok(found))) => rsx! {
                            Mentions { found: found.links_from.unwrap_or_default(), busy: busy(), on_open: go }
                            Related { name: "이 티켓이 적은 티켓", links: found.links_to.unwrap_or_default(), busy: busy(), on_open: go }
                        },
                    }
                }
            }
        }
    }
}

#[component]
fn Number(id: String, busy: bool, on_open: EventHandler<String>) -> Element {
    let to = id.clone();
    rsx! { button { r#type: "button", "data-testid": "go-{id}", disabled: busy, class: LINK, onclick: move |_| on_open.call(to.clone()), "{id}" } }
}

/// 이어진 티켓들. 없으면 그리지 않는다. 없는 티켓은 누를 수 없다.
#[component]
fn Related(name: &'static str, links: Vec<TicketLink>, busy: bool, on_open: EventHandler<String>) -> Element {
    if links.is_empty() {
        return rsx! {};
    }
    rsx! {
        div { class: "flex flex-wrap items-baseline gap-x-2",
            span { class: "w-36 shrink-0 text-slate-500", "{name}" }
            ul { class: "min-w-0 flex-1 basis-48",
                for link in links {
                    li { key: "{link.id}", class: "break-words",
                        if link.status.is_empty() {
                            span { class: "font-mono", "{link.id} (없는 티켓)" }
                        } else {
                            Number { id: link.id.clone(), busy, on_open }
                            " ({link.status}) {link.title}"
                        }
                    }
                }
            }
        }
    }
}

/// 그 티켓을 적은 파일들. 다른 티켓의 것이면 번호를 누를 수 있다.
#[component]
fn Mentions(found: Vec<Mention>, busy: bool, on_open: EventHandler<String>) -> Element {
    if found.is_empty() {
        return rsx! { p { class: "text-slate-500", "없다" } };
    }
    rsx! {
        ul { "data-testid": "ticket-mentions", class: "max-h-96 space-y-1 overflow-auto text-[11px]",
            for mention in found {
                li { key: "{mention.path}", class: "break-words",
                    if let Some(ticket) = mention.ticket.clone() {
                        Number { id: ticket, busy, on_open }
                        " "
                    }
                    span { class: "font-mono text-slate-500", "{mention.path}:{mention.line}" }
                    if mention.count > 1 {
                        span { class: "text-slate-500", " ({mention.count}곳)" }
                    }
                    " {mention.text}"
                }
            }
        }
    }
}
