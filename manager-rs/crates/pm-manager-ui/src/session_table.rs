//! 현황 탭의 세션 표: task 하나나 프로젝트의 세션마다 상태, 맡은 일, 고치는 중인 파일과 명령 복사, 이름 바꾸기, 끝내기.
//!
//! 목록은 현황 탭이 열려 있고 창이 보이는 동안 가벼운 절을 읽을 때마다 한 번 읽는다(새 시계를 두지 않는다). 끝내기는 언제나 확인을 받고,
//! 승인한 뒤 목록을 다시 읽어 사람이 본 것이 그대로일 때만 부른다.

use crate::command_output::CommandOutput;
use crate::confirm_dialog::ConfirmDialog;
use crate::run::{use_project_run, Outcome, ProjectRun};
use crate::status_dot::StatusDot;
use dioxus::prelude::*;
use futures::channel::oneshot;
use futures::future::LocalBoxFuture;
use futures::StreamExt;
use pm_manager_model::{end_argv, end_note, end_step, merged_sessions, session_dot, sessions_of, works_text, BridgeError, EndStep, RenamePreview,
                       RenameTarget, SessionOpener, SessionRow, SessionsDocument, SessionsEntry};
use std::rc::Rc;

const BUTTON: &str = "rounded border border-slate-200 px-2 py-0.5 disabled:opacity-40";
/// 줄 아래에 붙는 한 줄.
const DETAIL: &str = "break-words text-[11px] text-slate-500";
const UNKNOWN: &str = "모름";
/// 이만큼까지는 고치는 중인 파일을 접지 않고 보인다.
const SHOWN_FILES: usize = 3;

type Reply<T> = LocalBoxFuture<'static, Result<T, BridgeError>>;

/// 세션 표와 이름 바꾸기 창이 바깥을 쓰는 자리.
pub struct SessionCalls {
    pub list: Box<dyn Fn(String) -> Reply<SessionsDocument>>,
    pub rename_preview: Box<dyn Fn(String, Vec<String>) -> Reply<RenamePreview>>,
    /// 클립보드에 넣고, 됐는지를 돌려준다. 부르는 즉시 브라우저에 넘긴다(미루면 사람이 누른 것으로 치지 않는다).
    pub copy: Box<dyn Fn(String) -> LocalBoxFuture<'static, bool>>,
}

#[derive(Clone)]
pub struct SessionBridge(pub(crate) Rc<SessionCalls>);

impl SessionBridge {
    pub fn new(calls: SessionCalls) -> Self {
        Self(Rc::new(calls))
    }
}

/// 같은 할당일 때만 같다.
impl PartialEq for SessionBridge {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// 고른 프로젝트의 세션 목록. `at`(가벼운 절을 읽은 시각)이 바뀔 때마다 한 번 읽는다. 읽는 동안 바뀐 것은 끝난 뒤 한 번으로 합친다.
pub(crate) fn use_sessions(at: Option<f64>) -> Signal<SessionsEntry> {
    let run = use_project_run();
    let mut entry = use_signal(SessionsEntry::default);
    // 효과는 처음 그릴 때의 닫힌 값을 계속 쓴다. 그릴 때마다 새 값을 적어 두고, 신호가 아니어서 창이 보이게 된 것만으로는 읽지 않는다(그때는
    // 앱이 가벼운 절을 읽어 `at` 이 바뀐다).
    let mut visible = use_hook(|| CopyValue::new(false));
    visible.set(run.visible);
    let reader = use_coroutine(move |mut asked: UnboundedReceiver<()>| {
        let run = run.clone();
        async move {
            while asked.next().await.is_some() {
                while asked.try_recv().is_ok() {}
                let reply = (run.sessions.0.list)(run.path.clone()).await;
                let next = merged_sessions(&entry.peek(), reply);
                entry.set(next);
            }
        }
    });
    use_effect(use_reactive!(|at| {
        if at.is_some() && visible() {
            reader.send(());
        }
    }));
    entry
}

/// 끝내기의 확인 하나.
#[derive(Clone, PartialEq)]
struct EndAsk {
    /// 사람이 보고 있는 줄.
    row: SessionRow,
    /// 앞에 붙일 글. 다시 묻는 까닭이다.
    why: Option<String>,
    /// 엔진의 거절을 본 뒤인가.
    force: bool,
}

impl EndAsk {
    fn title(&self) -> String {
        match (self.force, self.row.opened_by) {
            (true, _) => "그래도 끝낸다. 계속?".to_string(),
            (false, SessionOpener::Pm) => format!("{} 를 끝낸다. 계속?", self.row.name),
            (false, SessionOpener::User) => format!("{} 의 등록을 지운다. 계속?", self.row.name),
        }
    }

