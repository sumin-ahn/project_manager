//! 설정 탭 (`SettingsTab.tsx`) — 왼쪽 목록 + 고른 절의 행(편집형·질문형) + 설정 완전성 배너.
//!
//! 항목 목록의 정본은 그 사본의 키 레지스트리이고 판정은 그 사본의 `status --json` 의 `conf` 절이다. 화면은 둘을 겹쳐 그릴 뿐
//! 값을 스스로 판정하지 않는다. 두 조회(`conf_keys`·`conf_values`)는 이 탭이 부르지 않는다 — 프로젝트를 고를 때 App 이 받아
//! 프로젝트별로 들고 있다. 저장·되돌리기·원본 위치 전환 뒤에는 App 이 설정 두 조회와 가벼운 절을 다시 읽는다(낙관적 갱신 없음).
//! 왼쪽 목록의 "어댑터 파일" 을 고르면 오른쪽에 어댑터 절이 선다. 그 절이 받아 온 판정의 "갱신하면 필요" 목록이 배너·행 표시의
//! 다섯 번째 목록을 채운다(가벼운 절은 원본을 해소하지 않아 그 목록이 늘 null 이다).

use crate::adapter_section::AdapterSection;
use crate::{call_and_reread, error_detail};
use crate::question_mode::QuestionMode;
use crate::run::use_optional_project_run;
use crate::update_tab::UpdateBridge;
use dioxus::prelude::*;
use futures::future::LocalBoxFuture;
use pm_manager_model::{
    applied_text, banner_text, budget_harness, build_items, build_sections, field_blocked, field_of, field_view, foldable,
    inherited_text, is_present, marked_keys, mismatch_text, new_platform_key, off_reason, pick_label, question_rows, set_toggle_label,
    toggle_edits, unset_hint, value_names,
    value_of, BridgeError, CommandResult, ConfSaveResult, ConfSection, CtxBudget, DelegateModelsDocument, Edits,
    Entry, FieldInput, FieldView, GroupItem, SettingRow, SettingsEntry, ADAPTER_NAV, EXTRA_GROUP, REAPPLY_LABEL,
    UPSTREAM_PATH_KEY,
};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

const INPUT: &str = "w-full rounded border border-slate-200 px-1 font-mono text-[11px]";
/// 직접 정하지 않은 칸·스위치가 꺼진 칸.
const GREY: &str = "block min-w-0 break-words text-[11px] text-slate-400";
/// 고르기에서 글 칸으로 돌아가는 항목 — 목록 밖 값을 칠 자리다.
const MANUAL_OPTION: &str = "직접 입력";
/// 모듈의 줄에 값을 물려주는 줄의 설명.
const GIVES_VALUES: &str = "범용 구현의 값이고, 비어 있는 모듈 줄도 이 값을 쓴다";
/// 그 모델의 변형 목록이 비었을 때 칸에 서는 말.
const NO_VARIANT: &str = "없음";
/// 조회 응답에 지금 모델이 없을 때.
const MODEL_NOT_LISTED: &str = "목록에 이 모델이 없습니다";

type Reply<T> = Result<T, BridgeError>;

/// 설정 탭이 바깥을 쓰는 자리 — 뒤쪽 호출 넷, 브라우저 저장소의 "설정 안 함 항목 보기", 브라우저 시각 글
/// (`toLocaleString()`). 화면은 `app.rs` 가 만들고, 시험은 가짜를 넣는다.
pub struct SettingsCalls {
    pub conf_save: Box<dyn Fn(String, Edits) -> LocalBoxFuture<'static, Reply<ConfSaveResult>>>,
    pub conf_reset: Box<dyn Fn(String, String) -> LocalBoxFuture<'static, Reply<ConfSaveResult>>>,
    pub delegate_models: Box<dyn Fn(String, String) -> LocalBoxFuture<'static, Reply<DelegateModelsDocument>>>,
    pub upstream_set: Box<dyn Fn(String, String) -> LocalBoxFuture<'static, Reply<CommandResult>>>,
    pub load_show_unset: Box<dyn Fn() -> bool>,
    pub save_show_unset: Box<dyn Fn(bool)>,
    pub local_time: Box<dyn Fn(&str) -> String>,
}

#[derive(Clone)]
pub struct SettingsBridge(pub(crate) Rc<SettingsCalls>);

impl SettingsBridge {
    pub fn new(calls: SettingsCalls) -> Self {
        Self(Rc::new(calls))
    }
}

