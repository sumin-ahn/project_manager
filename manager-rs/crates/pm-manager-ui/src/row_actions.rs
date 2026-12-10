//! 현황 탭의 동작 (`StatusRowActions.tsx`) — 슬롯 표 머리의 [대여](repo 단위) · 슬롯 행의 [반납]·[강제 닫기]·[새로고침] ·
//! task 행의 [prefix]·[종료] · task 탭의 [대여] · 열린 todo 줄마다 [완료]와 [등록].
//!
//! 가부는 상태 판정표(`status-dots.json`)의 첫 일치가 그대로 낸다. 화면이 다시 재지 않는다.

use crate::command_output::CommandOutput;
use crate::confirm_dialog::ConfirmDialog;
use crate::run::{use_command, use_project_run};
use dioxus::prelude::*;
use pm_manager_model::{force_close_note, row_dot, slot_disabled_reason, task_disabled_reason, todo_line, trim_input,
                       RowAction, SlotRow, TaskRow};

const BUTTON: &str = "rounded border border-slate-200 px-2 py-0.5 disabled:opacity-40";
const FIELD: &str = "w-24 rounded border border-slate-200 px-1 font-mono text-[11px]";
const SELECT: &str = "rounded border border-slate-200 px-1 text-[11px]";

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| part.to_string()).collect()
}

#[component]
fn Reason(reason: Option<String>) -> Element {
    match reason {
        None => rsx! {},
        Some(reason) => rsx! { span { "data-testid": "row-reason", class: "text-[11px] text-slate-500", "{reason}" } },
    }
}

/// 대여·반납이 함께 쓰는 task 고르기 — 목록은 그 사본의 가벼운 절 값이다.
#[component]
fn TaskSelect(label: String, on_change: EventHandler<String>) -> Element {
    let run = use_project_run();
    let tasks = run.status.map(|document| document.tasks).unwrap_or_default();
    rsx! {
        select { "aria-label": "{label}", class: SELECT, onchange: move |event: FormEvent| on_change.call(event.value()),
            option { value: "", "task 선택" }
            for task in tasks {
                option { key: "{task.name}", value: "{task.name}", "{task.name}" }
            }
        }
    }
}

#[component]
fn RepoSelect(label: String, on_change: EventHandler<String>) -> Element {
    let run = use_project_run();
    let repos = run.status.map(|document| document.repos).unwrap_or_default();
    rsx! {
        select { "aria-label": "{label}", class: SELECT, onchange: move |event: FormEvent| on_change.call(event.value()),
            option { value: "", "repo 선택" }
            for row in repos {
                option { key: "{row.repo}", value: "{row.repo}", "{row.repo}" }
            }
        }
    }
}

/// 슬롯 표 머리의 [대여] — repo 하나와 task 하나를 골라 `alloc <repo> --task <task>` 한 줄을 부른다.
#[component]
pub fn SlotTableAllocate() -> Element {
    let command = use_command();
    let mut repo = use_signal(String::new);
    let mut task = use_signal(String::new);
    let disabled = (command.busy)() || repo().is_empty() || task().is_empty();
    rsx! {
        span { class: "inline-flex flex-col gap-1",
            span { class: "flex items-center gap-1",
                RepoSelect { label: "대여할 repo", on_change: move |value| repo.set(value) }
                TaskSelect { label: "대여 task", on_change: move |value| task.set(value) }
                button { r#type: "button", "data-testid": "alloc", disabled, class: BUTTON,
                         onclick: move |_| command.call(vec!["alloc".to_string(), repo(), "--task".to_string(), task()]),
                         "대여" }
            }
            CommandOutput { outcome: (command.outcome)() }
        }
    }
}

