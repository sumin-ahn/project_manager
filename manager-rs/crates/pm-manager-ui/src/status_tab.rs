//! 현황 탭 (`StatusTab.tsx`) — 일의 진행 · 보드 counts · 회귀/라이브 시험 · 티켓 · task 별 탭 · 세션 표 · 슬롯 표와 행 동작.

use crate::progress::ProgressSection;
use crate::rename_dialog::RenameDialog;
use crate::row_actions::{SlotRowActions, SlotTableAllocate, TaskRowActions, TaskSlotAllocate, TaskTodoList};
use crate::session_table::{use_sessions, SessionTable};
use crate::run::use_optional_project_run;
use crate::slot_remote::SlotRemote;
use crate::status_dot::StatusDot;
use crate::tabs::TabTrigger;
use crate::ticket_detail::TicketDetail;
use crate::ticket_table::TicketSection;
use dioxus::prelude::*;
use pm_manager_model::{board_counts_line, live_test_line, regression_line, row_dot, slot_holder_line, Entry, RenameTarget,
                       SessionsEntry, SlotRow, TaskRow};
use serde_json::{Map, Value};

/// 어느 task 에도 속하지 않는 세션(Reviewer)과 슬롯이 모이는 탭의 값.
const SHARED: &str = "__shared__";
const BUTTON: &str = "rounded border border-slate-200 px-2 py-0.5";

/// 기록 한 줄 + 접힌 원문 — 원문은 열어야 나오고, 접힌 채로는 한 줄만 자리를 쓴다.
#[component]
fn MachineRecord(name: &'static str, label: &'static str, line: String, record: Map<String, Value>) -> Element {
    let original = serde_json::to_string_pretty(&record).expect("기록 원문을 JSON 글로 만들지 못했다");
    rsx! {
        details { "data-testid": "record-{name}",
            summary { class: "cursor-default text-slate-600", "{label} {line}" }
            pre { class: "mt-1 whitespace-pre-wrap bg-slate-50 p-2 font-mono text-[11px] text-slate-500", "{original}" }
        }
    }
}

#[component]
pub fn StatusTab(light: Option<Entry>, heavy: Option<Entry>, remote: Option<Entry>) -> Element {
    if use_optional_project_run().is_none() {
        return rsx! { p { class: "px-4 py-3 text-slate-500", "현황 조회 전" } };
    }
    rsx! { StatusBody { light, heavy, remote } }
}

/// 고른 프로젝트의 현황. 일의 진행은 가벼운 절을 기다리지 않고 먼저 읽어 보인다.
#[component]
fn StatusBody(light: Option<Entry>, heavy: Option<Entry>, remote: Option<Entry>) -> Element {
    // 창으로 연 티켓. 여기에 번호를 넣으면 그 티켓이 열린다.
    let mut opened = use_signal(|| None::<String>);
    let at = light.as_ref().and_then(|last| last.at);
    let heavy_at = heavy.as_ref().and_then(|last| last.at);
    let sessions = use_sessions(at);
    let document = light.as_ref().and_then(|last| last.status.clone());
    let message = match light.and_then(|last| last.error) {
        Some(error) => format!("현황을 읽지 못했습니다 — {}", error.message),
        None => "현황 조회 전".to_string(),
    };
    let names: Vec<String> = document.iter().flat_map(|document| &document.tasks).map(|task| task.name.clone()).collect();
    rsx! {
        div { class: "space-y-4 px-4 py-3",
            ProgressSection { entry: sessions(), opened }
            if document.is_some() {
                BoardSection { heavy }
                TicketSection { tasks: names.clone(), light_at: at, heavy_at, opened }
            } else {
                p { class: "text-slate-500", "{message}" }
            }
            if let Some(id) = opened() {
                TicketDetail { id, tasks: names, on_open: move |id| opened.set(Some(id)), on_close: move |_| opened.set(None) }
            }
            if let Some(document) = document {
                TaskTabs { tasks: document.tasks, slots: document.slots, remote, sessions: sessions() }
            }
        }
    }
}

