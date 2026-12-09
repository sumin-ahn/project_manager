//! 브라우저 시험 (wasm, 화면 없는 Firefox) — 탭 단추에 mousedown, 행 동작 단추에 click 을 보내 바뀐 그림과 부른 명령을 본다.
//! 시험마다 새 자리에 앱을 하나 띄운다. 뒤쪽 `run` 은 가짜(부른 인자를 적고 정해 둔 결과를 돌려줌)다.
#![cfg(target_arch = "wasm32")]

use dioxus::prelude::*;
use futures::channel::oneshot;
use pm_manager_model::{BridgeError, CommandResult, StatusDocument};
use pm_manager_ui::{MainTabs, Outcome, ProjectRun, ProjectRunProvider, Runner, SlotRowActions, SlotTableAllocate,
                    StatusTab, TaskRowActions, TaskTabs};
use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use wasm_bindgen::JsCast;
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

/// 누른 뒤 그림이 바뀌기를 기다리는 시간 (밀리초).
const SETTLE_MS: u32 = 50;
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
    rsx! {
        MainTabs { light: None, heavy: None, remote: None, run: None,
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
