//! 갱신 탭 (`UpdateTab.tsx`) — 지금 엔진 판 ↔ 받는 곳의 최신 판(새 판 확인, App 이 부른다), 미리 보기(`pm update --dry-run`),
//! 적용(`pm update`). 최신 칸은 엔진이 낸 갈래만 보인다(확인 전, 판과 배지, 받는 곳 없음, 모름과 그 까닭).
//!
//! 출력은 엔진이 사람에게 쓰는 여러 줄 글이다. 화면은 해석하지 않고 그대로 띄우며 어댑터 drift 줄과 경고 줄만 눈에 띄게 한다.
//! 진행 중인 세션이 있어도 막지 않고 한 번 묻는다 — 엔진은 이 검사를 하지 않고 판단은 사람이 한다. 적용이 뒤쪽 오류 없이
//! 끝나면 App 이 그 프로젝트의 가벼운 절·무거운 절·설정 두 조회·원격 대조를 다시 읽는다(답을 기다리는 동안 탭이나
//! 프로젝트를 바꿔도 적용한 프로젝트를 다시 읽는다). 산출·알림·묻는 대화·실행 중 표시는 이 탭 몸체에만 붙는다.

use crate::{call_and_reread, check_badge_class};
use crate::command_output::ReceivedOutput;
use crate::run::use_optional_project_run;
use dioxus::prelude::*;
use futures::future::LocalBoxFuture;
use pm_manager_model::{busy_session_count, check_head, output_lines, AdapterMatrixDocument, AdapterResponse, BridgeError,
                       CheckEntry, CommandResult, ConfSection, Entry};
use std::rc::Rc;

type Reply<T> = Result<T, BridgeError>;

/// 갱신 탭·어댑터 절·전체 보기가 부르는 뒤쪽 호출 다섯. 화면은 `app.rs` 가 만들고, 시험은 가짜를 넣는다.
pub struct UpdateCalls {
    pub update_preview: Box<dyn Fn(String) -> LocalBoxFuture<'static, Reply<CommandResult>>>,
    pub update_apply: Box<dyn Fn(String) -> LocalBoxFuture<'static, Reply<CommandResult>>>,
    pub adapters: Box<dyn Fn(String) -> LocalBoxFuture<'static, Reply<AdapterResponse>>>,
    pub adapter_accept: Box<dyn Fn(String, String) -> LocalBoxFuture<'static, Reply<CommandResult>>>,
    pub adapter_matrix: Box<dyn Fn() -> LocalBoxFuture<'static, Reply<AdapterMatrixDocument>>>,
}

#[derive(Clone)]
pub struct UpdateBridge(pub(crate) Rc<UpdateCalls>);

impl UpdateBridge {
    pub fn new(calls: UpdateCalls) -> Self {
        Self(Rc::new(calls))
    }
}

/// 같은 할당일 때만 같다.
impl PartialEq for UpdateBridge {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// 갱신 탭. 프로젝트를 고르기 전에는 안내만 낸다. `check` 는 그 홈의 새 판 확인 마지막 답(전이면 None), `adapter_conf` 는 설정 탭
/// [불러오기] 가 받아 온 판정이다(전이면 None).
#[component]
pub fn UpdateTab(light: Option<Entry>, check: Option<CheckEntry>, adapter_conf: Option<ConfSection>, bridge: UpdateBridge,
                 on_applied: EventHandler<String>) -> Element {
    let Some(run) = use_optional_project_run() else {
        return rsx! {
            section { "data-testid": "UpdateTab", class: "px-4 py-3 text-slate-500", "프로젝트를 고르면 갱신 상태가 온다" }
        };
    };
    rsx! { UpdateTabBody { path: run.path, light, check, adapter_conf, bridge, on_applied } }
}

#[component]
fn UpdateTabBody(path: String, light: Option<Entry>, check: Option<CheckEntry>, adapter_conf: Option<ConfSection>,
                 bridge: UpdateBridge, on_applied: EventHandler<String>) -> Element {
    let mut result = use_signal(|| None::<CommandResult>);
    let mut error = use_signal(|| None::<BridgeError>);
    let mut busy = use_signal(|| false);
    let mut asking = use_signal(|| false);
    let run = use_callback(move |apply: bool| {
        busy.set(true);
        asking.set(false);
        // 적용은 쓰는 호출이라 몸체보다 오래 사는 작업이 끝까지 부르고, 뒤쪽 오류가 아니면(rc 무관) 그 프로젝트를 다시
        // 읽게 한다. 미리 보기는 읽기만 하므로 몸체가 내려가면 답을 버린다.
        let reply: LocalBoxFuture<'static, Reply<CommandResult>> = if apply {
            let reread = path.clone();
            let delivered = call_and_reread((bridge.0.update_apply)(path.clone()), on_applied,
                                            move |reply| reply.is_ok().then_some(reread));
            Box::pin(async move { delivered.await.expect("적용 작업은 답을 보낸다") })
        } else {
            (bridge.0.update_preview)(path.clone())
        };
        spawn(async move {
            match reply.await {
                Err(failure) => error.set(Some(failure)),
                Ok(done) => {
                    error.set(None);
                    result.set(Some(done));
                }
            }
            busy.set(false);
        });
    });

