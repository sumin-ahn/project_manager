//! 질문형 (`QuestionMode.tsx`) — 편집형과 같은 항목 목록을 한 번에 하나씩 묻는다(별도 화면이 아니라 표시 모드다).
//! 기본값이 있는 항목은 Enter 로 넘어가고, 끝나면 모은 답을 편집형과 같은 저장 경로로 한 번에 보낸다. 값이 없는 항목은
//! 엔진이 준 권장값으로 미리 채운다. 그 절을 켜는 스위치가 꺼진 항목은 묻지 않는다.

use dioxus::prelude::*;
use pm_manager_model::{next_asked, prefill, recommended_updates, unset_hint, ConfValues, Edits, SettingRow};

#[component]
pub fn QuestionMode(rows: Vec<SettingRow>, values: ConfValues, on_finish: EventHandler<Edits>) -> Element {
    let mut index = use_signal(|| next_asked(&rows, 0, &values, &Edits::default()));
    let mut updates = use_signal(Edits::default);
    let row = rows.get(index()).cloned();
    let mut draft = use_signal(|| row.as_ref().map(|row| prefill(row, &values)).unwrap_or_default());
    // 묻는 항목이나 파일 값이 바뀌면 칸을 그 항목의 미리 채울 값으로 되돌린다(React `useEffect([row, values])`).
    use_effect(use_reactive!(|row, values| {
        if let Some(row) = &row {
            draft.set(prefill(row, &values));
        }
    }));

    let Some(row) = row else {
        return rsx! { p { class: "text-slate-500", "물어볼 항목이 없습니다." } };
    };
    let total = rows.len();
    let filled = recommended_updates(&rows, &values);
    let filled_count = filled.len();
    let hint = format!("{}{}{}", unset_hint(&row), if row.required { " · 필수" } else { "" },
                       row.recommended.as_ref().map(|value| format!(" · 권장 {value}")).unwrap_or_default());
    let mut advance = {
        let (rows, values, row) = (rows.clone(), values.clone(), row.clone());
        move || {
            let before = values.get(&row.key).unwrap_or("").to_string();
            let mut next = updates();
            if draft() != before {
                next.set(&row.key, Some(draft()));
            }
            updates.set(next.clone());
            let following = next_asked(&rows, index() + 1, &values, &next);
            if following < rows.len() {
                index.set(following);
            } else {
                on_finish.call(next);
            }
        }
    };
    let mut on_enter = advance.clone();

    rsx! {
        section { "data-testid": "question-mode", class: "space-y-2",
            p { class: "text-[11px] text-slate-500", "{index() + 1} / {total} · Enter 로 다음 항목" }
            if index() == 0 && filled_count > 0 {
                button { r#type: "button", "data-testid": "fill-recommended", class: "rounded border border-slate-200 px-2 py-0.5",
                         onclick: move |_| on_finish.call(filled.clone()), "권장값으로 모두 채우기 ({filled_count}개)" }
            }
            p { "data-testid": "question-key", title: "{row.key}", "{row.label}" }
            p { class: "text-[11px] text-slate-500", "{row.description}" }
            div { class: "flex items-center gap-2",
                input { "aria-label": "{row.key} 값", value: "{draft}", class: "w-[36rem] rounded border border-slate-200 px-1",
                        onmounted: move |event: MountedEvent| async move {
                            event.set_focus(true).await.expect("질문 칸에 초점을 두지 못했다");
                        },
                        oninput: move |event: FormEvent| draft.set(event.value()),
                        onkeydown: move |event: KeyboardEvent| {
                            if event.key() == Key::Enter {
                                on_enter();
                            }
                        } }
                span { class: "text-[11px] text-slate-500", "{hint}" }
                button { r#type: "button", class: "rounded border border-slate-200 px-2 py-0.5", onclick: move |_| advance(),
                         "다음" }
            }
        }
    }
}
