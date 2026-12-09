//! 현황 탭 슬롯 행 아래에 서는 그 슬롯의 브랜치 관계와 원격 정보 (`SlotRemote.tsx` 의 컴포넌트).
//! 줄 만들기는 `pm_manager_model::slot_lines` 다.

use dioxus::prelude::*;
use pm_manager_model::{lineage_lines, remote_lines, Entry, SlotRow};

#[component]
pub fn SlotRemote(row: SlotRow, remote: Option<Entry>) -> Element {
    let value = remote.as_ref()
        .and_then(|last| last.status.as_ref())
        .and_then(|document| document.slots.iter().find(|other| other.slot == row.slot))
        .and_then(|other| other.remote.clone());
    let mut lines = lineage_lines(&row);
    lines.extend(remote_lines(value.as_ref(), remote.as_ref()));
    rsx! {
        div { "data-testid": "slot-remote-{row.slot}", class: "font-mono text-[11px] text-slate-500",
            for line in lines {
                div { key: "{line}", "{line}" }
            }
        }
    }
}
