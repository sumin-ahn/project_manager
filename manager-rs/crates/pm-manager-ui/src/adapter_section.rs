//! 어댑터 파일 절 (`AdapterSection.tsx`) — 설정 탭 왼쪽 목록의 "어댑터 파일" 을 고르면 오른쪽에 선다. 파일별 상태·기준 버전·
//! 기능 거리·차이 둘·수용.
//!
//! [불러오기] 를 눌러야만 돈다 — 원본이 URL 이면 엔진이 받아 오므로 탭을 여는 것만으로 네트워크가 나가면 안 된다. 수용은 그 사본의
//! `sync-adapter-config --accept` 이고 관리자가 파일을 복사하지 않는다. 이 조회는 원본이 해소된 유일한 조회라 응답의 `conf` 절을
//! `on_conf_loaded` 로 넘긴다(설정 탭 배너·행 표시와 갱신 탭 한 줄이 "갱신하면 필요" 를 그 값으로 채운다).
//! 수용은 쓰는 호출이라 절보다 오래 사는 작업이 끝까지 부르고, rc 0 이면 그 프로젝트의 판정을 다시 읽는다. 절이 그 사이에
//! 내려가면(다른 절·탭·프로젝트) 수용 산출과 다시 읽은 판정은 화면에 들어가지 않는다. 판정 읽기는 절과 함께 버려진다.

use crate::update_tab::UpdateBridge;
use dioxus::prelude::*;
use futures::channel::oneshot;
use pm_manager_model::{accept_outcome, baseline_diff_text, distance_text, edited_lines, feature_value_text, latest_diff_text,
                       mode_label, short_rev, status_label, verdict_label, AdapterFile, AdapterResponse, BridgeError,
                       ChannelFile, CommandResult, ConfSection};
use std::collections::BTreeMap;

/// 한 파일 아래에 펼친 것 — 기능 표 또는 차이 둘. 파일마다 하나만 열린다.
#[derive(Clone, Copy, PartialEq)]
enum Panel {
    Features,
    Diff,
}

const ROW_BUTTON: &str = "rounded border border-slate-200 px-1";