/// 그 task 명의로 슬롯을 하나 더 대여하는 자리 — task 가 정해져 있어 repo 만 고른다.
#[component]
pub fn TaskSlotAllocate(task: String) -> Element {
    let command = use_command();
    let mut repo = use_signal(String::new);
    let disabled = (command.busy)() || repo().is_empty();
    let name = task.clone();
    rsx! {
        span { class: "inline-flex flex-col gap-1",
            span { class: "flex items-center gap-1",
                RepoSelect { label: "{task} 에 대여할 repo", on_change: move |value| repo.set(value) }
                button { r#type: "button", "data-testid": "task-alloc-{task}", disabled, class: BUTTON,
                         onclick: move |_| command.call(vec!["alloc".to_string(), repo(), "--task".to_string(), name.clone()]),
                         "대여" }
            }
            CommandOutput { outcome: (command.outcome)() }
        }
    }
}

/// 변경 동작이 없는 행(readonly) — 다시 읽기만 한다.
#[component]
fn RefreshOnly(slot: String) -> Element {
    let run = use_project_run();
    rsx! {
        button { r#type: "button", "data-testid": "refresh-{slot}", class: BUTTON,
                 onclick: move |_| run.on_changed.call(run.path.clone()), "새로고침" }
    }
}

#[component]
fn SlotActions(row: SlotRow) -> Element {
    let verdict = row_dot(&row);
    let command = use_command();
    let mut closing = use_signal(|| false);
    let reason = slot_disabled_reason(&row, &verdict);
    if verdict.actions == RowAction::Refresh {
        return rsx! { RefreshOnly { slot: row.slot.clone() } };
    }
    let open = verdict.actions == RowAction::Change;
    let busy = (command.busy)();
    let release = argv(&["release", &row.slot]);
    let force = argv(&["release", &row.slot, "--force"]);
    rsx! {
        span { class: "inline-flex flex-col items-end gap-1",
            span { class: "flex items-center gap-1",
                Reason { reason: reason.clone() }
                button { r#type: "button", "data-testid": "release-{row.slot}", title: reason.clone().unwrap_or_default(),
                         disabled: !open || busy, class: BUTTON, onclick: move |_| command.call(release.clone()), "반납" }
                if !open {
                    button { r#type: "button", "data-testid": "force-close-{row.slot}", disabled: busy, class: BUTTON,
                             onclick: move |_| closing.set(true), "강제 닫기" }
                }
            }
            if closing() {
                ConfirmDialog {
                    title: "{row.slot} 의 열린 기록을 닫는다 — 계속?",
                    note: force_close_note(&row),
                    // 강제 닫기 명령에는 승인 값이 붙지 않는다 — 값 줄을 보이지 않는다.
                    value: None,
                    on_confirm: move |_| {
                        closing.set(false);
                        command.call(force.clone());
                    },
                    on_cancel: move |_| closing.set(false),
                }
            }
            CommandOutput { outcome: (command.outcome)() }
        }
    }
}

#[component]
fn TaskActions(row: TaskRow) -> Element {
    let verdict = row_dot(&row);
    let command = use_command();
    let mut prefix = use_signal(String::new);
    let mut asking = use_signal(|| false);
    let reason = task_disabled_reason(&row, &verdict);
    let frozen = verdict.actions != RowAction::Change;
    let value = trim_input(&prefix()).to_string();
    let busy = (command.busy)();
    let name = row.name.clone();
    let end = argv(&["task", "end", &row.name]);
    let confirmed = value.clone();
    rsx! {
        span { class: "inline-flex flex-col items-end gap-1",
            span { class: "flex items-center gap-1",
                Reason { reason: reason.clone() }
                input { "aria-label": "{row.name} prefix", value: "{prefix}", disabled: frozen, class: FIELD,
                        oninput: move |event: FormEvent| prefix.set(event.value()) }
                button { r#type: "button", "data-testid": "prefix-{row.name}", title: reason.clone().unwrap_or_default(),
                         disabled: frozen || busy || value.is_empty(), class: BUTTON, onclick: move |_| asking.set(true),
                         "prefix" }
                button { r#type: "button", "data-testid": "end-{row.name}", title: reason.clone().unwrap_or_default(),
                         disabled: frozen || busy, class: BUTTON, onclick: move |_| command.call(end.clone()), "종료" }
            }
            if asking() {
                ConfirmDialog {
                    title: "task {row.name} 의 prefix 를 {value} 로 —  승인?",
                    note: "엔진은 새 prefix 신설에 사용자 승인을 요구한다. 승인은 이 값에만 연결된다.",
                    value: Some(value.clone()),
                    on_confirm: move |ack: Option<String>| {
                        asking.set(false);
                        let ack = ack.expect("prefix 확인 대화는 승인 값을 돌려준다");
                        // `ack` 는 대화가 돌려준 값이다 — 이 자리에서 만들어 붙이는 글이 아니다.
                        command.call(vec!["task".to_string(), "prefix".to_string(), name.clone(), confirmed.clone(),
                                          "--user-ack".to_string(), ack]);
                    },
                    on_cancel: move |_| asking.set(false),
                }
            }
            CommandOutput { outcome: (command.outcome)() }
        }
    }
}

