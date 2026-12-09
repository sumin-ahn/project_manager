//! 브라우저 시험 (wasm, 화면 없는 Firefox) — 탭 단추에 mousedown 을 보내 바뀐 그림을 본다.
//! `StatusTab.test.tsx` 의 누름 시험 4개와 가운데 갱신 탭 시험 1개. 시험마다 새 자리에 앱을 하나 띄운다.
#![cfg(target_arch = "wasm32")]

use dioxus::prelude::*;
use pm_manager_model::StatusDocument;
use pm_manager_ui::{MainTabs, TaskTabs};
use std::sync::atomic::{AtomicUsize, Ordering};
use wasm_bindgen::JsCast;
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

/// 누른 뒤 그림이 바뀌기를 기다리는 시간 (밀리초).
const SETTLE_MS: u32 = 50;

fn fixture() -> StatusDocument {
    serde_json::from_str(include_str!("../../../../manager/ui/src/fixtures/status.sample.json"))
        .expect("시험 자료 status.sample.json")
}

/// `live` task 가 앞에서부터 `count` 개 슬롯을 쥔 문서 (`StatusTab.test.tsx` 의 `linked`·`many`).
fn held_by_live(count: usize) -> StatusDocument {
    let mut document = fixture();
    let held: Vec<String> = document.slots.iter().take(count).map(|row| row.slot.clone()).collect();
    for row in document.slots.iter_mut().take(count) {
        row.task = Some("live".to_string());
    }
    for task in document.tasks.iter_mut().filter(|task| task.name == "live") {
        task.slots = held.clone();
    }
    document
}

fn task_tabs(document: StatusDocument) -> Element {
    rsx! { TaskTabs { tasks: document.tasks, slots: document.slots, remote: None } }
}

fn fixture_tabs() -> Element {
    task_tabs(fixture())
}

fn linked_tabs() -> Element {
    task_tabs(held_by_live(1))
}

fn many_tabs() -> Element {
    task_tabs(held_by_live(2))
}

static UPDATE_OPENED: AtomicUsize = AtomicUsize::new(0);

fn main_tabs() -> Element {
    rsx! {
        MainTabs { light: None, heavy: None, remote: None,
                   on_open_update: move |_| { UPDATE_OPENED.fetch_add(1, Ordering::SeqCst); } }
    }
}

fn mount(app: fn() -> Element) -> web_sys::HtmlElement {
    let document = web_sys::window().expect("창").document().expect("문서");
    let root: web_sys::HtmlElement = document.create_element("div").expect("div").unchecked_into();
    document.body().expect("body").append_child(&root).expect("자리 붙이기");
    dioxus::web::launch::launch_cfg(app, dioxus::web::Config::new().rootelement(root.clone().into()));
    root
}

async fn settle() {
    gloo_timers::future::TimeoutFuture::new(SETTLE_MS).await;
}

fn press(target: &web_sys::Element) {
    let init = web_sys::MouseEventInit::new();
    init.set_bubbles(true);
    let event = web_sys::MouseEvent::new_with_mouse_event_init_dict("mousedown", &init).expect("mousedown 사건");
    target.dispatch_event(&event).expect("mousedown 보내기");
}

async fn press_testid(root: &web_sys::HtmlElement, testid: &str) {
    let target = root.query_selector(&format!(r#"[data-testid="{testid}"]"#)).expect("선택자")
        .unwrap_or_else(|| panic!("{testid} 요소가 없다: {}", root.inner_html()));
    press(&target);
    settle().await;
}

fn has(root: &web_sys::HtmlElement, testid: &str) -> bool {
    root.query_selector(&format!(r#"[data-testid="{testid}"]"#)).expect("선택자").is_some()
}

fn text_of(root: &web_sys::HtmlElement, testid: &str) -> String {
    root.query_selector(&format!(r#"[data-testid="{testid}"]"#)).expect("선택자")
        .unwrap_or_else(|| panic!("{testid} 요소가 없다"))
        .text_content().expect("요소의 글")
}

/// StatusTab 4 (누름 부분) — 다른 task 는 그 탭을 골라야 나온다.
#[wasm_bindgen_test]
async fn picking_a_task_tab_shows_that_task() {
    let root = mount(fixture_tabs);
    settle().await;
    assert!(has(&root, "task-demo"));
    assert!(!has(&root, "task-live"));
    press_testid(&root, "task-tab-live").await;
    assert!(text_of(&root, "task-live").contains("작업 중"), "{}", root.inner_html());
    assert!(!has(&root, "task-demo"));
}

/// StatusTab 9 — 그 task 탭에는 그 task 가 쥔 슬롯만 선다.
#[wasm_bindgen_test]
async fn task_tab_shows_only_slots_that_task_holds() {
    let root = mount(linked_tabs);
    settle().await;
    press_testid(&root, "task-tab-live").await;
    assert!(has(&root, "slot-."), "{}", root.inner_html());
    assert!(!has(&root, "slot-work/app_3"));
}

/// StatusTab 10 — 쥔 슬롯은 공용 탭에서 빠진다.
#[wasm_bindgen_test]
async fn held_slot_leaves_the_shared_tab() {
    let root = mount(linked_tabs);
    settle().await;
    press_testid(&root, "task-tab-shared").await;
    assert!(!has(&root, "slot-."), "{}", root.inner_html());
    assert!(has(&root, "slot-work/app_3"));
}

/// StatusTab 11 — 한 task 가 여러 슬롯을 쥐면 전부 선다. 개수도 그 수다.
#[wasm_bindgen_test]
async fn task_holding_many_slots_shows_all_and_their_count() {
    let root = mount(many_tabs);
    settle().await;
    press_testid(&root, "task-tab-live").await;
    assert!(has(&root, "slot-."), "{}", root.inner_html());
    assert!(has(&root, "slot-work/app_1"));
    assert!(text_of(&root, "held-count-live").contains("쥔 슬롯 2개"));
}

/// 새 시험 — 가운데 "갱신" 탭을 누르면 최신 태그 조회를 한 번 부르고 그 탭이 골라진다.
#[wasm_bindgen_test]
async fn opening_update_tab_asks_for_latest_tags_once() {
    let root = mount(main_tabs);
    settle().await;
    let tabs = root.query_selector_all(r#"[role="tab"]"#).expect("선택자");
    let update: web_sys::Element = tabs.item(3).expect("네 번째 탭 단추").unchecked_into();
    assert_eq!(update.text_content().as_deref(), Some("갱신"));
    assert_eq!(update.get_attribute("aria-selected").as_deref(), Some("false"));
    press(&update);
    settle().await;
    assert_eq!(UPDATE_OPENED.load(Ordering::SeqCst), 1);
    assert_eq!(update.get_attribute("aria-selected").as_deref(), Some("true"));
    assert_eq!(update.get_attribute("data-state").as_deref(), Some("active"));
}
