//! 새 프로젝트 대화 (`NewProjectDialog.tsx`) — 일곱 값을 받아 관리자 옆 pm 의 `import --new` → 새 홈의 `config init` → 등록을 부른다.
//!
//! 화면이 스스로 만드는 값은 없다. 하네스 목록과 upstream 기본값은 뒤쪽이 엔진 상수로 답하고(`apply_defaults`), prefix 승인 값은
//! 확인 대화를 누른 그 값만 뒤쪽으로 간다. 단계마다의 rc·출력은 엔진 원문 그대로 쌓이고, 실패해도 그때까지의 로그가 남는다.
//! 적용은 대화보다 오래 사는 작업에서 끝까지 부른다 — 적용 중에 대화를 닫아도 성공하면 App 이 그 프로젝트를 고른다.

use crate::app_bridge::AppBridge;
use crate::call_and_reread;
use crate::command_output::ReceivedOutput;
use crate::icons::X;
use dioxus::prelude::*;
use pm_manager_model::{asks_prefix, folder_name, ApplyDefaults, ApplyStep, BridgeError, NewProject};

const FIELD: &str = "w-[30rem] rounded border border-slate-200 px-1 font-mono text-[11px]";
/// 고르기 전 폴더 칸의 글.
const NO_FOLDER: &str = "(고르지 않음)";

/// 단계 하나의 로그 — 이름과 rc 한 줄, 표준 출력과 표준 오류를 이은 글(비면 그리지 않음).
#[component]
fn StepLog(step: ApplyStep) -> Element {
    let text = format!("{}{}", step.stdout, step.stderr);
    let class = if step.rc == 0 { "text-slate-600" } else { "text-red-600" };
    rsx! {
        div { "data-testid": "step-{step.name}",
            p { class, "{step.name} — rc {step.rc}" }
            if !text.is_empty() {
                pre { class: "whitespace-pre-wrap bg-slate-50 p-2 font-mono text-[11px]", "{text}" }
            }
        }
    }
}

/// 이름표 단 글 칸 한 줄.
fn text_row(label: &'static str, mut value: Signal<String>) -> Element {
    rsx! {
        div { class: "flex items-center gap-2",
            span { class: "w-20 text-slate-500", "{label}" }
            input { "aria-label": label, value: "{value}", class: FIELD, oninput: move |event: FormEvent| value.set(event.value()) }
        }
    }
}