    fn note(&self) -> String {
        self.why.iter().cloned().chain([end_note(&self.row)]).collect::<Vec<_>>().join("\n")
    }
}

#[derive(Clone, PartialEq)]
enum EndResult {
    /// 끝난 뒤의 엔진의 글이나 부르지 않은 까닭.
    Text(String),
    Failed(Outcome),
}

/// 승인한 끝내기의 끝.
enum EndAnswer {
    /// 부르지 않았거나 엔진이 거절했다. 다시 승인을 받는다.
    Ask(EndAsk),
    Show(EndResult),
}

/// 승인한 것을 끝낸다. 목록을 다시 읽어 사람이 본 것이 그대로일 때만 한 번 부른다.
async fn end_approved(run: ProjectRun, approved: EndAsk) -> EndAnswer {
    let document = match (run.sessions.0.list)(run.path.clone()).await {
        Ok(document) => document,
        Err(error) => return EndAnswer::Show(EndResult::Failed(Err(error))),
    };
    let row = match end_step(&approved.row, &document.sessions) {
        EndStep::Go(row) => row,
        EndStep::Changed(row) => {
            return EndAnswer::Ask(EndAsk { row, why: Some("그 사이 바뀌었다. 다시 확인한다.".to_string()), force: false });
        }
        EndStep::Gone => {
            run.on_changed.call(run.path.clone());
            return EndAnswer::Show(EndResult::Text("이미 끝난 세션이다".to_string()));
        }
    };
    let forced = approved.force || !row.work.is_empty();
    match run.pm(end_argv(&row, approved.force)).await {
        Ok(done) if done.rc == 0 => EndAnswer::Show(EndResult::Text(format!("{}{}", done.stdout, done.stderr))),
        Ok(refused) if !forced => {
            let why = format!("{}{}", refused.stderr, refused.stdout);
            EndAnswer::Ask(EndAsk { row, why: Some(why.trim_end().to_string()), force: true })
        }
        failed => EndAnswer::Show(EndResult::Failed(failed)),
    }
}

/// 끝내기를 표보다 오래 사는 작업에서 끝까지 돌린다(`call_and_reread` 와 같은 까닭). 표가 내려갔으면 답만 버린다. 다시 물을 것이었으면
/// 강제하지 않은 채로 끝난다.
fn end_to_the_last(run: ProjectRun, approved: EndAsk) -> oneshot::Receiver<EndAnswer> {
    let (deliver, delivered) = oneshot::channel();
    dioxus::core::spawn_forever(async move {
        if deliver.send(end_approved(run, approved).await).is_err() {
            // 표가 내려갔다. 답을 넣을 자리가 없다.
        }
    });
    delivered
}

/// task 하나의 세션 표. `task` 가 빈 글이면 프로젝트의 세션(Reviewer)이다.
#[component]
pub fn SessionTable(task: String, entry: SessionsEntry, on_rename: EventHandler<RenameTarget>) -> Element {
    let run = use_project_run();
    let mut ask = use_signal(|| None::<EndAsk>);
    let mut result = use_signal(|| None::<EndResult>);
    let mut busy = use_signal(|| false);
    // 마지막에 복사를 누른 줄과 됐는지.
    let mut copied = use_signal(|| None::<(i64, bool)>);

    let end = use_callback({
        let run = run.clone();
        move |approved: EndAsk| {
            let run = run.clone();
            ask.set(None);
            busy.set(true);
            let ended = end_to_the_last(run, approved);
            spawn(async move {
                match ended.await.expect("끝내기 작업은 답을 보낸다") {
                    EndAnswer::Ask(again) => ask.set(Some(again)),
                    EndAnswer::Show(shown) => result.set(Some(shown)),
                }
                busy.set(false);
            });
        }
    });
    let copy = use_callback({
        let run = run.clone();
        move |(id, command): (i64, String)| {
            let reply = (run.sessions.0.copy)(command);
            spawn(async move { copied.set(Some((id, reply.await))) });
        }
    });

    let rows = entry.document.as_ref().map(|document| sessions_of(document, &task));
    let shared = task.is_empty();
    let place = if shared { "shared" } else { task.as_str() };
    let busy_now = busy();
    let copied_now = copied();
    rsx! {
        section { "data-testid": "sessions-{place}", class: "space-y-1",
            h2 { class: "font-medium", {head_text(rows.as_deref(), shared)} }
            if let Some(error) = &entry.error {
                p { "data-testid": "sessions-error-{place}", role: "alert", class: "break-words text-red-600",
                    "세션 목록을 읽지 못했다. {error.message}" }
            }
            if let Some(asked) = ask() {
                ConfirmDialog {
                    title: asked.title(),
                    note: asked.note(),
                    // 끝내기의 명령에는 승인 값이 붙지 않는다.
                    value: None,
                    on_confirm: move |_| end.call(asked.clone()),
                    on_cancel: move |_| ask.set(None),
                }
            }
            if let Some(shown) = result() {
                div { "data-testid": "session-end-result",
                    match shown {
                        EndResult::Text(text) => rsx! { pre { class: "whitespace-pre-wrap bg-slate-50 p-2 font-mono text-[11px]", "{text}" } },
                        EndResult::Failed(outcome) => rsx! { CommandOutput { outcome: Some(outcome) } },
                    }
                }
            }
            if let Some(rows) = rows.filter(|rows| !rows.is_empty()) {
                table { class: "w-full",
                    for row in rows {
                        SessionLines {
                            key: "{row.id}",
                            busy: busy_now,
                            copied: copied_now.filter(|(id, _)| *id == row.id).map(|(_, done)| done),
                            on_copy: move |request| copy.call(request),
                            on_rename,
                            on_end: move |row| {
                                result.set(None);
                                ask.set(Some(EndAsk { row, why: None, force: false }));
                            },
                            row,
                        }
                    }
                }
            }
        }
    }
}

fn head_text(rows: Option<&[SessionRow]>, shared: bool) -> String {
    let Some(rows) = rows else { return "세션 목록을 읽는 중".to_string() };
    let waiting = rows.iter().filter(|row| row.attention.is_some()).count();
    match (rows.len(), waiting) {
        (0, _) if shared => "리뷰어 세션이 없다".to_string(),
        (0, _) => "이 task 에 등록한 세션이 없다".to_string(),
        (count, 0) => format!("세션 {count}개"),
        (count, waiting) => format!("세션 {count}개, 확인 필요 {waiting}개"),
    }
}

/// 세션 하나: 한 줄과, 있는 것만 붙는 아래 줄들.
#[component]
fn SessionLines(row: SessionRow, busy: bool, copied: Option<bool>, on_copy: EventHandler<(i64, String)>, on_rename: EventHandler<RenameTarget>,
                on_end: EventHandler<SessionRow>) -> Element {
    let id = row.id;
    let command = row.open_command.clone();
    let full = row.full_pct.map_or(UNKNOWN.to_string(), |pct| format!("{pct}%"));
    let moved = row.moved.clone().unwrap_or_else(|| UNKNOWN.to_string());
    let works = works_text(&row).unwrap_or_else(|| "없음".to_string());
    let end_label = match row.opened_by {
        SessionOpener::Pm => "끝내기",
        SessionOpener::User => "등록 지우기",
    };
    let target = RenameTarget::Session { task: row.task.clone(), name: row.name.clone() };
    let configured = row.configured.as_ref().filter(|_| row.differs).map(|values| values.text());
    rsx! {
        tbody { "data-testid": "session-{id}", class: "align-top",
            tr {
                td { class: "w-4 py-0.5",
                    StatusDot { dot: session_dot(&row), label: row.state_text.clone(), testid: format!("session-dot-{id}") }
                }
                td { class: "py-0.5 pr-2 font-mono", "{row.name}" }
                td { class: "py-0.5 pr-2 font-mono text-[11px] text-slate-500", {row.running.text()} }
                td { class: "py-0.5 pr-2 text-slate-500", "{row.state_text}" }
                td { class: "py-0.5 pr-2 text-slate-500", "{full}" }
                td { class: "py-0.5 pr-2", "{works}" }
                td { class: "py-0.5 pr-2 text-slate-500", "{moved}" }
                td { class: "py-0.5 text-right",
                    span { class: "inline-flex flex-wrap justify-end gap-1",
                        if let Some(command) = command.clone() {
                            button { r#type: "button", "data-testid": "session-copy-{id}", class: BUTTON,
                                     onclick: move |_| on_copy.call((id, command.clone())), "여는 명령 복사" }
                        }
                        if !row.is_pm {
                            button { r#type: "button", "data-testid": "session-rename-{id}", disabled: busy, class: BUTTON,
                                     onclick: move |_| on_rename.call(target.clone()), "이름 바꾸기" }
                            button { r#type: "button", "data-testid": "session-end-{id}", disabled: busy, class: BUTTON,
                                     onclick: {
                                         let row = row.clone();
                                         move |_| on_end.call(row.clone())
                                     },
                                     "{end_label}" }
                        }
                    }
                }
            }
            tr {
                td {}
                td { colspan: "7",
                    if let Some(attention) = &row.attention {
                        p { class: "break-words text-[11px] text-red-600", "{attention}" }
                    }
                    if let Some(reason) = &row.state_reason {
                        p { class: DETAIL, "상태를 모른다. {reason}" }
                    }
                    if row.editing.len() > SHOWN_FILES {
                        details { class: DETAIL,
                            summary { class: "cursor-pointer", "고치는 중인 파일 {row.editing.len()}개" }
                            for path in &row.editing {
                                p { key: "{path}", class: "font-mono", "{path}" }
                            }
                        }
                    } else if !row.editing.is_empty() {
                        p { class: DETAIL, "고치는 중: " span { class: "font-mono", {row.editing.join(", ")} } }
                    }
                    if let Some(configured) = configured {
                        p { class: DETAIL, "설정은 {configured}. 새로 띄우는 세션부터 쓴다" }
                    }
                    match (copied, command) {
                        (Some(true), _) => rsx! { p { class: DETAIL, "복사했다" } },
                        (Some(false), Some(command)) => rsx! {
                            p { class: DETAIL, "복사하지 못했다. 아래 명령을 골라 복사한다" }
                            pre { "data-testid": "session-command-{id}",
                                  class: "select-all whitespace-pre-wrap bg-slate-50 p-2 font-mono text-[11px]", "{command}" }
                        },
                        _ => rsx! {},
                    }
                }
            }
        }
    }
}