/// 같은 할당일 때만 같다.
impl PartialEq for SettingsBridge {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// 설정 탭. 프로젝트를 고르기 전에는 안내만 낸다. `adapter_conf` 는 어댑터 절이 받아 온 판정이다(전이면 None).
/// `start_asking` 이 참이면 질문형으로 열리고, 값이 바뀌면 표시 모드가 그 값을 따라간다(갓 적용한 프로젝트).
#[component]
pub fn SettingsTab(light: Option<Entry>, settings: Option<SettingsEntry>, bridge: SettingsBridge,
                   on_reload: EventHandler<String>, update_bridge: UpdateBridge, adapter_conf: Option<ConfSection>,
                   on_adapter_conf: EventHandler<ConfSection>, start_asking: bool) -> Element {
    let Some(run) = use_optional_project_run() else {
        return rsx! { p { class: "px-4 py-3 text-slate-500", "프로젝트를 고르면 설정이 나타납니다." } };
    };
    rsx! {
        SettingsTabBody { path: run.path, light, settings, bridge, on_reload, update_bridge, adapter_conf, on_adapter_conf,
                          start_asking }
    }
}

/// 행 하나의 표식 — 필수 누락·모르는 항목·갱신하면 필요.
#[component]
fn RowMarks(row_key: String, conf: ConfSection) -> Element {
    let latest = conf.missing_for_latest.as_ref().is_some_and(|list| list.contains(&row_key));
    rsx! {
        if conf.missing_required.contains(&row_key) {
            span { class: "text-red-600", "! 필수 누락" }
        }
        if conf.unknown.contains(&row_key) {
            span { class: "text-amber-700", "모르는 항목" }
        }
        if latest {
            span { class: "rounded bg-amber-100 px-1 text-amber-700", "갱신하면 필요" }
        }
    }
}

/// 값 하나를 고치는 칸 — 꼴은 그 키의 `choices` 가 정한다(`field_view`). 켠 칸에만 선다. 그 모델이 받는 변형이 없으면
/// 지금 값은 버려질 값이라 고친 값을 지움으로 둔다(저장이 그 줄을 지운다).
#[component]
fn ValueField(row: SettingRow, value: String, depends_value: Option<String>, depends_label: String,
              variants_model: Option<String>, variants_label: String, fetched: Option<DelegateModelsDocument>,
              fetch_error: Option<BridgeError>, manual: bool, busy: bool, on_change: EventHandler<String>,
              on_clear: EventHandler<()>, on_fetch: EventHandler<()>, on_manual: EventHandler<()>) -> Element {
    let input = FieldInput { row: &row, value: &value, depends_value: depends_value.as_deref(),
                             variants_model: variants_model.as_deref(), fetched: fetched.as_ref(), manual };
    let view = field_view(&input);
    let blocked = field_blocked(&input);
    let no_variant = view == FieldView::NoVariant;
    let has_value = !value.is_empty();
    use_effect(use_reactive!(|no_variant, has_value| {
        if no_variant && has_value {
            on_clear.call(());
        }
    }));
    let hint = if blocked {
        Some(format!("먼저 {depends_label} 를 고르세요"))
    } else if variants_model.as_deref() == Some("") {
        Some(format!("먼저 {variants_label} 를 고르세요"))
    } else {
        None
    };
    let label = row.key.clone();
    match view {
        FieldView::Text => rsx! {
            input { "aria-label": "{label}", value: "{value}", class: INPUT,
                    oninput: move |event: FormEvent| on_change.call(event.value()) }
        },
        FieldView::Select { items, manual_option } => rsx! {
            span { class: "flex flex-wrap items-center gap-1",
                select { "aria-label": "{label}", class: INPUT,
                         onchange: move |event: FormEvent| {
                             let picked = event.value();
                             if manual_option && picked == MANUAL_OPTION {
                                 on_manual.call(());
                             } else {
                                 on_change.call(picked);
                             }
                         },
                    option { value: "", selected: value.is_empty(), "{pick_label()}" }
                    for item in items {
                        option { key: "{item}", value: "{item}", selected: item == value, "{item}" }
                    }
                    if manual_option {
                        option { value: MANUAL_OPTION, selected: false, "{MANUAL_OPTION}" }
                    }
                }
                if let Some(hint) = hint {
                    span { class: "text-[11px] text-slate-500", "{hint}" }
                }
            }
        },
        FieldView::Fetch { free_text } => rsx! {
            span { class: "flex flex-wrap items-center gap-1",
                if free_text {
                    input { "aria-label": "{label}", value: "{value}", class: INPUT,
                            oninput: move |event: FormEvent| on_change.call(event.value()) }
                } else {
                    span { class: GREY, "{value}" }
                }
                button { r#type: "button", "data-testid": "models-{label}", disabled: blocked || busy, title: hint,
                         class: "whitespace-nowrap rounded border border-slate-200 px-1", onclick: move |_| on_fetch.call(()),
                         "목록 불러오기" }
                if let Some(error) = fetch_error {
                    span { class: "min-w-0 break-words text-[11px] text-red-600",
                           {format!("{}{}", error.message, if error.stderr.is_empty() { String::new() } else { format!(" — {}", error.stderr) })} }
                }
            }
        },
        FieldView::NotListed => rsx! {
            span { class: "flex flex-wrap items-center gap-1",
                span { class: GREY, "{value}" }
                span { class: "text-[11px] text-amber-700", "{MODEL_NOT_LISTED}" }
            }
        },
        FieldView::NoVariant => rsx! { span { class: "text-[11px] text-slate-500", "{NO_VARIANT}" } },
    }
}

/// 이름 칸 — 이름을 크게, 설명은 그 아래 작은 글씨. 설명 줄의 마우스 올림 안내는 설정 키 하나다.
fn name_cell(label: &str, key: &str, description: &str) -> Element {
    rsx! {
        td { class: "w-2/5 py-1 pr-3 align-top",
            div { class: "break-words", "{label}" }
            div { class: "break-words text-[11px] text-slate-500", title: "{key}", "{description}" }
        }
    }
}

#[component]
fn SettingsTabBody(path: String, light: Option<Entry>, settings: Option<SettingsEntry>, bridge: SettingsBridge,
                   on_reload: EventHandler<String>, update_bridge: UpdateBridge, adapter_conf: Option<ConfSection>,
                   on_adapter_conf: EventHandler<ConfSection>, start_asking: bool) -> Element {
    let mut error = use_signal(|| None::<BridgeError>);
    let mut edits = use_signal(Edits::default);
    let mut new_key = use_signal(String::new);
    let mut upstream_draft = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);
    let mut command = use_signal(|| None::<String>);
    let mut asking = use_signal(|| start_asking);
    // 갓 적용한 프로젝트는 질문형으로 열린다 — 값이 바뀌면 표시 모드가 따라간다(React `useEffect([path, startAsking])`, 프로젝트는
    // 이 몸체를 새로 만든다).
    use_effect(use_reactive!(|start_asking| asking.set(start_asking)));
    // [목록 불러오기] 가 받아 온 것 — 하네스별 최근 응답 하나.
    let mut models = use_signal(BTreeMap::<String, DelegateModelsDocument>::new);
    // "직접 정함" 을 이 화면에서 껐다 켠 행·세트 — 판정의 기본은 conf 에 그 줄이 있느냐이고 이 표는 그 위의 명시 조작이다.
    let mut set_keys = use_signal(BTreeMap::<String, bool>::new);
    let mut model_errors = use_signal(BTreeMap::<String, BridgeError>::new);
    let mut manual = use_signal(BTreeSet::<String>::new);
    let mut show_unset = use_signal({
        let bridge = bridge.clone();
        move || (bridge.0.load_show_unset)()
    });
    let mut selected_nav = use_signal(|| None::<String>);