#[component]
pub fn NewProjectDialog(bridge: AppBridge, on_close: EventHandler<()>, on_applied: EventHandler<String>) -> Element {
    let mut defaults = use_signal(|| None::<ApplyDefaults>);
    let mut dest = use_signal(String::new);
    let mut harness = use_signal(String::new);
    let mut name = use_signal(String::new);
    let prefix = use_signal(String::new);
    let area = use_signal(String::new);
    let owner = use_signal(String::new);
    let mut upstream = use_signal(String::new);
    let mut steps = use_signal(Vec::<ApplyStep>::new);
    let mut error = use_signal(|| None::<BridgeError>);
    let mut pick_error = use_signal(|| None::<BridgeError>);
    let mut busy = use_signal(|| false);
    let mut asking = use_signal(|| false);

    // 하네스 목록과 upstream 기본값은 뒤쪽이 답한다 — 화면에 박은 상수가 없다.
    use_future({
        let bridge = bridge.clone();
        move || {
            let bridge = bridge.clone();
            async move {
                match (bridge.0.apply_defaults)().await {
                    Err(failure) => error.set(Some(failure)),
                    Ok(answer) => {
                        harness.set(answer.harnesses.first().cloned().unwrap_or_default());
                        upstream.set(answer.upstream.clone());
                        defaults.set(Some(answer));
                    }
                }
            }
        }
    });

    let pick = use_callback({
        let bridge = bridge.clone();
        move |_: ()| {
            let bridge = bridge.clone();
            spawn(async move {
                match (bridge.0.choose_folder)().await {
                    Err(failure) => pick_error.set(Some(failure)),
                    Ok(None) => {}
                    Ok(Some(path)) => {
                        pick_error.set(None);
                        name.set(folder_name(&path));
                        dest.set(path);
                    }
                }
            });
        }
    });

    let run = use_callback(move |prefix_ack: String| {
        busy.set(true);
        asking.set(false);
        let project = NewProject { dest: dest(), harness: harness(), name: name(), prefix: prefix(), area: area(),
                                   owner: owner(), upstream: upstream(), prefix_ack };
        // 성공(ok 이고 경로 있음)하면 대화가 내려가도 App 이 그 프로젝트를 다시 읽고 고른다.
        let delivered = call_and_reread((bridge.0.apply_new)(project), on_applied,
                                        |reply| reply.as_ref().ok().filter(|result| result.ok).and_then(|result| result.path.clone()));
        spawn(async move {
            match delivered.await.expect("적용 작업은 답을 보낸다") {
                Err(failure) => {
                    error.set(Some(failure.error));
                    steps.set(failure.steps);
                }
                Ok(result) => {
                    error.set(None);
                    steps.set(result.steps);
                }
            }
            busy.set(false);
        });
    });

    let shown_dest = if dest().is_empty() { NO_FOLDER.to_string() } else { dest() };
    let harnesses = defaults().map(|answer| answer.harnesses).unwrap_or_default();
    let busy_now = busy();
    let logged = steps();
    rsx! {
        div { "data-testid": "new-project",
              class: "absolute inset-8 z-10 overflow-auto rounded border border-slate-300 bg-white p-3 shadow-lg",
            div { class: "mb-2 flex items-center gap-2",
                h2 { class: "font-medium", "새 프로젝트 적용" }
                button { r#type: "button", "aria-label": "새 프로젝트 닫기", class: "ml-auto rounded p-1 hover:bg-slate-100",
                         onclick: move |_| on_close.call(()), X { size: 14 } }
            }
            if let Some(failure) = error() {
                p { role: "alert", class: "mb-2 text-red-600", "적용이 거부됐다 — {failure.message}" }
                ReceivedOutput { failure: failure.clone() }
            }
            if let Some(failure) = pick_error() {
                p { role: "alert", class: "mb-2 text-red-600", "폴더를 고르지 못했다 — {failure.message}" }
            }
            div { class: "space-y-2",
                div { class: "flex items-center gap-2",
                    span { class: "w-20 text-slate-500", "폴더" }
                    span { "data-testid": "new-dest", class: "{FIELD} inline-block truncate", "{shown_dest}" }
                    button { r#type: "button", class: "rounded border border-slate-200 px-2 py-0.5", onclick: move |_| pick.call(()),
                             "폴더 선택" }
                }
                div { class: "flex items-center gap-2",
                    span { class: "w-20 text-slate-500", "하네스" }
                    span { class: "flex gap-3",
                        for value in harnesses {
                            label { key: "{value}", class: "flex items-center gap-1",
                                input { r#type: "radio", name: "harness", value: "{value}", checked: harness() == value,
                                        onchange: {
                                            let value = value.clone();
                                            move |_| harness.set(value.clone())
                                        } }
                                "{value}"
                            }
                        }
                    }
                }
                {text_row("이름", name)}
                {text_row("prefix", prefix)}
                {text_row("area", area)}
                {text_row("owner", owner)}
                {text_row("upstream", upstream)}
                p { class: "text-[11px] text-slate-500", "upstream 은 이 관리자가 만들어진 자리에서 온다 — 사내 미러를 쓰면 여기서 바꾼다." }
            }
            div { class: "mt-3 flex items-center gap-2",
                button { r#type: "button", "data-testid": "new-apply", disabled: busy_now || dest().is_empty(),
                         class: "rounded border border-slate-800 px-2 py-0.5",
                         onclick: move |_| if asks_prefix(&prefix()) { asking.set(true) } else { run.call(String::new()) },
                         "적용" }
                if busy_now {
                    span { class: "text-[11px] text-slate-500", "적용 중" }
                }
            }
            if asking() {
                div { "data-testid": "prefix-confirm", role: "alertdialog", class: "mt-2 rounded border border-amber-300 bg-amber-50 p-2",
                    p { "새 카테고리 " span { class: "font-mono", "{prefix}" } " 를 만든다 — 승인?" }
                    p { class: "text-[11px] text-slate-600", "엔진은 새 prefix 신설에 사용자 승인을 요구한다. 승인은 이 값에만 연결된다." }
                    div { class: "mt-1 flex gap-2",
                        button { r#type: "button", "data-testid": "prefix-approve", class: "rounded border border-slate-800 px-2 py-0.5",
                                 onclick: move |_| run.call(prefix()), "승인" }
                        button { r#type: "button", "data-testid": "prefix-cancel", class: "rounded border border-slate-200 px-2 py-0.5",
                                 onclick: move |_| asking.set(false), "취소" }
                    }
                }
            }
            if !logged.is_empty() {
                div { "data-testid": "new-log", class: "mt-3 space-y-2",
                    for step in logged {
                        StepLog { key: "{step.name}", step }
                    }
                }
            }
        }
    }
}