/// task 가 지금 무엇을 하는 중인지 — 열린 todo 목록과 줄마다 [완료], 한 줄 등록.
/// 등록은 아이들 규칙을 타지 않는다(작업 중인 task 에 얹는 항목이라 막으면 일하는 동안 적을 수 없다).
#[component]
pub fn TaskTodoList(row: TaskRow) -> Element {
    let run = use_project_run();
    let command = use_command();
    let mut draft = use_signal(String::new);
    let value = trim_input(&draft()).to_string();
    let busy = (command.busy)();
    let name = row.name.clone();
    let mut add = {
        let name = name.clone();
        let value = value.clone();
        move || {
            command.call(vec!["task".to_string(), "todo".to_string(), "add".to_string(), name.clone(), value.clone()]);
            draft.set(String::new());
        }
    };
    let mut add_on_enter = add.clone();
    let entered = value.clone();
    rsx! {
        section { class: "space-y-1",
            h2 { class: "font-medium", "열린 todo" }
            if row.todos.is_empty() {
                p { class: "text-slate-500", "적어 둔 할 일이 없습니다 — 이 상태에서 파일을 고치면 쓰기 판정이 경고를 붙입니다." }
            } else {
                ul { "data-testid": "todos-{row.name}", class: "divide-y divide-slate-100 border-y border-slate-100",
                    for todo in row.todos.iter().cloned() {
                        li { key: "{todo.id}", class: "flex items-baseline justify-between gap-3 py-1.5",
                            span { {todo_line(&todo, run.now)} }
                            button { r#type: "button", "data-testid": "todo-done-{row.name}-{todo.id}", disabled: busy,
                                     class: "{BUTTON} shrink-0",
                                     onclick: {
                                         let done = vec!["task".to_string(), "todo".to_string(), "done".to_string(),
                                                         name.clone(), todo.id.to_string()];
                                         move |_| command.call(done.clone())
                                     },
                                     "완료" }
                        }
                    }
                }
            }
            div { class: "mt-2 flex items-center gap-1",
                input { "aria-label": "{row.name} todo", value: "{draft}", placeholder: "지금 하는 일 한 줄",
                        class: "flex-1 rounded border border-slate-200 px-2 py-0.5",
                        oninput: move |event: FormEvent| draft.set(event.value()),
                        onkeydown: move |event: KeyboardEvent| {
                            if event.key() == Key::Enter && !entered.is_empty() {
                                add_on_enter();
                            }
                        } }
                button { r#type: "button", "data-testid": "todo-add-{row.name}", disabled: busy || value.is_empty(), class: BUTTON,
                         onclick: move |_| add(), "등록" }
            }
            CommandOutput { outcome: (command.outcome)() }
        }
    }
}

/// 행 하나의 동작 자리 (`StatusRowActions` 의 기본 내보내기) — 슬롯 행과 task 행.
#[component]
pub fn SlotRowActions(row: SlotRow) -> Element {
    rsx! { span { "data-testid": "row-actions", class: "inline-block", SlotActions { row } } }
}

#[component]
pub fn TaskRowActions(row: TaskRow) -> Element {
    rsx! { span { "data-testid": "row-actions", class: "inline-block", TaskActions { row } } }
}