#[component]
fn BoardSection(heavy: Option<Entry>) -> Element {
    let board = heavy.as_ref().and_then(|last| last.status.as_ref()).and_then(|document| document.board.clone());
    let board_message = match heavy.and_then(|last| last.error) {
        Some(error) => format!("보드를 읽지 못했습니다 — {}", error.message),
        None => "선택 시 1회 조회".to_string(),
    };
    let regression = board.as_ref().and_then(|board| board.regression.clone());
    let live_test = board.as_ref().and_then(|board| board.live_test.clone());
    rsx! {
        section {
            h2 { class: "mb-1 font-medium", "보드" }
            if let Some(board) = board {
                p { "data-testid": "board-counts", class: "text-slate-600", {board_counts_line(&board)} }
            } else {
                p { class: "text-slate-500", "{board_message}" }
            }
            if let Some(record) = regression {
                MachineRecord { name: "regression", label: "회귀", line: regression_line(&record), record }
            }
            if let Some(record) = live_test {
                MachineRecord { name: "live-test", label: "라이브 시험", line: live_test_line(&record), record }
            }
        }
    }
}

/// 슬롯 한 줄 — 점·이름·판정·보유자·브랜치·관계와 원격 대조.
#[component]
pub fn SlotLine(row: SlotRow, remote: Option<Entry>) -> Element {
    let verdict = row_dot(&row);
    rsx! {
        tr { "data-testid": "slot-{row.slot}", class: "align-top",
            td { class: "w-4 py-0.5",
                StatusDot { dot: verdict.dot, label: verdict.label.clone(), testid: format!("slot-dot-{}", row.slot) }
            }
            td { class: "py-0.5 font-mono", "{row.slot}" }
            td { class: "py-0.5 text-slate-500", "{verdict.label}" }
            td { class: "py-0.5 font-mono text-[11px] text-slate-500",
                {slot_holder_line(&row)}
                SlotRemote { row: row.clone(), remote }
            }
            td { class: "py-0.5 text-right", SlotRowActions { row: row.clone() } }
        }
    }
}

#[component]
fn SlotTable(rows: Vec<SlotRow>, remote: Option<Entry>) -> Element {
    rsx! {
        table { class: "w-full",
            tbody {
                for row in rows {
                    SlotLine { key: "{row.slot}", row, remote: remote.clone() }
                }
            }
        }
    }
}

/// task 별 탭 — 탭 하나가 task 하나이고, 그 안에 그 task 의 상태와 보유 슬롯만 선다.
/// 프로젝트의 세션(Reviewer)과 어느 task 도 쥐지 않은 슬롯은 마지막 `공용` 탭에 모인다. 이름 바꾸기 창은 여기서 연다(이름이 바뀌어 task 화면이 새로 그려져도
/// 창과 결과가 남는다).
#[component]
pub fn TaskTabs(tasks: Vec<TaskRow>, slots: Vec<SlotRow>, remote: Option<Entry>, sessions: SessionsEntry) -> Element {
    let mut renaming = use_signal(|| None::<RenameTarget>);
    let first = tasks.first().map(|task| task.name.clone()).unwrap_or_else(|| SHARED.to_string());
    // 처음 고른 탭은 처음 그릴 때의 첫 탭이다. 프로젝트를 바꿔 고른 탭이 사라지면 지금의 첫 탭을 보인다.
    let mut picked = use_signal(|| first.clone());
    let picked_now = picked();
    let active = if picked_now == SHARED || tasks.iter().any(|task| task.name == picked_now) { picked_now } else { first };
    let shared: Vec<SlotRow> = slots.iter().filter(|row| row.task.is_none()).cloned().collect();
    let task = tasks.iter().find(|task| task.name == active).cloned();
    rsx! {
        div {
            div { role: "tablist", class: "flex border-b border-slate-200",
                for task in tasks.iter() {
                    TabTrigger {
                        key: "{task.name}",
                        active: active == task.name,
                        label: task.name.clone(),
                        testid: format!("task-tab-{}", task.name),
                        on_pick: {
                            let name = task.name.clone();
                            move |_| picked.set(name.clone())
                        },
                    }
                }
                TabTrigger { active: active == SHARED, label: "공용".to_string(), testid: "task-tab-shared".to_string(),
                             on_pick: move |_| picked.set(SHARED.to_string()) }
            }
            if active == SHARED {
                div { role: "tabpanel", "data-state": "active", class: "space-y-4 pt-2",
                    SessionTable { task: "", entry: sessions, on_rename: move |target| renaming.set(Some(target)) }
                    section { class: "space-y-1",
                        div { class: "flex items-center gap-2",
                            h2 { class: "font-medium", "어느 task 도 쥐지 않은 슬롯" }
                            SlotTableAllocate {}
                        }
                        if shared.is_empty() {
                            p { class: "text-slate-500", "모든 슬롯을 task 가 쥐고 있습니다." }
                        } else {
                            SlotTable { rows: shared, remote }
                        }
                    }
                }
            } else if let Some(task) = task {
                TaskPanel {
                    key: "{task.name}",
                    held: slots.iter().filter(|row| row.task.as_deref() == Some(task.name.as_str())).cloned().collect::<Vec<_>>(),
                    task,
                    remote,
                    sessions,
                    on_rename: move |target| renaming.set(Some(target)),
                }
            }
            if let Some(target) = renaming() {
                // 대상마다 새 창이다. 앞 대상의 칸과 미리보기를 물려받지 않는다.
                RenameDialog { key: "{target:?}", target, on_close: move |_| renaming.set(None), on_task_renamed: move |name| picked.set(name) }
            }
        }
    }
}