    let save = use_callback({
        let (bridge, path) = (bridge.clone(), path.clone());
        move |updates: Edits| {
            if updates.is_empty() {
                return;
            }
            busy.set(true);
            let reread = path.clone();
            let reply = call_and_reread((bridge.0.conf_save)(path.clone(), updates), on_reload,
                                        move |reply| reply.is_ok().then_some(reread));
            spawn(async move {
                match reply.await.expect("설정 호출 작업은 답을 보낸다") {
                    Err(failure) => error.set(Some(failure)),
                    Ok(result) => {
                        error.set(None);
                        edits.set(Edits::default());
                        set_keys.set(BTreeMap::new());
                        command.set(applied_text(&result.applied));
                    }
                }
                busy.set(false);
            });
        }
    });
    let reset = use_callback({
        let (bridge, path) = (bridge.clone(), path.clone());
        move |key: String| {
            busy.set(true);
            let reread = path.clone();
            let reply = call_and_reread((bridge.0.conf_reset)(path.clone(), key), on_reload,
                                        move |reply| reply.is_ok().then_some(reread));
            spawn(async move {
                match reply.await.expect("설정 호출 작업은 답을 보낸다") {
                    Err(failure) => error.set(Some(failure)),
                    Ok(result) => {
                        error.set(None);
                        command.set(applied_text(&result.applied));
                    }
                }
                busy.set(false);
            });
        }
    });
    let set_upstream = use_callback({
        let (bridge, path) = (bridge.clone(), path.clone());
        move |value: String| {
            busy.set(true);
            let reread = path.clone();
            let reply = call_and_reread((bridge.0.upstream_set)(path.clone(), value), on_reload,
                                        move |response| matches!(response, Ok(result) if result.rc == 0).then_some(reread));
            spawn(async move {
                let response = reply.await.expect("설정 호출 작업은 답을 보낸다");
                command.set(Some(match &response {
                    Err(failure) => error_detail(failure),
                    Ok(result) if result.rc == 0 => result.stdout.clone(),
                    Ok(result) => result.stderr.clone(),
                }));
                busy.set(false);
            });
        }
    });
    let load_models = use_callback({
        let (bridge, path) = (bridge.clone(), path.clone());
        move |harness: String| {
            busy.set(true);
            let (bridge, path) = (bridge.clone(), path.clone());
            spawn(async move {
                match (bridge.0.delegate_models)(path, harness.clone()).await {
                    Err(failure) => {
                        model_errors.write().insert(harness, failure);
                    }
                    Ok(document) => {
                        model_errors.write().remove(&harness);
                        models.write().insert(harness, document);
                    }
                }
                busy.set(false);
            });
        }
    });

