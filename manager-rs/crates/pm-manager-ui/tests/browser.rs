//! 브라우저 시험 (wasm, 화면 없는 Firefox) — 탭 단추에 mousedown, 행 동작 단추에 click 을 보내 바뀐 그림과 부른 명령을 본다.
//! 시험마다 새 자리에 앱을 하나 띄운다. 뒤쪽 `run` 은 가짜(부른 인자를 적고 정해 둔 결과를 돌려줌)다.
#![cfg(target_arch = "wasm32")]

use dioxus::prelude::*;
use futures::channel::oneshot;
use pm_manager_model::{AdapterMatrixDocument, AdapterResponse, BridgeError, Call, CommandResult, ConfKeysDocument, ConfSaveResult,
                       ConfSection, ConfValues, DelegateModelsDocument, Edits, Entry, SettingsEntry, StatusDocument,
                       VerifyEffective, VerifySource};
use pm_manager_ui::{AdapterMatrix, AdapterSection, ConfigTab, MainTabs, Outcome, ProjectList, ProjectRun, ProjectRunProvider,
                    QuestionMode, Runner, SettingsBridge, SettingsCalls, SettingsTab, SlotRowActions, SlotTableAllocate,
                    StatusTab, TaskRowActions, TaskTabs, UpdateBridge, UpdateCalls, UpdateTab};
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicUsize, Ordering};
use wasm_bindgen::JsCast;
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

/// 누른 뒤 그림이 바뀌기를 기다리는 시간 (밀리초). Dioxus 웹은 사건 처리·그리기·효과·가짜 뒤쪽 답을 모두 마이크로태스크로
/// 돌리므로 타이머 한 번이면 그림이 끝나 있다. 시험 실행기의 전체 상한(`WASM_BINDGEN_TEST_TIMEOUT` 기본 20초, `ui.py` 는 이
/// 변수를 넘기지 않는다) 안에 시험 전부가 들어가도록 짧게 둔다.
const SETTLE_MS: u32 = 10;
const DEMO: &str = "/projects/demo";
/// todo 나이를 재는 시각 — 2026-09-18T00:00:00Z (밀리초).
const NOW_MS: f64 = 1_789_689_600_000.0;

fn fixture() -> StatusDocument {
    serde_json::from_str(include_str!("../../../../manager/ui/src/fixtures/status.sample.json"))
        .expect("시험 자료 status.sample.json")
}

thread_local! {
    static CALLS: RefCell<Vec<(String, Vec<String>)>> = const { RefCell::new(Vec::new()) };
    static CHANGED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static REPLY: RefCell<Option<Outcome>> = const { RefCell::new(None) };
    static GATE: RefCell<Option<oneshot::Receiver<()>>> = const { RefCell::new(None) };
}

fn ok(stdout: &str) -> Outcome {
    Ok(CommandResult { rc: 0, stdout: stdout.to_string(), stderr: String::new() })
}

/// 시험 하나의 준비 — 가짜 뒤쪽이 돌려줄 결과를 정하고 부른 기록을 비운다.
fn reset(reply: Outcome) {
    CALLS.with(|calls| calls.borrow_mut().clear());
    CHANGED.with(|changed| changed.borrow_mut().clear());
    REPLY.with(|slot| *slot.borrow_mut() = Some(reply));
}

fn calls() -> Vec<(String, Vec<String>)> {
    CALLS.with(|calls| calls.borrow().clone())
}

fn changed() -> Vec<String> {
    CHANGED.with(|changed| changed.borrow().clone())
}

fn fake_runner() -> Runner {
    Runner::new(|path, argv| {
        CALLS.with(|calls| calls.borrow_mut().push((path, argv)));
        let reply = REPLY.with(|slot| slot.borrow().clone()).expect("시험 준비(reset)가 결과를 정한다");
        let gate = GATE.with(|gate| gate.borrow_mut().take());
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.await.expect("시험이 문을 연다");
            }
            reply
        })
    })
}

/// 가짜 뒤쪽을 단 실행 값 — 시험 자료 문서와 고정 시각.
fn use_fake_run(document: StatusDocument) -> ProjectRun {
    let on_changed = use_callback(|path: String| CHANGED.with(|changed| changed.borrow_mut().push(path)));
    let runner = use_hook(fake_runner);
    ProjectRun { runner, path: DEMO.to_string(), status: Some(document), on_changed, now: NOW_MS }
}

fn slot_row(name: &'static str) -> Element {
    let document = fixture();
    let row = document.slots.iter().find(|row| row.slot == name).expect(name).clone();
    let run = use_fake_run(document);
    rsx! { ProjectRunProvider { run: Some(run), SlotRowActions { row } } }
}

fn task_row(name: &'static str) -> Element {
    let document = fixture();
    let row = document.tasks.iter().find(|row| row.name == name).expect(name).clone();
    let run = use_fake_run(document);
    rsx! { ProjectRunProvider { run: Some(run), TaskRowActions { row } } }
}

fn slot_dot() -> Element { slot_row(".") }
fn slot_idle() -> Element { slot_row("work/app_3") }
fn slot_closed() -> Element { slot_row("work/app_5") }
fn slot_readonly() -> Element { slot_row("work/app_1") }
fn task_demo() -> Element { task_row("demo") }

fn table_allocate() -> Element {
    let run = use_fake_run(fixture());
    rsx! { ProjectRunProvider { run: Some(run), SlotTableAllocate {} } }
}

fn status_tab_app() -> Element {
    let document = fixture();
    let run = use_fake_run(document.clone());
    let entry = Some(pm_manager_model::Entry { status: Some(document), ..Default::default() });
    rsx! { ProjectRunProvider { run: Some(run), StatusTab { light: entry.clone(), heavy: entry, remote: None } } }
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
    let run = use_fake_run(document.clone());
    rsx! { ProjectRunProvider { run: Some(run), TaskTabs { tasks: document.tasks, slots: document.slots, remote: None } } }
}

fn fixture_tabs() -> Element { task_tabs(fixture()) }
fn linked_tabs() -> Element { task_tabs(held_by_live(1)) }
fn many_tabs() -> Element { task_tabs(held_by_live(2)) }

static UPDATE_OPENED: AtomicUsize = AtomicUsize::new(0);