    let document = light.as_ref().and_then(|entry| entry.status.as_ref());
    let current = document.map(|document| document.engine_rev.clone());
    let sessions = document.map(|document| busy_session_count(&document.slots)).unwrap_or(0);
    let missing = adapter_conf.and_then(|conf| conf.missing_for_latest);
    let head = check_head(check.as_ref());
    let busy_now = busy();
    rsx! {
        section { "data-testid": "UpdateTab", class: "space-y-3 px-4 py-3",
            div { class: "flex items-center gap-2",
                span { class: "font-mono text-slate-600", {current.clone().unwrap_or_else(|| "알 수 없음".to_string())} }
                span { class: "text-slate-400", "↔" }
                span { "data-testid": "update-latest", class: "font-mono text-slate-600", "{head.latest}" }
                if let Some(badge) = head.badge {
                    span { "data-testid": "update-badge", class: check_badge_class(badge.tone), {badge.text} }
                }
            }
            if let Some(failure) = head.failure {
                p { "data-testid": "check-failure", role: "alert", class: "text-[11px] text-red-600", "{failure}" }
            }
            if let Some(missing) = missing {
                p { "data-testid": "missing-for-latest", class: "text-amber-700", "갱신하면 필요한 설정 {missing.len()}" }
            }
            div { class: "flex items-center gap-2",
                button { r#type: "button", "data-testid": "update-preview", disabled: busy_now,
                         class: "rounded border border-slate-200 px-2 py-0.5 hover:bg-slate-50",
                         onclick: move |_| run.call(false), "미리보기" }
                button { r#type: "button", "data-testid": "update-apply", disabled: busy_now,
                         class: "rounded border border-slate-800 px-2 py-0.5",
                         onclick: move |_| if sessions > 0 { asking.set(true) } else { run.call(true) }, "적용" }
                if sessions > 0 {
                    span { class: "text-[11px] text-amber-700", "진행 중인 세션 {sessions}" }
                }
            }
            if asking() {
                div { "data-testid": "busy-confirm", role: "alertdialog", class: "rounded border border-amber-300 bg-amber-50 p-2",
                    p { "진행 중인 세션 {sessions} — 계속?" }
                    p { class: "text-[11px] text-slate-600", "엔진은 이 검사를 하지 않는다. 갱신은 막히지 않으며 판단은 사람이 한다." }
                    div { class: "mt-1 flex gap-2",
                        button { r#type: "button", "data-testid": "busy-continue", class: "rounded border border-slate-800 px-2 py-0.5",
                                 onclick: move |_| run.call(true), "계속" }
                        button { r#type: "button", "data-testid": "busy-cancel", class: "rounded border border-slate-200 px-2 py-0.5",
                                 onclick: move |_| asking.set(false), "취소" }
                    }
                }
            }
            if let Some(failure) = error() {
                p { role: "alert", class: "text-red-600", "갱신 호출이 실패했다 — {failure.message}" }
                ReceivedOutput { failure: failure.clone() }
            }
            if let Some(done) = result() {
                div { class: "space-y-1",
                    p { "data-testid": "update-rc", class: if done.rc == 0 { "text-slate-600" } else { "text-red-600" }, "rc {done.rc}" }
                    EngineOutput { result: done.clone() }
                }
            }
        }
    }
}

/// 엔진 출력 한 덩이 — 줄을 지우거나 요약하지 않고 두 줄 머리만 눈에 띄게 한다.
#[component]
fn EngineOutput(result: CommandResult) -> Element {
    let lines = output_lines(&result);
    let last = lines.len().saturating_sub(1);
    rsx! {
        pre { "data-testid": "update-output", class: "whitespace-pre-wrap bg-slate-50 p-2 font-mono text-[11px]",
            for (index, line) in lines.into_iter().enumerate() {
                span { key: "{index}", class: if line.marked { "text-amber-700" }, "{line.text}" }
                if index < last { "\n" }
            }
        }
    }
}