#[component]
pub fn AdapterSection(path: String, bridge: UpdateBridge, on_conf_loaded: EventHandler<ConfSection>) -> Element {
    let mut section = use_signal(|| None::<AdapterResponse>);
    let mut error = use_signal(|| None::<BridgeError>);
    let mut busy = use_signal(|| false);
    let mut opened = use_signal(BTreeMap::<String, Panel>::new);
    let mut outcome = use_signal(|| None::<String>);

    // 판정 읽기의 답을 절에 넣는다 — [불러오기] 와 수용 성공 뒤가 같은 길이다. 실패해도 마지막 판정은 지우지 않는다.
    let mut take_reading = move |reply: Result<AdapterResponse, BridgeError>| match reply {
        Err(failure) => error.set(Some(failure)),
        Ok(document) => {
            error.set(None);
            on_conf_loaded.call(document.conf.clone());
            section.set(Some(document));
        }
    };
    let load = use_callback({
        let (bridge, path) = (bridge.clone(), path.clone());
        move |_: ()| {
            busy.set(true);
            let reading = (bridge.0.adapters)(path.clone());
            spawn(async move {
                take_reading(reading.await);
                busy.set(false);
            });
        }
    });
    let accept = use_callback({
        let (bridge, path) = (bridge.clone(), path.clone());
        move |relpath: String| {
            busy.set(true);
            let (accepted, reread) = accept_and_reread(&bridge, path.clone(), relpath);
            spawn(async move {
                let reply = accepted.await.expect("수용 작업은 답을 보낸다");
                outcome.set(accept_outcome(&reply));
                if matches!(&reply, Ok(result) if result.rc == 0) {
                    take_reading(reread.await.expect("수용 rc 0 뒤 작업은 다시 읽은 판정을 보낸다"));
                }
                busy.set(false);
            });
        }
    });
    let mut toggle = move |file: String, panel: Panel| {
        let mut table = opened.write();
        if table.get(&file) == Some(&panel) {
            table.remove(&file);
        } else {
            table.insert(file, panel);
        }
    };

    let current = section();
    let busy_now = busy();
    let open_now = opened();
    let channels: Vec<ChannelFile> = current.as_ref().map(|document| document.files.iter().filter_map(|file| match file {
        AdapterFile::Channel(channel) => Some(channel.clone()),
        AdapterFile::Instance(_) => None,
    }).collect()).unwrap_or_default();
    let with_panel = |panel: Panel| -> Vec<ChannelFile> {
        channels.iter().filter(|file| open_now.get(&file.path) == Some(&panel)).cloned().collect()
    };
    let feature_panels = with_panel(Panel::Features);
    let diff_panels = with_panel(Panel::Diff);
    rsx! {
        section { "data-testid": "adapter-section", class: "border-t border-slate-200 pt-3",
            div { class: "mb-1 flex items-center gap-2",
                h2 { class: "font-medium", "어댑터 파일" }
                if let Some(document) = current.as_ref() {
                    span { class: "font-mono text-[11px] text-slate-500", "소스 {document.source}" }
                }
                button { r#type: "button", "data-testid": "adapter-load", disabled: busy_now,
                         class: "ml-auto rounded border border-slate-200 px-2 py-0.5", onclick: move |_| load.call(()), "불러오기" }
            }
            if let Some(failure) = error() {
                p { role: "alert", class: "text-red-600",
                    "어댑터 판정을 읽지 못했습니다. {failure.message}"
                    if !failure.stderr.is_empty() {
                        span { class: "ml-1 font-mono text-[11px]", "{failure.stderr}" }
                    }
                }
            }
            if let Some(text) = outcome() {
                pre { "data-testid": "adapter-outcome", class: "whitespace-pre-wrap bg-slate-50 p-2 font-mono text-[11px]", "{text}" }
            }
            if current.is_none() && error().is_none() {
                p { class: "text-slate-500", "[불러오기]를 누르면 판정을 가져옵니다. 원본을 찾는 데 시간이 걸립니다." }
            }
            if let Some(document) = current {
                table { class: "w-full",
                    tbody {
                        for (path, file) in document.files.into_iter().map(|file| (file.path().to_string(), file)) {
                            tr { key: "{path}", "data-testid": "adapter-{path}", class: "align-top",
                                td { class: "w-64 break-all py-0.5 font-mono text-[11px]", "{path}" }
                                {match file {
                                    AdapterFile::Channel(channel) => rsx! {
                                        td { class: "w-24 py-0.5 text-[11px]", "{channel.harness}" }
                                        td { class: "w-24 py-0.5 text-[11px]", {mode_label(channel.mode)} }
                                        td { class: "w-28 py-0.5 text-[11px]", {status_label(channel.status.as_deref())} }
                                        td { class: "w-28 py-0.5 font-mono text-[11px] text-slate-500", {short_rev(channel.template_rev.as_deref())} }
                                        td { class: "py-0.5 text-[11px] text-slate-500",
                                             {format!("{}{}", distance_text(channel.distance), edited_lines(&channel.diff_lines))} }
                                        td { class: "w-56 py-0.5 text-right text-[11px] whitespace-nowrap",
                                            button { r#type: "button", class: ROW_BUTTON,
                                                     onclick: { let path = channel.path.clone(); move |_| toggle(path.clone(), Panel::Features) },
                                                     "기능 보기" }
                                            button { r#type: "button", class: "ml-1 {ROW_BUTTON}",
                                                     onclick: { let path = channel.path.clone(); move |_| toggle(path.clone(), Panel::Diff) },
                                                     "차이" }
                                            // 판정 없는 행(대개 파일 없음)은 수용할 대상이 없어 단추를 끈다.
                                            button { r#type: "button", class: "ml-1 {ROW_BUTTON}", disabled: busy_now || channel.status.is_none(),
                                                     onclick: { let path = channel.path.clone(); move |_| accept.call(path.clone()) },
                                                     "수용" }
                                        }
                                    },
                                    AdapterFile::Instance(instance) => rsx! {
                                        td { class: "py-0.5 text-[11px] text-slate-500", colspan: "6",
                                             "인스턴스 소유 · {status_label(Some(&instance.status))}" }
                                    },
                                }}
                            }
                        }
                    }
                }
            }
            for file in feature_panels {
                table { key: "{file.path}", "data-testid": "features-{file.path}", class: "w-full",
                    tbody {
                        for feature in file.features.iter() {
                            tr { key: "{feature.name}",
                                td { class: "w-64 py-0.5 pl-4 text-[11px]", "▸ {feature.name}" }
                                td { class: "py-0.5 font-mono text-[11px] text-slate-500",
                                     {format!("{} → {}", feature_value_text(feature.project.as_ref()), feature_value_text(feature.latest.as_ref()))} }
                                td { class: "w-20 py-0.5 text-[11px]", {verdict_label(feature.verdict)} }
                            }
                        }
                    }
                }
            }
            for file in diff_panels {
                div { key: "{file.path}", "data-testid": "diff-{file.path}", class: "space-y-1",
                    p { class: "text-[11px] text-slate-500", "설치 기준 ↔ 현재" }
                    pre { class: "whitespace-pre-wrap bg-slate-50 p-2 font-mono text-[11px]",
                          {baseline_diff_text(file.diff_vs_baseline.as_deref())} }
                    p { class: "text-[11px] text-slate-500", "현재 ↔ 최신" }
                    pre { class: "whitespace-pre-wrap bg-slate-50 p-2 font-mono text-[11px]", {latest_diff_text(&file.diff_vs_latest)} }
                }
            }
        }
    }
}

/// 수용 하나를 절보다 오래 사는 작업에서 끝까지 부르고, rc 0 이면 같은 프로젝트의 판정을 다시 읽는다(React 의 `await load()`).
/// 수용 답과 다시 읽은 판정은 차례로 두 받는 쪽에 보낸다. 받는 쪽은 절의 작업이 기다리므로 절이 내려가면 함께 버려진다.
fn accept_and_reread(bridge: &UpdateBridge, path: String, relpath: String)
                     -> (oneshot::Receiver<Result<CommandResult, BridgeError>>, oneshot::Receiver<Result<AdapterResponse, BridgeError>>) {
    let (deliver_accept, accepted) = oneshot::channel();
    let (deliver_reading, reread) = oneshot::channel();
    let accept = (bridge.0.adapter_accept)(path.clone(), relpath);
    let bridge = bridge.clone();
    dioxus::core::spawn_forever(async move {
        let reply = accept.await;
        let rereads = matches!(&reply, Ok(result) if result.rc == 0);
        if deliver_accept.send(reply).is_err() {
            // 절이 내려갔다 — 산출은 넣을 자리가 없다. 뒤쪽은 이미 썼으므로 다시 읽기는 그대로 한다.
        }
        if rereads {
            let reading = (bridge.0.adapters)(path).await;
            if deliver_reading.send(reading).is_err() {
                // 절이 내려갔다 — 다시 읽은 판정은 넣을 자리가 없다.
            }
        }
    });
    (accepted, reread)
}
