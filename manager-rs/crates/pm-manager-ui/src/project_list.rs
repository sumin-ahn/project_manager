//! 왼쪽 2단의 왼칸 (`ProjectList.tsx`) — 등록 프로젝트 전부(가벼운 절의 대상).
//! 머리의 [전체 보기] 는 어댑터 전체 보기를, [새 프로젝트] 는 새 프로젝트 대화를 열고, [+] 는 폴더를 골라 등록한다. 행의 [x] 는
//! 등록을 해제한다(누름이 행 고르기로 번지지 않는다). 동작은 App 이 한다.

use crate::icons::{Plus, X};
use crate::{check_badge_class, error_detail};
use crate::status_dot::StatusDot;
use dioxus::prelude::*;
use pm_manager_model::{project_dot, row_check_badge, row_sync_badge, BridgeError, CheckEntry, Dot, Entry, ErrorKind, Project, StatusRow};
use std::collections::HashMap;

const HEAD_BUTTON: &str = "rounded border border-slate-200 px-1 text-[11px] hover:bg-slate-100";
const ROW: &str = "flex cursor-pointer items-start gap-2 px-3 py-1.5 hover:bg-slate-50";
/// 행 오류 배지 — 문서 판이 낮을 때만 갱신을 권하고, 그 밖의 오류(종료 코드, 시간 초과 등)는 읽지 못했다고만 한다.
const UPDATE_FIRST: &str = "먼저 갱신";
const READ_FAILED: &str = "읽기 실패";

fn badge_text(error: &BridgeError) -> &'static str {
    if error.kind == ErrorKind::OldGeneration.as_str() { UPDATE_FIRST } else { READ_FAILED }
}

#[component]
pub fn ProjectList(projects: Vec<Project>, light: HashMap<String, Entry>, check: HashMap<String, CheckEntry>,
                   selected: Option<String>, list_error: Option<BridgeError>,
                   on_select: EventHandler<String>, on_open_matrix: EventHandler<()>, on_new: EventHandler<()>,
                   on_add: EventHandler<()>, on_remove: EventHandler<String>) -> Element {
    rsx! {
        aside { class: "flex w-72 shrink-0 flex-col border-r border-slate-200",
            div { class: "flex items-center justify-between px-3 py-2 border-b border-slate-200",
                span { class: "font-medium", "Projects" }
                span { class: "flex items-center gap-1",
                    button { r#type: "button", class: HEAD_BUTTON, onclick: move |_| on_open_matrix.call(()), "전체 보기" }
                    button { r#type: "button", class: HEAD_BUTTON, onclick: move |_| on_new.call(()), "새 프로젝트" }
                    button { r#type: "button", "aria-label": "프로젝트 추가", class: "rounded p-1 hover:bg-slate-100",
                             onclick: move |_| on_add.call(()),
                        Plus { size: 14 }
                    }
                }
            }
            if let Some(error) = list_error {
                p { role: "alert", class: "px-3 py-2 text-red-600", "등록부를 읽지 못했다 — {error.message}" }
            }
            ul { class: "flex-1 overflow-y-auto",
                for project in projects {
                    ProjectRow {
                        key: "{project.path}",
                        entry: light.get(&project.path).cloned(),
                        check: check.get(&project.path).cloned(),
                        selected: selected.as_deref() == Some(project.path.as_str()),
                        project: project.clone(),
                        on_select,
                        on_remove,
                    }
                }
            }
        }
    }
}

#[component]
fn ProjectRow(project: Project, entry: Option<Entry>, check: Option<CheckEntry>, selected: bool,
              on_select: EventHandler<String>, on_remove: EventHandler<String>) -> Element {
    let document = entry.as_ref().and_then(|last| last.status.as_ref());
    let (dot, label) = match document {
        Some(document) => {
            let rows: Vec<&dyn StatusRow> = document.slots.iter().map(|row| row as &dyn StatusRow)
                .chain(document.tasks.iter().map(|row| row as &dyn StatusRow))
                .collect();
            (project_dot(&rows), String::new())
        }
        None => (Dot::Gray, "현황 없음".to_string()),
    };
    let engine_rev = document.map(|document| document.engine_rev.clone());
    let sync_badge = document.and_then(|document| row_sync_badge(&document.sync));
    let error = entry.as_ref().and_then(|last| last.error.clone());
    let check_badge = row_check_badge(check.as_ref(), error.is_some());
    let path = project.path.clone();
    let removed = project.path.clone();
    let row_class = if selected { format!("{ROW} bg-slate-100") } else { format!("{ROW} ") };
    rsx! {
        li {
            div { "data-testid": "project-{project.name}", class: "{row_class}",
                  onclick: move |_| on_select.call(path.clone()),
                StatusDot { dot, label, testid: format!("dot-{}", project.name) }
                div { class: "min-w-0 flex-1",
                    div { class: "truncate", "{project.name}" }
                    div { class: "truncate font-mono text-[11px] text-slate-500", "{project.path}" }
                    div { class: "flex items-center gap-1",
                        span { class: "font-mono text-[11px] text-slate-600",
                            {engine_rev.unwrap_or_else(|| "알 수 없음".to_string())}
                        }
                        if let Some(badge) = sync_badge {
                            span { "data-testid": "sync-{project.name}", title: badge.title, class: check_badge_class(badge.tone),
                                   {badge.text} }
                        }
                        if let Some(badge) = check_badge {
                            span { "data-testid": "check-{project.name}", title: badge.title, class: check_badge_class(badge.tone),
                                   {badge.text} }
                        }
                        if let Some(error) = error {
                            span { role: "alert", title: error_detail(&error),
                                   class: "rounded bg-red-100 px-1 text-[11px] text-red-700", {badge_text(&error)} }
                        }
                    }
                }
                button { r#type: "button", "aria-label": "{project.name} 등록 해제",
                         class: "rounded p-1 text-slate-400 hover:bg-slate-100",
                         onclick: move |event: MouseEvent| {
                             event.stop_propagation();
                             on_remove.call(removed.clone());
                         },
                    X { size: 12 }
                }
            }
        }
    }
}