#[component]
fn TaskPanel(task: TaskRow, held: Vec<SlotRow>, remote: Option<Entry>, sessions: SessionsEntry, on_rename: EventHandler<RenameTarget>)
    -> Element {
    let verdict = row_dot(&task);
    let state = if task.alive { "열림" } else { "닫힘" };
    let prefix = match task.prefix.as_deref().filter(|prefix| !prefix.is_empty()) {
        Some(prefix) => format!(" · prefix {prefix}"),
        None => " · prefix 없음".to_string(),
    };
    rsx! {
        div { role: "tabpanel", "data-state": "active", class: "pt-2",
            div { "data-testid": "task-{task.name}", class: "flex items-start justify-between gap-2",
                span { class: "flex items-start gap-2",
                    StatusDot { dot: verdict.dot, label: verdict.label.clone() }
                    span { class: "flex flex-col items-start",
                        span { "{task.name} " span { class: "text-slate-500", "{verdict.label}" } }
                        span { class: "font-mono text-[11px] text-slate-500", "{state}{prefix}" }
                    }
                    button { r#type: "button", "data-testid": "rename-task-{task.name}", class: BUTTON,
                             onclick: {
                                 let name = task.name.clone();
                                 move |_| on_rename.call(RenameTarget::Task { name: name.clone() })
                             },
                             "이름 바꾸기" }
                    button { r#type: "button", "data-testid": "rename-tickets-{task.name}", class: BUTTON,
                             onclick: {
                                 let prefix = task.prefix.clone();
                                 move |_| on_rename.call(RenameTarget::Tickets { prefix: prefix.clone() })
                             },
                             "티켓 번호와 프리픽스 바꾸기" }
                }
                TaskRowActions { row: task.clone() }
            }
            div { class: "mt-4 space-y-4",
                SessionTable { task: task.name.clone(), entry: sessions, on_rename }
                section { class: "space-y-1",
                    div { class: "flex items-center gap-2",
                        h2 { class: "font-medium", "data-testid": "held-count-{task.name}", "쥔 슬롯 {held.len()}개" }
                        TaskSlotAllocate { task: task.name.clone() }
                    }
                    if held.is_empty() {
                        p { class: "text-slate-500", "이 task 가 쥔 슬롯이 없습니다 — 위에서 repo 를 골라 대여합니다." }
                    } else {
                        SlotTable { rows: held, remote }
                    }
                }
                TaskTodoList { row: task.clone() }
            }
        }
    }
}
