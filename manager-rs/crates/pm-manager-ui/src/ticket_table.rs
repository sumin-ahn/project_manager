//! 현황 탭의 티켓 절: task 마다의 목록, 거르기, 여럿을 골라 옮기고 버리고 다시 열기.
//!
//! 끝나지 않은 것만 가벼운 절과 함께 읽고, 끝난 것까지는 사람이 고른 뒤 무거운 절을 읽을 때마다 읽는다. 거르기는 읽은 것 안에서 한다. 되고 안 되고는
//! 엔진의 미리보기가 말하므로 단추는 고른 것이 있으면 켜진다.

use crate::fix_panel::FixPanel;
use crate::focus;
use crate::run::{use_listed, use_project_run};
use dioxus::prelude::*;
use futures::FutureExt;
use pm_manager_model::{bulk_argv, shown_tickets, ticket_groups, BulkFix, StateFilter, TicketRow};
use std::collections::BTreeSet;

/// 한 번에 그리는 줄의 수.
const PAGE: usize = 200;
const BUTTON: &str = "rounded border border-slate-200 px-2 py-0.5 disabled:opacity-40 aria-pressed:border-slate-800";
pub(crate) const FIELD: &str = "min-w-0 rounded border border-slate-200 px-1 disabled:bg-slate-50";
/// 누르면 그 티켓이 열리는 번호.
pub(crate) const LINK: &str = "font-mono text-sky-700 underline disabled:opacity-40";

/// 여럿에 하는 일의 단추.
#[derive(Clone, Copy, PartialEq)]
enum Action {
    Move,
    Discard,
    Reopen,
    Prefix,
}

impl Action {
    const ALL: [(Action, &'static str, &'static str); 4] = [
        (Action::Move, "tickets-move", "옮기기"),
        (Action::Prefix, "tickets-prefix", "프리픽스"),
        (Action::Discard, "tickets-discard", "버리기"),
        (Action::Reopen, "tickets-reopen", "다시 열기"),
    ];
}