    let settings = settings.unwrap_or_default();
    let status = light.as_ref().and_then(|entry| entry.status.clone());
    let (Some(keys), Some(values), Some(status)) = (settings.keys.clone(), settings.values.clone(), status) else {
        let failed = settings.error.as_ref().or_else(|| light.as_ref().and_then(|entry| entry.error.as_ref()))
            .map(|failure| failure.message.clone());
        return rsx! {
            p { class: "px-4 py-3 text-slate-500",
                {failed.map(|message| format!("설정을 읽지 못했습니다. {message}")).unwrap_or_else(|| "설정을 불러오는 중입니다.".to_string())}
            }
        };
    };
    // 다섯 번째 목록(`missing_for_latest`)만 어댑터 절이 받아 온 값으로 바꾼다. 나머지 넷은 가벼운 절이 더 새 값이다.
    let mut conf = status.conf.clone();
    if let Some(adapter) = adapter_conf {
        conf.missing_for_latest = adapter.missing_for_latest;
    }
    let edits_now = edits();
    let sections = build_sections(&keys, &value_names(&values, &edits_now));
    let changed_count = edits_now.len();
    let busy_now = busy();
    let asking_now = asking();
    let show_unset_now = show_unset();
    let rows_in_order: Vec<SettingRow> = sections.iter().flat_map(|section| section.rows.clone()).collect();
    let unit_labels: BTreeMap<String, String> = keys.keys.iter().flat_map(|entry| entry.unit_labels.clone()).collect();
    let marked = marked_keys(&conf);
    // 절을 켜는 스위치 — 이것이 접히면 켤 자리가 보이지 않는다.
    let switches: BTreeSet<String> =
        rows_in_order.iter().filter_map(|row| row.governed_by.as_ref().map(|governor| governor.key.clone())).collect();
    let folds = |row: &SettingRow| {
        !edits_now.contains(&row.key) && !switches.contains(&row.key)
            && foldable(row, value_of(&values, &edits_now, &row.key), &marked)
    };
    let folded_item = |item: &GroupItem| match item {
        GroupItem::Key(row) => folds(row),
        GroupItem::Unit { cells, .. } => cells.iter().all(|cell| folds(cell)),
    };
    let default_of = |key: &str| rows_in_order.iter().find(|row| row.key == key).and_then(|row| row.default.clone());
    let switched_off = |row: &SettingRow| -> Option<String> {
        let governor = row.governed_by.as_ref()?;
        off_reason(Some(governor), value_of(&values, &edits_now, &governor.key), default_of(&governor.key).as_deref())
    };
    let label_of_key = |key: &str| keys.keys.iter().find(|entry| entry.key == key).map(|entry| entry.label.clone())
        .unwrap_or_else(|| key.to_string());
    let field_label = |key: &str| keys.unit_fields.get(field_of(key)).cloned().unwrap_or_else(|| label_of_key(key));
    let upstream_group = keys.keys.iter().find(|entry| entry.key == UPSTREAM_PATH_KEY).map(|entry| entry.group.clone());
    let mut nav_items: Vec<(String, String, usize)> = sections.iter().map(|section| {
        let label = keys.group_labels.get(&section.group).cloned().unwrap_or_else(|| section.group.clone());
        (section.group.clone(), label, section.rows.iter().filter(|row| marked.contains(&row.key)).count())
    }).collect();
    nav_items.push((ADAPTER_NAV.to_string(), ADAPTER_NAV.to_string(), 0));
    // 첫 진입은 손볼 것이 있는 첫 절이다(없으면 첫 절).
    let current = selected_nav().or_else(|| nav_items.iter().find(|item| item.2 > 0).map(|item| item.0.clone()))
        .or_else(|| nav_items.first().map(|item| item.0.clone()));
    let chosen = sections.iter().find(|section| Some(&section.group) == current.as_ref()).cloned();
    let items = chosen.as_ref().map(|section| build_items(&section.rows)).unwrap_or_default();
    let folded_count = items.iter().filter(|item| folded_item(item)).count();
    let shown: Vec<GroupItem> = items.iter().filter(|item| show_unset_now || !folded_item(item)).cloned().collect();
    let mut off_reasons: Vec<String> = Vec::new();
    for reason in chosen.iter().flat_map(|section| section.rows.iter().filter_map(|row| switched_off(row))) {
        if !off_reasons.contains(&reason) {
            off_reasons.push(reason);
        }
    }

