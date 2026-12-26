//! 확인 대화 (`ConfirmDialog.tsx`) — 사람이 [승인] 을 누른 그 값만 `on_confirm` 으로 돌려준다.
//! 화면에서 `--user-ack <값>` 이 붙는 자리는 이 대화의 반환값(repo 추가, 슬롯 제거, task prefix)과, 이름 바꾸기 창이 미리보기에서 받아
//! [바꾸기] 로 그대로 부르는 엔진의 낱말 둘뿐이다. 승인 값이 붙지 않는 대화(강제 닫기, 세션 끝내기)는 `value` 가 None 이라 값 줄을 그리지 않고 None 을 돌려준다.

use dioxus::prelude::*;

#[component]
pub fn ConfirmDialog(title: String, note: String, value: Option<String>, on_confirm: EventHandler<Option<String>>,
                     on_cancel: EventHandler<()>) -> Element {
    let approved = value.clone();
    rsx! {
        div { "data-testid": "confirm-dialog", role: "alertdialog", class: "rounded border border-amber-300 bg-amber-50 p-2",
            p { "{title}" }
            p { class: "whitespace-pre-line break-words text-[11px] text-slate-600", "{note}" }
            if let Some(value) = value {
                p { class: "font-mono text-[11px]", "data-testid": "confirm-value", "--user-ack {value}" }
            }
            div { class: "mt-1 flex gap-2",
                button { r#type: "button", "data-testid": "confirm-approve", class: "rounded border border-slate-800 px-2 py-0.5",
                         onclick: move |_| on_confirm.call(approved.clone()), "승인" }
                button { r#type: "button", "data-testid": "confirm-cancel", class: "rounded border border-slate-200 px-2 py-0.5",
                         onclick: move |_| on_cancel.call(()), "취소" }
            }
        }
    }
}
