//! 현황 탭 맨 위의 절: 내가 할 것, 진행 중인 일, 시작하지 않은 일.
//!
//! 글과 차례는 엔진이 정한 그대로다. 여기서 하는 일은 여는 명령의 복사, 티켓의 상세 열기, 펼치기뿐이다.

use crate::focus;
use crate::session_table::{use_copy, CopyResult};
use crate::ticket_table::LINK;
use dioxus::prelude::*;
use pm_manager_model::{SessionsEntry, StepState, Turn, WorkLine};

const HEAD: &str = "font-medium";
const QUIET: &str = "break-words text-slate-500";
const BUTTON: &str = "shrink-0 rounded border border-slate-200 px-2 py-0.5";
/// 세 덩어리가 줄마다 같은 너비로 시작하고, 자리가 모자라면 아래로 내려간다.
const LINE: &str = "flex flex-wrap items-baseline gap-x-4 gap-y-0.5 py-1";
const TITLE_BOX: &str = "flex min-w-0 max-w-full grow basis-48 items-baseline gap-2";
const STEPS_BOX: &str = "flex min-w-0 max-w-full grow basis-80 flex-wrap items-baseline gap-x-1.5";
const NOW_BOX: &str = "min-w-0 max-w-full grow basis-64 break-words";

/// 현황 탭 맨 위의 절. 번호를 누르면 `opened` 에 넣는다.
#[component]
pub fn ProgressSection(entry: SessionsEntry, mut opened: Signal<Option<String>>) -> Element {
    let (copied, copy) = use_copy();
    // 티켓의 창을 닫으면 누르던 번호로 돌아온다.
    let mut pressed = use_hook(|| CopyValue::new(None::<String>));
    use_effect(move || {
        if opened().is_none() {
            if let Some(id) = pressed.write().take() {
                focus(&id);
            }
        }
    });
    let on_open = use_callback(move |(testid, id): (String, String)| {
        pressed.set(Some(testid));
        opened.set(Some(id));
    });
    let failed = entry.error.as_ref().map(|error| {
        rsx! {
            p { "data-testid": "progress-error", role: "alert", class: "break-words text-red-600",
                "일의 진행과 세션을 읽지 못했다. {error.message}" }
        }
    });
    let Some(progress) = entry.document.as_ref().map(|document| &document.progress) else {
        return rsx! {
            section { "data-testid": "progress",
                if entry.error.is_some() { {failed} } else { p { class: QUIET, "일의 진행을 읽는 중" } }
            }
        };
    };
    let (begun, waiting) = progress.split();
    let several = progress.several_tasks();
    let todo_head = if progress.todo.is_empty() { "내가 할 것 없음".to_string() } else { format!("내가 할 것 {}", progress.todo.len()) };
    // 진행 중인 일이 없으면 시작하지 않은 일을 펼쳐 둔다.
    let unfolded = begun.is_empty();
    rsx! {
        section { "data-testid": "progress", class: "space-y-3",
            {failed}
            div {
                h2 { "data-testid": "todo-head", role: "status", class: HEAD, "{todo_head}" }
                if !progress.todo.is_empty() {
                    ul { class: "divide-y divide-slate-100",
                        for todo in progress.todo.iter().cloned() {
                            li { key: "{todo.session}", "data-testid": "todo-{todo.session}", class: "py-1",
                                div { class: "flex flex-wrap items-baseline gap-x-4 gap-y-0.5",
                                    span { class: "min-w-0 max-w-full basis-56 truncate font-medium", title: "{todo.title}", "{todo.title}" }
                                    span { class: "min-w-0 max-w-full grow basis-96 break-words", "{todo.text}" }
                                    if let Some(command) = todo.command.clone() {
                                        button { r#type: "button", "data-testid": "todo-copy-{todo.session}", class: BUTTON,
                                                 onclick: move |_| copy.call((todo.session, command.clone())), "여는 명령 복사" }
                                    }
                                }
                                CopyResult { copied: copied().filter(|(id, _)| *id == todo.session).map(|(_, done)| done), command: todo.command.clone(),
                                             testid: "todo-command-{todo.session}" }
                            }
                        }
                    }
                }
                if !progress.notes.is_empty() {
                    div { "data-testid": "progress-notes",
                        for note in progress.notes.iter() {
                            p { key: "{note}", class: QUIET, "{note}" }
                        }
                    }
                }
            }
            div {
                if begun.is_empty() {
                    h2 { class: HEAD, "진행 중인 일 없음" }
                    if waiting.is_empty() {
                        p { class: QUIET, "PM 창에서 할 일을 말하면 여기에 보인다" }
                    }
                } else {
                    h2 { class: HEAD, "진행 중인 일 {begun.len()}" }
                    ul { class: "divide-y divide-slate-100",
                        for work in begun.into_iter().cloned() {
                            WorkItem { key: "{work.task} {work.id}", work, several, on_open }
                        }
                    }
                }
            }
            if !waiting.is_empty() {
                details { "data-testid": "works-waiting", open: unfolded,
                    summary { class: "cursor-pointer font-medium", h2 { class: "inline", "시작하지 않은 일 {waiting.len()}" } }
                    ul { class: "divide-y divide-slate-100",
                        for work in waiting.into_iter().cloned() {
                            li { key: "{work.task} {work.id}", "data-testid": "work-{work.id}", class: "py-1", WorkTitle { work: work.clone(), several, on_open } }
                        }
                    }
                }
            }
        }
    }
}