    let checkbox = |flag: String, rows: Vec<SettingRow>, on: bool, off: bool| -> Element {
        let values = values.clone();
        rsx! {
            input { r#type: "checkbox", "aria-label": "{flag} {set_toggle_label()}", checked: on, disabled: busy_now || off,
                    onchange: move |event: FormEvent| {
                        let next = event.checked();
                        set_keys.write().insert(flag.clone(), next);
                        toggle_edits(&mut edits.write(), &rows, &values, next);
                    } }
        }
    };
    // 직접 정하지 않았거나 스위치가 꺼진 칸 — 값이 있으면 그 값, 없으면 물려받을 값이나 안 정했을 때 일어나는 일.
    let grey = |row: &SettingRow, on: bool| -> Element {
        let text = if on {
            value_of(&values, &edits_now, &row.key).to_string()
        } else {
            inherited_text(row, &rows_in_order, &keys.units, &values, &edits_now).unwrap_or_else(|| unset_hint(row))
        };
        rsx! { span { class: GREY, "{text}" } }
    };
    let field = |row: &SettingRow| -> Element {
        let choices = row.choices.as_ref();
        let depends = choices.and_then(|choices| choices.depends_on.clone());
        let depends_value = depends.as_ref().map(|key| value_of(&values, &edits_now, key).to_string());
        let fetch = choices.and_then(|choices| choices.fetch.as_ref());
        let harness = fetch.and_then(|fetch| fetch.value.clone()).or_else(|| depends_value.clone()).unwrap_or_default();
        let variants_of = fetch.and_then(|fetch| fetch.variants_of.clone());
        let fetching = fetch.is_some() && !harness.is_empty();
        let fetched = fetching.then(|| models.read().get(&harness).cloned().or_else(|| settings.models.get(&harness).cloned()))
            .flatten();
        let fetch_error = fetching.then(|| model_errors.read().get(&harness).cloned()).flatten();
        let (change_key, clear_key, fetch_key, manual_key) = (row.key.clone(), row.key.clone(), row.key.clone(), row.key.clone());
        rsx! {
            ValueField {
                row: row.clone(),
                value: value_of(&values, &edits_now, &row.key).to_string(),
                depends_value,
                depends_label: depends.as_deref().map(|key| field_label(key)).unwrap_or_default(),
                variants_model: variants_of.as_ref().map(|key| value_of(&values, &edits_now, key).to_string()),
                variants_label: variants_of.as_deref().map(|key| field_label(key)).unwrap_or_default(),
                fetched,
                fetch_error,
                manual: manual.read().contains(&row.key),
                busy: busy_now,
                on_change: move |next: String| edits.write().set(&change_key, Some(next)),
                on_clear: move |_| edits.write().set(&clear_key, None),
                on_fetch: move |_| {
                    manual.write().remove(&fetch_key);
                    load_models.call(harness.clone());
                },
                on_manual: move |_| {
                    manual.write().insert(manual_key.clone());
                },
            }
        }
    };
    // 도구별 사용 한도 행 아래의 압축 한도 기록 — 설치된 도구 행에만 선다. 단추는 저장된 값으로 저장 경로를 다시 태운다.
    let budget_block = |key: &str| -> Element {
        let Some(harness) = budget_harness(key) else { return rsx! {} };
        let Some(budget) = conf.ctx_budget.get(harness) else { return rsx! {} };
        if !status.harnesses.iter().any(|name| name == harness) {
            return rsx! {};
        }
        let reapply = {
            let mut updates = Edits::default();
            updates.set(key, values.get(key).map(str::to_string));
            updates
        };
        let lines = match budget {
            CtxBudget::Ok { models, c, e, p, applied_at, basis_text, settings_mismatch } => {
                let time = (bridge.0.local_time)(applied_at);
                let mismatch = (!settings_mismatch.is_empty()).then(|| mismatch_text(settings_mismatch));
                let model_names = models.join(", ");
                rsx! {
                    span { class: "block", "{model_names} · 모델 가용 한도 {c} ({basis_text})" }
                    span { class: "block", "적용 한도 {e} · 압축 지점 {p} · 기록 시각 {time}" }
                    if let Some(mismatch) = mismatch {
                        span { class: "block text-amber-700", "data-testid": "budget-mismatch-{harness}", "{mismatch}" }
                    }
                }
            }
            CtxBudget::Error { reason } => rsx! { span { class: "block", "압축 한도 확인 불가 ({reason})" } },
        };
        rsx! {
            span { class: "block text-[11px] text-slate-500", "data-testid": "budget-{harness}",
                {lines}
                button { r#type: "button", disabled: busy_now || changed_count > 0, class: "rounded border border-slate-200 px-1",
                         onclick: move |_| save.call(reapply.clone()), "{REAPPLY_LABEL}" }
                if changed_count > 0 {
                    span { class: "block", "편집 내용을 저장한 뒤 한도를 다시 읽으십시오." }
                }
            }
        }
    };
    let key_row = |row: &SettingRow| -> Element {
        let on = set_keys.read().get(&row.key).copied().unwrap_or_else(|| is_present(&values, &edits_now, &row.key));
        let off = switched_off(row).is_some();
        let label = unit_labels.get(&row.key).cloned().unwrap_or_else(|| row.label.clone());
        let nonstandard = conf.nonstandard.iter().any(|entry| entry.key == row.key);
        let reset_key = row.key.clone();
        rsx! {
            tr { key: "{row.key}", "data-testid": "conf-{row.key}",
                {name_cell(&label, &row.key, &row.description)}
                td { class: "w-6 py-0.5",
                    {checkbox(row.key.clone(), vec![row.clone()], on, off)}
                }
                td { class: "py-0.5 pr-2",
                    if on && !off {
                        {field(row)}
                    } else {
                        {grey(row, on)}
                    }
                    {budget_block(&row.key)}
                }
                td { class: "w-32 py-0.5 pr-2 text-[11px]",
                    span { class: "flex flex-wrap gap-1 break-all",
                        RowMarks { row_key: row.key.clone(), conf: conf.clone() }
                        if nonstandard {
                            button { r#type: "button", disabled: busy_now, class: "rounded border border-slate-200 px-1",
                                     onclick: move |_| reset.call(reset_key.clone()), "기본값으로" }
                        }
                    }
                }
            }
        }
    };
    let unit_row = |unit: &str, cells: &[SettingRow]| -> Element {
        let on = set_keys.read().get(unit).copied()
            .unwrap_or_else(|| cells.iter().any(|cell| is_present(&values, &edits_now, &cell.key)));
        let off = switched_off(&cells[0]).is_some();
        let label = keys.units.get(unit).cloned().unwrap_or_else(|| unit.to_string());
        let gives = rows_in_order.iter().any(|row| row.inherits.as_deref() == Some(unit));
        rsx! {
            tr { key: "{unit}", "data-testid": "unit-{unit}",
                {name_cell(&label, unit, if gives { GIVES_VALUES } else { "" })}
                td { class: "w-6 py-0.5", {checkbox(unit.to_string(), cells.to_vec(), on, off)} }
                if on {
                    for cell in cells.iter() {
                        td { key: "{cell.key}", "data-testid": "conf-{cell.key}", class: "py-0.5 pr-2",
                            span { class: "flex items-center gap-1",
                                span { class: "min-w-0 flex-1",
                                    if off {
                                        {grey(cell, on)}
                                    } else {
                                        {field(cell)}
                                    }
                                }
                                RowMarks { row_key: cell.key.clone(), conf: conf.clone() }
                            }
                        }
                    }
                } else {
                    td { colspan: "{cells.len()}", class: "py-0.5 pr-2", {grey(&cells[0], on)} }
                }
            }
        }
    };
    // 같은 꼴의 행이 이어지는 만큼씩 표 하나로 낸다.
    let mut runs: Vec<Vec<GroupItem>> = Vec::new();
    for item in shown {
        let same = runs.last().is_some_and(|run: &Vec<GroupItem>| {
            matches!((&run[0], &item), (GroupItem::Key(_), GroupItem::Key(_)) | (GroupItem::Unit { .. }, GroupItem::Unit { .. }))
        });
        if same {
            runs.last_mut().expect("방금 본 묶음").push(item);
        } else {
            runs.push(vec![item]);
        }
    }
    // 행은 그 키로 찾는다 — 표 안의 줄 목록을 key 가 선 `tr` 의 목록으로 넘겨, 다시 읽기나 접기로 행이 끼거나 빠져도
    // 그 행의 칸(초점·값 칸 효과)이 다른 키로 넘어가지 않는다.
    let tables = runs.iter().map(|run| match &run[0] {
        GroupItem::Key(first) => rsx! {
            table { key: "key{first.key}", class: "w-full table-fixed",
                tbody {
                    {run.iter().filter_map(|item| match item {
                        GroupItem::Key(row) => Some(key_row(row)),
                        GroupItem::Unit { .. } => None,
                    })}
                }
            }
        },
        GroupItem::Unit { unit: first, cells: first_cells } => rsx! {
            table { key: "unit{first}", class: "w-full table-fixed",
                caption { class: "caption-top text-left text-[11px] text-slate-500", "{first_cells[0].description}" }
                thead {
                    tr { class: "text-left text-[11px] text-slate-500",
                        th { class: "w-2/5" }
                        th { class: "w-6" }
                        for cell in first_cells.iter() {
                            th { key: "{cell.key}", class: "font-normal",
                                 {keys.unit_fields.get(field_of(&cell.key)).cloned().unwrap_or_else(|| field_of(&cell.key).to_string())} }
                        }
                    }
                }
                tbody {
                    {run.iter().filter_map(|item| match item {
                        GroupItem::Unit { unit, cells } => Some(unit_row(unit, cells)),
                        GroupItem::Key(_) => None,
                    })}
                }
            }
        },
    });