fn main_tabs() -> Element {
    let settings_bridge = use_hook(fake_settings_bridge);
    let update_bridge = use_hook(fake_update_bridge);
    rsx! {
        MainTabs { light: None, heavy: None, remote: None, run: None, settings: None, settings_bridge,
                   on_reload_settings: move |_| {}, latest: None, update_bridge, on_applied: move |_| {},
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

fn find(root: &web_sys::HtmlElement, selector: &str) -> web_sys::HtmlElement {
    root.query_selector(selector).expect("선택자")
        .unwrap_or_else(|| panic!("{selector} 요소가 없다: {}", root.inner_html()))
        .unchecked_into()
}

fn by_testid(root: &web_sys::HtmlElement, testid: &str) -> web_sys::HtmlElement {
    find(root, &format!(r#"[data-testid="{testid}"]"#))
}

/// 탭 단추 누름 — Radix 처럼 mousedown 에 고른다.
async fn press_testid(root: &web_sys::HtmlElement, testid: &str) {
    let init = web_sys::MouseEventInit::new();
    init.set_bubbles(true);
    let event = web_sys::MouseEvent::new_with_mouse_event_init_dict("mousedown", &init).expect("mousedown 사건");
    by_testid(root, testid).dispatch_event(&event).expect("mousedown 보내기");
    settle().await;
}

/// 단추 누름 — 사람이 누르는 것과 같이 꺼진 단추는 아무 일도 하지 않는다(`HTMLElement.click()`).
async fn click(root: &web_sys::HtmlElement, testid: &str) {
    by_testid(root, testid).click();
    settle().await;
}

/// 고르기·입력 칸의 값을 바꾸고 그 사건(change·input)을 보낸다.
async fn change(root: &web_sys::HtmlElement, selector: &str, value: &str, kind: &str) {
    let element = find(root, selector);
    js_sys::Reflect::set(&element, &"value".into(), &value.into()).expect("값 넣기");
    let init = web_sys::EventInit::new();
    init.set_bubbles(true);
    element.dispatch_event(&web_sys::Event::new_with_event_init_dict(kind, &init).expect("사건")).expect("사건 보내기");
    settle().await;
}

fn has(root: &web_sys::HtmlElement, testid: &str) -> bool {
    root.query_selector(&format!(r#"[data-testid="{testid}"]"#)).expect("선택자").is_some()
}

fn count(root: &web_sys::HtmlElement, testid: &str) -> u32 {
    root.query_selector_all(&format!(r#"[data-testid="{testid}"]"#)).expect("선택자").length()
}

fn text_of(root: &web_sys::HtmlElement, testid: &str) -> String {
    by_testid(root, testid).text_content().expect("요소의 글")
}

fn disabled(root: &web_sys::HtmlElement, testid: &str) -> bool {
    by_testid(root, testid).has_attribute("disabled")
}

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| part.to_string()).collect()
}

fn one_call(parts: &[&str]) -> Vec<(String, Vec<String>)> {
    vec![(DEMO.to_string(), strings(parts))]
}

// ── T-1097 의 다섯 (실행 값 컨텍스트 안에서 띄움) ─────────────────────────────

#[wasm_bindgen_test]
async fn picking_a_task_tab_shows_that_task() {
    reset(ok(""));
    let root = mount(fixture_tabs);
    settle().await;
    assert!(has(&root, "task-demo"));
    assert!(!has(&root, "task-live"));
    press_testid(&root, "task-tab-live").await;
    assert!(text_of(&root, "task-live").contains("작업 중"), "{}", root.inner_html());
    assert!(!has(&root, "task-demo"));
}

#[wasm_bindgen_test]
async fn task_tab_shows_only_slots_that_task_holds() {
    reset(ok(""));
    let root = mount(linked_tabs);
    settle().await;
    press_testid(&root, "task-tab-live").await;
    assert!(has(&root, "slot-."), "{}", root.inner_html());
    assert!(!has(&root, "slot-work/app_3"));
}

#[wasm_bindgen_test]
async fn held_slot_leaves_the_shared_tab() {
    reset(ok(""));
    let root = mount(linked_tabs);
    settle().await;
    press_testid(&root, "task-tab-shared").await;
    assert!(!has(&root, "slot-."), "{}", root.inner_html());
    assert!(has(&root, "slot-work/app_3"));
}

#[wasm_bindgen_test]
async fn task_holding_many_slots_shows_all_and_their_count() {
    reset(ok(""));
    let root = mount(many_tabs);
    settle().await;
    press_testid(&root, "task-tab-live").await;
    assert!(has(&root, "slot-."), "{}", root.inner_html());
    assert!(has(&root, "slot-work/app_1"));
    assert!(text_of(&root, "held-count-live").contains("쥔 슬롯 2개"));
}

#[wasm_bindgen_test]
async fn opening_update_tab_asks_for_latest_tags_once() {
    let root = mount(main_tabs);
    settle().await;
    let tabs = root.query_selector_all(r#"[role="tab"]"#).expect("선택자");
    let update: web_sys::Element = tabs.item(3).expect("네 번째 탭 단추").unchecked_into();
    assert_eq!(update.text_content().as_deref(), Some("갱신"));
    assert_eq!(update.get_attribute("aria-selected").as_deref(), Some("false"));
    let init = web_sys::MouseEventInit::new();
    init.set_bubbles(true);
    update.dispatch_event(&web_sys::MouseEvent::new_with_mouse_event_init_dict("mousedown", &init).expect("사건"))
        .expect("보내기");
    settle().await;
    assert_eq!(UPDATE_OPENED.load(Ordering::SeqCst), 1);
    assert_eq!(update.get_attribute("aria-selected").as_deref(), Some("true"));
    assert_eq!(update.get_attribute("data-state").as_deref(), Some("active"));
}

// ── StatusRowActions.test.tsx ────────────────────────────────────────────────

/// SRA 1 — 표 머리에서 repo·task 를 고른 뒤 alloc 한 줄을 부른다.
#[wasm_bindgen_test]
async fn table_head_allocates_after_repo_and_task_are_picked() {
    reset(ok("✓ 됐다"));
    let root = mount(table_allocate);
    settle().await;
    assert!(disabled(&root, "alloc"));
    change(&root, r#"select[aria-label="대여할 repo"]"#, "app", "change").await;
    assert!(disabled(&root, "alloc"));
    change(&root, r#"select[aria-label="대여 task"]"#, "demo", "change").await;
    assert!(!disabled(&root, "alloc"));
    click(&root, "alloc").await;
    assert_eq!(calls(), one_call(&["alloc", "app", "--task", "demo"]));
    assert_eq!(changed(), vec![DEMO.to_string()]);
}

/// SRA 4 — 열린 기록 행은 반납이 꺼져 있고 눌러도 부르지 않는다.
#[wasm_bindgen_test]
async fn open_record_row_release_is_off_and_pressing_it_calls_nothing() {
    reset(ok(""));
    let root = mount(slot_dot);
    settle().await;
    assert!(disabled(&root, "release-."));
    assert!(text_of(&root, "row-reason").contains("세션 proj1_1 사용 중"));
    click(&root, "release-.").await;
    assert!(calls().is_empty());
}

/// SRA 5·6 — 열린 기록 행의 강제 닫기는 확인을 받은 뒤에만 부르고, 대화는 stash 로 옮겨진다는 문구를 보인다.
#[wasm_bindgen_test]
async fn open_record_row_force_closes_only_after_confirmation() {
    reset(ok(""));
    let root = mount(slot_dot);
    settle().await;
    click(&root, "force-close-.").await;
    assert!(calls().is_empty());
    let note = text_of(&root, "confirm-dialog");
    assert!(note.contains(&pm_manager_model::force_close_note(&fixture().slots[0])), "{note}");
    assert!(note.contains("stash 로 옮겨진다") && !note.contains("변경은 그대로 남는다"), "{note}");
    click(&root, "confirm-cancel").await;
    assert!(calls().is_empty());
    assert!(!has(&root, "confirm-dialog"));
    click(&root, "force-close-.").await;
    click(&root, "confirm-approve").await;
    assert_eq!(calls(), one_call(&["release", ".", "--force"]));
}

/// SRA 9 — 판정표가 change 라고 한 행(아이들·닫힘)은 반납이 열린다.
#[wasm_bindgen_test]
async fn change_rows_release_idle_and_closed() {
    reset(ok(""));
    let root = mount(slot_idle);
    settle().await;
    assert!(!disabled(&root, "release-work/app_3"));
    assert!(!has(&root, "force-close-work/app_3"));
    click(&root, "release-work/app_3").await;
    assert_eq!(calls(), one_call(&["release", "work/app_3"]));

    reset(ok(""));
    let root = mount(slot_closed);
    settle().await;
    assert!(!disabled(&root, "release-work/app_5"));
    assert!(!has(&root, "row-reason"));
    click(&root, "release-work/app_5").await;
    assert_eq!(calls(), one_call(&["release", "work/app_5"]));
}

/// SRA 10 — readonly 행은 새로고침만 있고 변경 동작이 없다.
#[wasm_bindgen_test]
async fn readonly_row_only_refreshes() {
    reset(ok(""));
    let root = mount(slot_readonly);
    settle().await;
    assert!(has(&root, "refresh-work/app_1"));
    assert!(!has(&root, "alloc-work/app_1"));
    assert!(!has(&root, "release-work/app_1"));
    click(&root, "refresh-work/app_1").await;
    assert_eq!(changed(), vec![DEMO.to_string()]);
    assert!(calls().is_empty());
}

/// SRA 12 — prefix 는 대화를 승인해야 나가고 --user-ack 값이 그 값에 연결된다.
#[wasm_bindgen_test]
async fn prefix_goes_out_only_after_approval_with_that_value() {
    reset(ok(""));
    let root = mount(task_demo);
    settle().await;
    change(&root, r#"input[aria-label="demo prefix"]"#, "dm", "input").await;
    click(&root, "prefix-demo").await;
    assert!(calls().is_empty());
    assert!(text_of(&root, "confirm-value").contains("--user-ack dm"));
    click(&root, "confirm-approve").await;
    assert_eq!(calls(), one_call(&["task", "prefix", "demo", "dm", "--user-ack", "dm"]));
}

/// SRA 13 — 취소하면 아무것도 나가지 않는다.
#[wasm_bindgen_test]
async fn cancel_sends_nothing() {
    reset(ok(""));
    let root = mount(task_demo);
    settle().await;
    change(&root, r#"input[aria-label="demo prefix"]"#, "dm", "input").await;
    click(&root, "prefix-demo").await;
    click(&root, "confirm-cancel").await;
    assert!(calls().is_empty());
    assert!(!has(&root, "confirm-dialog"));
}

/// SRA 14 — 대화가 없는 동작에는 --user-ack 이 붙지 않는다.
#[wasm_bindgen_test]
async fn action_without_dialog_carries_no_user_ack() {
    reset(ok(""));
    let root = mount(task_demo);
    settle().await;
    click(&root, "end-demo").await;
    assert_eq!(calls(), one_call(&["task", "end", "demo"]));
}

/// SRA 15 — rc≠0 이면 표준 오류 원문이 빨간 칸으로 그대로 보인다.
#[wasm_bindgen_test]
async fn failed_command_shows_stderr_verbatim() {
    let refusal = "[중단] task 'demo' 에 claimed 인 티켓이 남아있다 — 종료 거부";
    reset(Ok(CommandResult { rc: 1, stdout: String::new(), stderr: refusal.to_string() }));
    let root = mount(task_demo);
    settle().await;
    click(&root, "end-demo").await;
    assert!(has(&root, "command-failed"), "{}", root.inner_html());
    assert_eq!(text_of(&root, "command-stderr"), refusal);
    assert_eq!(calls().len(), 1);
}

/// SRA 16 — 브리지가 거절한 자리는 오류 문구가 그대로 온다.
#[wasm_bindgen_test]
async fn bridge_refusal_shows_message_verbatim() {
    reset(Err(BridgeError { kind: "forbidden-flag".to_string(), message: "--force 는 화면에 없다".to_string(),
                            stderr: String::new(), rc: Some(2) }));
    let root = mount(task_demo);
    settle().await;
    click(&root, "end-demo").await;
    assert!(text_of(&root, "command-error").contains("--force 는 화면에 없다"));
}

// ── StatusTab.test.tsx 5·6 ───────────────────────────────────────────────────

/// StatusTab 5 — 열린 todo 를 ID·등록일과 함께 펼치고 줄마다 [완료]를 붙인다.
#[wasm_bindgen_test]
async fn open_todos_show_id_and_date_with_done_buttons() {
    reset(ok(""));
    let root = mount(fixture_tabs);
    settle().await;
    press_testid(&root, "task-tab-live").await;
    assert!(text_of(&root, "todos-live").contains("#1 슬롯 쓰기 가드 실측 (등록 2026-09-16"));
    assert!(!disabled(&root, "todo-done-live-1"));
    press_testid(&root, "task-tab-demo").await;
    assert!(!has(&root, "todos-demo"));
    assert!(has(&root, "todo-add-demo"));
    press_testid(&root, "task-tab-live").await;
    assert!(disabled(&root, "todo-add-live"));
}

/// StatusTab 6 — 행마다 동작 자리가 하나씩 붙고 대여는 표 머리 하나다.
#[wasm_bindgen_test]
async fn each_row_gets_one_action_place_and_one_table_allocate() {
    reset(ok(""));
    let root = mount(status_tab_app);
    settle().await;
    assert_eq!(count(&root, "row-actions"), 1);
    assert!(!has(&root, "alloc"));
    press_testid(&root, "task-tab-shared").await;
    let shared = fixture().slots.iter().filter(|row| row.task.is_none()).count() as u32;
    assert_eq!(count(&root, "row-actions"), shared);
    assert_eq!(count(&root, "alloc"), 1);
    assert!(disabled(&root, "release-work/app_2"));
    assert!(disabled(&root, "release-."));
}

/// task 탭을 다른 task 로 바꾸면 앞 task 의 입력 칸 값·산출 칸·열린 확인 대화가 남지 않는다(React 는 task 마다 탭 내용을 따로 둔다).
#[wasm_bindgen_test]
async fn switching_task_tab_leaves_previous_task_state_behind() {
    reset(Ok(CommandResult { rc: 1, stdout: String::new(), stderr: "종료 거부".to_string() }));
    let root = mount(fixture_tabs);
    settle().await;
    change(&root, r#"input[aria-label="demo todo"]"#, "demo 할 일", "input").await;
    click(&root, "end-demo").await;
    change(&root, r#"input[aria-label="demo prefix"]"#, "dm", "input").await;
    click(&root, "prefix-demo").await;
    assert!(has(&root, "command-failed") && has(&root, "confirm-dialog"), "{}", root.inner_html());
    press_testid(&root, "task-tab-live").await;
    assert!(has(&root, "todos-live"), "{}", root.inner_html());
    let value = |selector: &str| js_sys::Reflect::get(&find(&root, selector), &"value".into()).expect("값").as_string().expect("글");
    assert_eq!(value(r#"input[aria-label="live prefix"]"#), "");
    assert_eq!(value(r#"input[aria-label="live todo"]"#), "");
    assert!(!has(&root, "command-failed"));
    assert!(!has(&root, "confirm-dialog"));
}

// ── 새 시험: 실행 중 표시와 Enter 등록 ───────────────────────────────────────

/// 명령이 끝나기 전에는 그 부품의 단추가 꺼져 있고, 끝나면 켜지고 다시 읽기를 부른다.
#[wasm_bindgen_test]
async fn buttons_stay_off_while_the_command_runs_then_reread_follows() {
    reset(ok("끝"));
    let (open, gate) = oneshot::channel();
    GATE.with(|slot| *slot.borrow_mut() = Some(gate));
    let root = mount(task_demo);
    settle().await;
    click(&root, "end-demo").await;
    assert!(disabled(&root, "end-demo"));
    assert!(!has(&root, "command-ok"));
    assert!(changed().is_empty());
    open.send(()).expect("문 열기");
    settle().await;
    assert!(!disabled(&root, "end-demo"));
    assert!(has(&root, "command-ok"));
    assert_eq!(changed(), vec![DEMO.to_string()]);
}

fn todo_live() -> Element {
    let document = fixture();
    let row = document.tasks.iter().find(|row| row.name == "live").expect("live").clone();
    let run = use_fake_run(document);
    rsx! { ProjectRunProvider { run: Some(run), pm_manager_ui::TaskTodoList { row } } }
}

/// Enter 로도 등록하고 칸을 비운다(React onKeyDown).
#[wasm_bindgen_test]
async fn enter_adds_the_todo_and_clears_the_field() {
    reset(ok(""));
    let root = mount(todo_live);
    settle().await;
    change(&root, r#"input[aria-label="live todo"]"#, "새 할 일", "input").await;
    let field = find(&root, r#"input[aria-label="live todo"]"#);
    let init = web_sys::KeyboardEventInit::new();
    init.set_bubbles(true);
    init.set_key("Enter");
    field.dispatch_event(&web_sys::KeyboardEvent::new_with_keyboard_event_init_dict("keydown", &init).expect("사건"))
        .expect("보내기");
    settle().await;
    assert_eq!(calls(), one_call(&["task", "todo", "add", "live", "새 할 일"]));
    let value = js_sys::Reflect::get(&field, &"value".into()).expect("값").as_string().expect("글");
    assert_eq!(value, "");
}

// ── ConfigTab.test.tsx (누름·고르기·대화·뒤쪽 호출) ─────────────────────────

/// `ConfigTab.test.tsx` 의 `verifyDocument` — 저장소 app 은 명령 실행, work/app_1 은 슬롯 값 none, work/app_2 는 저장소 값 물려받음.
fn verify_document() -> StatusDocument {
    let mut document = fixture();
    for repo in document.repos.iter_mut().filter(|repo| repo.repo == "app") {
        repo.verify = Some("command: make test".to_string());
    }
    for slot in document.slots.iter_mut() {
        if slot.slot == "work/app_1" {
            slot.verify = Some("none".to_string());
            slot.verify_effective = VerifyEffective { value: Some("none".to_string()), source: Some(VerifySource::Slot) };
        } else if slot.slot == "work/app_2" {
            slot.verify_effective =
                VerifyEffective { value: Some("command: make test".to_string()), source: Some(VerifySource::Repo) };
        }
    }
    document
}

fn config_tab() -> Element {
    let run = use_fake_run(fixture());
    rsx! { ProjectRunProvider { run: Some(run), ConfigTab { remote: None } } }
}

fn config_verify() -> Element {
    let run = use_fake_run(verify_document());
    rsx! { ProjectRunProvider { run: Some(run), ConfigTab { remote: None } } }
}

fn value_of(root: &web_sys::HtmlElement, selector: &str) -> String {
    js_sys::Reflect::get(&find(root, selector), &"value".into()).expect("값").as_string().expect("글")
}

fn field_disabled(root: &web_sys::HtmlElement, selector: &str) -> bool {
    find(root, selector).has_attribute("disabled")
}

/// ConfigTab 2 — 이름은 위치 인자이고 URL 은 --git 플래그다. 부른 뒤 그 프로젝트를 다시 읽는다.
#[wasm_bindgen_test]
async fn repo_add_sends_name_then_flags_and_rereads() {
    reset(ok("✓ 됐다"));
    let root = mount(config_tab);
    settle().await;
    change(&root, r#"input[aria-label="repo 이름"]"#, "demo", "input").await;
    change(&root, r#"input[aria-label="repo --git"]"#, "/tmp/demo.git", "input").await;
    change(&root, r#"input[aria-label="repo --protected"]"#, "main,dev", "input").await;
    click(&root, "repo-add").await;
    assert_eq!(calls(), one_call(&["repo", "add", "demo", "--git", "/tmp/demo.git", "--protected", "main,dev"]));
    assert_eq!(changed(), vec![DEMO.to_string()]);
}

/// ConfigTab 4 — 보호목록은 값이 있으면 설정, 없으면 조회 두 자리다. 칸 값은 그 repo 행에만 붙는다.
#[wasm_bindgen_test]
async fn protected_list_sets_with_a_value_and_shows_without() {
    reset(ok(""));
    let root = mount(config_tab);
    settle().await;
    change(&root, r#"input[aria-label="app 보호 브랜치"]"#, "main,release", "input").await;
    assert_eq!(value_of(&root, r#"input[aria-label="proj1 보호 브랜치"]"#), "");
    assert!(disabled(&root, "protected-set-proj1"));
    click(&root, "protected-set-app").await;
    assert_eq!(calls(), one_call(&["repo", "protected", "app", "main,release"]));
    click(&root, "protected-show-app").await;
    assert_eq!(calls()[1], (DEMO.to_string(), strings(&["repo", "protected", "app"])));
}

/// ConfigTab 5 — repo 목록은 사본의 표를 그대로 부른다.
#[wasm_bindgen_test]
async fn repo_list_calls_the_copy_table() {
    reset(ok(""));
    let root = mount(config_tab);
    settle().await;
    click(&root, "repo-list").await;
    assert_eq!(calls(), one_call(&["repo", "list"]));
}

/// ConfigTab 6 — 슬롯 생성은 확인 대화를 지나야 하고 --user-ack 값이 repo 이름이다.
#[wasm_bindgen_test]
async fn slot_add_needs_the_dialog_and_acks_the_repo() {
    reset(ok(""));
    let root = mount(config_tab);
    settle().await;
    change(&root, r#"select[aria-label="슬롯을 만들 repo"]"#, "app", "change").await;
    click(&root, "slot-add").await;
    assert!(calls().is_empty());
    assert!(text_of(&root, "confirm-value").contains("--user-ack app"));
    click(&root, "confirm-approve").await;
    assert_eq!(calls(), one_call(&["worktree", "add", "app", "--user-ack", "app"]));
}

/// ConfigTab 7 — readonly 변형에도 승인이 붙는다.
#[wasm_bindgen_test]
async fn readonly_slot_add_also_needs_approval() {
    reset(ok(""));
    let root = mount(config_tab);
    settle().await;
    change(&root, r#"select[aria-label="슬롯을 만들 repo"]"#, "app", "change").await;
    click(&root, "slot-add-readonly").await;
    click(&root, "confirm-approve").await;
    assert_eq!(calls(), one_call(&["worktree", "add", "app", "--readonly", "--user-ack", "app"]));
}

/// ConfigTab 8 — 취소하면 슬롯을 만들지 않는다.
#[wasm_bindgen_test]
async fn cancelling_slot_add_makes_nothing() {
    reset(ok(""));
    let root = mount(config_tab);
    settle().await;
    change(&root, r#"select[aria-label="슬롯을 만들 repo"]"#, "app", "change").await;
    click(&root, "slot-add").await;
    assert!(has(&root, "confirm-dialog"));
    click(&root, "confirm-cancel").await;
    assert!(calls().is_empty());
    assert!(!has(&root, "confirm-dialog"));
}

/// ConfigTab 9 — 제거는 판정표가 연 행에만 열리고 확인 대화를 지나 --user-ack 값이 슬롯이다.
#[wasm_bindgen_test]
async fn slot_remove_opens_only_on_change_rows_and_acks_the_slot() {
    reset(ok(""));
    let root = mount(config_tab);
    settle().await;
    assert!(disabled(&root, "slot-remove-work/app_2"));
    assert!(disabled(&root, "slot-remove-."));
    assert!(!has(&root, "slot-remove-work/app_1"));
    assert!(has(&root, "verify-edit-work/app_1"));
    click(&root, "slot-remove-work/app_3").await;
    assert!(calls().is_empty());
    assert!(text_of(&root, "confirm-value").contains("--user-ack work/app_3"));
    click(&root, "confirm-approve").await;
    assert_eq!(calls(), one_call(&["worktree", "remove", "work/app_3", "--user-ack", "work/app_3"]));
    assert!(!has(&root, "confirm-dialog"));
}

/// ConfigTab 10 — 제거 확인을 취소하면 부르지 않는다.
#[wasm_bindgen_test]
async fn cancelling_slot_remove_calls_nothing() {
    reset(ok(""));
    let root = mount(config_tab);
    settle().await;
    click(&root, "slot-remove-work/app_3").await;
    assert!(has(&root, "confirm-dialog"));
    click(&root, "confirm-cancel").await;
    assert!(calls().is_empty());
    assert!(!has(&root, "confirm-dialog"));
}

/// ConfigTab 11 — 정리는 인자 없는 한 줄이다.
#[wasm_bindgen_test]
async fn prune_is_one_line_without_arguments() {
    reset(ok(""));
    let root = mount(config_tab);
    settle().await;
    click(&root, "slot-prune").await;
    assert_eq!(calls(), one_call(&["worktree", "prune-stale"]));
}

/// ConfigTab 14 — 설치된 하네스를 보이고 추가는 이름 하나다.
#[wasm_bindgen_test]
async fn installed_harnesses_show_and_add_takes_one_name() {
    reset(ok(""));
    let root = mount(config_tab);
    settle().await;
    assert!(text_of(&root, "harness-list").contains("claude"));
    change(&root, r#"input[aria-label="추가할 하네스"]"#, "codex", "input").await;
    click(&root, "harness-add").await;
    assert_eq!(calls(), one_call(&["add-harness", "codex"]));
}

/// ConfigTab 15 — 이름만 있는 task 동작 둘이 여기에 있다(종료한 task 는 현황 행이 없다).
#[wasm_bindgen_test]
async fn task_new_and_reopen_take_the_name() {
    reset(ok(""));
    let root = mount(config_tab);
    settle().await;
    change(&root, r#"input[aria-label="task 이름"]"#, "t1", "input").await;
    click(&root, "task-new").await;
    assert_eq!(calls(), one_call(&["task", "new", "t1"]));
    click(&root, "task-reopen").await;
    assert_eq!(calls()[1], (DEMO.to_string(), strings(&["task", "reopen", "t1"])));
}

/// ConfigTab 16 — rc≠0 이면 표준 오류 원문이 빨간 칸으로 온다.
#[wasm_bindgen_test]
async fn failed_config_command_shows_stderr_verbatim() {
    let refusal = "[중단] worktree add 'app': 물리 슬롯 생성에는 사용자 명시 승인이 필요하다.";
    reset(Ok(CommandResult { rc: 1, stdout: String::new(), stderr: refusal.to_string() }));
    let root = mount(config_tab);
    settle().await;
    click(&root, "slot-prune").await;
    assert_eq!(text_of(&root, "command-stderr"), refusal);
}

/// ConfigTab 17 — 허용 목록 밖 거절은 오류 문구로 온다.
#[wasm_bindgen_test]
async fn config_refusal_shows_bridge_message() {
    reset(Err(BridgeError { kind: "not-allowed".to_string(), message: "화면이 부르는 pm-config 명령이 아니다".to_string(),
                            stderr: String::new(), rc: Some(2) }));
    let root = mount(config_tab);
    settle().await;
    click(&root, "slot-prune").await;
    assert!(text_of(&root, "command-error").contains("화면이 부르는 pm-config 명령이 아니다"));
}

/// ConfigTab 21 — 저장소에 명령 실행 값을 정한다. 명령 칸이 비면 정하기가 닫혀 있고, 명령은 앞뒤 공백을 뺀다.
#[wasm_bindgen_test]
async fn repo_verify_sets_a_trimmed_command_and_closes() {
    reset(ok(""));
    let root = mount(config_verify);
    settle().await;
    click(&root, "verify-edit-app").await;
    assert!(text_of(&root, "verify-editor").contains("검증 정하기: app"));
    assert!(disabled(&root, "verify-apply"));
    change(&root, r#"input[aria-label="검증 명령"]"#, "  make check | tee  ", "input").await;
    click(&root, "verify-apply").await;
    assert_eq!(calls(), one_call(&["verify", "app", "command: make check | tee"]));
    assert!(!has(&root, "verify-editor"));
}

/// ConfigTab 22 — 없음을 고르면 명령 칸이 닫히고 none 을 넘긴다.
#[wasm_bindgen_test]
async fn choosing_none_closes_the_command_field_and_sends_none() {
    reset(ok(""));
    let root = mount(config_verify);
    settle().await;
    click(&root, "verify-edit-app").await;
    change(&root, r#"select[aria-label="검증 방법"]"#, "none", "change").await;
    assert!(field_disabled(&root, r#"input[aria-label="검증 명령"]"#));
    click(&root, "verify-apply").await;
    assert_eq!(calls(), one_call(&["verify", "app", "none"]));
}

/// ConfigTab 23 — 슬롯에 값을 정하고 물려받는다. 슬롯 값이 없는 슬롯은 물려받기가 닫혀 있다.
#[wasm_bindgen_test]
async fn slot_verify_sets_and_inherits() {
    reset(ok(""));
    let root = mount(config_verify);
    settle().await;
    click(&root, "verify-edit-work/app_2").await;
    change(&root, r#"input[aria-label="검증 명령"]"#, "make slot", "input").await;
    click(&root, "verify-apply").await;
    assert_eq!(calls(), one_call(&["verify", "work/app_2", "command: make slot"]));
    assert!(disabled(&root, "verify-inherit-work/app_2"));
    click(&root, "verify-inherit-work/app_1").await;
    assert_eq!(calls()[1], (DEMO.to_string(), strings(&["verify", "work/app_1", "inherit"])));
}

/// ConfigTab 24 — 취소하면 칸이 닫히고 명령을 부르지 않는다.
#[wasm_bindgen_test]
async fn cancel_closes_the_editor_without_calling() {
    reset(ok(""));
    let root = mount(config_verify);
    settle().await;
    click(&root, "verify-edit-app").await;
    assert!(has(&root, "verify-editor"));
    click(&root, "verify-cancel").await;
    assert!(!has(&root, "verify-editor"));
    assert!(calls().is_empty());
}

// ── 대상이 바뀔 때 상태 (이 티켓이 더한 부품) ──────────────────────────────

/// 검증 정하기 칸은 대상을 바꾸면 방법·명령을 처음 값으로 되돌린다(React `openVerifyEditor`). 칸은 한 번에 하나다.
#[wasm_bindgen_test]
async fn verify_editor_resets_when_its_target_changes() {
    reset(ok(""));
    let root = mount(config_tab);
    settle().await;
    click(&root, "verify-edit-app").await;
    change(&root, r#"select[aria-label="검증 방법"]"#, "none", "change").await;
    assert!(field_disabled(&root, r#"input[aria-label="검증 명령"]"#));
    click(&root, "verify-edit-proj1").await;
    assert!(text_of(&root, "verify-editor").contains("검증 정하기: proj1"));
    assert_eq!(value_of(&root, r#"select[aria-label="검증 방법"]"#), "command");
    assert!(!field_disabled(&root, r#"input[aria-label="검증 명령"]"#));
    change(&root, r#"input[aria-label="검증 명령"]"#, "make x", "input").await;
    click(&root, "verify-edit-work/app_3").await;
    assert_eq!(count(&root, "verify-editor"), 1);
    assert!(text_of(&root, "verify-editor").contains("검증 정하기: work/app_3"));
    assert_eq!(value_of(&root, r#"input[aria-label="검증 명령"]"#), "");
    change(&root, r#"input[aria-label="검증 명령"]"#, "make y", "input").await;
    click(&root, "verify-apply").await;
    assert_eq!(calls(), one_call(&["verify", "work/app_3", "command: make y"]));
}

/// 슬롯 확인 대화는 마지막으로 누른 대상을 따른다 — 다른 행의 제거를 누르면 그 행으로, 추가를 누르면 제거 대화가 닫힌다.
#[wasm_bindgen_test]
async fn slot_dialog_follows_the_last_pressed_target() {
    reset(ok(""));
    let root = mount(config_tab);
    settle().await;
    click(&root, "slot-remove-work/app_3").await;
    click(&root, "slot-remove-work/app_4").await;
    assert_eq!(count(&root, "confirm-dialog"), 1);
    assert!(text_of(&root, "confirm-value").contains("--user-ack work/app_4"));
    change(&root, r#"select[aria-label="슬롯을 만들 repo"]"#, "app", "change").await;
    click(&root, "slot-add").await;
    assert_eq!(count(&root, "confirm-dialog"), 1);
    let dialog = text_of(&root, "confirm-dialog");
    assert!(dialog.contains("repo app 에 물리 슬롯을 만든다") && dialog.contains("base master"), "{dialog}");
    click(&root, "slot-remove-work/app_5").await;
    assert_eq!(count(&root, "confirm-dialog"), 1);
    click(&root, "confirm-approve").await;
    assert_eq!(calls(), one_call(&["worktree", "remove", "work/app_5", "--user-ack", "work/app_5"]));
}

// ── 프로젝트를 바꿀 때 (넘어온 항목 1) ──────────────────────────────────────

/// 두 프로젝트(같은 문서, 다른 경로)를 바꿔 보이는 앱 — 같은 이름의 task·슬롯이 있는 경우다.
fn two_projects() -> Element {
    let mut path = use_signal(|| DEMO.to_string());
    let document = fixture();
    let on_changed = use_callback(|path: String| CHANGED.with(|changed| changed.borrow_mut().push(path)));
    let runner = use_hook(fake_runner);
    let run = ProjectRun { runner, path: path(), status: Some(document.clone()), on_changed, now: NOW_MS };
    let mut light_document = document;
    light_document.conf = demo_conf();
    let entry = Some(Entry { status: Some(light_document), ..Default::default() });
    let settings_bridge = use_hook(fake_settings_bridge);
    let update_bridge = use_hook(fake_update_bridge);
    let settings = Some(settings_entry(demo_values()));
    rsx! {
        button { r#type: "button", "data-testid": "switch-project", onclick: move |_| path.set("/projects/other".to_string()),
                 "다른 프로젝트" }
        MainTabs { light: entry.clone(), heavy: entry, remote: None, run: Some(run), settings, settings_bridge,
                   on_reload_settings: move |path: String| RELOADED.with(|reloaded| reloaded.borrow_mut().push(path)),
                   latest: Some("v2.0.0".to_string()), update_bridge,
                   on_applied: move |path: String| APPLIED.with(|applied| applied.borrow_mut().push(path)),
                   on_open_update: move |_| {} }
    }
}

/// 가운데 탭 단추 하나(글이 `label` 인 것).
fn main_tab(root: &web_sys::HtmlElement, label: &str) -> web_sys::Element {
    let tabs = root.query_selector_all(r#"[role="tab"]"#).expect("선택자");
    (0..tabs.length()).map(|index| tabs.item(index).expect("탭").unchecked_into::<web_sys::Element>())
        .find(|tab| tab.text_content().as_deref() == Some(label))
        .unwrap_or_else(|| panic!("{label} 탭이 없다"))
}

async fn press_main_tab(root: &web_sys::HtmlElement, label: &str) {
    let init = web_sys::MouseEventInit::new();
    init.set_bubbles(true);
    main_tab(root, label)
        .dispatch_event(&web_sys::MouseEvent::new_with_mouse_event_init_dict("mousedown", &init).expect("사건"))
        .expect("보내기");
    settle().await;
}

/// 프로젝트를 바꾸면 현황 탭 행 동작의 입력 칸 값·산출 칸·열린 확인 대화가 남지 않고, 고른 가운데 탭은 그대로다.
#[wasm_bindgen_test]
async fn switching_project_clears_row_actions_and_keeps_the_main_tab() {
    reset(Ok(CommandResult { rc: 1, stdout: String::new(), stderr: "종료 거부".to_string() }));
    let root = mount(two_projects);
    settle().await;
    change(&root, r#"input[aria-label="demo todo"]"#, "demo 할 일", "input").await;
    click(&root, "end-demo").await;
    change(&root, r#"input[aria-label="demo prefix"]"#, "dm", "input").await;
    click(&root, "prefix-demo").await;
    assert!(has(&root, "command-failed") && has(&root, "confirm-dialog"), "{}", root.inner_html());
    click(&root, "switch-project").await;
    assert_eq!(main_tab(&root, "현황").get_attribute("aria-selected").as_deref(), Some("true"));
    assert!(has(&root, "task-demo"), "{}", root.inner_html());
    assert_eq!(value_of(&root, r#"input[aria-label="demo prefix"]"#), "");
    assert_eq!(value_of(&root, r#"input[aria-label="demo todo"]"#), "");
    assert!(!has(&root, "command-failed"));
    assert!(!has(&root, "confirm-dialog"));
    assert_eq!(calls(), one_call(&["task", "end", "demo"]));
}

/// 프로젝트를 바꾸면 구성 탭의 입력 칸 값·산출 칸·열린 확인 대화·검증 정하기 칸이 남지 않고, 구성 탭은 고른 채다.
#[wasm_bindgen_test]
async fn switching_project_clears_the_config_tab_and_keeps_the_main_tab() {
    reset(Ok(CommandResult { rc: 1, stdout: String::new(), stderr: "정리 거부".to_string() }));
    let root = mount(two_projects);
    settle().await;
    press_main_tab(&root, "구성").await;
    change(&root, r#"input[aria-label="repo 이름"]"#, "lib", "input").await;
    change(&root, r#"select[aria-label="슬롯을 만들 repo"]"#, "app", "change").await;
    click(&root, "slot-prune").await;
    click(&root, "slot-add").await;
    click(&root, "verify-edit-app").await;
    assert!(has(&root, "command-failed") && has(&root, "confirm-dialog") && has(&root, "verify-editor"),
            "{}", root.inner_html());
    click(&root, "switch-project").await;
    assert_eq!(main_tab(&root, "구성").get_attribute("aria-selected").as_deref(), Some("true"));
    assert!(has(&root, "ConfigTab"), "{}", root.inner_html());
    assert_eq!(value_of(&root, r#"input[aria-label="repo 이름"]"#), "");
    assert_eq!(value_of(&root, r#"select[aria-label="슬롯을 만들 repo"]"#), "");
    assert!(disabled(&root, "slot-add"));
    assert!(!has(&root, "command-failed"));
    assert!(!has(&root, "confirm-dialog"));
    assert!(!has(&root, "verify-editor"));
    assert_eq!(calls(), one_call(&["worktree", "prune-stale"]));
}

// ── 실행 중 꺼짐과 앞뒤 공백 빼기 (구성 탭) ───────────────────────────────

/// 명령이 도는 동안 구성 탭의 동작 단추는 모두 꺼지고 정하기 칸 취소와 확인 대화 단추는 켜져 있다. 끝나면 다시 켜진다.
#[wasm_bindgen_test]
async fn config_buttons_stay_off_while_the_command_runs() {
    reset(ok("끝"));
    let (open, gate) = oneshot::channel();
    GATE.with(|slot| *slot.borrow_mut() = Some(gate));
    let root = mount(config_verify);
    settle().await;
    change(&root, r#"input[aria-label="app 보호 브랜치"]"#, "main", "input").await;
    change(&root, r#"input[aria-label="repo 이름"]"#, "lib", "input").await;
    change(&root, r#"select[aria-label="슬롯을 만들 repo"]"#, "app", "change").await;
    change(&root, r#"input[aria-label="추가할 하네스"]"#, "codex", "input").await;
    change(&root, r#"input[aria-label="task 이름"]"#, "t9", "input").await;
    click(&root, "verify-edit-app").await;
    change(&root, r#"input[aria-label="검증 명령"]"#, "make x", "input").await;
    click(&root, "slot-add").await;
    let actions = ["protected-set-app", "protected-show-app", "verify-edit-app", "verify-edit-work/app_3",
                   "verify-inherit-work/app_1", "slot-remove-work/app_3", "repo-add", "repo-list", "slot-add",
                   "slot-add-readonly", "slot-prune", "harness-add", "task-new", "task-reopen", "verify-apply"];
    for testid in actions {
        assert!(!disabled(&root, testid), "누르기 전 {testid}");
    }
    click(&root, "repo-list").await;
    for testid in actions {
        assert!(disabled(&root, testid), "도는 중 {testid}");
    }
    for testid in ["verify-cancel", "confirm-approve", "confirm-cancel"] {
        assert!(!disabled(&root, testid), "도는 중 {testid}");
    }
    assert!(changed().is_empty());
    open.send(()).expect("문 열기");
    settle().await;
    for testid in actions {
        assert!(!disabled(&root, testid), "끝난 뒤 {testid}");
    }
    assert!(has(&root, "command-ok"));
    assert_eq!(changed(), vec![DEMO.to_string()]);
}

/// 사람이 친 글은 앞뒤 공백을 빼고 argv 한 칸으로 가고, 공백뿐인 글이나 고르지 않은 repo 는 그 단추를 끈다.
#[wasm_bindgen_test]
async fn config_texts_go_out_trimmed_and_blank_keeps_buttons_off() {
    reset(ok(""));
    let root = mount(config_tab);
    settle().await;
    assert!(disabled(&root, "slot-add") && disabled(&root, "slot-add-readonly"));
    change(&root, r#"select[aria-label="슬롯을 만들 repo"]"#, "app", "change").await;
    assert!(!disabled(&root, "slot-add") && !disabled(&root, "slot-add-readonly"));
    let blank: [(&str, &[&str]); 4] = [("app 보호 브랜치", &["protected-set-app"]), ("repo 이름", &["repo-add"]),
                                       ("추가할 하네스", &["harness-add"]), ("task 이름", &["task-new", "task-reopen"])];
    for (field, testids) in blank {
        change(&root, &format!(r#"input[aria-label="{field}"]"#), "   ", "input").await;
        for testid in testids {
            assert!(disabled(&root, testid), "공백뿐인 {field}: {testid}");
        }
    }
    click(&root, "verify-edit-app").await;
    change(&root, r#"input[aria-label="검증 명령"]"#, "   ", "input").await;
    assert!(disabled(&root, "verify-apply"), "공백뿐인 검증 명령");
    click(&root, "verify-cancel").await;
    change(&root, r#"input[aria-label="app 보호 브랜치"]"#, " main,dev ", "input").await;
    click(&root, "protected-set-app").await;
    change(&root, r#"input[aria-label="repo 이름"]"#, " lib ", "input").await;
    change(&root, r#"input[aria-label="repo --git"]"#, " /tmp/lib.git ", "input").await;
    change(&root, r#"input[aria-label="repo --base"]"#, "   ", "input").await;
    click(&root, "repo-add").await;
    change(&root, r#"input[aria-label="추가할 하네스"]"#, " codex ", "input").await;
    click(&root, "harness-add").await;
    change(&root, r#"input[aria-label="task 이름"]"#, " t9 ", "input").await;
    click(&root, "task-new").await;
    click(&root, "task-reopen").await;
    assert_eq!(calls(), vec![
        (DEMO.to_string(), strings(&["repo", "protected", "app", "main,dev"])),
        (DEMO.to_string(), strings(&["repo", "add", "lib", "--git", "/tmp/lib.git"])),
        (DEMO.to_string(), strings(&["add-harness", "codex"])),
        (DEMO.to_string(), strings(&["task", "new", "t9"])),
        (DEMO.to_string(), strings(&["task", "reopen", "t9"])),
    ]);
}

// ── 실행 중 꺼짐과 앞뒤 공백 빼기 (현황 탭 행 동작) ──────────────────────────

/// 가짜 뒤쪽이 다음 명령의 답을 문을 열 때까지 미룬다. 돌려받은 쪽으로 문을 연다.
fn hold_next_reply() -> oneshot::Sender<()> {
    let (open, gate) = oneshot::channel();
    GATE.with(|slot| *slot.borrow_mut() = Some(gate));
    open
}

/// 현황 탭 행 동작마다 그 부품의 명령이 도는 동안 단추가 꺼지고, 끝나면 다시 켜진다(React `disabled={busy || …}`).
#[wasm_bindgen_test]
async fn status_row_buttons_stay_off_while_their_command_runs() {
    reset(ok(""));
    let open = hold_next_reply();
    let root = mount(table_allocate);
    settle().await;
    change(&root, r#"select[aria-label="대여할 repo"]"#, "app", "change").await;
    change(&root, r#"select[aria-label="대여 task"]"#, "demo", "change").await;
    click(&root, "alloc").await;
    assert!(disabled(&root, "alloc"), "도는 중 alloc");
    open.send(()).expect("문 열기");
    settle().await;
    assert!(!disabled(&root, "alloc"), "끝난 뒤 alloc");

    reset(ok(""));
    let open = hold_next_reply();
    let root = mount(fixture_tabs);
    settle().await;
    press_testid(&root, "task-tab-demo").await;
    change(&root, r#"select[aria-label="demo 에 대여할 repo"]"#, "app", "change").await;
    click(&root, "task-alloc-demo").await;
    assert!(disabled(&root, "task-alloc-demo"), "도는 중 task-alloc-demo");
    open.send(()).expect("문 열기");
    settle().await;
    assert!(!disabled(&root, "task-alloc-demo"), "끝난 뒤 task-alloc-demo");

    reset(ok(""));
    let open = hold_next_reply();
    let root = mount(slot_idle);
    settle().await;
    click(&root, "release-work/app_3").await;
    assert!(disabled(&root, "release-work/app_3"), "도는 중 release");
    open.send(()).expect("문 열기");
    settle().await;
    assert!(!disabled(&root, "release-work/app_3"), "끝난 뒤 release");

    reset(ok(""));
    let open = hold_next_reply();
    let root = mount(slot_dot);
    settle().await;
    click(&root, "force-close-.").await;
    click(&root, "confirm-approve").await;
    assert!(disabled(&root, "force-close-."), "도는 중 force-close");
    open.send(()).expect("문 열기");
    settle().await;
    assert!(!disabled(&root, "force-close-."), "끝난 뒤 force-close");

    reset(ok(""));
    let open = hold_next_reply();
    let root = mount(task_demo);
    settle().await;
    change(&root, r#"input[aria-label="demo prefix"]"#, "dm", "input").await;
    assert!(!disabled(&root, "prefix-demo"));
    click(&root, "end-demo").await;
    assert!(disabled(&root, "prefix-demo"), "도는 중 prefix");
    open.send(()).expect("문 열기");
    settle().await;
    assert!(!disabled(&root, "prefix-demo"), "끝난 뒤 prefix");

    reset(ok(""));
    let open = hold_next_reply();
    let root = mount(todo_live);
    settle().await;
    change(&root, r#"input[aria-label="live todo"]"#, "새 할 일", "input").await;
    assert!(!disabled(&root, "todo-add-live") && !disabled(&root, "todo-done-live-1"));
    click(&root, "todo-done-live-1").await;
    assert!(disabled(&root, "todo-done-live-1"), "도는 중 todo-done");
    assert!(disabled(&root, "todo-add-live"), "도는 중 todo-add");
    open.send(()).expect("문 열기");
    settle().await;
    assert!(!disabled(&root, "todo-done-live-1") && !disabled(&root, "todo-add-live"), "끝난 뒤 todo");
}

/// 현황 탭의 prefix·todo 글은 앞뒤 공백을 빼고 argv 한 칸으로 가고, 공백뿐이면 단추와 Enter 가 아무것도 부르지 않는다.
/// task 대여는 repo 를 고르기 전에 꺼져 있다.
#[wasm_bindgen_test]
async fn status_texts_go_out_trimmed_and_blank_keeps_buttons_off() {
    reset(ok(""));
    let root = mount(task_demo);
    settle().await;
    change(&root, r#"input[aria-label="demo prefix"]"#, "   ", "input").await;
    assert!(disabled(&root, "prefix-demo"), "공백뿐인 prefix");
    change(&root, r#"input[aria-label="demo prefix"]"#, " dm ", "input").await;
    click(&root, "prefix-demo").await;
    assert!(text_of(&root, "confirm-value").contains("--user-ack dm"));
    click(&root, "confirm-approve").await;
    assert_eq!(calls(), one_call(&["task", "prefix", "demo", "dm", "--user-ack", "dm"]));

    reset(ok(""));
    let root = mount(todo_live);
    settle().await;
    change(&root, r#"input[aria-label="live todo"]"#, "   ", "input").await;
    assert!(disabled(&root, "todo-add-live"), "공백뿐인 todo");
    let field = find(&root, r#"input[aria-label="live todo"]"#);
    let init = web_sys::KeyboardEventInit::new();
    init.set_bubbles(true);
    init.set_key("Enter");
    field.dispatch_event(&web_sys::KeyboardEvent::new_with_keyboard_event_init_dict("keydown", &init).expect("사건"))
        .expect("보내기");
    settle().await;
    assert!(calls().is_empty(), "공백뿐인 todo 의 Enter");
    change(&root, r#"input[aria-label="live todo"]"#, " 새 할 일 ", "input").await;
    click(&root, "todo-add-live").await;
    assert_eq!(calls(), one_call(&["task", "todo", "add", "live", "새 할 일"]));

    reset(ok(""));
    let root = mount(fixture_tabs);
    settle().await;
    press_testid(&root, "task-tab-demo").await;
    assert!(disabled(&root, "task-alloc-demo"), "repo 를 고르기 전 task-alloc-demo");
    change(&root, r#"select[aria-label="demo 에 대여할 repo"]"#, "app", "change").await;
    assert!(!disabled(&root, "task-alloc-demo"));
}

// ── 설정 탭과 질문형 (UI-4) ─────────────────────────────────────────────

fn settings_keys() -> ConfKeysDocument {
    serde_json::from_str(include_str!("../../../../manager/ui/src/fixtures/conf-keys.sample.json"))
        .expect("시험 자료 conf-keys.sample.json")
}

fn conf_values(pairs: &[(&str, &str)]) -> ConfValues {
    ConfValues::new(pairs.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect())
}

/// `SettingsTab.test.tsx` 의 VALUES.
fn demo_values() -> ConfValues {
    conf_values(&[("runtime.py", "python3"), ("ctx.checkpoint_at_pct", "75"), ("delegate_enabled", "true"),
                  ("nope.nope", "1"), ("upstream.path", "/projects/framework"), ("delegate.developer.harness", "claude")])
}

/// `SettingsTab.test.tsx` 의 CONF (+ 엔진이 늘 싣는 압축 한도 기록).
fn demo_conf() -> ConfSection {
    serde_json::from_value(serde_json::json!({
        "ctx_budget": {"claude": {"status": "error", "reason": "claude 기록 없음"}},
        "missing_required": ["runtime.py"],
        "legacy": [{"key": "delegate_enabled", "replacement": "delegate.enabled"}],
        "unknown": ["nope.nope"],
        "nonstandard": [{"key": "ctx.checkpoint_at_pct", "value": "75", "default": "70"}],
        "missing_for_latest": null,
    })).expect("판정 절")
}

fn settings_entry(values: ConfValues) -> SettingsEntry {
    SettingsEntry { keys: Some(settings_keys()), values: Some(values), ..Default::default() }
}

type SaveReply = Result<ConfSaveResult, BridgeError>;

thread_local! {
    /// 설정 탭이 부른 뒤쪽 호출 (이름, 인자 JSON).
    static SETTINGS_CALLS: RefCell<Vec<(String, serde_json::Value)>> = const { RefCell::new(Vec::new()) };
    static SAVE_REPLY: RefCell<Option<SaveReply>> = const { RefCell::new(None) };
    static MODELS_REPLY: RefCell<Option<Result<DelegateModelsDocument, BridgeError>>> = const { RefCell::new(None) };
    static UPSTREAM_REPLY: RefCell<Option<Outcome>> = const { RefCell::new(None) };
    static SETTINGS_GATE: RefCell<Option<oneshot::Receiver<()>>> = const { RefCell::new(None) };
    /// 가짜 브라우저 저장소의 "설정 안 함 항목 보기".
    static SHOW_UNSET: Cell<bool> = const { Cell::new(false) };
    static RELOADED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// 띄울 설정 탭의 값·판정과 다시 읽기가 줄 값.
    static SCENE: RefCell<Option<Scene>> = const { RefCell::new(None) };
}

#[derive(Clone)]
struct Scene {
    values: ConfValues,
    conf: ConfSection,
    harnesses: Vec<String>,
    /// on_reload 가 불리면 App 의 다시 읽기처럼 이 값으로 바꾼다.
    after_reload: Option<ConfValues>,
}

fn scene(values: ConfValues) -> Scene {
    Scene { values, conf: demo_conf(), harnesses: vec!["claude".to_string()], after_reload: None }
}

/// 설정 시험 하나의 준비 — 가짜 뒤쪽 답과 띄울 값을 정하고 기록을 비운다. 저장소 값은 꺼짐이다.
fn reset_settings(scene: Scene) {
    SETTINGS_CALLS.with(|calls| calls.borrow_mut().clear());
    RELOADED.with(|reloaded| reloaded.borrow_mut().clear());
    SAVE_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(ConfSaveResult { applied: Vec::new() })));
    MODELS_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(DelegateModelsDocument {
        models: vec!["model-a".to_string(), "model-b".to_string()], variants: None })));
    UPSTREAM_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(CommandResult {
        rc: 1, stdout: String::new(), stderr: "[중단] upstream 값 거부".to_string() })));
    SHOW_UNSET.with(|store| store.set(false));
    SCENE.with(|slot| *slot.borrow_mut() = Some(scene));
}

fn settings_calls() -> Vec<(String, serde_json::Value)> {
    SETTINGS_CALLS.with(|calls| calls.borrow().clone())
}

fn reloaded() -> Vec<String> {
    RELOADED.with(|reloaded| reloaded.borrow().clone())
}

fn record_call(call: Call) {
    SETTINGS_CALLS.with(|calls| calls.borrow_mut().push((call.name().to_string(), call.args())));
}

/// 다음 설정 호출의 답을 문을 열 때까지 미룬다.
fn hold_next_settings_reply() -> oneshot::Sender<()> {
    let (open, gate) = oneshot::channel();
    SETTINGS_GATE.with(|slot| *slot.borrow_mut() = Some(gate));
    open
}

async fn gated<T>(reply: T) -> T {
    let gate = SETTINGS_GATE.with(|gate| gate.borrow_mut().take());
    if let Some(gate) = gate {
        gate.await.expect("시험이 문을 연다");
    }
    reply
}

fn fake_settings_bridge() -> SettingsBridge {
    SettingsBridge::new(SettingsCalls {
        conf_save: Box::new(|path, updates| {
            record_call(Call::ConfSave { path, updates });
            let reply = SAVE_REPLY.with(|slot| slot.borrow().clone()).expect("저장 답");
            Box::pin(gated(reply))
        }),
        conf_reset: Box::new(|path, key| {
            record_call(Call::ConfReset { path, key });
            let reply = SAVE_REPLY.with(|slot| slot.borrow().clone()).expect("저장 답");
            Box::pin(gated(reply))
        }),
        delegate_models: Box::new(|path, harness| {
            record_call(Call::DelegateModels { path, harness });
            let reply = MODELS_REPLY.with(|slot| slot.borrow().clone()).expect("모델 답");
            Box::pin(gated(reply))
        }),
        upstream_set: Box::new(|path, value| {
            record_call(Call::UpstreamSet { path, value });
            let reply = UPSTREAM_REPLY.with(|slot| slot.borrow().clone()).expect("원본 위치 답");
            Box::pin(gated(reply))
        }),
        load_show_unset: Box::new(|| SHOW_UNSET.with(Cell::get)),
        save_show_unset: Box::new(|value| SHOW_UNSET.with(|store| store.set(value))),
        local_time: Box::new(|iso| format!("현지 {iso}")),
    })
}

fn no_adapter_conf(_: ConfSection) {
    panic!("설정 탭 시험은 어댑터 절을 부르지 않는다");
}

/// 설정 탭 하나 — 실행 값 자리 안에서 띄우고, on_reload 는 App 처럼 그 경로를 적고 다시 읽은 값으로 바꾼다.
fn settings_app() -> Element {
    let start = use_hook(|| SCENE.with(|slot| slot.borrow().clone()).expect("시험 준비(reset_settings)가 값을 정한다"));
    let mut settings = use_signal(|| Some(settings_entry(start.values.clone())));
    let bridge = use_hook(fake_settings_bridge);
    let update_bridge = use_hook(fake_update_bridge);
    let run = use_fake_run(fixture());
    let mut document = fixture();
    document.conf = start.conf.clone();
    document.harnesses = start.harnesses.clone();
    let light = Some(Entry { status: Some(document), ..Default::default() });
    let after = start.after_reload.clone();
    rsx! {
        ProjectRunProvider { run: Some(run),
            SettingsTab { light, settings: settings(), bridge, update_bridge, adapter_conf: None,
                          on_adapter_conf: no_adapter_conf,
                          on_reload: move |path: String| {
                              RELOADED.with(|reloaded| reloaded.borrow_mut().push(path));
                              if let Some(values) = after.clone() {
                                  settings.set(Some(settings_entry(values)));
                              }
                          } }
        }
    }
}

/// 글이 `label` 인 단추 하나를 누른다(하나여야 한다).
async fn press(root: &web_sys::HtmlElement, label: &str) {
    button_with(root, label).click();
    settle().await;
}

fn button_with(root: &web_sys::HtmlElement, label: &str) -> web_sys::HtmlElement {
    let buttons = root.query_selector_all("button").expect("선택자");
    let found: Vec<web_sys::HtmlElement> = (0..buttons.length())
        .map(|index| buttons.item(index).expect("단추").unchecked_into::<web_sys::HtmlElement>())
        .filter(|button| button.text_content().map(|text| text.trim().to_string()).as_deref() == Some(label))
        .collect();
    assert_eq!(found.len(), 1, "{label} 단추 수: {}", root.inner_html());
    found[0].clone()
}

fn button_off(root: &web_sys::HtmlElement, label: &str) -> bool {
    button_with(root, label).has_attribute("disabled")
}

async fn toggle(root: &web_sys::HtmlElement, flag: &str) {
    find(root, &format!(r#"input[type="checkbox"][aria-label="{flag} 직접 정함"]"#)).click();
    settle().await;
}

fn checked(root: &web_sys::HtmlElement, selector: &str) -> bool {
    js_sys::Reflect::get(&find(root, selector), &"checked".into()).expect("checked").as_bool().expect("참거짓")
}

fn options(root: &web_sys::HtmlElement, selector: &str) -> Vec<String> {
    let list = find(root, selector).query_selector_all("option").expect("선택자");
    (0..list.length()).map(|index| {
        let option = list.item(index).expect("항목");
        js_sys::Reflect::get(&option, &"value".into()).expect("값").as_string().expect("글")
    }).collect()
}

async fn enter(root: &web_sys::HtmlElement, selector: &str) {
    let init = web_sys::KeyboardEventInit::new();
    init.set_bubbles(true);
    init.set_key("Enter");
    find(root, selector)
        .dispatch_event(&web_sys::KeyboardEvent::new_with_keyboard_event_init_dict("keydown", &init).expect("사건"))
        .expect("보내기");
    settle().await;
}

fn save_call(updates: serde_json::Value) -> (String, serde_json::Value) {
    ("conf_save".to_string(), serde_json::json!([DEMO, updates]))
}

/// SettingsTab 15 — 변경 수를 세고 바뀐 키만 보낸 뒤 다시 읽은 값을 보인다(낙관적 갱신 없음). 탭은 설정 두 조회를 부르지 않는다.
#[wasm_bindgen_test]
async fn save_sends_changed_keys_then_shows_the_reread_value() {
    let mut start = scene(demo_values());
    start.after_reload = Some(conf_values(&[("runtime.py", "python3"), ("ctx.checkpoint_at_pct", "77")]));
    reset_settings(start);
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-ctx").await;
    assert!(disabled(&root, "save"));
    change(&root, r#"input[aria-label="ctx.checkpoint_at_pct"]"#, "76", "input").await;
    assert_eq!(text_of(&root, "save").trim(), "저장 (1 변경)");
    click(&root, "save").await;
    assert_eq!(settings_calls(), vec![save_call(serde_json::json!({"ctx.checkpoint_at_pct": "76"}))]);
    assert_eq!(reloaded(), vec![DEMO.to_string()]);
    assert_eq!(value_of(&root, r#"input[aria-label="ctx.checkpoint_at_pct"]"#), "77");
    assert!(disabled(&root, "save"));
}

/// 저장이 도는 동안 저장·되돌리기·직접 정함·기본값으로가 꺼지고, 끝나면 켜진다(편집이 남은 실패 답).
#[wasm_bindgen_test]
async fn buttons_stay_off_while_a_save_runs() {
    reset_settings(scene(demo_values()));
    SAVE_REPLY.with(|slot| *slot.borrow_mut() = Some(Err(BridgeError {
        kind: "invalid-value".to_string(), message: "값 거부".to_string(), stderr: "값 거부".to_string(), rc: Some(3) })));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-ctx").await;
    change(&root, r#"input[aria-label="ctx.checkpoint_at_pct"]"#, "76", "input").await;
    let open = hold_next_settings_reply();
    click(&root, "save").await;
    assert!(disabled(&root, "save") && button_off(&root, "되돌리기") && button_off(&root, "기본값으로"));
    assert!(field_disabled(&root, r#"input[aria-label="ctx.checkpoint_at_pct 직접 정함"]"#));
    open.send(()).expect("문 열기");
    settle().await;
    assert!(!disabled(&root, "save") && !button_off(&root, "되돌리기") && !button_off(&root, "기본값으로"));
    assert!(!field_disabled(&root, r#"input[aria-label="ctx.checkpoint_at_pct 직접 정함"]"#));
    assert_eq!(text_of(&root, "save").trim(), "저장 (1 변경)");
    assert!(reloaded().is_empty());
}

/// SettingsTab 19 — 직접 정함을 끄면 칸이 회색 한 줄이 되고 저장이 그 줄을 지운다(null). 체크 칸 표시도 꺼진다.
#[wasm_bindgen_test]
async fn turning_a_key_off_deletes_its_line() {
    reset_settings(scene(demo_values()));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-ctx").await;
    let flag = r#"input[aria-label="ctx.checkpoint_at_pct 직접 정함"]"#;
    assert!(checked(&root, flag));
    toggle(&root, "ctx.checkpoint_at_pct").await;
    assert!(!checked(&root, flag));
    assert!(root.query_selector(r#"input[aria-label="ctx.checkpoint_at_pct"]"#).expect("선택자").is_none());
    assert!(text_of(&root, "conf-ctx.checkpoint_at_pct").contains("기본값: 70"));
    click(&root, "save").await;
    assert_eq!(settings_calls(), vec![save_call(serde_json::json!({"ctx.checkpoint_at_pct": null}))]);
}

/// SettingsTab 32 — 모델 칸은 누르기 전 조회하지 않고, 받은 목록이 고르기가 된다(끝에 직접 입력). 직접 입력을 고르면 글 칸과
/// [목록 불러오기] 로 돌아가고, 고른 값은 고르기에 선다.
#[wasm_bindgen_test]
async fn model_list_is_fetched_on_press_and_becomes_the_choices() {
    reset_settings(scene(demo_values()));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-delegate").await;
    assert!(settings_calls().is_empty());
    click(&root, "models-delegate.developer.model").await;
    assert_eq!(settings_calls(), vec![("delegate_models".to_string(), serde_json::json!([DEMO, "claude"]))]);
    let select = r#"select[aria-label="delegate.developer.model"]"#;
    assert_eq!(options(&root, select), strings(&["", "model-a", "model-b", "직접 입력"]));
    change(&root, select, "model-b", "change").await;
    assert_eq!(value_of(&root, select), "model-b");
    assert!(text_of(&root, "save").contains("저장 (1 변경)"));
    change(&root, select, "직접 입력", "change").await;
    assert_eq!(value_of(&root, r#"input[aria-label="delegate.developer.model"]"#), "model-b");
    assert!(has(&root, "models-delegate.developer.model"));
}

/// SettingsTab 28 — 변형이 없는 모델이면 없음을 보이고 그 값을 지움으로 둔다(저장하면 null).
#[wasm_bindgen_test]
async fn model_without_variants_clears_the_reasoning_value() {
    reset_settings(scene(conf_values(&[("runtime.py", "python3"), ("delegate.developer.harness", "opencode"),
                                       ("delegate.developer.model", "glm"), ("delegate.developer.reasoning", "high")])));
    MODELS_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(DelegateModelsDocument {
        models: vec!["glm".to_string(), "ornith".to_string()],
        variants: Some([("glm".to_string(), vec![]), ("ornith".to_string(), strings(&["low", "high"]))].into()) })));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-delegate").await;
    assert!(text_of(&root, "conf-delegate.developer.reasoning").contains("high"));
    click(&root, "models-delegate.developer.reasoning").await;
    assert!(text_of(&root, "conf-delegate.developer.reasoning").contains("없음"), "{}", root.inner_html());
    click(&root, "save").await;
    assert_eq!(settings_calls().last().cloned(), Some(save_call(serde_json::json!({"delegate.developer.reasoning": null}))));
    // 지울 값이 없으면(생각 깊이 줄 없음) 없음만 서고 편집 값이 생기지 않는다.
    reset_settings(scene(conf_values(&[("runtime.py", "python3"), ("delegate.developer.harness", "opencode"),
                                       ("delegate.developer.model", "glm")])));
    MODELS_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(DelegateModelsDocument {
        models: vec!["glm".to_string(), "ornith".to_string()],
        variants: Some([("glm".to_string(), vec![]), ("ornith".to_string(), strings(&["low", "high"]))].into()) })));
    let again = mount(settings_app);
    settle().await;
    click(&again, "nav-delegate").await;
    click(&again, "models-delegate.developer.reasoning").await;
    assert!(text_of(&again, "conf-delegate.developer.reasoning").contains("없음"), "{}", again.inner_html());
    assert_eq!(text_of(&again, "save").trim(), "저장 (0 변경)");
}

/// 항목 추가 — 앞뒤 공백을 뺀 이름으로 키를 만들고(공백뿐이면 꺼짐), `=` 가 든 이름은 꺼진다. 만든 행은 그 밖의 키 절에 선다.
#[wasm_bindgen_test]
async fn new_platform_key_is_trimmed_and_refuses_blank_or_separator() {
    reset_settings(scene(demo_values()));
    let root = mount(settings_app);
    settle().await;
    let field = r#"input[data-testid="new-key-input"]"#;
    assert!(button_off(&root, "항목 추가"));
    change(&root, field, "   ", "input").await;
    assert!(button_off(&root, "항목 추가"));
    change(&root, field, "a=b", "input").await;
    assert!(button_off(&root, "항목 추가"));
    change(&root, field, " windows ", "input").await;
    press(&root, "항목 추가").await;
    assert!(has(&root, &format!("group-{}", pm_manager_model::EXTRA_GROUP)));
    assert!(has(&root, "conf-test.windows.cmd"));
    change(&root, r#"input[aria-label="test.windows.cmd"]"#, "make win", "input").await;
    click(&root, "nav-runtime").await;
    assert_eq!(value_of(&root, field), "");
    assert!(button_off(&root, "항목 추가"));
    click(&root, "save").await;
    assert_eq!(settings_calls(), vec![save_call(serde_json::json!({"test.windows.cmd": "make win"}))]);
}

/// SettingsTab 42 — 보기 선택은 저장소에 남아 다음에 띄울 때도 켜져 있다.
#[wasm_bindgen_test]
async fn show_unset_choice_is_kept_for_the_next_mount() {
    reset_settings(scene(demo_values()));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-delegate").await;
    assert!(has(&root, "folded-delegate"));
    click(&root, "show-unset").await;
    assert!(SHOW_UNSET.with(Cell::get));
    let again = mount(settings_app);
    settle().await;
    click(&again, "nav-delegate").await;
    assert!(checked(&again, r#"[data-testid="show-unset"]"#));
    assert!(!has(&again, "folded-delegate"));
}

/// SettingsTab 43 — 질문형은 같은 목록을 순서대로 묻고(Enter) 바뀐 답만 같은 저장 경로로 한 번에 보낸다. 끝나면 편집형이다.
#[wasm_bindgen_test]
async fn question_mode_asks_in_order_and_saves_changed_answers_once() {
    reset_settings(scene(demo_values()));
    let root = mount(settings_app);
    settle().await;
    press(&root, "질문형으로").await;
    assert!(!has(&root, "show-unset") && !has(&root, "save"));
    assert_eq!(by_testid(&root, "question-key").get_attribute("title").as_deref(), Some("project.name"));
    change(&root, r#"input[aria-label="project.name 값"]"#, "새 이름", "input").await;
    enter(&root, r#"input[aria-label="project.name 값"]"#).await;
    let asked = ask_to_the_end(&root).await;
    assert_eq!(asked.first().map(String::as_str), Some("project.tagline"));
    // QuestionMode 7 — 엔진이 적는 키와 원본 위치는 묻지 않는다.
    for key in ["upstream.rev", "upstream.seen_rev", "upstream.path"] {
        assert!(!asked.iter().any(|title| title == key), "{key}: {asked:?}");
    }
    // 같은 물음 목록에 원본 위치 절 앞뒤의 키는 있다.
    for key in ["identity.user", "ctx.checkpoint_at_pct"] {
        assert!(asked.iter().any(|title| title == key), "{key}: {asked:?}");
    }
    let calls = settings_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].1[1]["project.name"], "새 이름");
    assert!(calls[0].1[1].get("upstream.rev").is_none());
    assert!(has(&root, "save"));
}

/// 질문형을 Enter 로 끝까지 넘기며 물은 키(제목의 툴팁)를 순서대로 모은다. 끝은 질문형이 내려간 때다.
async fn ask_to_the_end(root: &web_sys::HtmlElement) -> Vec<String> {
    let mut asked = Vec::new();
    while has(root, "question-mode") {
        asked.push(question_title(root));
        enter(root, r#"[data-testid="question-mode"] input"#).await;
        assert!(asked.len() < 80, "질문형이 끝나지 않는다");
    }
    asked
}

fn question_title(root: &web_sys::HtmlElement) -> String {
    by_testid(root, "question-key").get_attribute("title").expect("질문 제목의 툴팁")
}

/// 질문형의 칸 — 다시 읽은 값이 같으면 친 글이 남고, 지금 항목의 값이 바뀌면 그 값으로 돌아간다.
fn question_app() -> Element {
    let mut values = use_signal(|| conf_values(&[("project.name", "A")]));
    let rows = pm_manager_model::question_rows(&pm_manager_model::build_sections(&settings_keys(), &[]));
    rsx! {
        button { r#type: "button", "data-testid": "same-values", onclick: move |_| values.set(values().clone()), "같은 값" }
        button { r#type: "button", "data-testid": "new-values", onclick: move |_| values.set(conf_values(&[("project.name", "B")])),
                 "바뀐 값" }
        QuestionMode { rows, values: values(), on_finish: move |_: Edits| {} }
    }
}

#[wasm_bindgen_test]
async fn question_draft_follows_the_row_and_its_values() {
    let root = mount(question_app);
    settle().await;
    let field = r#"input[aria-label="project.name 값"]"#;
    assert_eq!(value_of(&root, field), "A");
    change(&root, field, "친 글", "input").await;
    click(&root, "same-values").await;
    assert_eq!(value_of(&root, field), "친 글");
    click(&root, "new-values").await;
    assert_eq!(value_of(&root, field), "B");
}

/// 프로젝트를 바꾸면 설정 탭의 편집·새 키 이름·고른 절·질문형 진행·결과 칸이 남지 않고 설정 탭은 고른 채다.
#[wasm_bindgen_test]
async fn switching_project_clears_the_settings_tab_and_keeps_the_main_tab() {
    reset(ok(""));
    reset_settings(scene(demo_values()));
    SAVE_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(ConfSaveResult { applied: strings(&["a 다시 그림"]) })));
    let root = mount(two_projects);
    settle().await;
    press_main_tab(&root, "설정").await;
    change(&root, r#"input[data-testid="new-key-input"]"#, "win", "input").await;
    click(&root, "nav-ctx").await;
    toggle(&root, "ctx.compact_at_pct").await;
    change(&root, r#"input[aria-label="ctx.compact_at_pct"]"#, "88", "input").await;
    click(&root, "save").await;
    assert!(has(&root, "settings-command"));
    change(&root, r#"input[aria-label="ctx.checkpoint_at_pct"]"#, "76", "input").await;
    click(&root, "switch-project").await;
    assert_eq!(main_tab(&root, "설정").get_attribute("aria-selected").as_deref(), Some("true"));
    assert!(has(&root, "group-runtime"), "{}", root.inner_html());
    assert_eq!(value_of(&root, r#"input[data-testid="new-key-input"]"#), "");
    assert!(!has(&root, "settings-command"));
    assert!(disabled(&root, "save"));
    assert_eq!(text_of(&root, "save").trim(), "저장 (0 변경)");
}

/// 저장이 도는 중에 프로젝트를 바꾸면 앞 프로젝트의 답(결과 칸·알림)이 새 프로젝트 화면에 서지 않고 단추도 꺼진 채 남지
/// 않는다. 저장은 끝까지 가서 호출한 앞 프로젝트를 한 번 다시 읽는다(App 의 설정은 경로마다 따로 든다).
#[wasm_bindgen_test]
async fn a_save_in_flight_does_not_land_on_the_next_project() {
    reset(ok(""));
    reset_settings(scene(demo_values()));
    SAVE_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(ConfSaveResult { applied: strings(&["a 다시 그림"]) })));
    let root = mount(two_projects);
    settle().await;
    press_main_tab(&root, "설정").await;
    click(&root, "nav-ctx").await;
    change(&root, r#"input[aria-label="ctx.checkpoint_at_pct"]"#, "76", "input").await;
    let open = hold_next_settings_reply();
    click(&root, "save").await;
    click(&root, "switch-project").await;
    click(&root, "nav-ctx").await;
    assert!(!button_off(&root, "기본값으로"));
    // 앞 프로젝트의 저장은 탭 몸체보다 오래 사는 작업이 끝까지 기다린다.
    assert!(open.send(()).is_ok(), "앞 프로젝트의 저장 기다림이 버려졌다");
    settle().await;
    assert!(!has(&root, "settings-command"), "{}", root.inner_html());
    assert!(root.query_selector(r#"[role="alert"]"#).expect("선택자").is_none());
    assert_eq!(reloaded(), vec![DEMO.to_string()]);
    assert!(has(&root, "group-ctx") && !button_off(&root, "기본값으로"));
}

/// 고르기 칸과 체크 칸은 지금 값을 보이고, 되돌리기 뒤에는 파일 값으로 돌아간다(브라우저가 남긴 선택이 남지 않는다).
#[wasm_bindgen_test]
async fn select_and_checkbox_show_the_current_value_and_follow_revert() {
    reset_settings(scene(demo_values()));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-delegate").await;
    let harness = r#"select[aria-label="delegate.developer.harness"]"#;
    assert_eq!(value_of(&root, harness), "claude");
    change(&root, harness, "codex", "change").await;
    assert_eq!(value_of(&root, harness), "codex");
    assert_eq!(options(&root, r#"select[aria-label="delegate.developer.reasoning"]"#),
               strings(&["", "low", "medium", "high", "xhigh", "max"]));
    press(&root, "되돌리기").await;
    assert_eq!(value_of(&root, harness), "claude");
    let flag = r#"input[aria-label="delegate.developer 직접 정함"]"#;
    assert!(checked(&root, flag));
    toggle(&root, "delegate.developer").await;
    assert!(!checked(&root, flag));
    press(&root, "되돌리기").await;
    assert!(checked(&root, flag));
    assert_eq!(value_of(&root, harness), "claude");
}

// ── 설정 탭: 왼쪽 목록·배지·안 정함 칸 (SettingsTab 2·6·7·11·12·13) ─────────────

/// 키 레지스트리 행 하나(시험 자료에서 꺼낸다).
fn registry_row(key: &str) -> pm_manager_model::SettingRow {
    pm_manager_model::build_sections(&settings_keys(), &[]).into_iter().flat_map(|section| section.rows)
        .find(|row| row.key == key).unwrap_or_else(|| panic!("행 {key}"))
}

/// 레지스트리 실명 키·군 하나의 설명(시험 자료에서 꺼낸다).
fn registry_description(key: &str) -> String {
    settings_keys().keys.into_iter().find(|entry| entry.key == key).unwrap_or_else(|| panic!("{key}")).description
}

fn all(scope: &web_sys::HtmlElement, selector: &str) -> Vec<web_sys::HtmlElement> {
    let list = scope.query_selector_all(selector).expect("선택자");
    (0..list.length()).map(|index| list.item(index).expect("요소").unchecked_into()).collect()
}

/// `scope` 안에서 글(앞뒤 공백 뺌)이 `text` 인 `selector` 요소 하나(하나여야 한다).
fn element_with_text(scope: &web_sys::HtmlElement, selector: &str, text: &str) -> web_sys::HtmlElement {
    let found: Vec<web_sys::HtmlElement> = all(scope, selector).into_iter()
        .filter(|element| element.text_content().map(|content| content.trim().to_string()).as_deref() == Some(text))
        .collect();
    assert_eq!(found.len(), 1, "{text} 요소 수: {}", scope.inner_html());
    found[0].clone()
}

fn classes(element: &web_sys::Element) -> Vec<String> {
    element.class_name().split_whitespace().map(str::to_string).collect()
}

fn has_class(element: &web_sys::Element, name: &str) -> bool {
    classes(element).iter().any(|class| class == name)
}

fn parent(element: &web_sys::Element) -> web_sys::Element {
    element.parent_element().expect("부모 요소")
}

fn buttons_named(root: &web_sys::HtmlElement, label: &str) -> usize {
    all(root, "button").into_iter()
        .filter(|button| button.text_content().map(|text| text.trim().to_string()).as_deref() == Some(label)).count()
}

fn conf_section(value: serde_json::Value) -> ConfSection {
    serde_json::from_value(value).expect("판정 절")
}

/// `demo_conf` 에 압축 한도 기록만 바꾼 판정 절.
fn conf_with_budget(ctx_budget: serde_json::Value) -> ConfSection {
    let mut value = serde_json::json!({
        "missing_required": ["runtime.py"],
        "legacy": [{"key": "delegate_enabled", "replacement": "delegate.enabled"}],
        "unknown": ["nope.nope"],
        "nonstandard": [{"key": "ctx.checkpoint_at_pct", "value": "75", "default": "70"}],
        "missing_for_latest": null,
    });
    value["ctx_budget"] = ctx_budget;
    conf_section(value)
}

fn demo_with(extra: &[(&str, &str)]) -> ConfValues {
    let mut pairs: Vec<(String, String)> = demo_values().keys()
        .map(|key| (key.to_string(), demo_values().get(key).expect("값").to_string())).collect();
    for (key, value) in extra {
        match pairs.iter_mut().find(|(name, _)| name == key) {
            Some(slot) => slot.1 = value.to_string(),
            None => pairs.push((key.to_string(), value.to_string())),
        }
    }
    ConfValues::new(pairs)
}

/// SettingsTab 2·6·7 — 왼쪽 목록은 레지스트리 그룹 순서 + 그 밖의 키 + 어댑터 파일이고 배지 수가 붙는다. 첫 진입은 배지가 있는
/// 첫 절이고 고른 절의 행만 선다. 원본 위치는 표 행이 없고 그 절 아래 칸 하나다. 절을 옮겨도 뒤쪽을 부르지 않는다.
#[wasm_bindgen_test]
async fn nav_shows_one_group_and_upstream_has_its_own_section() {
    reset_settings(scene(demo_values()));
    let root = mount(settings_app);
    settle().await;
    let labels: Vec<String> = all(&by_testid(&root, "settings-nav"), "button").iter()
        .map(|button| button.text_content().expect("글").trim_end_matches(|c: char| c.is_ascii_digit()).to_string())
        .collect();
    assert_eq!(labels, strings(&["프로젝트 정보", "실행·테스트", "사용자", "업데이트", "컨텍스트 한도", "도구별 설정", "작업 위임",
                                 "교차 검토", pm_manager_model::EXTRA_GROUP, pm_manager_model::ADAPTER_NAV]));
    assert_eq!(text_of(&root, "nav-marks-runtime"), "1");
    assert_eq!(text_of(&root, &format!("nav-marks-{}", pm_manager_model::EXTRA_GROUP)), "2");
    assert!(!has(&root, "nav-marks-ctx") && has(&root, "nav-ctx"));
    assert!(has(&root, "group-runtime") && has(&root, "conf-runtime.py"));
    assert!(!has(&root, "conf-ctx.checkpoint_at_pct"));
    assert!(has_class(&by_testid(&root, "nav-runtime"), "bg-slate-100"));
    click(&root, "nav-ctx").await;
    assert!(!has(&root, "group-runtime") && has(&root, "conf-ctx.checkpoint_at_pct"));
    assert!(has_class(&by_testid(&root, "nav-ctx"), "bg-slate-100") && !has_class(&by_testid(&root, "nav-runtime"), "bg-slate-100"));
    click(&root, "nav-upstream").await;
    assert!(has(&root, "group-upstream"));
    assert!(!has(&root, "conf-upstream.path"));
    assert!(root.query_selector(r#"[aria-label="upstream.path"]"#).expect("선택자").is_none());
    assert_eq!(value_of(&root, r#"input[aria-label="원본 위치"]"#), "/projects/framework");
    click(&root, &format!("nav-{}", pm_manager_model::EXTRA_GROUP)).await;
    assert!(has(&root, "conf-nope.nope"));
    click(&root, &format!("nav-{}", pm_manager_model::ADAPTER_NAV)).await;
    assert!(has(&root, "settings-nav") && !has(&root, "group-upstream"));
    assert!(settings_calls().is_empty(), "{:?}", settings_calls());
}

/// SettingsTab 11 — [기본값으로] 는 표준과 다른 값 행에만 있고, 누르면 그 키로 되돌리고 다시 읽는다. 반영 줄은 결과 칸에 선다.
#[wasm_bindgen_test]
async fn reset_button_stands_on_nonstandard_rows_only() {
    reset_settings(scene(demo_values()));
    SAVE_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(ConfSaveResult { applied: strings(&[".claude/settings.json 다시 그림"]) })));
    let root = mount(settings_app);
    settle().await;
    assert!(has(&root, "conf-runtime.py"));
    assert_eq!(buttons_named(&root, "기본값으로"), 0);
    click(&root, "nav-ctx").await;
    assert_eq!(buttons_named(&root, "기본값으로"), 1);
    assert!(by_testid(&root, "conf-ctx.checkpoint_at_pct").inner_html().contains("기본값으로"));
    press(&root, "기본값으로").await;
    assert_eq!(settings_calls(), vec![("conf_reset".to_string(), serde_json::json!([DEMO, "ctx.checkpoint_at_pct"]))]);
    assert_eq!(reloaded(), vec![DEMO.to_string()]);
    assert_eq!(text_of(&root, "settings-command"), "반영:\n.claude/settings.json 다시 그림");
    assert_eq!(buttons_named(&root, "기본값으로"), 1);
}

/// SettingsTab 12 — 직접 정하지 않은 칸은 입력이 아니라 안 정했을 때 일어나는 일(기본값 또는 엔진 문장) 한 줄이다.
#[wasm_bindgen_test]
async fn unset_cells_say_what_happens_instead_of_inputs() {
    reset_settings(scene(demo_values()));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-ctx").await;
    assert!(root.query_selector(r#"input[aria-label="ctx.compact_at_pct"]"#).expect("선택자").is_none());
    assert!(root.query_selector(r#"input[aria-label="ctx.checkpoint_at_pct"]"#).expect("선택자").is_some());
    assert!(text_of(&root, "conf-ctx.compact_at_pct").contains("기본값: 90"));
    click(&root, "nav-project").await;
    click(&root, "show-unset").await;
    let unset = registry_row("project.name").unset.expect("엔진 문장");
    assert!(text_of(&root, "conf-project.name").contains(&format!("기본 동작: {unset}")));
    assert!(root.query_selector(r#"input[aria-label="project.name"]"#).expect("선택자").is_none());
}

/// SettingsTab 13 — 하네스 군의 행은 군 이름 하나가 아니라 엔진이 준 행마다의 이름이다.
#[wasm_bindgen_test]
async fn harness_rows_have_distinct_names() {
    reset_settings(scene(demo_values()));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-harness").await;
    click(&root, "show-unset").await;
    let names: Vec<String> = ["claude", "codex", "opencode"].iter()
        .map(|harness| text_of(&root, &format!("conf-harness.{harness}.ctx_window_tokens"))).collect();
    assert_eq!(names.iter().collect::<std::collections::BTreeSet<_>>().len(), 3, "{names:?}");
    assert!(names[0].contains("claude 사용 한도 (토큰)"), "{names:?}");
}

// ── 설정 탭: 저장·되돌리기·결과 칸 (SettingsTab 16·17·18·20·21) ─────────────────

/// SettingsTab 16 — [되돌리기] 는 편집이 있을 때만 켜지고, 누르면 저장을 부르지 않고 편집을 지운다.
#[wasm_bindgen_test]
async fn revert_clears_edits_without_saving() {
    reset_settings(scene(demo_values()));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-ctx").await;
    assert!(button_off(&root, "되돌리기"));
    change(&root, r#"input[aria-label="ctx.checkpoint_at_pct"]"#, "76", "input").await;
    assert!(!button_off(&root, "되돌리기"));
    press(&root, "되돌리기").await;
    assert_eq!(value_of(&root, r#"input[aria-label="ctx.checkpoint_at_pct"]"#), "75");
    assert!(button_off(&root, "되돌리기") && disabled(&root, "save"));
    assert!(settings_calls().is_empty());
}

/// SettingsTab 17·21 — 저장 응답의 반영 줄은 결과 칸 하나에 서고 알림은 없다. 반영 줄이 없는 저장은 결과 칸을 지운다.
#[wasm_bindgen_test]
async fn applied_lines_fill_one_result_box_without_alert() {
    reset_settings(scene(demo_values()));
    SAVE_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(ConfSaveResult {
        applied: strings(&[".claude/settings.json autoCompactWindow 180000 → 170000"]) })));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-ctx").await;
    change(&root, r#"input[aria-label="ctx.checkpoint_at_pct"]"#, "76", "input").await;
    click(&root, "save").await;
    assert_eq!(text_of(&root, "settings-command"), "반영:\n.claude/settings.json autoCompactWindow 180000 → 170000");
    assert!(root.query_selector(r#"[role="alert"]"#).expect("선택자").is_none());
    SAVE_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(ConfSaveResult {
        applied: strings(&[".claude/agents/architect.md 다시 그림"]) })));
    click(&root, "nav-runtime").await;
    change(&root, r#"input[aria-label="runtime.py"]"#, "python3.12", "input").await;
    click(&root, "save").await;
    assert_eq!(count(&root, "settings-command"), 1);
    assert_eq!(text_of(&root, "settings-command"), "반영:\n.claude/agents/architect.md 다시 그림");
    assert!(!has(&root, "settings-note"));
    SAVE_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(ConfSaveResult { applied: Vec::new() })));
    change(&root, r#"input[aria-label="runtime.py"]"#, "python3.13", "input").await;
    click(&root, "save").await;
    assert!(!has(&root, "settings-command") && has(&root, "save"));
    assert_eq!(settings_calls().len(), 3);
    assert_eq!(reloaded().len(), 3);
}

/// SettingsTab 18 — 사본이 거부한 값은 알림에 사본의 문구로 서고 결과 칸은 없으며 편집이 남는다. 다시 읽지 않는다.
#[wasm_bindgen_test]
async fn refused_value_shows_the_alert_and_keeps_edits() {
    let message = "  - `ctx.precompact_at_pct=90` 는 `ctx.compact_at_pct=90` 보다 작아야 합니다";
    reset_settings(scene(demo_values()));
    SAVE_REPLY.with(|slot| *slot.borrow_mut() = Some(Err(BridgeError {
        kind: "invalid-value".to_string(), message: message.to_string(), stderr: message.to_string(), rc: Some(3) })));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-ctx").await;
    change(&root, r#"input[aria-label="ctx.checkpoint_at_pct"]"#, "76", "input").await;
    click(&root, "save").await;
    let alert = find(&root, r#"[role="alert"]"#).text_content().expect("알림 글");
    assert_eq!(alert, format!("설정 호출이 실패했습니다. {message}"));
    assert!(!has(&root, "settings-command"));
    assert!(reloaded().is_empty());
    assert_eq!(text_of(&root, "save").trim(), "저장 (1 변경)");
    assert_eq!(value_of(&root, r#"input[aria-label="ctx.checkpoint_at_pct"]"#), "76");
}

/// SettingsTab 20 — 기본값 없는 키를 켜면 빈 칸만 열리고 편집 값이 생기지 않는다(저장 꺼짐).
#[wasm_bindgen_test]
async fn turning_on_a_key_without_default_opens_an_empty_field() {
    reset_settings(scene(demo_values()));
    let root = mount(settings_app);
    settle().await;
    click(&root, "show-unset").await;
    let flag = r#"input[aria-label="qa.platforms 직접 정함"]"#;
    assert!(!checked(&root, flag));
    assert!(root.query_selector(r#"input[aria-label="qa.platforms"]"#).expect("선택자").is_none());
    toggle(&root, "qa.platforms").await;
    assert!(checked(&root, flag));
    assert_eq!(value_of(&root, r#"input[aria-label="qa.platforms"]"#), "");
    assert!(disabled(&root, "save"));
    assert_eq!(text_of(&root, "save").trim(), "저장 (0 변경)");
}

// ── 위임 절과 모델 목록 (SettingsTab 23~27·29~31·33) ────────────────────────────

/// SettingsTab 23·24·25 — 위임 세트는 한 줄이고 체크 칸은 하나, 칸 순서는 엔진 순서다. 세트 줄 수는 엔진이 전개한 묶음 수다.
#[wasm_bindgen_test]
async fn delegate_unit_row_is_one_line_with_one_checkbox_in_engine_order() {
    reset_settings(scene(demo_values()));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-delegate").await;
    let row = by_testid(&root, "unit-delegate.developer");
    let line = row.text_content().expect("글");
    assert!(line.contains("구현(보통)") && !line.contains("delegate.developer"), "{line}");
    let labels: Vec<String> = all(&row, "input:not([type=checkbox]),select").iter()
        .map(|field| field.get_attribute("aria-label").expect("이름표")).collect();
    assert_eq!(labels, strings(&["delegate.developer.harness", "delegate.developer.model", "delegate.developer.reasoning"]));
    assert_eq!(all(&row, r#"input[type="checkbox"]"#).len(), 1);
    click(&root, "show-unset").await;
    let units = all(&by_testid(&root, "group-delegate"), r#"[data-testid^="unit-"]"#).len();
    let engine_units = settings_keys().units.keys().filter(|unit| unit.starts_with("delegate.")).count();
    assert_eq!((units, engine_units), (10, 10));
}

/// 생각 깊이 칸의 항목(빈 항목 뺌).
fn reasoning_options(root: &web_sys::HtmlElement) -> Vec<String> {
    options(root, r#"select[aria-label="delegate.developer.reasoning"]"#).into_iter().filter(|value| !value.is_empty()).collect()
}

/// SettingsTab 26 — 정적 목록이 있는 도구의 생각 깊이는 그 도구의 목록에서 고르고 조회하지 않는다.
#[wasm_bindgen_test]
async fn static_reasoning_choices_follow_the_harness() {
    reset_settings(scene(demo_values()));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-delegate").await;
    let buckets = registry_row("delegate.developer.reasoning").choices.expect("생각 깊이 선택지").values;
    assert_eq!(reasoning_options(&root), buckets["claude"]);
    assert!(!has(&root, "models-delegate.developer.reasoning") && has(&root, "models-delegate.developer.model"));
    for harness in buckets.keys() {
        change(&root, r#"select[aria-label="delegate.developer.harness"]"#, harness, "change").await;
        assert_eq!(&reasoning_options(&root), &buckets[harness], "{harness}");
    }
    assert!(settings_calls().is_empty());
}

const NO_VARIANT_MODEL: &str = "ollama/glm-5.2:cloud";
const VARIANT_MODEL: &str = "ollama/ornith1.5:35b-a3b";

/// 모델별 변형을 싣는 사본 응답 (`SettingsTab.test.tsx` 의 LIVE_MODELS).
fn live_models() -> DelegateModelsDocument {
    DelegateModelsDocument {
        models: strings(&[NO_VARIANT_MODEL, VARIANT_MODEL]),
        variants: Some([(NO_VARIANT_MODEL.to_string(), vec![]), (VARIANT_MODEL.to_string(), strings(&["low", "medium", "high"]))].into()),
    }
}

/// 생각 깊이를 모델별로 받는 도구(opencode)와 모델(+ 생각 깊이) 값.
fn per_model_values(model: &str, reasoning: Option<&str>) -> ConfValues {
    let mut extra = vec![("delegate.developer.harness", "opencode"), ("delegate.developer.model", model)];
    if let Some(reasoning) = reasoning {
        extra.push(("delegate.developer.reasoning", reasoning));
    }
    demo_with(&extra)
}

/// SettingsTab 27 — 모델마다 값이 다른 도구의 생각 깊이는 받은 응답의 그 모델 변형에서 고른다.
#[wasm_bindgen_test]
async fn per_model_reasoning_comes_from_the_fetched_variants() {
    reset_settings(scene(per_model_values(VARIANT_MODEL, None)));
    MODELS_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(live_models())));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-delegate").await;
    click(&root, "models-delegate.developer.reasoning").await;
    let cell = by_testid(&root, "conf-delegate.developer.reasoning");
    assert_eq!(find(&cell, r#"[aria-label="delegate.developer.reasoning"]"#).tag_name(), "SELECT");
    assert_eq!(options(&cell, r#"select[aria-label="delegate.developer.reasoning"]"#), strings(&["", "low", "medium", "high"]));
    assert_eq!(settings_calls(), vec![("delegate_models".to_string(), serde_json::json!([DEMO, "opencode"]))]);
}

/// SettingsTab 29 — 목록을 받기 전에는 생각 깊이를 칠 칸이 없고 지금 값과 [목록 불러오기] 가 선다.
#[wasm_bindgen_test]
async fn reasoning_waits_for_the_list_and_shows_the_value() {
    reset_settings(scene(per_model_values(VARIANT_MODEL, Some("high"))));
    MODELS_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(live_models())));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-delegate").await;
    let cell = by_testid(&root, "conf-delegate.developer.reasoning");
    assert!(cell.query_selector(r#"[aria-label="delegate.developer.reasoning"]"#).expect("선택자").is_none());
    assert!(cell.text_content().expect("글").contains("high"));
    assert!(has(&root, "models-delegate.developer.reasoning"));
    assert!(settings_calls().is_empty());
}

/// SettingsTab 30 — 응답에 없는 모델이면 값을 지우지 않고 알린다(편집 값이 생기지 않는다). 글은 자르지 않는다.
#[wasm_bindgen_test]
async fn unlisted_model_keeps_its_value_and_says_so() {
    reset_settings(scene(per_model_values("ollama/qwen3.8:27b-unc", Some("high"))));
    MODELS_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(live_models())));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-delegate").await;
    click(&root, "models-delegate.developer.reasoning").await;
    let cell = by_testid(&root, "conf-delegate.developer.reasoning");
    let not_listed = element_with_text(&cell, "span", "목록에 이 모델이 없습니다");
    assert!(!has_class(&not_listed, "truncate") && has_class(&parent(&not_listed), "flex-wrap"));
    let current = element_with_text(&cell, "span", "high");
    assert!(has_class(&current, "min-w-0") && has_class(&current, "break-words") && !current.has_attribute("title"));
    assert!(disabled(&root, "save"));
}

/// SettingsTab 31 — 값이 하나도 없는 사본에서 세트를 켜도 도구가 비면 고를 목록이 없고 무엇을 먼저 고를지 나온다.
#[wasm_bindgen_test]
async fn empty_harness_leaves_nothing_to_pick_and_says_what_first() {
    reset_settings(scene(conf_values(&[])));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-delegate").await;
    click(&root, "show-unset").await;
    assert!(has(&root, "unit-delegate.developer"));
    assert!(root.query_selector(r#"[aria-label="delegate.developer.reasoning"]"#).expect("선택자").is_none());
    toggle(&root, "delegate.developer").await;
    assert!(reasoning_options(&root).is_empty());
    let hint = "먼저 도구 를 고르세요";
    let hints: Vec<web_sys::HtmlElement> = all(&root, "span").into_iter()
        .filter(|span| span.text_content().as_deref() == Some(hint)).collect();
    assert!(!hints.is_empty(), "{}", root.inner_html());
    for span in &hints {
        assert!(!has_class(span, "truncate") && has_class(&parent(span), "flex-wrap"));
    }
    assert!(disabled(&root, "models-delegate.developer.model"));
    assert_eq!(by_testid(&root, "models-delegate.developer.model").get_attribute("title").as_deref(), Some(hint));
    assert!(disabled(&root, "save"));
}

/// SettingsTab 33 — 모델 목록 조회 실패는 사본의 사유를 그대로 보이고 그 칸은 직접 칠 수 있는 글 칸으로 남는다.
#[wasm_bindgen_test]
async fn model_list_failure_shows_the_reason_and_keeps_a_text_field() {
    reset_settings(scene(demo_values()));
    MODELS_REPLY.with(|slot| *slot.borrow_mut() = Some(Err(BridgeError {
        kind: "old-generation".to_string(), message: "모델 목록을 내지 못했다".to_string(),
        stderr: "[중단] opencode 조회 실패".to_string(), rc: Some(3) })));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-delegate").await;
    click(&root, "models-delegate.developer.model").await;
    let cell = by_testid(&root, "conf-delegate.developer.model");
    let failure = element_with_text(&cell, "span", "모델 목록을 내지 못했다 — [중단] opencode 조회 실패");
    assert!(has_class(&failure, "min-w-0") && has_class(&failure, "break-words") && !has_class(&failure, "truncate"));
    assert!(!failure.has_attribute("title") && has_class(&parent(&failure), "flex-wrap"));
    assert_eq!(find(&cell, r#"[aria-label="delegate.developer.model"]"#).tag_name(), "INPUT");
    assert_eq!(settings_calls(), vec![("delegate_models".to_string(), serde_json::json!([DEMO, "claude"]))]);
}

// ── 교차 검토 세트와 절 스위치, 엔진이 적는 키 (SettingsTab 34~38) ─────────────────

/// 교차 검토 세트에 도구·모델을 적은 값.
fn reviewer_tuple() -> ConfValues {
    demo_with(&[("additional_reviewer.harness", "claude"), ("additional_reviewer.model", "model-a")])
}

/// SettingsTab 34 — 세트를 끄면 적혀 있던 줄만 함께 지운다(없던 생각 깊이 줄은 건드리지 않는다).
#[wasm_bindgen_test]
async fn turning_a_unit_off_deletes_only_present_lines() {
    reset_settings(scene(reviewer_tuple()));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-additional_reviewer").await;
    assert_eq!(all(&by_testid(&root, "unit-additional_reviewer"), r#"input[type="checkbox"]"#).len(), 1);
    toggle(&root, "additional_reviewer").await;
    click(&root, "save").await;
    let calls = settings_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(serde_json::to_string(&calls[0].1).expect("글"),
               format!(r#"["{DEMO}",{{"additional_reviewer.harness":null,"additional_reviewer.model":null}}]"#));
}

/// SettingsTab 35 — 교차 검토 도구가 없으면 그 절의 나머지 칸이 잠기고 까닭 한 줄이 선다. 세트 자체는 잠기지 않는다.
#[wasm_bindgen_test]
async fn reviewer_switch_off_locks_the_rest_of_the_group() {
    let reason = registry_row("additional_reviewer.rounds_max").governed_by.expect("스위치").reason;
    reset_settings(scene(demo_values()));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-additional_reviewer").await;
    assert!(text_of(&root, "switched-off-additional_reviewer").contains(&reason));
    assert!(field_disabled(&root, r#"input[aria-label="additional_reviewer.rounds_max 직접 정함"]"#));
    assert!(root.query_selector(r#"input[aria-label="additional_reviewer.rounds_max"]"#).expect("선택자").is_none());
    assert!(!field_disabled(&root, r#"input[aria-label="additional_reviewer 직접 정함"]"#));
    reset_settings(scene(reviewer_tuple()));
    let again = mount(settings_app);
    settle().await;
    click(&again, "nav-additional_reviewer").await;
    assert!(!has(&again, "switched-off-additional_reviewer") && has(&again, "group-additional_reviewer"));
    assert!(!field_disabled(&again, r#"input[aria-label="additional_reviewer.rounds_max 직접 정함"]"#));
}

/// SettingsTab 36·37 — 위임 사용을 끄면 역할 세트가 잠기고 값은 회색으로 남는다. 줄이 없으면 기본값(켜짐)이라 잠기지 않는다.
#[wasm_bindgen_test]
async fn delegate_switch_locks_role_units_only_when_off() {
    let reason = registry_row("delegate.timeout").governed_by.expect("스위치").reason;
    reset_settings(scene(demo_with(&[("delegate.enabled", "false")])));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-delegate").await;
    assert!(text_of(&root, "switched-off-delegate").contains(&reason));
    assert!(field_disabled(&root, r#"input[aria-label="delegate.developer 직접 정함"]"#));
    assert!(root.query_selector(r#"[aria-label="delegate.developer.harness"]"#).expect("선택자").is_none());
    assert!(text_of(&root, "conf-delegate.developer.harness").contains("claude"));
    assert!(!field_disabled(&root, r#"input[aria-label="delegate.enabled 직접 정함"]"#));
    assert!(disabled(&root, "save"));
    reset_settings(scene(demo_values()));
    let again = mount(settings_app);
    settle().await;
    click(&again, "nav-delegate").await;
    assert!(!has(&again, "switched-off-delegate") && has(&again, "group-delegate"));
    assert!(!field_disabled(&again, r#"input[aria-label="delegate.developer 직접 정함"]"#));
}

/// SettingsTab 38 — 엔진이 적는 키는 체크 칸도 입력도 없고 값이나 아직 없다는 한 줄만 선다.
#[wasm_bindgen_test]
async fn engine_written_keys_have_no_checkbox() {
    reset_settings(scene(demo_with(&[("upstream.rev", "abc123")])));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-upstream").await;
    click(&root, "show-unset").await;
    for key in ["upstream.rev", "upstream.seen_rev"] {
        assert!(by_testid(&root, &format!("conf-{key}")).query_selector("input").expect("선택자").is_none(), "{key}");
    }
    assert!(text_of(&root, "conf-upstream.rev").contains("abc123"));
    let unset = registry_row("upstream.seen_rev").unset.expect("엔진 문장");
    assert!(text_of(&root, "conf-upstream.seen_rev").contains(&unset));
    assert!(!text_of(&root, "conf-upstream.seen_rev").contains("기본 동작"));
}

// ── 접기와 원본 위치 (SettingsTab 40·41·44) ──────────────────────────────────

/// SettingsTab 40·41 — 설정 안 함 항목은 절 끝 한 줄로 접히고 값이 있는 세트는 그대로다. 보기를 켜면 접혔던 행이 나오고
/// 다른 절로 옮겨도 켠 채다. 접혔던 행이 앞에 끼어도 칸은 제 키의 행에 남는다(초점을 둔 칸이 다른 키로 넘어가지 않는다).
#[wasm_bindgen_test]
async fn unset_rows_fold_into_one_line_until_shown() {
    reset_settings(scene(demo_with(&[("qa.live.cmd", "make live")])));
    let root = mount(settings_app);
    settle().await;
    assert!(has(&root, "conf-runtime.py") && has(&root, "conf-qa.live.cmd") && !has(&root, "conf-qa.platforms"));
    assert_eq!(text_of(&root, "folded-runtime"), "설정 안 함 1개 숨김");
    let live = r#"input[aria-label="qa.live.cmd"]"#;
    find(&root, live).focus().expect("초점");
    click(&root, "show-unset").await;
    assert!(has(&root, "conf-qa.platforms") && !has(&root, "folded-runtime"));
    let active = web_sys::window().expect("창").document().expect("문서").active_element().expect("초점 요소");
    assert_eq!(active.get_attribute("aria-label").as_deref(), Some("qa.live.cmd"), "{}", root.inner_html());
    assert_eq!(value_of(&root, live), "make live");
    click(&root, "show-unset").await;
    click(&root, "nav-delegate").await;
    assert!(has(&root, "unit-delegate.developer"));
    assert!(!has(&root, "unit-delegate.developer.hard"));
    assert!(text_of(&root, "folded-delegate").contains("설정 안 함"));
    click(&root, "show-unset").await;
    assert!(has(&root, "unit-delegate.developer.hard"));
    assert!(!has(&root, "folded-delegate") && has(&root, "group-delegate"));
    click(&root, "nav-project").await;
    assert!(!has(&root, "folded-project") && has(&root, "conf-project.name"));
}

/// SettingsTab 44 — 원본 위치는 사본 명령이고 칸 글을 그대로 보낸다(앞뒤 공백·빈 글 포함). 결과 칸은 rc 0 이면 stdout,
/// 아니면 stderr 이고, stderr 가 빈 호출 오류는 message 다(stderr 가 있는 호출 오류는
/// `upstream_call_error_shows_stderr_before_message`). rc 0 일 때만 다시 읽는다. 알림과 저장은 건드리지 않는다.
#[wasm_bindgen_test]
async fn upstream_change_runs_the_copy_command_and_shows_its_words() {
    reset_settings(scene(demo_values()));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-upstream").await;
    let field = r#"input[aria-label="원본 위치"]"#;
    change(&root, field, " /nowhere ", "input").await;
    press(&root, "확인하고 저장").await;
    assert_eq!(text_of(&root, "settings-command"), "[중단] upstream 값 거부");
    assert!(reloaded().is_empty());
    UPSTREAM_REPLY.with(|slot| *slot.borrow_mut() = Some(Err(BridgeError {
        kind: "timeout".to_string(), message: "응답이 없다".to_string(), stderr: String::new(), rc: None })));
    change(&root, field, "", "input").await;
    assert!(!button_off(&root, "확인하고 저장"));
    press(&root, "확인하고 저장").await;
    assert_eq!(text_of(&root, "settings-command"), "응답이 없다");
    assert!(root.query_selector(r#"[role="alert"]"#).expect("선택자").is_none());
    UPSTREAM_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(CommandResult {
        rc: 0, stdout: "upstream.path = /projects/next".to_string(), stderr: "무시".to_string() })));
    change(&root, field, "/projects/next", "input").await;
    press(&root, "확인하고 저장").await;
    assert_eq!(text_of(&root, "settings-command"), "upstream.path = /projects/next");
    assert_eq!(reloaded(), vec![DEMO.to_string()]);
    let expected: Vec<(String, serde_json::Value)> = [" /nowhere ", "", "/projects/next"].iter()
        .map(|value| ("upstream_set".to_string(), serde_json::json!([DEMO, value]))).collect();
    assert_eq!(settings_calls(), expected);
}

// ── 압축 한도 기록 (SettingsTab 47~52) ────────────────────────────────────────

/// `SettingsTab.test.tsx` 의 BUDGET — claude 기록 ok, codex·opencode 는 기록 없음.
fn budget_conf() -> ConfSection {
    conf_with_budget(serde_json::json!({
        "claude": {"status": "ok", "models": ["claude-opus-5-5"], "C": 967000, "E": 600000, "P": 564000,
                   "applied_at": "2026-10-07T03:00:00+00:00",
                   "basis_text": "Claude Code 조회 · 모델 창 1,000,000 − 압축 예약 33,000", "settings_mismatch": []},
        "codex": {"status": "error", "reason": "codex 압축 한도 기록이 없습니다"},
        "opencode": {"status": "error", "reason": "opencode 압축 한도 기록이 없습니다"},
    }))
}

fn budget_scene(harnesses: &[&str]) -> Scene {
    Scene { values: demo_with(&[("harness.claude.ctx_window_tokens", "600000")]), conf: budget_conf(),
            harnesses: strings(harnesses), after_reload: None }
}

fn budget_button(root: &web_sys::HtmlElement, harness: &str) -> web_sys::HtmlElement {
    let block = by_testid(root, &format!("budget-{harness}"));
    element_with_text(&block, "button", "한도 다시 읽고 적용")
}

/// SettingsTab 47 — 기록 블록은 모델·한도·근거·기록 시각을 보이고, 편집이 없으면 [한도 다시 읽고 적용] 이 저장된 값으로 저장
/// 경로를 한 번 탄 뒤 다시 읽는다.
#[wasm_bindgen_test]
async fn budget_block_shows_record_and_reapplies_saved_value() {
    reset_settings(budget_scene(&["claude", "codex"]));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-harness").await;
    let claude = text_of(&root, "budget-claude");
    assert!(claude.contains("claude-opus-5-5 · 모델 가용 한도 967000 (Claude Code 조회 · 모델 창 1,000,000 − 압축 예약 33,000)"),
            "{claude}");
    assert!(claude.contains("적용 한도 600000 · 압축 지점 564000"));
    assert!(claude.contains("기록 시각 현지 2026-10-07T03:00:00+00:00"), "{claude}");
    assert!(!claude.contains("적용 시각") && !claude.contains("firstParty"));
    let codex = text_of(&root, "budget-codex");
    assert!(codex.contains("압축 한도 확인 불가 (codex 압축 한도 기록이 없습니다)"));
    assert!(!has(&root, "budget-mismatch-claude") && !has(&root, "budget-mismatch-codex"));
    for word in ["verification", "physical", "receipt", "native", "metadata", "evidence", "schema", "unknown", "자동 재검증",
                 "자동 재시도"] {
        assert!(!format!("{claude}{codex}").contains(word), "{word}");
    }
    assert!(settings_calls().is_empty());
    assert!(!budget_button(&root, "claude").has_attribute("disabled"));
    budget_button(&root, "claude").click();
    settle().await;
    assert_eq!(settings_calls(), vec![save_call(serde_json::json!({"harness.claude.ctx_window_tokens": "600000"}))]);
    assert_eq!(reloaded(), vec![DEMO.to_string()]);
}

/// SettingsTab 48 — 저장하지 않은 편집이 있으면 기록 블록 단추가 모두 잠기고 안내가 서며 편집이 그대로 남는다.
#[wasm_bindgen_test]
async fn budget_button_waits_while_edits_remain() {
    reset_settings(budget_scene(&["claude", "codex"]));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-harness").await;
    assert!(!budget_button(&root, "claude").has_attribute("disabled"));
    assert!(!text_of(&root, "budget-claude").contains("편집 내용을 저장한 뒤"));
    change(&root, r#"input[aria-label="harness.claude.ctx_window_tokens"]"#, "300000", "input").await;
    assert!(budget_button(&root, "claude").has_attribute("disabled"));
    assert!(budget_button(&root, "codex").has_attribute("disabled"));
    assert!(text_of(&root, "budget-claude").contains("편집 내용을 저장한 뒤 한도를 다시 읽으십시오."));
    budget_button(&root, "claude").click();
    settle().await;
    assert!(settings_calls().is_empty());
    assert_eq!(value_of(&root, r#"input[aria-label="harness.claude.ctx_window_tokens"]"#), "300000");
}

/// SettingsTab 49 — 설치되지 않은 도구 행에는 기록 블록이 없다.
#[wasm_bindgen_test]
async fn budget_block_only_for_installed_harnesses() {
    reset_settings(budget_scene(&["claude"]));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-harness").await;
    assert!(text_of(&root, "budget-claude").contains("적용 한도 600000"));
    assert!(!has(&root, "budget-codex") && !has(&root, "budget-opencode"));
    assert!(has(&root, "conf-harness.codex.ctx_window_tokens"));
}

fn mismatch_scene(ctx_budget: serde_json::Value) -> Scene {
    Scene { values: demo_with(&[("harness.claude.ctx_window_tokens", "200000")]), conf: conf_with_budget(ctx_budget),
            harnesses: strings(&["claude", "codex", "opencode"]), after_reload: None }
}

fn ok_budget(mismatch: serde_json::Value) -> serde_json::Value {
    serde_json::json!({"status": "ok", "models": ["fixture-model"], "C": 200000, "E": 200000, "P": 180000,
                       "applied_at": "2026-10-08T03:00:00+00:00",
                       "basis_text": "Claude Code 조회 · 모델 창 200,000 − 압축 예약 0", "settings_mismatch": mismatch})
}

/// SettingsTab 50·51·52 — 설정 파일 값이 기록과 다르면 기록 블록에 한 줄(경로·설정 파일 값·이 머신 값·단추 안내)이 서고, 여러
/// 항목은 한 줄에 잇는다. 차이가 없거나 오류 행이면 그 줄이 없다.
#[wasm_bindgen_test]
async fn budget_mismatch_line_and_error_rows() {
    reset_settings(mismatch_scene(serde_json::json!({
        "claude": ok_budget(serde_json::json!([{"path": "autoCompactWindow", "file": 190000, "record": 180000}])),
        "codex": ok_budget(serde_json::json!([])),
        "opencode": {"status": "error", "reason": ".opencode/opencode.jsonc 를 읽지 못했습니다"},
    })));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-harness").await;
    assert_eq!(text_of(&root, "budget-mismatch-claude"),
               "autoCompactWindow 설정 파일 값 190000 · 이 머신 값 180000 · [한도 다시 읽고 적용]으로 이 머신 값에 맞춥니다");
    assert!(!budget_button(&root, "claude").has_attribute("disabled"));
    assert!(text_of(&root, "budget-opencode").contains("압축 한도 확인 불가 (.opencode/opencode.jsonc 를 읽지 못했습니다)"));
    assert!(!has(&root, "budget-mismatch-codex") && !has(&root, "budget-mismatch-opencode"));

    reset_settings(mismatch_scene(serde_json::json!({
        "claude": ok_budget(serde_json::json!([])),
        "codex": ok_budget(serde_json::json!([{"path": "model_auto_compact_token_limit", "file": "535800", "record": 535800}])),
        "opencode": ok_budget(serde_json::json!([
            {"path": "compaction.reserved", "file": 13000, "record": 12000},
            {"path": "provider.ollama.models.\"glm-5.2:cloud\".limit.input", "file": null, "record": 200000}])),
    })));
    let again = mount(settings_app);
    settle().await;
    click(&again, "nav-harness").await;
    assert_eq!(text_of(&again, "budget-mismatch-opencode"),
               "compaction.reserved 설정 파일 값 13000 · 이 머신 값 12000, provider.ollama.models.\"glm-5.2:cloud\".limit.input \
                설정 파일 값 없음 · 이 머신 값 200000 · [한도 다시 읽고 적용]으로 이 머신 값에 맞춥니다");
    assert_eq!(text_of(&again, "budget-mismatch-codex"),
               "model_auto_compact_token_limit 설정 파일 값 \"535800\" · 이 머신 값 535800 · [한도 다시 읽고 적용]으로 이 머신 값에 맞춥니다");
    let opencode = by_testid(&again, "budget-opencode");
    assert_eq!(all(&opencode, "span").iter().filter(|span| span.text_content().is_some_and(|text| text.contains("설정 파일 값")))
                   .count(), 1);

    reset_settings(mismatch_scene(serde_json::json!({
        "claude": ok_budget(serde_json::json!([])),
        "codex": {"status": "error", "reason": ".codex/config.toml 를 풀지 못했습니다 (Invalid statement)"},
        "opencode": ok_budget(serde_json::json!([])),
    })));
    let third = mount(settings_app);
    settle().await;
    click(&third, "nav-harness").await;
    for harness in ["claude", "codex", "opencode"] {
        assert!(!has(&third, &format!("budget-mismatch-{harness}")), "{harness}");
        assert!(!text_of(&third, &format!("budget-{harness}")).contains("설정 파일 값"), "{harness}");
    }
    assert!(text_of(&third, "budget-claude").contains("적용 한도 200000 · 압축 지점 180000"));
    assert!(settings_calls().is_empty());
}

// ── 잘리는 글 없음 (SettingsTab 53·54) ───────────────────────────────────────

/// SettingsTab 53·54 — 이름·설명은 칸 너비에서 줄을 바꾸고 설명 줄의 마우스 올림 안내는 설정 키 하나다. 회색 글·배지 칸·왼쪽
/// 메뉴·세트 표 설명은 자르지 않는다.
#[wasm_bindgen_test]
async fn names_wrap_and_nothing_is_truncated() {
    reset_settings(scene(demo_values()));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-harness").await;
    click(&root, "show-unset").await;
    let row = by_testid(&root, "conf-harness.claude.wall_timeout");
    let label = element_with_text(&row, "div", "claude 최대 실행 시간 (초)");
    let description = element_with_text(&row, "div",
                                        &registry_description("harness.<name>.{idle_timeout,wall_timeout,ctx_window_tokens,pro_model}"));
    for element in [&label, &description] {
        assert!(!has_class(element, "truncate") && has_class(element, "break-words"));
    }
    assert!(!label.has_attribute("title"));
    assert_eq!(description.get_attribute("title").as_deref(), Some("harness.claude.wall_timeout"));
    assert!(has_class(&description.closest("td").expect("선택자").expect("칸"), "w-2/5"));

    click(&root, "nav-runtime").await;
    let unset = registry_row("qa.platforms").unset.expect("엔진 문장");
    let grey = element_with_text(&by_testid(&root, "conf-qa.platforms"), "span", &format!("기본 동작: {unset}"));
    assert!(!has_class(&grey, "truncate") && has_class(&grey, "min-w-0") && has_class(&grey, "break-words"));
    assert!(!grey.has_attribute("title"));

    click(&root, "nav-ctx").await;
    let marks = parent(&element_with_text(&by_testid(&root, "conf-ctx.checkpoint_at_pct"), "button", "기본값으로"));
    assert!(has_class(&marks, "flex-wrap") && has_class(&marks, "break-all"));
    assert!(!has_class(&marks, "overflow-hidden") && !has_class(&marks, "whitespace-nowrap"));
    let first = by_testid(&root, "nav-ctx").first_element_child().expect("이름 칸");
    assert!(!has_class(&first, "truncate") && first.text_content().as_deref() == Some("컨텍스트 한도"));

    click(&root, "nav-delegate").await;
    let caption = element_with_text(&root, "caption",
                                    &registry_description("delegate.<role>[.hard][.fallback].{harness,model,reasoning}"));
    assert_eq!(caption.tag_name(), "CAPTION");
    assert!(!has_class(&caption, "truncate"));
    let head = caption.closest("table").expect("선택자").expect("표").query_selector("th").expect("선택자").expect("머리 칸");
    assert!(has_class(&head, "w-2/5"));
}

// ── 질문형 (QuestionMode 3·5·6, 진행 버림) ───────────────────────────────────

/// 질문형이 묻는 행(값이 없는 홈 기준).
fn asked_rows() -> Vec<pm_manager_model::SettingRow> {
    pm_manager_model::question_rows(&pm_manager_model::build_sections(&settings_keys(), &[]))
}

/// QuestionMode 3 — [권장값으로 모두 채우기] 는 첫 자리에서만 서고, 값이 없던 권장 행 전부(행 순서·권장값)를 저장 한 번으로
/// 보낸다. 사람이 정한 값은 덮지 않는다. 채울 것이 없으면 첫 자리에도 없다.
#[wasm_bindgen_test]
async fn fill_recommended_saves_once_and_shows_only_on_the_first_question() {
    let recommended: Vec<pm_manager_model::SettingRow> =
        asked_rows().into_iter().filter(|row| row.recommended.is_some()).collect();
    assert_eq!(recommended.len(), 15);
    let kept = "delegate.developer.harness";
    reset_settings(scene(conf_values(&[(kept, "사람이 정한 값")])));
    let root = mount(settings_app);
    settle().await;
    press(&root, "질문형으로").await;
    assert_eq!(text_of(&root, "fill-recommended").trim(), "권장값으로 모두 채우기 (14개)");
    click(&root, "fill-recommended").await;
    let mut expected = serde_json::Map::new();
    for row in recommended.iter().filter(|row| row.key != kept) {
        expected.insert(row.key.clone(), serde_json::Value::String(row.recommended.clone().expect("권장값")));
    }
    let calls = settings_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(serde_json::to_string(&calls[0].1).expect("글"),
               serde_json::to_string(&serde_json::json!([DEMO, expected])).expect("글"));
    assert!(!has(&root, "question-mode") && has(&root, "save"));
    assert_eq!(reloaded(), vec![DEMO.to_string()]);

    reset_settings(scene(conf_values(&[(kept, "사람이 정한 값")])));
    let again = mount(settings_app);
    settle().await;
    press(&again, "질문형으로").await;
    assert!(has(&again, "fill-recommended"));
    enter(&again, r#"[data-testid="question-mode"] input"#).await;
    assert!(has(&again, "question-mode") && !has(&again, "fill-recommended"));

    let filled: Vec<(String, String)> = recommended.iter()
        .map(|row| (row.key.clone(), row.recommended.clone().expect("권장값"))).collect();
    reset_settings(scene(ConfValues::new(filled)));
    let third = mount(settings_app);
    settle().await;
    press(&third, "질문형으로").await;
    assert!(has(&third, "question-mode") && !has(&third, "fill-recommended"));
    assert!(by_testid(&third, "question-mode").text_content().expect("글").starts_with("1 / "));
    assert!(settings_calls().is_empty());
}

/// QuestionMode 5·6 — 스위치를 끈 값이면 그 스위치가 잠그는 항목은 묻지 않고, 기본값(켜짐)이면 묻는다. 질문 중에 끄는 답을 하면
/// 그 뒤의 잠긴 항목을 건너뛴다. 바뀐 답이 없으면 저장을 부르지 않는다.
#[wasm_bindgen_test]
async fn question_mode_skips_rows_switched_off_by_answers() {
    let governed: Vec<String> = asked_rows().into_iter()
        .filter(|row| row.governed_by.as_ref().is_some_and(|governor| governor.on.is_some())).map(|row| row.key).collect();
    assert!(!governed.is_empty());
    reset_settings(scene(conf_values(&[("delegate.enabled", "false")])));
    let root = mount(settings_app);
    settle().await;
    press(&root, "질문형으로").await;
    let asked = ask_to_the_end(&root).await;
    assert!(asked.iter().any(|key| key == "delegate.enabled"), "{asked:?}");
    assert!(governed.iter().all(|key| !asked.contains(key)), "{asked:?}");
    assert!(settings_calls().is_empty());

    reset_settings(scene(conf_values(&[])));
    let again = mount(settings_app);
    settle().await;
    press(&again, "질문형으로").await;
    let asked = ask_to_the_end(&again).await;
    assert!(governed.iter().all(|key| asked.contains(key)), "{asked:?}");
    assert_eq!(settings_calls().len(), 1);

    reset_settings(scene(conf_values(&[])));
    let third = mount(settings_app);
    settle().await;
    press(&third, "질문형으로").await;
    while question_title(&third) != "delegate.enabled" {
        enter(&third, r#"[data-testid="question-mode"] input"#).await;
    }
    change(&third, r#"input[aria-label="delegate.enabled 값"]"#, "false", "input").await;
    enter(&third, r#"input[aria-label="delegate.enabled 값"]"#).await;
    assert_eq!(question_title(&third), "additional_reviewer.harness");
    let rest = ask_to_the_end(&third).await;
    assert!(governed.iter().all(|key| !rest.contains(key)), "{rest:?}");
    let calls = settings_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].1[1]["delegate.enabled"], "false");
    assert!(calls[0].1[1].get("delegate.developer.harness").is_none());
}

/// [편집형으로] 로 질문형을 떠나면 자리·답이 버려지고, 다시 [질문형으로] 는 첫 자리부터다. 저장하지 않는다.
#[wasm_bindgen_test]
async fn question_progress_resets_when_leaving_question_mode() {
    reset_settings(scene(demo_values()));
    let root = mount(settings_app);
    settle().await;
    press(&root, "질문형으로").await;
    let first = question_title(&root);
    assert!(by_testid(&root, "question-mode").text_content().expect("글").starts_with("1 / "));
    change(&root, &format!(r#"input[aria-label="{first} 값"]"#), "버릴 답", "input").await;
    enter(&root, &format!(r#"input[aria-label="{first} 값"]"#)).await;
    assert!(by_testid(&root, "question-mode").text_content().expect("글").starts_with("2 / "));
    press(&root, "편집형으로").await;
    assert!(!has(&root, "question-mode") && has(&root, "save"));
    assert_eq!(text_of(&root, "save").trim(), "저장 (0 변경)");
    press(&root, "질문형으로").await;
    assert!(by_testid(&root, "question-mode").text_content().expect("글").starts_with("1 / "));
    assert_eq!(question_title(&root), first);
    assert_eq!(value_of(&root, &format!(r#"input[aria-label="{first} 값"]"#)), "");
    assert!(settings_calls().is_empty());
}

// ── 실행 중 꺼짐: 기본값으로 (새) ───────────────────────────────────────────

/// [기본값으로] 가 도는 동안 편집이 0개여도 기본값으로·직접 정함·한도 다시 읽고 적용·확인하고 저장·목록 불러오기가 모두 꺼지고,
/// 답이 오면 모두 켜지며 다시 읽기는 한 번이다.
#[wasm_bindgen_test]
async fn buttons_stay_off_while_a_reset_runs() {
    reset_settings(budget_scene(&["claude"]));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-ctx").await;
    let open = hold_next_settings_reply();
    press(&root, "기본값으로").await;
    assert_eq!(text_of(&root, "save").trim(), "저장 (0 변경)");
    assert!(button_off(&root, "기본값으로"));
    assert!(field_disabled(&root, r#"input[aria-label="ctx.checkpoint_at_pct 직접 정함"]"#));
    click(&root, "nav-harness").await;
    assert!(budget_button(&root, "claude").has_attribute("disabled"));
    click(&root, "nav-upstream").await;
    assert!(button_off(&root, "확인하고 저장"));
    click(&root, "nav-delegate").await;
    assert!(disabled(&root, "models-delegate.developer.model"));
    assert!(reloaded().is_empty());
    open.send(()).expect("문 열기");
    settle().await;
    assert!(!disabled(&root, "models-delegate.developer.model"));
    click(&root, "nav-upstream").await;
    assert!(!button_off(&root, "확인하고 저장"));
    click(&root, "nav-harness").await;
    assert!(!budget_button(&root, "claude").has_attribute("disabled"));
    click(&root, "nav-ctx").await;
    assert!(!button_off(&root, "기본값으로"));
    assert!(!field_disabled(&root, r#"input[aria-label="ctx.checkpoint_at_pct 직접 정함"]"#));
    assert_eq!(reloaded(), vec![DEMO.to_string()]);
    assert_eq!(settings_calls(), vec![("conf_reset".to_string(), serde_json::json!([DEMO, "ctx.checkpoint_at_pct"]))]);
}

// ── 리뷰 수정 (F-005 ~ F-009) ─────────────────────────────────────────────

/// 한 프로젝트의 가운데 탭 — 설정은 App 처럼 들고 있다가 다시 읽기가 불리면 장면의 다시 읽은 값으로 바꾼다.
fn one_project_tabs() -> Element {
    let start = use_hook(|| SCENE.with(|slot| slot.borrow().clone()).expect("시험 준비(reset_settings)가 값을 정한다"));
    let mut settings = use_signal(|| Some(settings_entry(start.values.clone())));
    let settings_bridge = use_hook(fake_settings_bridge);
    let update_bridge = use_hook(fake_update_bridge);
    let run = use_fake_run(fixture());
    let mut document = fixture();
    document.conf = start.conf.clone();
    let entry = Some(Entry { status: Some(document), ..Default::default() });
    rsx! {
        MainTabs { light: entry.clone(), heavy: entry, remote: None, run: Some(run), settings: settings(), settings_bridge,
                   latest: None, update_bridge, on_applied: move |_| {},
                   on_reload_settings: move |path: String| {
                       RELOADED.with(|reloaded| reloaded.borrow_mut().push(path));
                       if let Some(values) = SCENE.with(|slot| slot.borrow().as_ref().and_then(|scene| scene.after_reload.clone())) {
                           settings.set(Some(settings_entry(values)));
                       }
                   },
                   on_open_update: move |_| {} }
    }
}

/// 답을 미룬 채 누르고, 가운데 탭을 구성으로 바꾼 뒤 답을 보내고, 설정 탭으로 돌아온다.
async fn answer_while_away(root: &web_sys::HtmlElement, open: oneshot::Sender<()>) {
    press_main_tab(root, "구성").await;
    assert!(has(root, "ConfigTab") && !has(root, "settings-nav"));
    open.send(()).expect("설정 호출 작업이 답을 기다린다");
    settle().await;
    press_main_tab(root, "설정").await;
}

/// F-005 — 저장·기본값으로·원본 위치(rc 0)의 답을 기다리는 동안 가운데 탭을 바꿔도 성공 뒤 다시 읽기는 끝까지 돌아, 돌아온
/// 설정 탭은 다시 읽은 값을 보인다. 실패 답(저장 거부, 원본 위치 rc 1)은 탭을 바꿔도 다시 읽지 않는다.
#[wasm_bindgen_test]
async fn save_in_flight_then_tab_switch_rereads_settings() {
    reset(ok(""));
    let mut start = scene(demo_values());
    start.after_reload = Some(demo_with(&[("ctx.checkpoint_at_pct", "76")]));
    reset_settings(start);
    UPSTREAM_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(CommandResult {
        rc: 0, stdout: "upstream.path = /projects/framework".to_string(), stderr: String::new() })));
    let root = mount(one_project_tabs);
    settle().await;
    press_main_tab(&root, "설정").await;
    click(&root, "nav-ctx").await;
    change(&root, r#"input[aria-label="ctx.checkpoint_at_pct"]"#, "76", "input").await;
    let open = hold_next_settings_reply();
    click(&root, "save").await;
    answer_while_away(&root, open).await;
    assert_eq!(reloaded(), vec![DEMO.to_string()]);
    click(&root, "nav-ctx").await;
    assert_eq!(value_of(&root, r#"input[aria-label="ctx.checkpoint_at_pct"]"#), "76");
    assert_eq!(text_of(&root, "save").trim(), "저장 (0 변경)");

    let open = hold_next_settings_reply();
    press(&root, "기본값으로").await;
    answer_while_away(&root, open).await;
    assert_eq!(reloaded().len(), 2);
    click(&root, "nav-upstream").await;
    let open = hold_next_settings_reply();
    press(&root, "확인하고 저장").await;
    answer_while_away(&root, open).await;
    assert_eq!(reloaded().len(), 3);

    UPSTREAM_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(CommandResult {
        rc: 1, stdout: String::new(), stderr: "[중단] upstream 값 거부".to_string() })));
    click(&root, "nav-upstream").await;
    let open = hold_next_settings_reply();
    press(&root, "확인하고 저장").await;
    answer_while_away(&root, open).await;
    SAVE_REPLY.with(|slot| *slot.borrow_mut() = Some(Err(BridgeError {
        kind: "invalid-value".to_string(), message: "값 거부".to_string(), stderr: "값 거부".to_string(), rc: Some(3) })));
    click(&root, "nav-ctx").await;
    change(&root, r#"input[aria-label="ctx.checkpoint_at_pct"]"#, "77", "input").await;
    let open = hold_next_settings_reply();
    click(&root, "save").await;
    answer_while_away(&root, open).await;
    assert_eq!(reloaded().len(), 3, "실패 답 뒤에 다시 읽었다");
    let names: Vec<String> = settings_calls().into_iter().map(|(name, _)| name).collect();
    assert_eq!(names, strings(&["conf_save", "conf_reset", "upstream_set", "upstream_set", "conf_save"]));
    assert!(has(&root, "settings-nav"));
}

/// F-006 — 질문 칸은 Enter 에만 다음 항목으로 간다(다른 키는 자리를 바꾸지 않는다).
#[wasm_bindgen_test]
async fn question_mode_moves_only_on_enter() {
    reset_settings(scene(demo_values()));
    let root = mount(settings_app);
    settle().await;
    press(&root, "질문형으로").await;
    let first = question_title(&root);
    let field = format!(r#"input[aria-label="{first} 값"]"#);
    let init = web_sys::KeyboardEventInit::new();
    init.set_bubbles(true);
    init.set_key("a");
    find(&root, &field)
        .dispatch_event(&web_sys::KeyboardEvent::new_with_keyboard_event_init_dict("keydown", &init).expect("사건"))
        .expect("보내기");
    settle().await;
    assert!(by_testid(&root, "question-mode").text_content().expect("글").starts_with("1 / "));
    assert_eq!(question_title(&root), first);
    enter(&root, &field).await;
    assert!(by_testid(&root, "question-mode").text_content().expect("글").starts_with("2 / "));
}

/// F-007 의 앱 — App 이 받아 둔 claude 모델 목록이 든 설정.
fn prefetched_app() -> Element {
    let bridge = use_hook(fake_settings_bridge);
    let update_bridge = use_hook(fake_update_bridge);
    let run = use_fake_run(fixture());
    let mut document = fixture();
    document.conf = demo_conf();
    let light = Some(Entry { status: Some(document), ..Default::default() });
    let mut entry = settings_entry(demo_values());
    entry.models.insert("claude".to_string(), DelegateModelsDocument { models: strings(&["model-a", "model-b"]), variants: None });
    rsx! {
        ProjectRunProvider { run: Some(run),
            SettingsTab { light, settings: Some(entry), bridge, on_reload: move |_: String| {}, update_bridge, adapter_conf: None,
                          on_adapter_conf: no_adapter_conf }
        }
    }
}

/// F-007 — App 이 받아 둔 모델 목록이 있으면 누르지 않아도 모델 칸이 고르기이고 뒤쪽을 부르지 않는다.
#[wasm_bindgen_test]
async fn prefetched_models_become_choices_without_a_call() {
    reset_settings(scene(demo_values()));
    let root = mount(prefetched_app);
    settle().await;
    click(&root, "nav-delegate").await;
    assert_eq!(options(&root, r#"select[aria-label="delegate.developer.model"]"#), strings(&["", "model-a", "model-b", "직접 입력"]));
    assert!(!has(&root, "models-delegate.developer.model") && has(&root, "conf-delegate.developer.model"));
    assert!(settings_calls().is_empty());
}

/// F-008 — 원본 위치 호출 오류는 stderr 가 있으면 stderr 를 보이고 다시 읽지 않는다.
#[wasm_bindgen_test]
async fn upstream_call_error_shows_stderr_before_message() {
    reset_settings(scene(demo_values()));
    UPSTREAM_REPLY.with(|slot| *slot.borrow_mut() = Some(Err(BridgeError {
        kind: "old-generation".to_string(), message: "원본 위치를 바꾸지 못했다".to_string(),
        stderr: "[중단] 사본 오류".to_string(), rc: Some(1) })));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-upstream").await;
    press(&root, "확인하고 저장").await;
    assert_eq!(text_of(&root, "settings-command"), "[중단] 사본 오류");
    assert!(reloaded().is_empty());
}

fn alert_shown(root: &web_sys::HtmlElement) -> bool {
    root.query_selector(r#"[role="alert"]"#).expect("선택자").is_some()
}

/// F-009 — 성공한 호출은 앞 실패의 알림·모델 오류 줄을 지우고, 저장 성공은 직접 정함 표를 비우며, [목록 불러오기] 는
/// 직접 입력을 푼다.
#[wasm_bindgen_test]
async fn later_success_clears_alert_marks_and_manual_entry() {
    reset_settings(scene(demo_values()));
    let refused = BridgeError { kind: "invalid-value".to_string(), message: "값 거부".to_string(), stderr: "값 거부".to_string(),
                                rc: Some(3) };
    SAVE_REPLY.with(|slot| *slot.borrow_mut() = Some(Err(refused.clone())));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-ctx").await;
    change(&root, r#"input[aria-label="ctx.checkpoint_at_pct"]"#, "76", "input").await;
    click(&root, "save").await;
    assert!(alert_shown(&root));
    SAVE_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(ConfSaveResult { applied: Vec::new() })));
    click(&root, "save").await;
    assert!(!alert_shown(&root), "저장 성공 뒤 알림");
    SAVE_REPLY.with(|slot| *slot.borrow_mut() = Some(Err(refused.clone())));
    press(&root, "기본값으로").await;
    assert!(alert_shown(&root));
    SAVE_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(ConfSaveResult { applied: Vec::new() })));
    press(&root, "기본값으로").await;
    assert!(!alert_shown(&root), "기본값으로 성공 뒤 알림");
    click(&root, "nav-runtime").await;
    click(&root, "show-unset").await;
    let flag = r#"input[aria-label="qa.platforms 직접 정함"]"#;
    toggle(&root, "qa.platforms").await;
    assert!(checked(&root, flag));
    change(&root, r#"input[aria-label="runtime.py"]"#, "python3.12", "input").await;
    click(&root, "save").await;
    assert!(!checked(&root, flag), "저장 성공 뒤 직접 정함 표");
    MODELS_REPLY.with(|slot| *slot.borrow_mut() = Some(Err(BridgeError {
        kind: "old-generation".to_string(), message: "모델 목록 실패".to_string(), stderr: String::new(), rc: Some(3) })));
    click(&root, "nav-delegate").await;
    click(&root, "models-delegate.developer.model").await;
    assert!(text_of(&root, "conf-delegate.developer.model").contains("모델 목록 실패"));
    MODELS_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(DelegateModelsDocument {
        models: strings(&["model-a", "model-b"]), variants: None })));
    click(&root, "models-delegate.developer.model").await;
    let select = r#"select[aria-label="delegate.developer.model"]"#;
    change(&root, select, "직접 입력", "change").await;
    assert!(!text_of(&root, "conf-delegate.developer.model").contains("모델 목록 실패"), "성공 뒤 모델 오류 줄");
    click(&root, "models-delegate.developer.model").await;
    assert_eq!(options(&root, select), strings(&["", "model-a", "model-b", "직접 입력"]));
}

// ── 갱신 탭·어댑터 절·전체 보기 (UI-5) ──────────────────────────────────────

type Answer<T> = Result<T, BridgeError>;

thread_local! {
    /// 갱신·어댑터 호출 (이름, 인자 JSON).
    static UPDATE_CALLS: RefCell<Vec<(String, serde_json::Value)>> = const { RefCell::new(Vec::new()) };
    static PREVIEW_REPLY: RefCell<Option<Answer<CommandResult>>> = const { RefCell::new(None) };
    static APPLY_REPLY: RefCell<Option<Answer<CommandResult>>> = const { RefCell::new(None) };
    static ADAPTERS_REPLY: RefCell<Option<Answer<AdapterResponse>>> = const { RefCell::new(None) };
    static ACCEPT_REPLY: RefCell<Option<Answer<CommandResult>>> = const { RefCell::new(None) };
    static MATRIX_REPLY: RefCell<Option<Answer<AdapterMatrixDocument>>> = const { RefCell::new(None) };
    static UPDATE_GATE: RefCell<Option<oneshot::Receiver<()>>> = const { RefCell::new(None) };
    static APPLIED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static CONF_LOADED: RefCell<Vec<ConfSection>> = const { RefCell::new(Vec::new()) };
    static CLOSED: Cell<usize> = const { Cell::new(0) };
    static UPDATE_DOCUMENT: RefCell<Option<StatusDocument>> = const { RefCell::new(None) };
}

/// 실측한 미리 보기 출력 — 강조할 두 줄이 들어 있다(화면은 이 글을 해석하지 않는다).
const DRY_RUN: &str = "[pm_update] 위임 기본값이 허용으로 바뀝니다 — 위임을 원치 않으면 local.conf 에 …\n  [update] .project_manager/tools/engine_rev.py\n[dry-run] 1 파일 변경 예정 (적용 안 함).\n→ 어댑터 config drift(보고 전용) .claude/settings.json — 채택자 133줄 ↔ template 133줄\n⚠️  인스턴스 소유 템플릿 변경 — 해결 방법: pm-config sync-adapter-config --accept";

fn adapter_json() -> serde_json::Value {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../../manager/ui/src/fixtures/status.sample.json")).expect("시험 자료");
    fixture["adapters"].clone()
}

/// 어댑터 절 응답의 판정 — 시험 자료의 판정 절에 "갱신하면 필요" 목록만 바꾼다.
fn latest_conf(missing: serde_json::Value) -> serde_json::Value {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../../manager/ui/src/fixtures/status.sample.json")).expect("시험 자료");
    let mut conf = fixture["conf"].clone();
    conf["missing_for_latest"] = missing;
    conf
}

/// 채택자가 고친 채널 행 — 기능 넷(없음·다름·폐지됨·같음), 거리 3, 편집 +1/-15 (vitest 의 EDITED).
fn edited_row() -> serde_json::Value {
    let mut row = adapter_json()["files"][0].clone();
    row["status"] = "edited".into();
    row["diff_lines"] = serde_json::json!({"added": 1, "removed": 15});
    row["diff_vs_baseline"] = "--- .claude/settings.json@6b8d8f74\n+++ .claude/settings.json\n-옛 줄".into();
    row["diff_vs_latest"] = "--- .claude/settings.json\n+++ .claude/settings.json@latest\n+새 줄".into();
    row["features"] = serde_json::json!([
        {"name": "autoCompactEnabled", "project": null, "latest": true, "verdict": "missing"},
        {"name": "permissions.allow", "project": 51, "latest": 42, "verdict": "differs"},
        {"name": "hooks.PostToolUse", "project": ".claude/run_tests_hook.sh", "latest": null, "verdict": "retired"},
        {"name": "statusLine", "project": 3, "latest": 3, "verdict": "same"}]);
    row["distance"] = 3.into();
    row
}

/// 선언된 대상인데 판정이 없는 행 — 파일이 없어 판정 칸이 null·빈 값이다(vitest 의 UNJUDGED, 실측 꼴).
fn unjudged_row() -> serde_json::Value {
    serde_json::json!({"path": ".claude/settings.local.json", "harness": "claude", "mode": "report", "status": null,
                       "template_rev": null, "diff_lines": {"added": null, "removed": null}, "diff_vs_baseline": null,
                       "diff_vs_latest": "", "features": [], "distance": 0})
}

fn document_row() -> serde_json::Value {
    adapter_json()["files"][1].clone()
}

fn adapter_reply(files: Vec<serde_json::Value>) -> AdapterResponse {
    serde_json::from_value(serde_json::json!({"source": "/projects/framework", "files": files,
                                              "conf": latest_conf(serde_json::json!(["qa.platforms"]))}))
        .expect("어댑터 절 응답")
}

fn edited_document() -> AdapterResponse {
    adapter_reply(vec![edited_row(), document_row()])
}

fn failure(kind: &str, message: &str, stderr: &str) -> BridgeError {
    BridgeError { kind: kind.to_string(), message: message.to_string(), stderr: stderr.to_string(), rc: Some(1) }
}

/// 갱신·어댑터 시험 하나의 준비 — 가짜 뒤쪽 답을 vitest 의 makeBridge 기본값으로 정하고 기록과 답 미루기 문을 비운다(앞
/// 시험이 실패해 남긴 문이 다음 시험의 호출을 멈추지 않게 한다).
fn reset_update(document: StatusDocument) {
    UPDATE_GATE.with(|gate| gate.borrow_mut().take());
    UPDATE_CALLS.with(|calls| calls.borrow_mut().clear());
    APPLIED.with(|applied| applied.borrow_mut().clear());
    CONF_LOADED.with(|loaded| loaded.borrow_mut().clear());
    CLOSED.with(|closed| closed.set(0));
    PREVIEW_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(CommandResult { rc: 0, stdout: DRY_RUN.to_string(), stderr: String::new() })));
    APPLY_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(CommandResult { rc: 0, stdout: "✓ 29 파일 동기화\n".to_string(),
                                                                          stderr: String::new() })));
    ADAPTERS_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(edited_document())));
    ACCEPT_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(CommandResult {
        rc: 0, stdout: "✓ 어댑터 config 수용: .claude/settings.json (백업 …)".to_string(), stderr: String::new() })));
    let matrix: AdapterMatrixDocument = serde_json::from_value(serde_json::json!({
        DEMO: {"source": "/projects/framework", "files": [adapter_json()["files"][0].clone(), document_row()],
               "conf": latest_conf(serde_json::json!(["qa.platforms"]))},
        "/projects/other": {"source": "/projects/framework", "files": [edited_row(), document_row()],
                            "conf": latest_conf(serde_json::json!(["qa.platforms"]))}})).expect("전체 보기");
    MATRIX_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(matrix)));
    UPDATE_DOCUMENT.with(|slot| *slot.borrow_mut() = Some(document));
}

fn update_calls() -> Vec<(String, serde_json::Value)> {
    UPDATE_CALLS.with(|calls| calls.borrow().clone())
}

fn applied() -> Vec<String> {
    APPLIED.with(|applied| applied.borrow().clone())
}

fn record_update(call: Call) {
    UPDATE_CALLS.with(|calls| calls.borrow_mut().push((call.name().to_string(), call.args())));
}

/// 다음 갱신·어댑터 호출의 답을 문을 열 때까지 미룬다.
fn hold_next_update_reply() -> oneshot::Sender<()> {
    let (open, gate) = oneshot::channel();
    UPDATE_GATE.with(|slot| *slot.borrow_mut() = Some(gate));
    open
}

async fn update_gated<T>(reply: T) -> T {
    let gate = UPDATE_GATE.with(|gate| gate.borrow_mut().take());
    if let Some(gate) = gate {
        gate.await.expect("시험이 문을 연다");
    }
    reply
}

fn fake_update_bridge() -> UpdateBridge {
    UpdateBridge::new(UpdateCalls {
        update_preview: Box::new(|path| {
            record_update(Call::UpdatePreview { path });
            Box::pin(update_gated(PREVIEW_REPLY.with(|slot| slot.borrow().clone()).expect("미리 보기 답")))
        }),
        update_apply: Box::new(|path| {
            record_update(Call::UpdateApply { path });
            Box::pin(update_gated(APPLY_REPLY.with(|slot| slot.borrow().clone()).expect("적용 답")))
        }),
        adapters: Box::new(|path| {
            record_update(Call::Adapters { path });
            Box::pin(update_gated(ADAPTERS_REPLY.with(|slot| slot.borrow().clone()).expect("어댑터 답")))
        }),
        adapter_accept: Box::new(|path, relpath| {
            record_update(Call::AdapterAccept { path, relpath });
            Box::pin(update_gated(ACCEPT_REPLY.with(|slot| slot.borrow().clone()).expect("수용 답")))
        }),
        adapter_matrix: Box::new(|| {
            record_update(Call::AdapterMatrix);
            Box::pin(update_gated(MATRIX_REPLY.with(|slot| slot.borrow().clone()).expect("전체 보기 답")))
        }),
    })
}

/// 갱신 탭 하나 — 실행 값 자리 안에서 띄운다. 최신 태그는 v2.0.0 이고 적용 뒤 다시 읽기는 경로를 적는다.
fn update_app() -> Element {
    let document = use_hook(|| UPDATE_DOCUMENT.with(|slot| slot.borrow().clone()).expect("시험 준비(reset_update)가 문서를 정한다"));
    let bridge = use_hook(fake_update_bridge);
    let run = use_fake_run(document.clone());
    let light = Some(Entry { status: Some(document), ..Default::default() });
    rsx! {
        ProjectRunProvider { run: Some(run),
            UpdateTab { light, latest: Some("v2.0.0".to_string()), adapter_conf: None, bridge,
                        on_applied: move |path: String| APPLIED.with(|applied| applied.borrow_mut().push(path)) }
        }
    }
}

/// 어댑터 절 하나 — 받아 온 판정은 적어 둔다.
fn adapter_app() -> Element {
    let bridge = use_hook(fake_update_bridge);
    rsx! {
        AdapterSection { path: DEMO.to_string(), bridge,
                         on_conf_loaded: move |conf: ConfSection| CONF_LOADED.with(|loaded| loaded.borrow_mut().push(conf)) }
    }
}

fn matrix_app() -> Element {
    let bridge = use_hook(fake_update_bridge);
    rsx! { AdapterMatrix { bridge, on_close: move |_| CLOSED.with(|closed| closed.set(closed.get() + 1)) } }
}

fn quiet_document() -> StatusDocument {
    let mut document = fixture();
    document.slots.retain(|row| !row.alive);
    document
}

/// 강조된 줄(호박색 span)의 글.
fn marked_lines(root: &web_sys::HtmlElement) -> Vec<String> {
    let spans = by_testid(root, "update-output").query_selector_all("span.text-amber-700").expect("선택자");
    (0..spans.length()).map(|index| spans.item(index).expect("span").text_content().expect("글")).collect()
}

fn alert_text(root: &web_sys::HtmlElement) -> Option<String> {
    root.query_selector(r#"[role="alert"]"#).expect("선택자").map(|alert| alert.text_content().expect("글"))
}

/// UpdateTab 5·6 — 미리 보기는 엔진 출력을 줄 하나 빼지 않고 그대로 보이고, 어댑터 drift 줄과 경고 줄만 눈에 띄게 한다.
#[wasm_bindgen_test]
async fn preview_shows_every_engine_line_and_marks_two() {
    reset_update(fixture());
    let root = mount(update_app);
    settle().await;
    click(&root, "update-preview").await;
    assert_eq!(update_calls(), [("update_preview".to_string(), serde_json::json!([DEMO]))]);
    assert_eq!(text_of(&root, "update-output"), DRY_RUN);
    assert_eq!(marked_lines(&root), ["→ 어댑터 config drift(보고 전용) .claude/settings.json — 채택자 133줄 ↔ template 133줄",
                                     "⚠️  인스턴스 소유 템플릿 변경 — 해결 방법: pm-config sync-adapter-config --accept"]);
    assert_eq!(text_of(&root, "update-rc"), "rc 0");
    assert!(by_testid(&root, "update-rc").class_name().contains("text-slate-600"));
    assert!(!by_testid(&root, "update-rc").class_name().contains("text-red-600"));
    assert!(applied().is_empty());
}

/// UpdateTab 7 — 실패는 rc 와 원문 그대로다.
#[wasm_bindgen_test]
async fn failed_update_shows_rc_and_stderr_verbatim() {
    reset_update(fixture());
    PREVIEW_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(CommandResult {
        rc: 1, stdout: String::new(), stderr: "오류: upstream 경로가 디렉토리가 아니거나 존재하지 않음: /x".to_string() })));
    let root = mount(update_app);
    settle().await;
    click(&root, "update-preview").await;
    assert_eq!(text_of(&root, "update-rc"), "rc 1");
    assert!(by_testid(&root, "update-rc").class_name().contains("text-red-600"));
    assert!(text_of(&root, "update-output").contains("upstream 경로가 디렉토리가"));
}

/// UpdateTab 8 — 뒤쪽 실패는 경고 한 줄이고 화면은 남는다.
#[wasm_bindgen_test]
async fn bridge_failure_is_one_alert_and_the_tab_stays() {
    reset_update(fixture());
    PREVIEW_REPLY.with(|slot| *slot.borrow_mut() = Some(Err(failure("invalid-path", "PM 홈이 아니다", ""))));
    let root = mount(update_app);
    settle().await;
    click(&root, "update-preview").await;
    assert_eq!(alert_text(&root).as_deref(), Some("갱신 호출이 실패했다 — PM 홈이 아니다"));
    assert!(!has(&root, "update-output") && has(&root, "update-preview"));
    // 다음 호출이 답을 받으면 알림은 걷힌다.
    PREVIEW_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(CommandResult { rc: 0, stdout: DRY_RUN.to_string(), stderr: String::new() })));
    click(&root, "update-preview").await;
    assert!(alert_text(&root).is_none() && has(&root, "update-output"));
}

/// UpdateTab 9 — 진행 중인 세션이 없으면 묻지 않고 바로 부르고, 끝나면 그 프로젝트를 다시 읽는다.
#[wasm_bindgen_test]
async fn apply_without_live_sessions_runs_at_once_then_rereads() {
    reset_update(quiet_document());
    let root = mount(update_app);
    settle().await;
    click(&root, "update-apply").await;
    assert_eq!(update_calls(), [("update_apply".to_string(), serde_json::json!([DEMO]))]);
    assert!(!has(&root, "busy-confirm"));
    assert_eq!(applied(), [DEMO]);
    assert_eq!(text_of(&root, "update-output"), "✓ 29 파일 동기화\n");
}

/// UpdateTab 10 — 진행 중인 세션이 있으면 한 번 묻고, [계속] 이 실제로 적용한다.
#[wasm_bindgen_test]
async fn apply_with_live_sessions_asks_once_then_continues() {
    reset_update(fixture());
    let root = mount(update_app);
    settle().await;
    click(&root, "update-apply").await;
    assert!(text_of(&root, "busy-confirm").contains("진행 중인 세션 2 — 계속?"));
    assert!(update_calls().is_empty());
    click(&root, "busy-continue").await;
    assert_eq!(update_calls(), [("update_apply".to_string(), serde_json::json!([DEMO]))]);
    assert_eq!(applied(), [DEMO]);
    assert!(!has(&root, "busy-confirm"));
}

/// UpdateTab 11 — [취소] 는 부르지 않고 대화만 닫는다(막는 것이 아니라 되묻는 것이다).
#[wasm_bindgen_test]
async fn cancel_closes_the_question_without_calling() {
    reset_update(fixture());
    let root = mount(update_app);
    settle().await;
    click(&root, "update-apply").await;
    click(&root, "busy-cancel").await;
    assert!(!has(&root, "busy-confirm"));
    assert!(update_calls().is_empty());
    assert!(!disabled(&root, "update-apply"));
}

/// 미리 보기·적용이 도는 동안 두 단추가 꺼지고, [계속] 을 누르면 묻는 대화가 닫힌다. 끝나면 다시 켜진다.
#[wasm_bindgen_test]
async fn buttons_stay_off_while_an_update_runs() {
    reset_update(fixture());
    let root = mount(update_app);
    settle().await;
    let open = hold_next_update_reply();
    click(&root, "update-preview").await;
    assert!(disabled(&root, "update-preview") && disabled(&root, "update-apply"));
    open.send(()).expect("문 열기");
    settle().await;
    assert!(!disabled(&root, "update-preview") && !disabled(&root, "update-apply"));
    click(&root, "update-apply").await;
    let open = hold_next_update_reply();
    click(&root, "busy-continue").await;
    assert!(!has(&root, "busy-confirm"));
    assert!(disabled(&root, "update-preview") && disabled(&root, "update-apply"));
    open.send(()).expect("문 열기");
    settle().await;
    assert!(!disabled(&root, "update-apply"));
    assert_eq!(applied(), [DEMO]);
}

/// 프로젝트를 바꾸면 갱신 탭의 산출·묻는 대화·실행 중 표시가 남지 않고, 앞 프로젝트에서 도는 적용의 답은 새 프로젝트에 닿지 않는다.
/// 적용은 이미 썼으므로 그 답이 오면 적용한 앞 프로젝트를 다시 읽는다(새 프로젝트가 아니다).
#[wasm_bindgen_test]
async fn switching_project_clears_the_update_tab_and_drops_a_late_apply() {
    reset_update(fixture());
    reset_settings(scene(demo_values()));
    let root = mount(two_projects);
    settle().await;
    press_main_tab(&root, "갱신").await;
    click(&root, "update-preview").await;
    assert!(has(&root, "update-output"));
    click(&root, "update-apply").await;
    let open = hold_next_update_reply();
    click(&root, "busy-continue").await;
    assert!(disabled(&root, "update-apply"));
    click(&root, "switch-project").await;
    assert!(!has(&root, "update-output") && !has(&root, "update-rc") && !has(&root, "busy-confirm"));
    assert!(!disabled(&root, "update-apply") && !disabled(&root, "update-preview"));
    assert!(applied().is_empty());
    open.send(()).expect("앞 프로젝트의 적용 작업은 답을 기다린다");
    settle().await;
    assert!(!has(&root, "update-output") && !has(&root, "update-rc") && alert_text(&root).is_none());
    assert!(has(&root, "update-apply") && !disabled(&root, "update-apply"));
    assert_eq!(applied(), [DEMO]);
}

/// 같은 프로젝트에서 적용 답을 기다리는 동안 갱신 탭을 떠나도, 답이 뒤쪽 오류가 아니면(rc 무관) 그 프로젝트를 다시 읽는다. 뒤쪽
/// 오류면 다시 읽지 않는다. 돌아온 갱신 탭에는 앞 산출·알림이 없고 단추가 켜져 있다.
#[wasm_bindgen_test]
async fn leaving_the_update_tab_during_an_apply_still_rereads_the_project() {
    reset_update(fixture());
    reset_settings(scene(demo_values()));
    let root = mount(two_projects);
    settle().await;
    let apply_away = |reply: Answer<CommandResult>| {
        let root = root.clone();
        async move {
            APPLY_REPLY.with(|slot| *slot.borrow_mut() = Some(reply));
            press_main_tab(&root, "갱신").await;
            click(&root, "update-apply").await;
            let open = hold_next_update_reply();
            click(&root, "busy-continue").await;
            assert!(disabled(&root, "update-apply"));
            press_main_tab(&root, "현황").await;
            assert!(!has(&root, "update-apply"));
            open.send(()).expect("적용 작업은 탭을 떠나도 답을 기다린다");
            settle().await;
            press_main_tab(&root, "갱신").await;
            assert!(!has(&root, "update-output") && !has(&root, "update-rc") && alert_text(&root).is_none());
            assert!(has(&root, "update-apply") && !disabled(&root, "update-apply"));
        }
    };
    apply_away(Ok(CommandResult { rc: 0, stdout: "✓ 29 파일 동기화\n".to_string(), stderr: String::new() })).await;
    assert_eq!(applied(), [DEMO]);
    apply_away(Ok(CommandResult { rc: 1, stdout: String::new(), stderr: "오류".to_string() })).await;
    assert_eq!(applied(), [DEMO, DEMO]);
    apply_away(Err(failure("timeout", "시간 초과", ""))).await;
    assert_eq!(applied(), [DEMO, DEMO]);
    assert_eq!(update_calls().iter().filter(|(name, _)| name == "update_apply").count(), 3);
}

/// AdapterSection 1 — 절을 여는 것만으로는 조회하지 않는다. [불러오기] 가 유일한 방아쇠다.
#[wasm_bindgen_test]
async fn adapter_section_reads_only_on_load() {
    reset_update(fixture());
    let root = mount(adapter_app);
    settle().await;
    assert!(update_calls().is_empty());
    assert!(by_testid(&root, "adapter-section").text_content().expect("글")
        .contains("[불러오기]를 누르면 판정을 가져옵니다. 원본을 찾는 데 시간이 걸립니다."));
    click(&root, "adapter-load").await;
    assert_eq!(update_calls(), [("adapters".to_string(), serde_json::json!([DEMO]))]);
    assert_eq!(CONF_LOADED.with(|loaded| loaded.borrow().len()), 1);
    assert!(text_of(&root, "adapter-section").contains("소스 /projects/framework"));
}

/// AdapterSection 2 — 인스턴스 소유 문서는 소유와 상태만 보인다(거리 칸이 없다).
#[wasm_bindgen_test]
async fn instance_rows_show_ownership_and_status_only() {
    reset_update(fixture());
    let root = mount(adapter_app);
    settle().await;
    click(&root, "adapter-load").await;
    let row = text_of(&root, "adapter-CLAUDE.md");
    assert!(row.contains("인스턴스 소유 · 검사 없음"), "{row}");
    assert!(!row.contains("최신과"));
}

/// AdapterSection 3·13 — 채널 있는 파일은 하네스·방식·상태·기준 버전·거리·편집 줄 수를 한 줄로 보이고, 경로·거리 칸은 칸 너비에서
/// 줄을 바꾸고 단추 칸만 한 줄로 둔다.
#[wasm_bindgen_test]
async fn channel_row_shows_status_rev_distance_and_edits_in_one_line() {
    reset_update(fixture());
    let root = mount(adapter_app);
    settle().await;
    click(&root, "adapter-load").await;
    let row = by_testid(&root, "adapter-.claude/settings.json");
    let text = row.text_content().expect("글");
    for part in ["claude", "인스턴스", "채택자 편집", "6b8d8f74", "최신과 3개 다름 · 편집 +1/-15"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    let cells = row.query_selector_all("td").expect("칸");
    let cell = |index: u32| -> web_sys::Element { cells.item(index).expect("칸").unchecked_into() };
    assert!(cell(0).class_name().contains("break-all") && !cell(0).class_name().contains("whitespace-nowrap"));
    assert!(!cell(0).has_attribute("title"));
    assert!(!cell(5).class_name().contains("whitespace-nowrap"));
    assert!(cell(6).class_name().contains("whitespace-nowrap"));
}

/// AdapterSection 4 — 판정 없는 행은 null 을 글로 세우지 않고 [수용] 을 끈다.
#[wasm_bindgen_test]
async fn missing_file_row_draws_no_null_and_turns_accept_off() {
    reset_update(fixture());
    ADAPTERS_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(adapter_reply(vec![unjudged_row()]))));
    let root = mount(adapter_app);
    settle().await;
    click(&root, "adapter-load").await;
    let row = text_of(&root, "adapter-.claude/settings.local.json");
    assert!(row.contains("파일 없음"), "{row}");
    assert!(!row.contains("편집") && !row.contains("null"));
    assert!(button_off(&root, "수용"));
}

/// AdapterSection 5 — [기능 보기] 는 같음·없음·다름·폐지됨 넷을 그대로 보인다.
#[wasm_bindgen_test]
async fn features_show_the_four_verdicts() {
    reset_update(fixture());
    let root = mount(adapter_app);
    settle().await;
    click(&root, "adapter-load").await;
    press(&root, "기능 보기").await;
    let table = text_of(&root, "features-.claude/settings.json");
    for part in ["autoCompactEnabled", "없음 → true", "51 → 42", ".claude/run_tests_hook.sh → 없음", "같음", "다름", "폐지됨"] {
        assert!(table.contains(part), "{part}: {table}");
    }
}

/// AdapterSection 6 — [차이] 는 unified diff 둘(설치 기준 ↔ 현재, 현재 ↔ 최신)을 보인다.
#[wasm_bindgen_test]
async fn diff_shows_both_unified_diffs() {
    reset_update(fixture());
    let root = mount(adapter_app);
    settle().await;
    click(&root, "adapter-load").await;
    press(&root, "차이").await;
    let panel = text_of(&root, "diff-.claude/settings.json");
    for part in ["설치 기준 ↔ 현재", "현재 ↔ 최신", "--- .claude/settings.json@6b8d8f74\n+++ .claude/settings.json\n-옛 줄",
                 "--- .claude/settings.json\n+++ .claude/settings.json@latest\n+새 줄"] {
        assert!(panel.contains(part), "{part}: {panel}");
    }
}

/// 설치 기준을 찾지 못한 행(null)은 "차이 없음" 이 아니라 비교하지 못했다고 말한다(React 화면과 다른 점). 빈 글은 차이 없음이다.
#[wasm_bindgen_test]
async fn unknown_baseline_is_not_called_no_difference() {
    reset_update(fixture());
    let mut unknown = edited_row();
    unknown["diff_vs_baseline"] = serde_json::Value::Null;
    unknown["diff_vs_latest"] = "".into();
    ADAPTERS_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(adapter_reply(vec![unknown]))));
    let root = mount(adapter_app);
    settle().await;
    click(&root, "adapter-load").await;
    press(&root, "차이").await;
    let panel = text_of(&root, "diff-.claude/settings.json");
    assert!(panel.contains("설치 기준 ↔ 현재설치 기준을 찾지 못해 비교하지 못했습니다현재 ↔ 최신차이 없음"), "{panel}");
}

/// 펼침은 파일마다 하나다 — 같은 단추를 다시 누르면 닫히고 다른 단추는 바꾼다. 기능 표는 모두 차이보다 앞에 선다.
#[wasm_bindgen_test]
async fn panels_toggle_per_file_and_features_come_before_diffs() {
    reset_update(fixture());
    let mut second = edited_row();
    second["path"] = ".codex/config.toml".into();
    second["harness"] = "codex".into();
    ADAPTERS_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(adapter_reply(vec![edited_row(), second]))));
    let root = mount(adapter_app);
    settle().await;
    click(&root, "adapter-load").await;
    let in_row = |testid: &str, label: &str| -> web_sys::HtmlElement {
        let buttons = by_testid(&root, testid).query_selector_all("button").expect("단추");
        (0..buttons.length()).map(|index| buttons.item(index).expect("단추").unchecked_into::<web_sys::HtmlElement>())
            .find(|button| button.text_content().as_deref() == Some(label)).expect(label)
    };
    in_row("adapter-.codex/config.toml", "차이").click();
    settle().await;
    in_row("adapter-.claude/settings.json", "기능 보기").click();
    settle().await;
    let section = by_testid(&root, "adapter-section").inner_html();
    let features = section.find(r#"data-testid="features-.claude/settings.json""#).expect("기능 표");
    let diff = section.find(r#"data-testid="diff-.codex/config.toml""#).expect("차이");
    assert!(features < diff);
    in_row("adapter-.claude/settings.json", "차이").click();
    settle().await;
    assert!(!has(&root, "features-.claude/settings.json") && has(&root, "diff-.claude/settings.json"));
    in_row("adapter-.claude/settings.json", "차이").click();
    settle().await;
    assert!(!has(&root, "diff-.claude/settings.json") && has(&root, "diff-.codex/config.toml"));
}

/// AdapterSection 7 — [수용] 은 사본 명령을 부르고 그 산출을 보인 뒤 다시 조회한다.
#[wasm_bindgen_test]
async fn accept_runs_the_copy_command_shows_its_words_and_rereads() {
    reset_update(fixture());
    let root = mount(adapter_app);
    settle().await;
    click(&root, "adapter-load").await;
    press(&root, "수용").await;
    assert_eq!(update_calls(), [("adapters".to_string(), serde_json::json!([DEMO])),
                                ("adapter_accept".to_string(), serde_json::json!([DEMO, ".claude/settings.json"])),
                                ("adapters".to_string(), serde_json::json!([DEMO]))]);
    assert!(text_of(&root, "adapter-outcome").contains("어댑터 config 수용"));
}

/// AdapterSection 8 — 수용 거부는 사본의 문구 그대로 남고 다시 조회하지 않는다.
#[wasm_bindgen_test]
async fn refused_accept_keeps_the_words_and_does_not_reread() {
    reset_update(fixture());
    ACCEPT_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(CommandResult {
        rc: 1, stdout: String::new(), stderr: "[중단] 어댑터 config 수용 거부 (.claude/settings.json)".to_string() })));
    let root = mount(adapter_app);
    settle().await;
    click(&root, "adapter-load").await;
    press(&root, "수용").await;
    assert!(text_of(&root, "adapter-outcome").contains("[중단] 어댑터 config 수용 거부"));
    assert_eq!(update_calls().iter().filter(|(name, _)| name == "adapters").count(), 1);
}

/// AdapterSection 9 — 원본을 해소하지 못하면 사유(표준 오류 원문)를 그대로 보인다.
#[wasm_bindgen_test]
async fn unresolved_source_shows_the_reason_verbatim() {
    reset_update(fixture());
    ADAPTERS_REPLY.with(|slot| *slot.borrow_mut() = Some(Err(failure("old-generation", "먼저 갱신하라.",
                                                                     "[중단] 어댑터 config 소스 미해소"))));
    let root = mount(adapter_app);
    settle().await;
    click(&root, "adapter-load").await;
    assert_eq!(alert_text(&root).as_deref(), Some("어댑터 판정을 읽지 못했습니다. 먼저 갱신하라.[중단] 어댑터 config 소스 미해소"));
    assert!(!text_of(&root, "adapter-section").contains("[불러오기]를 누르면"));
    assert!(CONF_LOADED.with(|loaded| loaded.borrow().is_empty()));
    // 다음 판정 읽기가 답을 받으면 알림은 걷히고 판정이 선다.
    ADAPTERS_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(edited_document())));
    click(&root, "adapter-load").await;
    assert!(alert_text(&root).is_none() && has(&root, "adapter-.claude/settings.json"));
}

/// [불러오기] 와 [수용] 은 판정 읽기·수용이 도는 동안 꺼진다(기능 보기·차이는 그대로 켜짐).
#[wasm_bindgen_test]
async fn adapter_buttons_stay_off_while_a_call_runs() {
    reset_update(fixture());
    let root = mount(adapter_app);
    settle().await;
    let open = hold_next_update_reply();
    click(&root, "adapter-load").await;
    assert!(disabled(&root, "adapter-load"));
    open.send(()).expect("문 열기");
    settle().await;
    assert!(!disabled(&root, "adapter-load") && !button_off(&root, "수용"));
    let open = hold_next_update_reply();
    press(&root, "수용").await;
    assert!(disabled(&root, "adapter-load") && button_off(&root, "수용") && !button_off(&root, "기능 보기"));
    open.send(()).expect("문 열기");
    settle().await;
    assert!(!disabled(&root, "adapter-load") && !button_off(&root, "수용"));
}

/// AdapterSection 11 — 전체 보기는 [불러오기] 로만 돌고 파일 × 프로젝트 칸을 채운다.
#[wasm_bindgen_test]
async fn matrix_reads_only_on_press_and_fills_file_by_project_cells() {
    reset_update(fixture());
    let root = mount(matrix_app);
    settle().await;
    assert!(update_calls().is_empty());
    click(&root, "matrix-load").await;
    assert_eq!(update_calls(), [("adapter_matrix".to_string(), serde_json::json!([]))]);
    assert_eq!(text_of(&root, "cell-demo-.claude/settings.json"), "0");
    assert_eq!(text_of(&root, "cell-other-.claude/settings.json"), "3");
    assert_eq!(text_of(&root, "cell-demo-CLAUDE.md"), "검사 없음");
    assert_eq!(count(&root, "matrix-row-.claude/settings.json"), 1);
}

/// AdapterSection 12 — 프로젝트 하나가 실패해도 나머지 칸은 그대로 온다.
#[wasm_bindgen_test]
async fn one_failed_project_leaves_the_other_cells() {
    reset_update(fixture());
    let matrix: AdapterMatrixDocument = serde_json::from_value(serde_json::json!({
        DEMO: {"source": "/projects/framework", "files": [adapter_json()["files"][0].clone(), document_row()],
               "conf": latest_conf(serde_json::json!(["qa.platforms"]))},
        "/projects/other": {"error": {"kind": "old-generation", "message": "먼저 갱신하라.", "stderr": "", "rc": 2}}}))
        .expect("전체 보기");
    MATRIX_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(matrix)));
    let root = mount(matrix_app);
    settle().await;
    click(&root, "matrix-load").await;
    assert_eq!(text_of(&root, "cell-other-.claude/settings.json"), "오류");
    assert_eq!(find(&root, r#"[data-testid="cell-other-.claude/settings.json"] span"#).get_attribute("title").as_deref(),
               Some("먼저 갱신하라."));
    assert_eq!(text_of(&root, "cell-demo-.claude/settings.json"), "0");
}

/// 전체 보기의 [불러오기] 는 도는 동안 꺼지고, 닫기 단추는 닫으라고 알린다. 등록부를 읽지 못하면 경고 한 줄이다.
#[wasm_bindgen_test]
async fn matrix_load_stays_off_while_loading_and_close_calls_back() {
    reset_update(fixture());
    let root = mount(matrix_app);
    settle().await;
    assert!(text_of(&root, "adapter-matrix").contains("[불러오기] 를 누르면 등록 프로젝트 전부를 한 번 조회한다"));
    let open = hold_next_update_reply();
    click(&root, "matrix-load").await;
    assert!(disabled(&root, "matrix-load"));
    open.send(()).expect("문 열기");
    settle().await;
    assert!(!disabled(&root, "matrix-load"));
    MATRIX_REPLY.with(|slot| *slot.borrow_mut() = Some(Err(failure("invalid-path", "등록부가 JSON 이 아니다", ""))));
    click(&root, "matrix-load").await;
    assert_eq!(alert_text(&root).as_deref(), Some("등록부를 읽지 못했다 — 등록부가 JSON 이 아니다"));
    assert!(has(&root, "cell-demo-.claude/settings.json"));
    // 다음 읽기가 답을 받으면 알림은 걷힌다. 프로젝트 오류 칸의 안내는 표준 오류가 있으면 그것이다.
    let matrix: AdapterMatrixDocument = serde_json::from_value(serde_json::json!({
        DEMO: {"source": "/projects/framework", "files": [adapter_json()["files"][0].clone()],
               "conf": latest_conf(serde_json::json!([]))},
        "/projects/other": {"error": {"kind": "old-generation", "message": "먼저 갱신하라.", "stderr": "[중단] 소스 미해소", "rc": 2}}}))
        .expect("전체 보기");
    MATRIX_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(matrix)));
    click(&root, "matrix-load").await;
    assert!(alert_text(&root).is_none() && has(&root, "cell-demo-.claude/settings.json"));
    assert_eq!(find(&root, r#"[data-testid="cell-other-.claude/settings.json"] span"#).get_attribute("title").as_deref(),
               Some("[중단] 소스 미해소"));
    find(&root, r#"button[aria-label="전체 보기 닫기"]"#).click();
    settle().await;
    assert_eq!(CLOSED.with(Cell::get), 1);
}

fn project_list_app() -> Element {
    rsx! {
        ProjectList { projects: Vec::new(), light: Default::default(), tags: None, selected: None, list_error: None,
                      on_select: move |_| {}, on_open_matrix: move |_| CLOSED.with(|opened| opened.set(opened.get() + 1)) }
    }
}

/// 프로젝트 목록의 [전체 보기] 는 전체 보기를 열라고 알린다.
#[wasm_bindgen_test]
async fn project_list_opens_the_matrix() {
    reset_update(fixture());
    let root = mount(project_list_app);
    settle().await;
    press(&root, "전체 보기").await;
    assert_eq!(CLOSED.with(Cell::get), 1);
}

/// SettingsTab 9 — 어댑터 절 [불러오기] 가 받아 온 판정이 설정 탭 다섯 번째 목록과 갱신 탭 한 줄을 채운다. 설정 조회는 새로 없다.
#[wasm_bindgen_test]
async fn adapter_load_fills_the_fifth_list_without_new_reads() {
    reset_update(fixture());
    reset_settings(scene(demo_values()));
    let root = mount(two_projects);
    settle().await;
    press_main_tab(&root, "설정").await;
    assert!(text_of(&root, "settings-banner").ends_with("갱신하면 필요 모름"));
    click(&root, "nav-어댑터 파일").await;
    assert!(update_calls().is_empty());
    click(&root, "adapter-load").await;
    assert_eq!(update_calls(), [("adapters".to_string(), serde_json::json!([DEMO]))]);
    assert!(text_of(&root, "settings-banner").ends_with("갱신하면 필요 1"));
    assert!(settings_calls().is_empty());
    press_main_tab(&root, "갱신").await;
    assert_eq!(text_of(&root, "missing-for-latest"), "갱신하면 필요한 설정 1");
}

/// 어댑터 판정은 탭을 바꿔도 남고 프로젝트를 바꾸면 버려진다. 앞 프로젝트에서 도는 판정 읽기의 답은 새 프로젝트에 닿지 않는다.
#[wasm_bindgen_test]
async fn adapter_conf_is_dropped_on_project_switch_and_late_replies_do_not_land() {
    reset_update(fixture());
    reset_settings(scene(demo_values()));
    let root = mount(two_projects);
    settle().await;
    press_main_tab(&root, "설정").await;
    click(&root, "nav-어댑터 파일").await;
    let open = hold_next_update_reply();
    click(&root, "adapter-load").await;
    click(&root, "switch-project").await;
    let _ = open.send(());
    settle().await;
    assert!(text_of(&root, "settings-banner").ends_with("갱신하면 필요 모름"));
    press_main_tab(&root, "갱신").await;
    assert!(!has(&root, "missing-for-latest") && has(&root, "update-apply"));
}

/// 같은 프로젝트에서 수용 답을 기다리는 동안 설정 탭을 떠나도, rc 0 이면 그 프로젝트의 판정을 다시 읽는다. rc 0 이 아니면 다시
/// 읽지 않는다. 돌아온 어댑터 절에는 앞 산출이 없고 안내부터다.
#[wasm_bindgen_test]
async fn leaving_the_adapter_section_during_an_accept_still_rereads_the_project() {
    reset_update(fixture());
    reset_settings(scene(demo_values()));
    let root = mount(two_projects);
    settle().await;
    let accept_away = |reply: Answer<CommandResult>| {
        let root = root.clone();
        async move {
            ACCEPT_REPLY.with(|slot| *slot.borrow_mut() = Some(reply));
            press_main_tab(&root, "설정").await;
            click(&root, "nav-어댑터 파일").await;
            click(&root, "adapter-load").await;
            let open = hold_next_update_reply();
            press(&root, "수용").await;
            assert!(button_off(&root, "수용"));
            press_main_tab(&root, "갱신").await;
            assert!(!has(&root, "adapter-section") && has(&root, "update-apply"));
            open.send(()).expect("수용 작업은 절을 떠나도 답을 기다린다");
            settle().await;
            press_main_tab(&root, "설정").await;
            click(&root, "nav-어댑터 파일").await;
            assert!(!has(&root, "adapter-outcome"));
            assert!(text_of(&root, "adapter-section").contains("[불러오기]를 누르면 판정을 가져옵니다."));
        }
    };
    let load = ("adapters".to_string(), serde_json::json!([DEMO]));
    let accept = ("adapter_accept".to_string(), serde_json::json!([DEMO, ".claude/settings.json"]));
    accept_away(Ok(CommandResult { rc: 0, stdout: "✓ 수용".to_string(), stderr: String::new() })).await;
    assert_eq!(update_calls(), [load.clone(), accept.clone(), load.clone()]);
    accept_away(Ok(CommandResult { rc: 1, stdout: String::new(), stderr: "[중단] 수용 거부".to_string() })).await;
    assert_eq!(update_calls(), [load.clone(), accept.clone(), load.clone(), load.clone(), accept.clone()]);
    accept_away(Err(failure("timeout", "시간 초과", ""))).await;
    assert_eq!(update_calls(), [load.clone(), accept.clone(), load.clone(), load.clone(), accept.clone(), load.clone(),
                                accept.clone()]);
}

/// 수용 답을 기다리는 동안 프로젝트를 바꾸면, 답이 rc 0 일 때 수용한 앞 프로젝트의 판정을 다시 읽되 그 산출과 판정은 새 프로젝트
/// 화면(어댑터 절, 설정 탭 배너, 갱신 탭 한 줄)에 들어가지 않는다.
#[wasm_bindgen_test]
async fn an_accept_in_flight_rereads_its_project_and_lands_nothing_on_the_next() {
    reset_update(fixture());
    reset_settings(scene(demo_values()));
    let root = mount(two_projects);
    settle().await;
    press_main_tab(&root, "설정").await;
    click(&root, "nav-어댑터 파일").await;
    click(&root, "adapter-load").await;
    assert!(text_of(&root, "settings-banner").ends_with("갱신하면 필요 1"));
    let open = hold_next_update_reply();
    press(&root, "수용").await;
    click(&root, "switch-project").await;
    assert!(text_of(&root, "settings-banner").ends_with("갱신하면 필요 모름"));
    open.send(()).expect("앞 프로젝트의 수용 작업은 답을 기다린다");
    settle().await;
    assert_eq!(update_calls().last(), Some(&("adapters".to_string(), serde_json::json!([DEMO]))));
    assert_eq!(update_calls().len(), 3);
    assert!(text_of(&root, "settings-banner").ends_with("갱신하면 필요 모름"));
    click(&root, "nav-어댑터 파일").await;
    assert!(has(&root, "adapter-section") && !has(&root, "adapter-outcome"));
    press_main_tab(&root, "갱신").await;
    assert!(!has(&root, "missing-for-latest") && has(&root, "update-apply"));
}

/// 수용 뒤 다시 읽은 판정에서 앞 파일이 빠져 행·펼침의 자리가 당겨져도 행과 펼침은 파일 경로로 찾는다 — 같은 파일의 행·기능 표·
/// 차이 칸은 같은 요소로 남고 다시 읽은 글을 보인다(세 목록의 key 가 실제로 쓰인다).
#[wasm_bindgen_test]
async fn rows_and_panels_keep_their_element_when_a_reread_drops_files() {
    reset_update(fixture());
    let row_at = |path: &str| {
        let mut row = edited_row();
        row["path"] = path.into();
        row
    };
    let paths = [".a/one.json", ".b/two.json", ".c/three.json", ".d/four.json"];
    ADAPTERS_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(adapter_reply(paths.iter().map(|path| row_at(path)).collect()))));
    let root = mount(adapter_app);
    settle().await;
    click(&root, "adapter-load").await;
    let in_row = |path: &str, label: &str| -> web_sys::HtmlElement {
        let buttons = by_testid(&root, &format!("adapter-{path}")).query_selector_all("button").expect("단추");
        (0..buttons.length()).map(|index| buttons.item(index).expect("단추").unchecked_into::<web_sys::HtmlElement>())
            .find(|button| button.text_content().as_deref() == Some(label)).expect(label)
    };
    for (path, label) in [(".a/one.json", "기능 보기"), (".b/two.json", "차이"), (".c/three.json", "기능 보기"), (".d/four.json", "차이")] {
        in_row(path, label).click();
        settle().await;
    }
    let row_c = by_testid(&root, "adapter-.c/three.json");
    let features_c = by_testid(&root, "features-.c/three.json");
    let diff_d = by_testid(&root, "diff-.d/four.json");
    let mut accepted = row_at(".c/three.json");
    accepted["status"] = "in-sync".into();
    accepted["features"] = serde_json::json!([{"name": "statusLine", "project": 3, "latest": 3, "verdict": "same"}]);
    accepted["distance"] = 0.into();
    let mut changed = row_at(".d/four.json");
    changed["diff_vs_latest"] = "".into();
    ADAPTERS_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(adapter_reply(vec![accepted, changed]))));
    in_row(".c/three.json", "수용").click();
    settle().await;
    assert!(!has(&root, "adapter-.a/one.json") && !has(&root, "diff-.b/two.json") && has(&root, "adapter-.c/three.json"));
    assert!(by_testid(&root, "adapter-.c/three.json").is_same_node(Some(&row_c)), "행 요소가 바뀌었다");
    assert!(by_testid(&root, "features-.c/three.json").is_same_node(Some(&features_c)), "기능 표 요소가 바뀌었다");
    assert!(by_testid(&root, "diff-.d/four.json").is_same_node(Some(&diff_d)), "차이 칸 요소가 바뀌었다");
    assert!(text_of(&root, "adapter-.c/three.json").contains("최신과 0개 다름"));
    assert_eq!(text_of(&root, "features-.c/three.json"), "▸ statusLine3 → 3같음");
    assert!(text_of(&root, "diff-.d/four.json").contains("현재 ↔ 최신차이 없음"));
}

/// 전체 보기의 첫 읽기가 실패하면 안내 줄 대신 경고만 선다.
#[wasm_bindgen_test]
async fn matrix_failure_replaces_the_guide_line() {
    reset_update(fixture());
    MATRIX_REPLY.with(|slot| *slot.borrow_mut() = Some(Err(failure("invalid-path", "등록부가 JSON 이 아니다", ""))));
    let root = mount(matrix_app);
    settle().await;
    assert!(text_of(&root, "adapter-matrix").contains("[불러오기] 를 누르면"));
    click(&root, "matrix-load").await;
    assert_eq!(alert_text(&root).as_deref(), Some("등록부를 읽지 못했다 — 등록부가 JSON 이 아니다"));
    assert!(!text_of(&root, "adapter-matrix").contains("[불러오기] 를 누르면"));
}

/// 앞 호출이 결과를 남긴 뒤 다음 호출이 뒤쪽 오류면 알림만 서고 마지막 결과(rc·출력)는 남는다(F-006).
#[wasm_bindgen_test]
async fn later_bridge_failure_keeps_the_last_update_result() {
    reset_update(fixture());
    let root = mount(update_app);
    settle().await;
    click(&root, "update-preview").await;
    assert_eq!(text_of(&root, "update-output"), DRY_RUN);
    PREVIEW_REPLY.with(|slot| *slot.borrow_mut() = Some(Err(failure("timeout", "시간 초과", ""))));
    click(&root, "update-preview").await;
    assert_eq!(alert_text(&root).as_deref(), Some("갱신 호출이 실패했다 — 시간 초과"));
    assert_eq!(text_of(&root, "update-rc"), "rc 0");
    assert_eq!(text_of(&root, "update-output"), DRY_RUN);
}

/// 판정을 읽은 뒤 다음 [불러오기] 가 뒤쪽 오류면 알림만 서고 마지막 판정(소스·행)은 남는다. 표준 오류가 빈 오류의 알림에는
/// 표준 오류 칸이 서지 않는다(F-006).
#[wasm_bindgen_test]
async fn later_load_failure_keeps_the_last_adapter_reading() {
    reset_update(fixture());
    let root = mount(adapter_app);
    settle().await;
    click(&root, "adapter-load").await;
    assert!(has(&root, "adapter-.claude/settings.json"));
    ADAPTERS_REPLY.with(|slot| *slot.borrow_mut() = Some(Err(failure("timeout", "시간 초과", ""))));
    click(&root, "adapter-load").await;
    assert_eq!(alert_text(&root).as_deref(), Some("어댑터 판정을 읽지 못했습니다. 시간 초과"));
    let alert = find(&root, r#"[role="alert"]"#);
    assert!(alert.query_selector("span").expect("선택자").is_none(), "빈 표준 오류 칸이 섰다");
    assert!(has(&root, "adapter-.claude/settings.json") && text_of(&root, "adapter-section").contains("소스 /projects/framework"));
}
