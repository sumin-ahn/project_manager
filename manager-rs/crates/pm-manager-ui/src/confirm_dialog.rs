//! 확인 대화 (`ConfirmDialog.tsx`) — 사람이 [승인] 을 누른 그 값만 `on_confirm` 으로 돌려준다.
//! 화면에서 `--user-ack <값>` 이 붙는 자리는 이 대화의 반환값뿐이다(repo 추가, 슬롯 제거, task prefix). 승인 값이 붙지 않는
//! 대화(강제 닫기)는 `value` 가 None 이라 값 줄을 그리지 않고 None 을 돌려준다.

use dioxus::prelude::*;

#[component]
pub fn ConfirmDialog(title: String, note: String, value: Option<String>, on_confirm: EventHandler<Option<String>>,
                     on_cancel: EventHandler<()>) -> Element {
    let approved = value.clone();
    rsx! {
        div { "data-testid": "confirm-dialog", role: "alertdialog", class: "rounded border border-amber-300 bg-amber-50 p-2",
            p { "{title}" }
            p { class: "text-[11px] text-slate-600", "{note}" }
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