    let asked_rows = question_rows(&sections);
    let upstream_label = label_of_key(UPSTREAM_PATH_KEY);
    let upstream_value = upstream_draft().or_else(|| values.get(UPSTREAM_PATH_KEY).map(str::to_string)).unwrap_or_default();
    let new_key_now = new_key();
    let new_key_made = new_platform_key(&new_key_now);
    let edits_for_save = edits_now.clone();
    let values_for_questions = values.clone();

    rsx! {
        div { class: "flex min-h-0 flex-1 flex-col",
            div { class: "flex items-center gap-3 border-b border-slate-200 px-4 py-2",
                span { "data-testid": "settings-banner", class: "font-medium", "{banner_text(&conf)}" }
                if !asking_now {
                    label { class: "flex items-center gap-1 text-slate-600",
                        input { r#type: "checkbox", "data-testid": "show-unset", checked: show_unset_now,
                                onchange: {
                                    let bridge = bridge.clone();
                                    move |event: FormEvent| {
                                        show_unset.set(event.checked());
                                        (bridge.0.save_show_unset)(event.checked());
                                    }
                                } }
                        "설정 안 함 항목 보기"
                    }
                }
                button { r#type: "button", class: "rounded border border-slate-200 px-2 py-0.5",
                         onclick: move |_| asking.set(!asking()),
                         if asking_now { "편집형으로" } else { "질문형으로" } }
                if !asking_now {
                    button { r#type: "button", disabled: changed_count == 0 || busy_now, class: "rounded border border-slate-200 px-2 py-0.5",
                             onclick: move |_| {
                                 edits.set(Edits::default());
                                 set_keys.set(BTreeMap::new());
                             },
                             "되돌리기" }
                    button { r#type: "button", "data-testid": "save", disabled: changed_count == 0 || busy_now,
                             class: "rounded border border-slate-800 px-2 py-0.5", onclick: move |_| save.call(edits_for_save.clone()),
                             "저장 ({changed_count} 변경)" }
                }
            }
            if let Some(failure) = error() {
                p { role: "alert", class: "px-4 py-1 text-red-600", "설정 호출이 실패했습니다. {failure.message}" }
            }
            if let Some(text) = command() {
                pre { "data-testid": "settings-command", class: "mx-4 my-1 whitespace-pre-wrap bg-slate-50 p-2 font-mono text-[11px]",
                      "{text}" }
            }
            if asking_now {
                div { class: "px-4 py-3",
                    QuestionMode { rows: asked_rows, values: values_for_questions,
                                   on_finish: move |updates: Edits| {
                                       asking.set(false);
                                       save.call(updates);
                                   } }
                }
            } else {
                div { class: "flex min-h-0 flex-1",
                    nav { "data-testid": "settings-nav", class: "w-44 shrink-0 overflow-y-auto border-r border-slate-200 py-2",
                        for (id, label, marks, look) in nav_items.iter().cloned().map(|(id, label, marks)| {
                            let look = if current.as_deref() == Some(id.as_str()) { "bg-slate-100 font-medium" } else { "hover:bg-slate-50" };
                            (id, label, marks, look)
                        }) {
                            button { key: "{id}", r#type: "button", "data-testid": "nav-{id}",
                                     class: "flex w-full items-center justify-between px-3 py-1 text-left {look}",
                                     onclick: {
                                         let id = id.clone();
                                         move |_| selected_nav.set(Some(id.clone()))
                                     },
                                span { "{label}" }
                                if marks > 0 {
                                    span { "data-testid": "nav-marks-{id}", class: "rounded bg-amber-100 px-1 text-[11px] text-amber-700",
                                           "{marks}" }
                                }
                            }
                        }
                    }
                    div { class: "min-w-0 flex-1 overflow-y-auto px-4 py-2",
                        if current.as_deref() == Some(ADAPTER_NAV) {
                            AdapterSection { path: path.clone(), bridge: update_bridge.clone(), on_conf_loaded: on_adapter_conf }
                        } else if let Some(chosen) = chosen {
                            section { "data-testid": "group-{chosen.group}",
                                for note in keys.group_notes.get(&chosen.group).cloned().unwrap_or_default() {
                                    p { key: "{note}", "data-testid": "group-note-{chosen.group}",
                                        class: "mb-1 break-words text-[11px] text-slate-500", "{note}" }
                                }
                                for reason in off_reasons {
                                    p { key: "{reason}", "data-testid": "switched-off-{chosen.group}", class: "mb-1 text-[11px] text-slate-500",
                                        "회색 칸은 지금 쓰이지 않습니다. {reason}" }
                                }
                                {tables}
                                if folded_count > 0 && !show_unset_now {
                                    p { "data-testid": "folded-{chosen.group}", class: "mt-1 text-[11px] text-slate-400",
                                        "설정 안 함 {folded_count}개 숨김" }
                                }
                                if let Some(family) = chosen.free_input_family.clone() {
                                    div { "data-testid": "new-key-{chosen.group}", class: "mt-2 flex items-center gap-1",
                                        span { class: "text-[11px] text-slate-500", {label_of_key(&family)} }
                                        input { "data-testid": "new-key-input", "aria-label": "{family} 이름",
                                                placeholder: "운영체제 이름 (예: windows)", value: "{new_key_now}",
                                                class: "rounded border border-slate-200 px-1",
                                                oninput: move |event: FormEvent| new_key.set(event.value()) }
                                        button { r#type: "button", disabled: new_key_made.is_none(),
                                                 class: "rounded border border-slate-200 px-1",
                                                 onclick: move |_| {
                                                     let made = new_key_made.clone().expect("꺼진 단추는 눌리지 않는다");
                                                     edits.write().set(&made, Some(String::new()));
                                                     new_key.set(String::new());
                                                     // 갓 만든 행이 서는 절로 옮겨, 만든 자리에서 바로 값을 칠 수 있게 한다.
                                                     selected_nav.set(Some(EXTRA_GROUP.to_string()));
                                                 },
                                                 "항목 추가" }
                                    }
                                }
                                if upstream_group.as_deref() == Some(chosen.group.as_str()) {
                                    div { class: "mt-3 border-t border-slate-200 pt-2",
                                        p { class: "text-[11px] text-slate-500",
                                            "{upstream_label}: 실제로 받아올 수 있는지 확인한 뒤에 저장합니다." }
                                        div { class: "flex items-center gap-1",
                                            input { "aria-label": "{upstream_label}", value: "{upstream_value}",
                                                    class: "w-[36rem] rounded border border-slate-200 px-1 font-mono text-[11px]",
                                                    oninput: move |event: FormEvent| upstream_draft.set(Some(event.value())) }
                                            button { r#type: "button", disabled: busy_now, class: "rounded border border-slate-200 px-2",
                                                     onclick: {
                                                         let value = upstream_value.clone();
                                                         move |_| set_upstream.call(value.clone())
                                                     },
                                                     "확인하고 저장" }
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
}
