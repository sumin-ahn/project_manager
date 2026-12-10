//! 어댑터 전체 보기 (`AdapterMatrix.tsx`) — 파일 × 등록 프로젝트 표. 칸 값은 최신과 다른 기능 수다.
//!
//! 등록 프로젝트마다 판정 조회 한 번이라 [불러오기] 로만 돌고 주기가 없다. 프로젝트 하나가 실패해도 나머지 칸은 그대로 온다.

use crate::icons::X;
use crate::update_tab::UpdateBridge;
use dioxus::prelude::*;
use pm_manager_model::{cell_text, matrix_files, project_name, AdapterMatrixDocument, BridgeError, Reply};

#[component]
pub fn AdapterMatrix(bridge: UpdateBridge, on_close: EventHandler<()>) -> Element {
    let mut matrix = use_signal(|| None::<AdapterMatrixDocument>);
    let mut error = use_signal(|| None::<BridgeError>);
    let mut busy = use_signal(|| false);
    let load = use_callback(move |_: ()| {
        busy.set(true);
        let bridge = bridge.clone();
        spawn(async move {
            match (bridge.0.adapter_matrix)().await {
                Err(failure) => error.set(Some(failure)),
                Ok(document) => {
                    error.set(None);
                    matrix.set(Some(document));
                }
            }
            busy.set(false);
        });
    });
    let current = matrix();
    let files = current.as_ref().map(matrix_files).unwrap_or_default();
    rsx! {
        div { "data-testid": "adapter-matrix",
              class: "absolute inset-8 z-10 overflow-auto rounded border border-slate-300 bg-white p-3 shadow-lg",
            div { class: "mb-2 flex items-center gap-2",
                h2 { class: "font-medium", "어댑터 전체 보기" }
                span { class: "text-[11px] text-slate-500", "칸 = 최신과 다른 기능 수" }
                button { r#type: "button", "data-testid": "matrix-load", disabled: busy(),
                         class: "ml-auto rounded border border-slate-200 px-2 py-0.5", onclick: move |_| load.call(()), "불러오기" }
                button { r#type: "button", "aria-label": "전체 보기 닫기", class: "rounded p-1 hover:bg-slate-100",
                         onclick: move |_| on_close.call(()), X { size: 14 } }
            }
            if let Some(failure) = error() {
                p { role: "alert", class: "text-red-600", "등록부를 읽지 못했다 — {failure.message}" }
            }
            if current.is_none() && error().is_none() {
                p { class: "text-slate-500", "[불러오기] 를 누르면 등록 프로젝트 전부를 한 번 조회한다" }
            }
            if let Some(document) = current {
                table { class: "w-full",
                    thead {
                        tr {
                            th { class: "py-0.5 text-left font-medium", "파일" }
                            for (path, _) in document.entries().iter() {
                                th { key: "{path}", class: "py-0.5 text-left font-medium", {project_name(path)} }
                            }
                        }
                    }
                    tbody {
                        for file in files {
                            tr { key: "{file}", "data-testid": "matrix-row-{file}",
                                td { class: "py-0.5 font-mono text-[11px]", "{file}" }
                                for (path, entry) in document.entries().iter() {
                                    td { key: "{path}", "data-testid": "cell-{project_name(path)}-{file}", class: "py-0.5 text-[11px]",
                                        {match entry {
                                            Reply::Err { error } => rsx! {
                                                span { title: if error.stderr.is_empty() { error.message.clone() } else { error.stderr.clone() },
                                                       class: "text-red-600", "오류" }
                                            },
                                            Reply::Ok(response) => rsx! { {cell_text(response, &file)} },
                                        }}
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
