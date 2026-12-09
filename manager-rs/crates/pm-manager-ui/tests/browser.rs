//! 브라우저 시험 (wasm, 화면 없는 Firefox) — 탭 단추에 mousedown, 행 동작 단추에 click 을 보내 바뀐 그림과 부른 명령을 본다.
//! 시험마다 새 자리에 앱을 하나 띄운다. 뒤쪽 `run` 은 가짜(부른 인자를 적고 정해 둔 결과를 돌려줌)다.
#![cfg(target_arch = "wasm32")]

use dioxus::prelude::*;
use futures::channel::oneshot;
use pm_manager_model::{BridgeError, CommandResult, Entry, StatusDocument, VerifyEffective, VerifySource};
use pm_manager_ui::{ConfigTab, MainTabs, Outcome, ProjectRun, ProjectRunProvider, Runner, SlotRowActions,
                    SlotTableAllocate, StatusTab, TaskRowActions, TaskTabs};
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
    let entry = Some(Entry { status: Some(document), ..Default::default() });
    rsx! {
        button { r#type: "button", "data-testid": "switch-project", onclick: move |_| path.set("/projects/other".to_string()),
                 "다른 프로젝트" }
        MainTabs { light: entry.clone(), heavy: entry, remote: None, run: Some(run), on_open_update: move |_| {} }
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