/// 번호. 누르면 그 티켓의 상세가 열린다. `place` 는 줄의 번호인지 펼친 목록의 번호인지다.
#[component]
fn TicketNumber(id: String, place: &'static str, on_open: Callback<(String, String)>) -> Element {
    let testid = format!("{place}-{id}");
    rsx! {
        button { r#type: "button", "data-testid": "{testid}", class: "shrink-0 {LINK}",
                 onclick: {
                     let id = id.clone();
                     move |_| on_open.call((testid.clone(), id.clone()))
                 },
                 "{id}" }
    }
}

/// 제목과 첫 티켓의 번호. 티켓이 둘 이상이면 제목을 눌러 티켓마다의 줄을 펼친다.
#[component]
fn WorkTitle(work: WorkLine, several: bool, on_open: Callback<(String, String)>) -> Element {
    let task = several.then(|| work.task.clone());
    let title = rsx! {
        if let Some(task) = task { span { class: "shrink-0 text-slate-500", "{task}" } }
        span { class: "min-w-0 truncate", title: "{work.title}", "{work.title}" }
    };
    let first = work.tickets.first().map(|ticket| ticket.id.clone());
    if work.tickets.len() < 2 {
        return rsx! {
            div { class: TITLE_BOX,
                {title}
                if let Some(id) = first { TicketNumber { id, place: "work-open", on_open } }
            }
        };
    }
    rsx! {
        div { class: TITLE_BOX,
            details { class: "min-w-0 max-w-full", "data-testid": "work-tickets-{work.id}",
                summary { class: "max-w-full cursor-pointer truncate", title: "{work.title}",
                    if several { span { class: "text-slate-500", "{work.task} " } }
                    "{work.title}"
                }
                ul { class: "pl-4",
                    for ticket in work.tickets.iter() {
                        li { key: "{ticket.id}", class: "flex flex-wrap items-baseline gap-x-2",
                            TicketNumber { id: ticket.id.clone(), place: "work-ticket", on_open }
                            span { class: "min-w-0 break-words", "{ticket.title}" }
                            span { class: "shrink-0 text-slate-500", "{ticket.text}" }
                        }
                    }
                }
            }
            if let Some(id) = first { TicketNumber { id, place: "work-open", on_open } }
        }
    }
}

/// 진행 중인 일 한 줄: 제목, 단계, 지금 누구 차례인지.
#[component]
fn WorkItem(work: WorkLine, several: bool, on_open: Callback<(String, String)>) -> Element {
    let tone = match work.turn {
        // 빨간색은 사용자가 할 일에만 쓴다.
        Turn::User => "font-medium text-red-700",
        Turn::Stuck => "font-medium text-amber-800",
        Turn::Working => "text-slate-600",
        Turn::Pm => "text-slate-800",
    };
    let steps = work.steps.clone();
    rsx! {
        li { "data-testid": "work-{work.id}", class: LINE,
            WorkTitle { work: work.clone(), several, on_open }
            if steps.is_empty() {
                // 단계가 없는 일도 차례의 글이 같은 자리에서 시작한다.
                div { class: STEPS_BOX }
            } else {
                ol { class: STEPS_BOX,
                    for (at, step) in steps.into_iter().enumerate() {
                        li { key: "{at}", class: "flex shrink-0 items-baseline gap-x-1.5", aria_current: (step.state == StepState::Now).then_some("step"),
                            if at > 0 { span { aria_hidden: "true", class: "text-slate-500", "›" } }
                            span { class: step_class(step.state), "{step.text}" }
                        }
                    }
                }
            }
            span { class: "{NOW_BOX} {tone}", "{work.now}" }
        }
    }
}

fn step_class(state: StepState) -> &'static str {
    match state {
        StepState::Now => "rounded border border-slate-500 px-1.5 font-medium",
        StepState::Done => "text-slate-600",
        StepState::Later | StepState::None => "text-slate-500",
    }
}