/// 티켓 절. `light_at`, `heavy_at` 은 그 절을 읽은 시각이고, 번호를 누르면 `opened` 에 넣는다.
#[component]
pub fn TicketSection(tasks: Vec<String>, light_at: Option<f64>, heavy_at: Option<f64>, opened: Signal<Option<String>>) -> Element {
    let run = use_project_run();
    let mut state = use_signal(StateFilter::default);
    let mut text = use_signal(String::new);
    let mut limit = use_signal(|| PAGE);
    let mut picked = use_signal(BTreeSet::<String>::new);
    let mut action = use_signal(|| None::<Action>);
    let mut busy = use_signal(|| false);
    let (mut task, mut reason, mut into) = (use_signal(String::new), use_signal(String::new), use_signal(String::new));
    let mut prefix = use_signal(String::new);

    let ended = state().reads_ended();
    let at = if ended { heavy_at } else { light_at };
    // 읽은 것이 끝난 것까지인지를 목록과 함께 둔다.
    let listed = use_listed(at.map(|at| (ended, at)), use_callback(move |(ended, _): (bool, f64)| {
        (run.home.0.tickets)(run.path.clone(), ended).map(move |reply| reply.map(|document| (ended, document.tickets))).boxed_local()
    }));
    let entry = listed.read();
    let shown = entry.document.as_ref().map(|(_, rows)| shown_tickets(rows, state(), &text()));
    let waiting = ended && entry.error.is_none() && !entry.document.as_ref().is_some_and(|(ended, _)| *ended);
    let error = entry.error.as_ref().map(|error| error.message.clone());
    drop(entry);
    let total = shown.as_ref().map_or(0, Vec::len);

    // 그리는 줄만 고른 것에 든다. 사라졌거나 걸러진 것은 빠진다.
    let mut left = limit();
    let groups: Vec<(String, usize, Vec<TicketRow>)> = ticket_groups(shown.as_deref().unwrap_or_default(), &tasks)
        .into_iter()
        .map(|(name, mut rows)| {
            let count = rows.len();
            rows.truncate(left);
            left -= rows.len();
            (name, count, rows)
        })
        .filter(|(_, _, rows)| !rows.is_empty())
        .collect();
    let drawn: Vec<String> = groups.iter().flat_map(|(_, _, rows)| rows.iter().map(|row| row.id.clone())).collect();
    let chosen: Vec<String> = drawn.iter().filter(|id| picked.read().contains(*id)).cloned().collect();
    use_effect(use_reactive!(|chosen| {
        if picked.peek().len() != chosen.len() {
            picked.set(chosen.into_iter().collect());
        }
    }));

    // 티켓의 창을 닫으면 누르던 번호로 돌아온다.
    let mut pressed = use_hook(|| CopyValue::new(None::<String>));
    use_effect(move || {
        if opened().is_none() {
            if let Some(id) = pressed.write().take() {
                focus(&format!("open-{id}"));
            }
        }
    });

    let pick = use_callback(move |(ids, on): (Vec<String>, bool)| {
        let mut now = picked.write();
        for id in ids {
            if on { now.insert(id) } else { now.remove(&id) };
        }
    });
    let fix = action().map(|action| match action {
        Action::Move => BulkFix::Move { task: task() },
        Action::Discard => BulkFix::Discard { reason: reason(), into: into() },
        Action::Reopen => BulkFix::Reopen { reason: reason() },
        Action::Prefix => BulkFix::Prefix { prefix: prefix() },
    });
    let find_ended = state() == StateFilter::Live && total == 0 && !text().trim().is_empty();
    rsx! {
        section { "data-testid": "tickets", class: "space-y-1",
            div { class: "flex flex-wrap items-center gap-2",
                h2 { class: "font-medium", "티켓" }
                select { "data-testid": "tickets-state", "aria-label": "티켓의 상태", class: FIELD,
                         onchange: move |event: FormEvent| {
                             state.set(StateFilter::from_label(&event.value()).expect("고르는 칸에 있는 값"));
                             limit.set(PAGE);
                         },
                    for choice in StateFilter::CHOICES {
                        option { value: choice.label(), selected: choice == state(), {choice.label()} }
                    }
                }
                input { "data-testid": "tickets-text", "aria-label": "찾을 글", placeholder: "번호, 제목, 태그, 묶음", value: "{text}", class: "{FIELD} w-56",
                        oninput: move |event: FormEvent| {
                            text.set(event.value());
                            limit.set(PAGE);
                        } }
                span { "data-testid": "tickets-count", role: "status", class: "text-slate-500",
                    if shown.is_none() && error.is_none() { "읽는 중" } else { "{total}장" }
                }
                if waiting {
                    span { "data-testid": "tickets-waiting", role: "status", class: "text-slate-500", "끝난 티켓을 읽는 중" }
                }
            }
            if let Some(error) = error {
                p { "data-testid": "tickets-error", role: "alert", class: "break-words text-red-600", "티켓 목록을 읽지 못했다. {error}" }
            }
            if total > 0 {
                div { "data-testid": "tickets-list", class: "max-h-96 overflow-auto rounded border border-slate-200",
                    for (name, count, rows) in groups {
                        TicketGroup {
                            key: "{name}", name, count,
                            rows: rows.into_iter().map(|row| (chosen.contains(&row.id), row)).collect::<Vec<_>>(),
                            busy: busy(),
                            on_pick: move |request| pick.call(request),
                            on_open: move |id: String| {
                                pressed.set(Some(id.clone()));
                                opened.set(Some(id));
                            },
                        }
                    }
                    if total > drawn.len() {
                        button { r#type: "button", "data-testid": "tickets-more", class: "m-1 {BUTTON}", onclick: move |_| limit += PAGE,
                                 "더 보기 ({total}장 가운데 {drawn.len()}장)" }
                    }
                }
            } else if shown.is_some() && !waiting {
                p { "data-testid": "tickets-none", class: "text-slate-500",
                    if find_ended {
                        "끝나지 않은 티켓에는 없다 "
                        button { r#type: "button", "data-testid": "tickets-find-ended", class: BUTTON, onclick: move |_| state.set(StateFilter::All), "끝난 것까지 찾기" }
                    } else {
                        "없다"
                    }
                }
            }
            if !chosen.is_empty() || action().is_some() {
                div { class: "flex flex-wrap items-center gap-2",
                    span { "data-testid": "tickets-chosen", role: "status", "고른 것 {chosen.len()}장" }
                    for (kind, testid, label) in Action::ALL {
                        button { key: "{testid}", r#type: "button", "data-testid": testid, class: BUTTON, "aria-pressed": action() == Some(kind),
                                 disabled: busy() || (chosen.is_empty() && action() != Some(kind)),
                                 onclick: move |_| action.set(Some(kind)), "{label}" }
                    }
                    if action().is_some() {
                        button { r#type: "button", "data-testid": "tickets-close", class: BUTTON, disabled: busy(), onclick: move |_| action.set(None), "닫기" }
                    }
                }
            }
            if let Some((fix, (_, testid, verb))) = fix.zip(Action::ALL.into_iter().find(|(kind, ..)| action() == Some(*kind))) {
                FixPanel {
                    // 일마다 새것이다. 앞 일의 미리보기와 결과를 물려받지 않는다.
                    key: "{testid}",
                    name: "tickets",
                    argv: bulk_argv(&chosen, &fix),
                    verb: if matches!(fix, BulkFix::Prefix { .. }) { "프리픽스 바꾸기" } else { verb },
                    on_busy: move |now| busy.set(now),
                    on_done: move |_| {
                        picked.write().clear();
                        reason.set(String::new());
                        into.set(String::new());
                        prefix.set(String::new());
                    },
                    if matches!(fix, BulkFix::Move { .. }) {
                        label { class: "flex items-center gap-1 text-slate-500", "옮길 task"
                            select { "data-testid": "tickets-task", disabled: busy(), class: FIELD, onchange: move |event: FormEvent| task.set(event.value()),
                                option { value: "", selected: task().is_empty(), "고른다" }
                                for name in tasks.iter() {
                                    option { key: "{name}", value: "{name}", selected: task() == *name, "{name}" }
                                }
                            }
                        }
                    } else if matches!(fix, BulkFix::Prefix { .. }) {
                        label { class: "flex min-w-0 items-center gap-1 text-slate-500", "프리픽스 (비우면 뗀다)"
                            input { "data-testid": "tickets-prefix-name", value: "{prefix}", disabled: busy(), class: "{FIELD} w-40 font-mono",
                                    oninput: move |event: FormEvent| prefix.set(event.value()) }
                        }
                    } else {
                        label { class: "flex min-w-0 items-center gap-1 text-slate-500", "까닭"
                            input { "data-testid": "tickets-reason", value: "{reason}", disabled: busy(), class: "{FIELD} w-72",
                                    oninput: move |event: FormEvent| reason.set(event.value()) }
                        }
                    }
                    if matches!(fix, BulkFix::Discard { .. }) {
                        label { class: "flex min-w-0 items-center gap-1 text-slate-500", "이어받은 티켓"
                            input { "data-testid": "tickets-into", value: "{into}", placeholder: "없으면 비운다", disabled: busy(), class: "{FIELD} w-40 font-mono",
                                    oninput: move |event: FormEvent| into.set(event.value()) }
                        }
                    }
                }
            }
        }
    }
}

/// task 하나의 묶음. `count` 는 그리지 않은 것까지의 수다.
#[component]
fn TicketGroup(name: String, count: usize, rows: Vec<(bool, TicketRow)>, busy: bool, on_pick: EventHandler<(Vec<String>, bool)>,
               on_open: EventHandler<String>) -> Element {
    let all = rows.iter().all(|(chosen, _)| *chosen);
    let ids: Vec<String> = rows.iter().map(|(_, row)| row.id.clone()).collect();
    rsx! {
        div { "data-testid": "tickets-of-{name}",
            label { class: "sticky top-0 flex items-center gap-2 bg-slate-50 px-2 py-0.5 font-medium",
                input { r#type: "checkbox", "data-testid": "pick-of-{name}", "aria-label": "{name} 의 보이는 티켓 모두 고르기", checked: all, disabled: busy,
                        onchange: move |event: FormEvent| on_pick.call((ids.clone(), event.checked())) }
                "{name} ({count})"
            }
            ul {
                for (chosen, row) in rows {
                    TicketLine { key: "{row.id}", row, chosen, busy, on_pick, on_open }
                }
            }
        }
    }
}

/// 티켓 한 줄. 좁으면 접히고 긴 제목은 줄을 바꾼다.
#[component]
fn TicketLine(row: TicketRow, chosen: bool, busy: bool, on_pick: EventHandler<(Vec<String>, bool)>, on_open: EventHandler<String>) -> Element {
    let id = row.id.clone();
    rsx! {
        li { "data-testid": "ticket-{id}", class: "flex flex-wrap items-baseline gap-x-2 border-t border-slate-100 px-2 py-0.5",
            input { r#type: "checkbox", "data-testid": "pick-{id}", "aria-label": "{id} 고르기", class: "self-center", checked: chosen, disabled: busy,
                    onchange: {
                        let id = id.clone();
                        move |event: FormEvent| on_pick.call((vec![id.clone()], event.checked()))
                    } }
            button { r#type: "button", "data-testid": "open-{id}", class: LINK,
                     onclick: {
                         let id = id.clone();
                         move |_| on_open.call(id.clone())
                     },
                     "{id}" }
            span { class: "w-16 text-slate-500", "{row.status}" }
            span { class: "min-w-0 flex-1 basis-48 break-words",
                "{row.title}"
                if !row.ended.is_empty() {
                    span { class: "text-slate-500", " ({row.ended})" }
                }
            }
            span { class: "flex flex-wrap gap-x-2 text-[11px] text-slate-500",
                for tag in row.tags.iter() {
                    span { key: "{tag}", "#{tag}" }
                }
                if !row.cluster.is_empty() {
                    span { "{row.cluster}" }
                }
                if !row.depends_on.is_empty() {
                    span { "먼저: " {row.depends_on.join(", ")} }
                }
            }
        }
    }
}
