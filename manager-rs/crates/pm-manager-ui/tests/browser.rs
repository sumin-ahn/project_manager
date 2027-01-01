//! 브라우저 시험 (wasm, 화면 없는 Firefox) — 탭 단추에 mousedown, 행 동작 단추에 click 을 보내 바뀐 그림과 부른 명령을 본다.
//! 시험마다 새 자리에 앱을 하나 띄운다. 뒤쪽 `run` 은 가짜(부른 인자를 적고 정해 둔 결과를 돌려줌)다.
#![cfg(target_arch = "wasm32")]

use dioxus::prelude::*;
use futures::channel::oneshot;
use pm_manager_model::{folder_name, AdapterMatrixDocument, AdapterResponse, ApplyDefaults, ApplyFailure, ApplyResult, ApplyStep,
                       BridgeError, Call, CommandResult, ConfKeysDocument, ConfSaveResult, ConfSection, ConfValues,
                       ConfValuesDocument, DelegateModelsDocument, Edits, Entry, Project, ProjectsResponse, Preview, SessionRow, SessionState,
                       SessionWork, SessionsDocument, SessionsEntry, SettingsEntry, StatusDocument, TicketDocument, TicketRow, TicketsDocument, UpdateCheckDocument, VerifyEffective, VerifySource};
use pm_manager_ui::{AdapterMatrix, AdapterSection, AppBridge, AppCalls, AppView, ConfigTab, MainTabs, NewProjectDialog, Outcome,
                    ProjectList, ProjectRun, ProjectRunProvider, QuestionMode, Runner, HomeBridge, HomeCalls, SettingsBridge, SettingsCalls, SettingsTab,
                    SlotRowActions, SlotTableAllocate, StatusTab, Subscription, TaskRowActions, TaskTabs, UpdateBridge, UpdateCalls,
                    UpdateTab};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use wasm_bindgen::JsCast;
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

/// 누른 뒤 그림이 바뀌기를 기다리는 시간 (밀리초). Dioxus 웹은 사건 처리·그리기·효과·가짜 뒤쪽 답을 모두 마이크로태스크로
/// 돌리므로 타이머 한 번이면 그림이 끝나 있다. 시험 실행기의 전체 상한(`WASM_BINDGEN_TEST_TIMEOUT` 기본 20초, 개발 도구는 이
/// 변수를 120초로 넘긴다) 안에 시험 전부가 들어가도록 짧게 둔다.
const SETTLE_MS: u32 = 10;
const DEMO: &str = "/projects/demo";
/// todo 나이를 재는 시각 — 2026-09-18T00:00:00Z (밀리초).
const NOW_MS: f64 = 1_789_689_600_000.0;

fn fixture() -> StatusDocument {
    serde_json::from_str(include_str!("../../pm-manager-model/tests/fixtures/status.sample.json"))
        .expect("시험 자료 status.sample.json")
}

thread_local! {
    static CALLS: RefCell<Vec<(String, Vec<String>)>> = const { RefCell::new(Vec::new()) };
    static CHANGED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static REPLY: RefCell<Option<Outcome>> = const { RefCell::new(None) };
    static GATE: RefCell<Option<oneshot::Receiver<()>>> = const { RefCell::new(None) };
}

fn sample_sessions() -> SessionsDocument {
    serde_json::from_str(include_str!("../../pm-manager-model/tests/fixtures/session-list.sample.json")).expect("시험 자료 session-list.sample.json")
}

thread_local! {
    static SESSION_READS: Cell<usize> = const { Cell::new(0) };
    /// 읽을 때마다 앞의 것부터 답한다. 마지막 것은 남는다.
    static SESSION_LISTS: RefCell<Vec<Result<SessionsDocument, BridgeError>>> = const { RefCell::new(Vec::new()) };
    /// 다음 읽기의 답이 기다릴 문.
    static LIST_GATE: RefCell<Option<oneshot::Receiver<()>>> = const { RefCell::new(None) };
    /// 미리보기를 부른 명령.
    static PREVIEWED: RefCell<Vec<Vec<String>>> = const { RefCell::new(Vec::new()) };
    static FIX_REPLY: RefCell<Option<Result<Preview, BridgeError>>> = const { RefCell::new(None) };
    static COPIED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static COPY_WORKS: Cell<bool> = const { Cell::new(true) };
}

fn sample_tickets() -> TicketsDocument {
    serde_json::from_str(include_str!("../../pm-manager-model/tests/fixtures/ticket-list.sample.json")).expect("시험 자료 ticket-list.sample.json")
}

/// 그 번호의 상세. 관계와 본문은 T-0421 것만 있다.
fn sample_ticket(id: &str, links: bool) -> TicketDocument {
    let mut document: TicketDocument =
        serde_json::from_str(include_str!("../../pm-manager-model/tests/fixtures/ticket.sample.json")).expect("시험 자료 ticket.sample.json");
    if !links {
        (document.links_to, document.links_from) = (None, None);
    }
    if id != document.row.id {
        (document.waits_for, document.waited_by, document.taken_by, document.cluster_members) = Default::default();
    }
    document.row = TICKETS.with(|list| list.borrow().clone()).expect("목록").tickets.into_iter().find(|row| row.id == id).expect(id);
    document
}

thread_local! {
    static TICKETS: RefCell<Result<TicketsDocument, BridgeError>> = const { RefCell::new(Ok(TicketsDocument { tickets: Vec::new() })) };
    /// 읽을 때마다 끝난 것까지였는가.
    static TICKET_READS: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) };
    static TICKET_GATE: RefCell<Option<oneshot::Receiver<()>>> = const { RefCell::new(None) };
    /// 상세를 읽은 번호와 적은 곳까지였는가.
    static SHOWN: RefCell<Vec<(String, bool)>> = const { RefCell::new(Vec::new()) };
    static SHOW_GATE: RefCell<Option<oneshot::Receiver<()>>> = const { RefCell::new(None) };
    static SHOW_ERROR: RefCell<Option<BridgeError>> = const { RefCell::new(None) };
    static PREVIEW_GATE: RefCell<Option<oneshot::Receiver<()>>> = const { RefCell::new(None) };
}

/// 문이 있으면 열린 뒤의 답.
async fn after<T>(gate: Option<oneshot::Receiver<()>>, reply: T) -> T {
    if let Some(gate) = gate {
        gate.await.expect("시험이 문을 연다");
    }
    reply
}

/// 고른 프로젝트를 읽는 가짜 자리.
fn fake_home() -> HomeBridge {
    HomeBridge::new(HomeCalls {
        sessions: Box::new(|_| {
            SESSION_READS.with(|reads| reads.set(reads.get() + 1));
            let reply = SESSION_LISTS.with(|lists| {
                let mut lists = lists.borrow_mut();
                if lists.len() > 1 { lists.remove(0) } else { lists[0].clone() }
            });
            let gate = LIST_GATE.with(|gate| gate.borrow_mut().take());
            Box::pin(after(gate, reply))
        }),
        tickets: Box::new(|_, ended| {
            TICKET_READS.with(|reads| reads.borrow_mut().push(ended));
            let reply = TICKETS.with(|list| list.borrow().clone()).map(|mut document| {
                document.tickets.retain(|row| ended || !["done", "discarded"].contains(&row.status.as_str()));
                document
            });
            let gate = TICKET_GATE.with(|gate| gate.borrow_mut().take());
            Box::pin(after(gate, reply))
        }),
        ticket: Box::new(|_, id, links| {
            SHOWN.with(|asked| asked.borrow_mut().push((id.clone(), links)));
            let gate = SHOW_GATE.with(|gate| gate.borrow_mut().take());
            Box::pin(after(gate, SHOW_ERROR.with(|error| error.borrow().clone()).map_or_else(|| Ok(sample_ticket(&id, links)), Err)))
        }),
        preview: Box::new(|_, argv| {
            PREVIEWED.with(|asked| asked.borrow_mut().push(argv));
            let reply = FIX_REPLY.with(|slot| slot.borrow().clone()).expect("시험이 미리보기 답을 정한다");
            let gate = PREVIEW_GATE.with(|gate| gate.borrow_mut().take());
            Box::pin(after(gate, reply))
        }),
        copy: Box::new(|text| {
            COPIED.with(|copied| copied.borrow_mut().push(text));
            let works = COPY_WORKS.with(Cell::get);
            Box::pin(async move { works })
        }),
    })
}

fn ok(stdout: &str) -> Outcome {
    Ok(CommandResult { rc: 0, stdout: stdout.to_string(), stderr: String::new() })
}

/// 시험 하나의 준비 — 가짜 뒤쪽이 돌려줄 결과를 정하고 부른 기록을 비운다.
fn reset(reply: Outcome) {
    CALLS.with(|calls| calls.borrow_mut().clear());
    CHANGED.with(|changed| changed.borrow_mut().clear());
    REPLY.with(|slot| *slot.borrow_mut() = Some(reply));
    SESSION_READS.with(|reads| reads.set(0));
    SESSION_LISTS.with(|lists| *lists.borrow_mut() = vec![Ok(sample_sessions())]);
    PREVIEWED.with(|asked| asked.borrow_mut().clear());
    TICKETS.with(|list| *list.borrow_mut() = Ok(sample_tickets()));
    TICKET_READS.with(|reads| reads.borrow_mut().clear());
    SHOWN.with(|asked| asked.borrow_mut().clear());
    SHOW_ERROR.with(|error| *error.borrow_mut() = None);
    COPIED.with(|copied| copied.borrow_mut().clear());
    COPY_WORKS.with(|works| works.set(true));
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
    ProjectRun { runner, path: DEMO.to_string(), status: Some(document), on_changed, now: NOW_MS, home: use_hook(fake_home), visible: true }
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
    rsx! { ProjectRunProvider { run: Some(run), TaskTabs { tasks: document.tasks, slots: document.slots, remote: None, sessions: SessionsEntry::default() } } }
}

fn fixture_tabs() -> Element { task_tabs(fixture()) }
fn linked_tabs() -> Element { task_tabs(held_by_live(1)) }
fn many_tabs() -> Element { task_tabs(held_by_live(2)) }

/// 갱신 탭을 연 횟수(`on_open_update`).
static UPDATE_OPENED: AtomicUsize = AtomicUsize::new(0);

fn main_tabs() -> Element {
    let settings_bridge = use_hook(fake_settings_bridge);
    let update_bridge = use_hook(fake_update_bridge);
    rsx! {
        MainTabs { light: None, heavy: None, remote: None, run: None, settings: None, settings_bridge,
                   on_reload_settings: move |_| {}, check: None, update_bridge, on_applied: move |_| {},
                   on_open_update: move |_| { UPDATE_OPENED.fetch_add(1, Ordering::SeqCst); }, start_asking: false }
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

/// `pm config <parts…>` 한 번.
fn one_call(parts: &[&str]) -> Vec<(String, Vec<String>)> {
    vec![config_call(parts)]
}

fn config_call(parts: &[&str]) -> (String, Vec<String>) {
    (DEMO.to_string(), strings(&[&["config"], parts].concat()))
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

/// 갱신 탭을 누르면 고르고 `on_open_update` 를 한 번 부른다(이미 고른 탭을 다시 누르면 부르지 않는다).
#[wasm_bindgen_test]
async fn opening_update_tab_selects_it_and_asks_for_a_check_once() {
    UPDATE_OPENED.store(0, Ordering::SeqCst);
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
    assert_eq!(update.get_attribute("aria-selected").as_deref(), Some("true"));
    assert_eq!(update.get_attribute("data-state").as_deref(), Some("active"));
    assert_eq!(UPDATE_OPENED.load(Ordering::SeqCst), 1);
    update.dispatch_event(&web_sys::MouseEvent::new_with_mouse_event_init_dict("mousedown", &init).expect("사건"))
        .expect("보내기");
    settle().await;
    assert_eq!(UPDATE_OPENED.load(Ordering::SeqCst), 1);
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
    // 강제 닫기 명령에는 승인 값이 붙지 않는다 — 대화에 `--user-ack` 값 줄이 없다(React 와 다른 점 5).
    assert!(has(&root, "confirm-dialog") && !has(&root, "confirm-value"), "{}", root.inner_html());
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
    assert_eq!(calls()[1], config_call(&["repo", "protected", "app"]));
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
    assert_eq!(calls()[1], config_call(&["task", "reopen", "t1"]));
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
    reset(Err(BridgeError { kind: "not-allowed".to_string(), message: "화면이 부르는 pm config 명령이 아니다".to_string(),
                            stderr: String::new(), rc: Some(2) }));
    let root = mount(config_tab);
    settle().await;
    click(&root, "slot-prune").await;
    assert!(text_of(&root, "command-error").contains("화면이 부르는 pm config 명령이 아니다"));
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
    assert_eq!(calls()[1], config_call(&["verify", "work/app_1", "inherit"]));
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
    let run = ProjectRun { runner, path: path(), status: Some(document.clone()), on_changed, now: NOW_MS, home: use_hook(fake_home),
                           visible: true };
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
                   check: None, update_bridge,
                   on_applied: move |path: String| APPLIED.with(|applied| applied.borrow_mut().push(path)),
                   on_open_update: move |_| {}, start_asking: false }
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
        config_call(&["repo", "protected", "app", "main,dev"]),
        config_call(&["repo", "add", "lib", "--git", "/tmp/lib.git"]),
        config_call(&["add-harness", "codex"]),
        config_call(&["task", "new", "t9"]),
        config_call(&["task", "reopen", "t9"]),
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
    serde_json::from_str(include_str!("../../pm-manager-model/tests/fixtures/conf-keys.sample.json"))
        .expect("시험 자료 conf-keys.sample.json")
}

fn conf_values(pairs: &[(&str, &str)]) -> ConfValues {
    ConfValues::new(pairs.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect())
}

/// `SettingsTab.test.tsx` 의 VALUES.
fn demo_values() -> ConfValues {
    conf_values(&[("qa.live.cmd", "python3"), ("ctx.checkpoint_at_pct", "75"), ("delegate_enabled", "true"),
                  ("nope.nope", "1"), ("upstream.path", "/projects/framework"), ("delegate.developer.harness", "claude")])
}

/// `SettingsTab.test.tsx` 의 CONF (+ 엔진이 늘 싣는 압축 한도 기록).
fn demo_conf() -> ConfSection {
    serde_json::from_value(serde_json::json!({
        "ctx_budget": {"claude": {"status": "error", "reason": "claude 기록 없음"}},
        "missing_required": ["qa.live.cmd"],
        "unknown": ["delegate_enabled", "nope.nope"],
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
                          on_adapter_conf: no_adapter_conf, start_asking: false,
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
    start.after_reload = Some(conf_values(&[("qa.live.cmd", "python3"), ("ctx.checkpoint_at_pct", "77")]));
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
    reset_settings(scene(conf_values(&[("qa.live.cmd", "python3"), ("delegate.developer.harness", "opencode"),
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
    reset_settings(scene(conf_values(&[("qa.live.cmd", "python3"), ("delegate.developer.harness", "opencode"),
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
    assert!(focused("question-answer"), "누르지 않고 바로 적는다");
    change(&root, r#"input[aria-label="project.name 값"]"#, "새 이름", "input").await;
    enter(&root, r#"input[aria-label="project.name 값"]"#).await;
    let asked = ask_to_the_end(&root).await;
    assert_eq!(asked.first().map(String::as_str), Some("project.tagline"));
    // QuestionMode 7 — 원본 위치는 묻지 않는다(엔진이 적던 키 `upstream.rev`·`upstream.seen_rev` 는 키 표에 없다).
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
        "missing_required": ["qa.live.cmd"],
        "unknown": ["delegate_enabled", "nope.nope"],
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
                                 pm_manager_model::EXTRA_GROUP, pm_manager_model::ADAPTER_NAV]));
    assert_eq!(text_of(&root, "nav-marks-runtime"), "1");
    assert_eq!(text_of(&root, &format!("nav-marks-{}", pm_manager_model::EXTRA_GROUP)), "2");
    assert!(!has(&root, "nav-marks-ctx") && has(&root, "nav-ctx"));
    assert!(has(&root, "group-runtime") && has(&root, "conf-qa.live.cmd"));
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
    assert!(has(&root, "conf-qa.live.cmd"));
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
        applied: strings(&[".opencode/agents/pm.md 다시 그림"]) })));
    click(&root, "nav-runtime").await;
    change(&root, r#"input[aria-label="qa.live.cmd"]"#, "python3.12", "input").await;
    click(&root, "save").await;
    assert_eq!(count(&root, "settings-command"), 1);
    assert_eq!(text_of(&root, "settings-command"), "반영:\n.opencode/agents/pm.md 다시 그림");
    assert!(!has(&root, "settings-note"));
    SAVE_REPLY.with(|slot| *slot.borrow_mut() = Some(Ok(ConfSaveResult { applied: Vec::new() })));
    change(&root, r#"input[aria-label="qa.live.cmd"]"#, "python3.13", "input").await;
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
    assert!(engine_units > 0);
    assert_eq!(units, engine_units);
}

/// 물려주는 줄을 고치면 저장하기 전에도 비어 있는 모듈 줄의 글이 바뀐다. [권장값으로 모두 채우기] 는 모듈의 키를 보내지 않는다.
#[wasm_bindgen_test]
async fn module_rows_follow_unsaved_edits_and_stay_out_of_the_fill() {
    reset_settings(scene(demo_values()));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-delegate").await;
    assert!(text_of(&root, "unit-delegate.developer.order").contains("구현(보통) 값을 씀: claude"));
    change(&root, r#"input[aria-label="delegate.developer.model"]"#, "opus", "input").await;
    assert!(text_of(&root, "unit-delegate.developer.order").contains("구현(보통) 값을 씀: claude, opus"));
    assert!(settings_calls().is_empty());
    press(&root, "되돌리기").await;
    press(&root, "질문형으로").await;
    click(&root, "fill-recommended").await;
    let calls = settings_calls();
    let sent = calls[0].1[1].as_object().expect("보낸 값");
    assert!(calls.len() == 1 && sent.contains_key("delegate.developer.hard.harness"), "{calls:?}");
    assert!(!sent.keys().any(|key| key.contains(".order.") || key.contains(".coupon.")), "{sent:?}");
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

// ── 세트 끄기 (SettingsTab 34) ─────────────────────────────────────────────

/// SettingsTab 34 — 세트를 끄면 적혀 있던 줄만 함께 지운다(없던 생각 깊이 줄은 건드리지 않는다).
#[wasm_bindgen_test]
async fn turning_a_unit_off_deletes_only_present_lines() {
    reset_settings(scene(demo_with(&[("delegate.architect.harness", "claude"), ("delegate.architect.model", "model-a")])));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-delegate").await;
    assert_eq!(all(&by_testid(&root, "unit-delegate.architect"), r#"input[type="checkbox"]"#).len(), 1);
    toggle(&root, "delegate.architect").await;
    click(&root, "save").await;
    let calls = settings_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(serde_json::to_string(&calls[0].1).expect("글"),
               format!(r#"["{DEMO}",{{"delegate.architect.harness":null,"delegate.architect.model":null}}]"#));
}

// ── 접기와 원본 위치 (SettingsTab 40·41·44) ──────────────────────────────────

/// SettingsTab 40·41 — 설정 안 함 항목은 절 끝 한 줄로 접히고 값이 있는 세트는 그대로다. 보기를 켜면 접혔던 행이 나오고
/// 다른 절로 옮겨도 켠 채다. 접혔던 행이 앞에 끼어도 칸은 제 키의 행에 남는다(초점을 둔 칸이 다른 키로 넘어가지 않는다).
#[wasm_bindgen_test]
async fn unset_rows_fold_into_one_line_until_shown() {
    // 접혔던 행이 값 있는 두 행 사이에 끼도록 project 절(이름·한 줄 소개·날짜 차례)에서 본다 — Rust 키 표의 runtime 절에는 값 있는
    // 행 앞에 올 실명 키가 없다(runtime.py 가 빠졌다, T-1158).
    reset_settings(scene(demo_with(&[("project.name", "demo"), ("project.date", "2026-12-16")])));
    let root = mount(settings_app);
    settle().await;
    click(&root, "nav-project").await;
    assert!(has(&root, "conf-project.name") && has(&root, "conf-project.date") && !has(&root, "conf-project.tagline"));
    assert_eq!(text_of(&root, "folded-project"), "설정 안 함 1개 숨김");
    let date = r#"input[aria-label="project.date"]"#;
    find(&root, date).focus().expect("초점");
    click(&root, "show-unset").await;
    assert!(has(&root, "conf-project.tagline") && !has(&root, "folded-project"));
    let active = web_sys::window().expect("창").document().expect("문서").active_element().expect("초점 요소");
    assert_eq!(active.get_attribute("aria-label").as_deref(), Some("project.date"), "{}", root.inner_html());
    assert_eq!(value_of(&root, date), "2026-12-16");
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
                                    &registry_description("delegate.<role>[.hard].{harness,model,reasoning}"));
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

/// QuestionMode 5·6 — 묻는 행을 차례대로 끝까지 하나씩 묻는다. 바뀐 답이 없으면 저장을 부르지 않고, 있으면 한 번 부른다.
#[wasm_bindgen_test]
async fn question_mode_asks_every_row_and_saves_only_changes() {
    let rows = asked_rows();
    let every: Vec<String> = rows.iter().map(|row| row.key.clone()).collect();
    let filled: Vec<(String, String)> =
        rows.iter().filter_map(|row| row.recommended.clone().map(|value| (row.key.clone(), value))).collect();
    for (values, saves) in [(ConfValues::new(filled), 0), (conf_values(&[]), 1)] {
        reset_settings(scene(values));
        let root = mount(settings_app);
        settle().await;
        press(&root, "질문형으로").await;
        assert_eq!(ask_to_the_end(&root).await, every);
        assert_eq!(settings_calls().len(), saves);
    }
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
                   check: None, update_bridge, on_applied: move |_| {}, on_open_update: move |_| {}, start_asking: false,
                   on_reload_settings: move |path: String| {
                       RELOADED.with(|reloaded| reloaded.borrow_mut().push(path));
                       if let Some(values) = SCENE.with(|slot| slot.borrow().as_ref().and_then(|scene| scene.after_reload.clone())) {
                           settings.set(Some(settings_entry(values)));
                       }
                   } }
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
                          on_adapter_conf: no_adapter_conf, start_asking: false }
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
    change(&root, r#"input[aria-label="qa.live.cmd"]"#, "python3.12", "input").await;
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
const DRY_RUN: &str = "[pm update] 위임 기본값이 허용으로 바뀝니다 — 위임을 원치 않으면 local.conf 에 …\n  [update] .project_manager/tools/engine_rev.py\n[dry-run] 1 파일 변경 예정 (적용 안 함).\n→ 어댑터 config drift(보고 전용) .claude/settings.json — 채택자 133줄 ↔ template 133줄\n⚠️  인스턴스 소유 템플릿 변경 — 해결 방법: pm config sync-adapter-config --accept";

fn adapter_json() -> serde_json::Value {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../pm-manager-model/tests/fixtures/status.sample.json")).expect("시험 자료");
    fixture["adapters"].clone()
}

/// 어댑터 절 응답의 판정 — 시험 자료의 판정 절에 "갱신하면 필요" 목록만 바꾼다.
fn latest_conf(missing: serde_json::Value) -> serde_json::Value {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../pm-manager-model/tests/fixtures/status.sample.json")).expect("시험 자료");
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
    serde_json::from_value(serde_json::json!({"source": "pm v2.0.0", "files": files,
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
        DEMO: {"source": "pm v2.0.0", "files": [adapter_json()["files"][0].clone(), document_row()],
               "conf": latest_conf(serde_json::json!(["qa.platforms"]))},
        "/projects/other": {"source": "pm v2.0.0", "files": [edited_row(), document_row()],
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

/// 갱신 탭 하나 — 실행 값 자리 안에서 띄운다. 적용 뒤 다시 읽기는 경로를 적는다.
fn update_app() -> Element {
    let document = use_hook(|| UPDATE_DOCUMENT.with(|slot| slot.borrow().clone()).expect("시험 준비(reset_update)가 문서를 정한다"));
    let bridge = use_hook(fake_update_bridge);
    let run = use_fake_run(document.clone());
    let light = Some(Entry { status: Some(document), ..Default::default() });
    rsx! {
        ProjectRunProvider { run: Some(run),
            UpdateTab { light, check: None, adapter_conf: None, bridge,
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
                                     "⚠️  인스턴스 소유 템플릿 변경 — 해결 방법: pm config sync-adapter-config --accept"]);
    assert_eq!(text_of(&root, "update-rc"), "rc 0");
    assert!(by_testid(&root, "update-rc").class_name().contains("text-slate-600"));
    assert!(!by_testid(&root, "update-rc").class_name().contains("text-red-600"));
    assert!(applied().is_empty());
}

/// 갱신 호출이 시간 상한에 걸리면 실패 글 아래에 끊기 전까지 받은 출력이 보인다(T-1158 P-7). 다른 종류의 실패에는 그 칸이 없다.
#[wasm_bindgen_test]
async fn a_timed_out_update_shows_the_output_received_before_the_cut() {
    reset_update(fixture());
    PREVIEW_REPLY.with(|slot| *slot.borrow_mut() = Some(Err(BridgeError {
        kind: "timeout".to_string(), message: "900초 안에 응답이 없다: pm update --dry-run".to_string(),
        stderr: "실행 파일 받기: https://e.invalid/pm\n".to_string(), rc: None })));
    let root = mount(update_app);
    settle().await;
    click(&root, "update-preview").await;
    assert_eq!(alert_text(&root).as_deref(), Some("갱신 호출이 실패했다 — 900초 안에 응답이 없다: pm update --dry-run"));
    assert!(text_of(&root, "received-output").contains("실행 파일 받기: https://e.invalid/pm"), "{}", root.inner_html());
    PREVIEW_REPLY.with(|slot| *slot.borrow_mut() = Some(Err(failure("engine", "글", "표준 오류"))));
    click(&root, "update-preview").await;
    assert!(!has(&root, "received-output"), "{}", root.inner_html());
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
    assert!(text_of(&root, "adapter-section").contains("소스 pm v2.0.0"));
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
        DEMO: {"source": "pm v2.0.0", "files": [adapter_json()["files"][0].clone(), document_row()],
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
        DEMO: {"source": "pm v2.0.0", "files": [adapter_json()["files"][0].clone()],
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
        ProjectList { projects: Vec::new(), light: Default::default(), check: Default::default(), selected: None, list_error: None,
                      on_select: move |_| {}, on_open_matrix: move |_| CLOSED.with(|opened| opened.set(opened.get() + 1)),
                      on_new: move |_| {}, on_add: move |_| {}, on_remove: move |_| {} }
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
    assert!(has(&root, "adapter-.claude/settings.json") && text_of(&root, "adapter-section").contains("소스 pm v2.0.0"));
}

// ── App 과 새 프로젝트 대화 (T-1112, `App.test.tsx`·`NewProjectDialog.test.tsx`·`api.test.tsx`) ─────────────────
//
// `AppView` 는 띄울 때마다 새 가짜 묶음(`FakeApp`)을 받는다. 시험 장치(`mount`)는 띄운 화면을 내리지 않으므로, 새 가짜를 만들면
// 앞 가짜는 죽은 것이 되어 그 호출·기다림은 영원히 끝나지 않는다(앞 시험의 앱이 뒤 시험의 기록을 더럽히지 않는다). 주기
// 조회의 기다림은 시험이 `tick` 으로 한 번씩 풀고, 서버 알림·창 보임은 가짜가 쥔 듣는 함수를 시험이 직접 부른다.

const FRESH: &str = "/projects/fresh";
const OTHER: &str = "/projects/other";
const NEW_DEST: &str = "/projects/new-thing";

/// 가짜 현황 답 — (경로, 보드 포함, 원격 대조, 같은 꼴의 앞선 호출 수).
type StatusAnswer = Rc<dyn Fn(&str, bool, bool, usize) -> Answer<StatusDocument>>;
/// 가짜 새 판 확인 답 — 경로마다.
type CheckAnswer = Rc<dyn Fn(&str) -> Answer<UpdateCheckDocument>>;

/// 엔진 `update --check --json` 꼴의 답(`same`·`newer`·`older` 는 최신 v2.1.0).
fn check_document(state: &str) -> UpdateCheckDocument {
    let no_release = state == "no-release";
    serde_json::from_value(serde_json::json!({"schema": 1, "state": state, "release": if no_release { "" } else { "file:///rel" },
        "current": {"version": "v2.0.0", "commit": "0".repeat(40)},
        "latest": if no_release { serde_json::Value::Null } else { serde_json::json!({"version": "v2.1.0", "commit": "1".repeat(40)}) }}))
        .expect("확인 문서")
}

thread_local! {
    static APP_GENERATION: Cell<usize> = const { Cell::new(0) };
    static NEXT_APP: RefCell<Option<Rc<FakeApp>>> = const { RefCell::new(None) };
}

fn bridge_error(kind: &str, message: &str, rc: Option<i64>) -> BridgeError {
    BridgeError { kind: kind.to_string(), message: message.to_string(), stderr: String::new(), rc }
}

fn listed(paths: &[&str]) -> Vec<Project> {
    paths.iter().map(|path| Project { path: path.to_string(), name: folder_name(path) }).collect()
}

fn step(name: &str, rc: i64, stdout: &str, stderr: &str) -> ApplyStep {
    ApplyStep { name: name.to_string(), rc, stdout: stdout.to_string(), stderr: stderr.to_string() }
}

/// 실측한 세 단계 로그 (`NewProjectDialog.test.tsx` 의 STEPS).
fn three_steps(dest: &str) -> Vec<ApplyStep> {
    vec![step("import", 0, "✓ 116 파일 복사 · 16 파일 placeholder 치환\n", ""),
         step("init", 0, "─ init 완료 — 이 clone setup 끝 (repo new-thing) ─\n", ""),
         step("register", 0, &format!("등록부에 추가: {dest}"), "")]
}

fn refused_step() -> ApplyStep {
    step("import", 1, "", &format!("오류: --new 대상이 비어있지 않습니다: {NEW_DEST}. 기존 파일이 있는 디렉토리에는 \
                                     비파괴 백업이 되는 --into 를 사용하세요."))
}

fn forever<T: 'static>() -> futures::future::LocalBoxFuture<'static, T> {
    Box::pin(futures::future::pending())
}

/// 시험 하나의 가짜 바깥 — 답과 기록, 문(답을 붙잡아 두는 자리), 듣는 함수, 주기 조회의 기다림.
struct FakeApp {
    generation: usize,
    log: RefCell<Vec<(String, serde_json::Value)>>,
    registered: RefCell<Vec<Project>>,
    list_failures: Cell<usize>,
    add_answer: RefCell<Option<Answer<Vec<Project>>>>,
    remove_answer: RefCell<Option<Answer<Vec<Project>>>>,
    status: RefCell<StatusAnswer>,
    sessions: RefCell<Answer<SessionsDocument>>,
    tickets: RefCell<Answer<TicketsDocument>>,
    check: RefCell<CheckAnswer>,
    /// 키 조회가 이 번째 호출(0 부터)부터 거절된다.
    settings_fail_from: Cell<Option<usize>>,
    stored: RefCell<Vec<(String, String)>>,
    defaults: RefCell<Answer<ApplyDefaults>>,
    apply: RefCell<Result<ApplyResult, ApplyFailure>>,
    chosen: RefCell<Answer<Option<String>>>,
    gates: RefCell<Vec<(&'static str, oneshot::Receiver<()>)>>,
    listener: RefCell<Option<Box<dyn Fn()>>>,
    visible: Cell<bool>,
    visibility: RefCell<Option<Box<dyn Fn(bool)>>>,
    sleepers: RefCell<Vec<oneshot::Sender<()>>>,
    handed: RefCell<Vec<String>>,
    closed_dialog: Cell<usize>,
}

impl FakeApp {
    fn new() -> Rc<Self> {
        let generation = APP_GENERATION.with(|current| {
            current.set(current.get() + 1);
            current.get()
        });
        let defaults = ApplyDefaults { harnesses: strings(&["claude", "opencode", "codex"]) };
        Rc::new(Self {
            generation,
            log: RefCell::new(Vec::new()),
            registered: RefCell::new(listed(&[DEMO])),
            list_failures: Cell::new(0),
            add_answer: RefCell::new(None),
            remove_answer: RefCell::new(None),
            status: RefCell::new(Rc::new(|_, _, _, _| Ok(fixture()))),
            sessions: RefCell::new(Ok(sample_sessions())),
            tickets: RefCell::new(Ok(sample_tickets())),
            check: RefCell::new(Rc::new(|_| Ok(check_document("same")))),
            settings_fail_from: Cell::new(None),
            stored: RefCell::new(Vec::new()),
            defaults: RefCell::new(Ok(defaults)),
            apply: RefCell::new(Ok(ApplyResult { steps: three_steps(NEW_DEST), ok: true, path: Some(NEW_DEST.to_string()) })),
            chosen: RefCell::new(Ok(Some(NEW_DEST.to_string()))),
            gates: RefCell::new(Vec::new()),
            listener: RefCell::new(None),
            visible: Cell::new(true),
            visibility: RefCell::new(None),
            sleepers: RefCell::new(Vec::new()),
            handed: RefCell::new(Vec::new()),
            closed_dialog: Cell::new(0),
        })
    }

    /// 지금 시험의 가짜인가 — 앞 시험의 앱이 부르면 아무것도 적지 않고 영원히 기다린다.
    fn alive(&self) -> bool {
        APP_GENERATION.with(Cell::get) == self.generation
    }

    fn record(&self, name: &str, args: serde_json::Value) {
        self.log.borrow_mut().push((name.to_string(), args));
    }

    fn record_call(&self, call: &Call) {
        self.record(call.name(), call.args());
    }

    /// 이름의 문이 걸려 있으면 그 문이 열릴 때 답한다(시험이 문을 버리면 영원히 기다린다).
    fn answer<T: 'static>(&self, name: &'static str, value: T) -> futures::future::LocalBoxFuture<'static, T> {
        let gate = {
            let mut gates = self.gates.borrow_mut();
            gates.iter().position(|(gated, _)| *gated == name).map(|index| gates.remove(index).1)
        };
        Box::pin(async move {
            if let Some(gate) = gate {
                if gate.await.is_err() {
                    futures::future::pending::<()>().await;
                }
            }
            value
        })
    }

    fn args_of(&self, name: &str) -> Vec<serde_json::Value> {
        self.log.borrow().iter().filter(|(called, _)| called == name).map(|(_, args)| args.clone()).collect()
    }

    fn count(&self, name: &str) -> usize {
        self.args_of(name).len()
    }

    fn status_reads(&self, path: &str, board: bool, remote: bool) -> usize {
        self.args_of("status").iter().filter(|args| **args == serde_json::json!([path, board, false, remote])).count()
    }

    fn light_reads(&self, path: &str) -> usize {
        self.status_reads(path, false, false)
    }

    fn all_light_reads(&self) -> usize {
        self.args_of("status").iter().filter(|args| args[1] == false && args[3] == false).count()
    }

    fn heavy_reads(&self, path: &str) -> usize {
        self.status_reads(path, true, false)
    }

    fn checks(&self, path: &str) -> usize {
        self.args_of("update_check").iter().filter(|args| **args == serde_json::json!([path])).count()
    }

    fn values(&self) -> ConfValues {
        ConfValues::new(self.stored.borrow().clone())
    }
}

fn hold(fake: &FakeApp, name: &'static str) -> oneshot::Sender<()> {
    let (open, gate) = oneshot::channel();
    fake.gates.borrow_mut().push((name, gate));
    open
}

fn app_calls(shared: &Rc<FakeApp>) -> AppCalls {
    let fake = || shared.clone();
    AppCalls {
        list_projects: Box::new({
            let fake = fake();
            move || {
                if !fake.alive() {
                    return forever();
                }
                fake.record_call(&Call::ListProjects);
                let failures = fake.list_failures.get();
                let answer = if failures > 0 {
                    fake.list_failures.set(failures - 1);
                    Err(bridge_error("invalid-path", "등록부가 JSON 이 아니다", None))
                } else {
                    Ok(ProjectsResponse { projects: fake.registered.borrow().clone() })
                };
                fake.answer("list_projects", answer)
            }
        }),
        add_project: Box::new({
            let fake = fake();
            move |path| {
                if !fake.alive() {
                    return forever();
                }
                fake.record_call(&Call::AddProject { path });
                let answer = fake.add_answer.borrow().clone().expect("시험이 등록 답을 정한다");
                if let Ok(projects) = &answer {
                    *fake.registered.borrow_mut() = projects.clone();
                }
                fake.answer("add_project", answer.map(|projects| ProjectsResponse { projects }))
            }
        }),
        remove_project: Box::new({
            let fake = fake();
            move |path| {
                if !fake.alive() {
                    return forever();
                }
                fake.record_call(&Call::RemoveProject { path: path.clone() });
                let answer = fake.remove_answer.borrow().clone()
                    .unwrap_or_else(|| Ok(fake.registered.borrow().iter().filter(|project| project.path != path).cloned().collect()));
                if let Ok(projects) = &answer {
                    *fake.registered.borrow_mut() = projects.clone();
                }
                fake.answer("remove_project", answer.map(|projects| ProjectsResponse { projects }))
            }
        }),
        status: Box::new({
            let fake = fake();
            move |path, with_board, with_adapters, with_remote| {
                if !fake.alive() {
                    return forever();
                }
                let earlier = fake.status_reads(&path, with_board, with_remote);
                fake.record_call(&Call::Status { path: path.clone(), with_board, with_adapters, with_remote });
                let status = fake.status.borrow().clone();
                let answer = status(&path, with_board, with_remote, earlier);
                fake.answer("status", answer)
            }
        }),
        conf_keys: Box::new({
            let fake = fake();
            move |path| {
                if !fake.alive() {
                    return forever();
                }
                let failing = fake.settings_fail_from.get().is_some_and(|from| fake.count("conf_keys") >= from);
                fake.record_call(&Call::ConfKeys { path });
                let answer = if failing { Err(bridge_error("not-allowed", "도는 중", Some(2))) } else { Ok(settings_keys()) };
                fake.answer("conf_keys", answer)
            }
        }),
        conf_values: Box::new({
            let fake = fake();
            move |path| {
                if !fake.alive() {
                    return forever();
                }
                fake.record_call(&Call::ConfValues { path });
                fake.answer("conf_values", Ok(ConfValuesDocument { values: fake.values() }))
            }
        }),
        update_check: Box::new({
            let fake = fake();
            move |path| {
                if !fake.alive() {
                    return forever();
                }
                let check = fake.check.borrow().clone();
                let answer = check(&path);
                fake.record_call(&Call::UpdateCheck { path });
                fake.answer("update_check", answer)
            }
        }),
        apply_defaults: Box::new({
            let fake = fake();
            move || {
                if !fake.alive() {
                    return forever();
                }
                fake.record_call(&Call::ApplyDefaults);
                fake.answer("apply_defaults", fake.defaults.borrow().clone())
            }
        }),
        apply_new: Box::new({
            let fake = fake();
            move |project| {
                if !fake.alive() {
                    return forever();
                }
                fake.record_call(&Call::ApplyNew(project));
                let answer = fake.apply.borrow().clone();
                if let Ok(ApplyResult { ok: true, path: Some(path), .. }) = &answer {
                    let mut registered = fake.registered.borrow_mut();
                    if !registered.iter().any(|known| &known.path == path) {
                        registered.extend(listed(&[path.as_str()]));
                    }
                }
                fake.answer("apply_new", answer)
            }
        }),
        choose_folder: Box::new({
            let fake = fake();
            move || {
                if !fake.alive() {
                    return forever();
                }
                fake.record("choose_folder", serde_json::Value::Null);
                fake.answer("choose_folder", fake.chosen.borrow().clone())
            }
        }),
        subscribe_changes: Box::new({
            let fake = fake();
            move |listener| {
                if fake.alive() {
                    fake.record("subscribe_changes", serde_json::Value::Null);
                    *fake.listener.borrow_mut() = Some(listener);
                }
                let fake = fake.clone();
                Subscription::new(move || fake.record("unsubscribe_changes", serde_json::Value::Null))
            }
        }),
        visible: Box::new({
            let fake = fake();
            move || fake.visible.get()
        }),
        on_visibility: Box::new({
            let fake = fake();
            move |listener| {
                if fake.alive() {
                    *fake.visibility.borrow_mut() = Some(listener);
                }
                Subscription::new(|| {})
            }
        }),
        sleep: Box::new({
            let fake = fake();
            move |milliseconds| {
                if !fake.alive() {
                    return forever();
                }
                fake.record("sleep", serde_json::json!([milliseconds]));
                let (wake, woken) = oneshot::channel();
                fake.sleepers.borrow_mut().push(wake);
                Box::pin(async move {
                    if woken.await.is_err() {
                        futures::future::pending::<()>().await;
                    }
                })
            }
        }),
    }
}

/// 앱의 설정 탭 묶음 — 저장은 값을 바꿔 두고(다음 값 조회가 읽는다) 적용 목록 없이 답한다.
fn app_settings(fake: &Rc<FakeApp>) -> SettingsBridge {
    let (save, reset, models) = (fake.clone(), fake.clone(), fake.clone());
    SettingsBridge::new(SettingsCalls {
        conf_save: Box::new(move |path, updates| {
            if !save.alive() {
                return forever();
            }
            let saved = updates.to_json();
            save.record_call(&Call::ConfSave { path, updates });
            for (key, value) in saved.as_object().expect("저장 값") {
                let mut stored = save.stored.borrow_mut();
                stored.retain(|(known, _)| known != key);
                if let Some(value) = value.as_str() {
                    stored.push((key.clone(), value.to_string()));
                }
            }
            save.answer("conf_save", Ok(ConfSaveResult { applied: Vec::new() }))
        }),
        conf_reset: Box::new(move |path, key| {
            if !reset.alive() {
                return forever();
            }
            reset.record_call(&Call::ConfReset { path, key });
            reset.answer("conf_reset", Ok(ConfSaveResult { applied: Vec::new() }))
        }),
        delegate_models: Box::new(move |path, harness| {
            if !models.alive() {
                return forever();
            }
            models.record_call(&Call::DelegateModels { path, harness });
            models.answer("delegate_models", Err(bridge_error("timeout", "모델 없음", None)))
        }),
        upstream_set: Box::new(|_, _| panic!("앱 시험은 원본 위치를 바꾸지 않는다")),
        load_show_unset: Box::new(|| false),
        save_show_unset: Box::new(|_| {}),
        local_time: Box::new(|iso| format!("현지 {iso}")),
    })
}

/// 앱의 갱신 탭 묶음 — 미리 보기는 곧바로, 적용은 문(`update_apply`)이 열릴 때 답한다.
fn app_update(fake: &Rc<FakeApp>) -> UpdateBridge {
    let (preview, apply) = (fake.clone(), fake.clone());
    UpdateBridge::new(UpdateCalls {
        update_preview: Box::new(move |path| {
            if !preview.alive() {
                return forever();
            }
            preview.record_call(&Call::UpdatePreview { path });
            preview.answer("update_preview", Ok(CommandResult { rc: 0, stdout: String::new(), stderr: String::new() }))
        }),
        update_apply: Box::new(move |path| {
            if !apply.alive() {
                return forever();
            }
            apply.record_call(&Call::UpdateApply { path });
            apply.answer("update_apply", Ok(CommandResult { rc: 0, stdout: String::new(), stderr: String::new() }))
        }),
        adapters: Box::new(|_| panic!("앱 시험은 어댑터 절을 부르지 않는다")),
        adapter_accept: Box::new(|_, _| panic!("앱 시험은 수용하지 않는다")),
        adapter_matrix: Box::new(|| panic!("앱 시험은 전체 보기를 부르지 않는다")),
    })
}

/// 앱이 고른 프로젝트를 읽는 자리: 세션과 티켓의 목록만 답한다.
fn app_home(fake: &Rc<FakeApp>) -> HomeBridge {
    let (list, tickets) = (fake.clone(), fake.clone());
    HomeBridge::new(HomeCalls {
        sessions: Box::new(move |path| {
            if !list.alive() {
                return forever();
            }
            list.record_call(&Call::SessionList { path });
            let answer = list.sessions.borrow().clone();
            list.answer("session_list", answer)
        }),
        tickets: Box::new(move |path, ended| {
            if !tickets.alive() {
                return forever();
            }
            tickets.record_call(&Call::TicketList { path, ended });
            let answer = tickets.tickets.borrow().clone();
            tickets.answer("ticket_list", answer)
        }),
        ticket: Box::new(|_, _, _| panic!("앱 시험은 티켓을 열지 않는다")),
        preview: Box::new(|_, _| panic!("앱 시험은 고치지 않는다")),
        copy: Box::new(|_| panic!("앱 시험은 복사하지 않는다")),
    })
}

fn next_fake() -> Rc<FakeApp> {
    NEXT_APP.with(|slot| slot.borrow_mut().take()).expect("시험이 가짜 앱을 정한다")
}

fn app_view() -> Element {
    let fake = use_hook(next_fake);
    let calls = use_hook(|| AppBridge::new(app_calls(&fake)));
    let settings = use_hook(|| app_settings(&fake));
    let update = use_hook(|| app_update(&fake));
    let runner = use_hook(|| Runner::new(|_, _| panic!("앱 시험은 행 동작을 누르지 않는다")));
    let home = use_hook(|| app_home(&fake));
    rsx! { AppView { calls, runner, settings, update, home } }
}

fn new_project_view() -> Element {
    let fake = use_hook(next_fake);
    let bridge = use_hook(|| AppBridge::new(app_calls(&fake)));
    let (applied, closed) = (fake.clone(), fake.clone());
    rsx! {
        NewProjectDialog { bridge,
                           on_close: move |_| closed.closed_dialog.set(closed.closed_dialog.get() + 1),
                           on_applied: move |path: String| applied.handed.borrow_mut().push(path) }
    }
}

/// 가짜 답이 이어 붙는 그림(목록 → 조회 → 고른 프로젝트의 조회)이 끝날 때까지 기다린다.
async fn settle_app() {
    for _ in 0..3 {
        settle().await;
    }
}

async fn mount_with(fake: &Rc<FakeApp>, view: fn() -> Element) -> web_sys::HtmlElement {
    NEXT_APP.with(|slot| *slot.borrow_mut() = Some(fake.clone()));
    let root = mount(view);
    settle_app().await;
    root
}

async fn mount_app(fake: &Rc<FakeApp>) -> web_sys::HtmlElement {
    mount_with(fake, app_view).await
}

async fn mount_dialog(fake: &Rc<FakeApp>) -> web_sys::HtmlElement {
    mount_with(fake, new_project_view).await
}

/// 주기 조회의 기다림을 모두 푼다(내려간 주기 부품의 기다림은 받는 쪽이 없다).
async fn tick(fake: &FakeApp) {
    let sleepers: Vec<oneshot::Sender<()>> = fake.sleepers.borrow_mut().drain(..).collect();
    for wake in sleepers {
        if wake.send(()).is_err() {
            // 내려간 주기 부품의 기다림이다.
        }
    }
    settle_app().await;
}

/// 서버 알림 한 건 — 앱이 구독하며 건넨 듣는 함수를 부른다.
fn emit_now(fake: &FakeApp) {
    (fake.listener.borrow().as_ref().expect("앱이 알림을 듣는다"))();
}

async fn emit(fake: &FakeApp) {
    emit_now(fake);
    settle_app().await;
}

async fn set_visible(fake: &FakeApp, now: bool) {
    fake.visible.set(now);
    (fake.visibility.borrow().as_ref().expect("앱이 창 보임을 듣는다"))(now);
    settle_app().await;
}

/// 글이나 이름표가 `label` 인 단추 하나.
fn button(root: &web_sys::HtmlElement, label: &str) -> web_sys::HtmlElement {
    let buttons = root.query_selector_all("button").expect("선택자");
    let found: Vec<web_sys::HtmlElement> = (0..buttons.length())
        .map(|index| buttons.item(index).expect("단추").unchecked_into::<web_sys::HtmlElement>())
        .filter(|button| button.get_attribute("aria-label").as_deref() == Some(label)
                || button.text_content().map(|text| text.trim().to_string()).as_deref() == Some(label))
        .collect();
    assert_eq!(found.len(), 1, "{label} 단추가 하나가 아니다: {}", root.inner_html());
    found.into_iter().next().expect("단추")
}

async fn press_app(root: &web_sys::HtmlElement, label: &str) {
    button(root, label).click();
    settle_app().await;
}

async fn type_into(root: &web_sys::HtmlElement, label: &str, value: &str) {
    change(root, &format!(r#"input[aria-label="{label}"]"#), value, "input").await;
}

fn radios(root: &web_sys::HtmlElement) -> Vec<(String, bool)> {
    let found = root.query_selector_all(r#"input[type="radio"]"#).expect("선택자");
    (0..found.length()).map(|index| {
        let radio = found.item(index).expect("라디오");
        let value = js_sys::Reflect::get(&radio, &"value".into()).expect("값").as_string().expect("글");
        (value, js_sys::Reflect::get(&radio, &"checked".into()).expect("체크").as_bool().expect("참거짓"))
    }).collect()
}

fn alerts(root: &web_sys::HtmlElement) -> Vec<String> {
    let found = root.query_selector_all(r#"[role="alert"]"#).expect("선택자");
    (0..found.length()).map(|index| found.item(index).expect("경고").text_content().expect("글")).collect()
}

fn apply_args(dest: &str, prefix: &str, area: &str, ack: &str) -> serde_json::Value {
    serde_json::json!([dest, "claude", folder_name(dest), prefix, area, "", ack])
}

fn step_class(root: &web_sys::HtmlElement, testid: &str) -> String {
    by_testid(root, testid).query_selector("p").expect("선택자").expect("단계 줄").get_attribute("class").expect("클래스")
}

// ── NewProjectDialog.test.tsx ──

/// NewProjectDialog:46 — 하네스 라디오는 번들이 답한 값이고 첫 하네스가 골라져 있다.
#[wasm_bindgen_test]
async fn new_project_fills_harness_from_defaults() {
    let fake = FakeApp::new();
    let root = mount_dialog(&fake).await;
    assert_eq!(fake.count("apply_defaults"), 1);
    assert_eq!(radios(&root), [("claude".to_string(), true), ("opencode".to_string(), false), ("codex".to_string(), false)]);
    assert!(alerts(&root).is_empty());
}

/// NewProjectDialog:57 — 고른 폴더가 그대로 뒤쪽으로 간다. 하네스를 바꾸면 그 하네스가 간다.
#[wasm_bindgen_test]
async fn new_project_sends_the_chosen_folder_and_harness() {
    let fake = FakeApp::new();
    let root = mount_dialog(&fake).await;
    press_app(&root, "폴더 선택").await;
    assert_eq!(text_of(&root, "new-dest"), NEW_DEST);
    click(&root, "new-apply").await;
    settle_app().await;
    assert_eq!(fake.args_of("apply_new"), [apply_args(NEW_DEST, "", "", "")]);
    find(&root, r#"input[type="radio"][value="codex"]"#).click();
    settle().await;
    assert_eq!(radios(&root).iter().filter(|(_, checked)| *checked).map(|(value, _)| value.as_str()).collect::<Vec<_>>(), ["codex"]);
    click(&root, "new-apply").await;
    settle_app().await;
    assert_eq!(fake.args_of("apply_new")[1][1], "codex");
}

/// NewProjectDialog:71 — 폴더를 고르면 이름 칸이 폴더명이다. 취소하면 폴더도 이름도 그대로다.
#[wasm_bindgen_test]
async fn new_project_names_the_folder_after_choosing() {
    let fake = FakeApp::new();
    let root = mount_dialog(&fake).await;
    assert_eq!(text_of(&root, "new-dest"), "(고르지 않음)");
    press_app(&root, "폴더 선택").await;
    assert_eq!((text_of(&root, "new-dest"), value_of(&root, r#"input[aria-label="이름"]"#)),
               (NEW_DEST.to_string(), "new-thing".to_string()));
    type_into(&root, "이름", "renamed").await;
    *fake.chosen.borrow_mut() = Ok(None);
    press_app(&root, "폴더 선택").await;
    assert_eq!(fake.count("choose_folder"), 2);
    assert_eq!((text_of(&root, "new-dest"), value_of(&root, r#"input[aria-label="이름"]"#)),
               (NEW_DEST.to_string(), "renamed".to_string()));
    assert!(alerts(&root).is_empty());
}

/// NewProjectDialog:81 — 폴더를 고르기 전에는 [적용] 이 꺼져 있고 눌러도 부르지 않는다.
#[wasm_bindgen_test]
async fn new_project_apply_is_off_until_a_folder_is_chosen() {
    let fake = FakeApp::new();
    let root = mount_dialog(&fake).await;
    assert!(disabled(&root, "new-apply"));
    click(&root, "new-apply").await;
    assert_eq!(fake.count("apply_new"), 0);
    assert!(!has(&root, "prefix-confirm"));
    press_app(&root, "폴더 선택").await;
    assert!(!disabled(&root, "new-apply"));
}

/// NewProjectDialog:89 — prefix 가 있으면 확인 대화가 서고 승인 전에는 부르지 않는다.
#[wasm_bindgen_test]
async fn new_project_prefix_asks_before_calling() {
    let fake = FakeApp::new();
    let root = mount_dialog(&fake).await;
    press_app(&root, "폴더 선택").await;
    type_into(&root, "prefix", "pay").await;
    click(&root, "new-apply").await;
    assert_eq!(text_of(&root, "prefix-confirm"),
               "새 카테고리 pay 를 만든다 — 승인?엔진은 새 prefix 신설에 사용자 승인을 요구한다. 승인은 이 값에만 연결된다.승인취소");
    assert_eq!(fake.count("apply_new"), 0);
}

/// NewProjectDialog:102 — 승인 값은 확인 대화가 돌려준 그 값이다(prefix 칸 값 그대로).
#[wasm_bindgen_test]
async fn new_project_ack_is_the_value_the_dialog_returned() {
    let fake = FakeApp::new();
    let root = mount_dialog(&fake).await;
    press_app(&root, "폴더 선택").await;
    type_into(&root, "prefix", "pay").await;
    type_into(&root, "area", "결제").await;
    click(&root, "new-apply").await;
    click(&root, "prefix-approve").await;
    settle_app().await;
    assert_eq!(fake.args_of("apply_new"), [apply_args(NEW_DEST, "pay", "결제", "pay")]);
    assert!(!has(&root, "prefix-confirm"));
}

/// NewProjectDialog:117 — 취소하면 확인 대화만 닫히고 아무것도 부르지 않는다.
#[wasm_bindgen_test]
async fn new_project_cancel_closes_only_the_question() {
    let fake = FakeApp::new();
    let root = mount_dialog(&fake).await;
    press_app(&root, "폴더 선택").await;
    type_into(&root, "prefix", "pay").await;
    click(&root, "new-apply").await;
    assert!(has(&root, "prefix-confirm"));
    click(&root, "prefix-cancel").await;
    settle_app().await;
    assert!(!has(&root, "prefix-confirm") && has(&root, "new-project"));
    assert_eq!(fake.count("apply_new"), 0);
    assert!(!disabled(&root, "new-apply"));
}

/// NewProjectDialog:131 — prefix 가 비면 확인 없이 곧바로 부르고 승인 값도 빈 값이다.
#[wasm_bindgen_test]
async fn new_project_empty_prefix_goes_without_asking() {
    let fake = FakeApp::new();
    let root = mount_dialog(&fake).await;
    press_app(&root, "폴더 선택").await;
    click(&root, "new-apply").await;
    settle_app().await;
    assert!(!has(&root, "prefix-confirm"));
    assert_eq!(fake.args_of("apply_new"), [apply_args(NEW_DEST, "", "", "")]);
}

/// NewProjectDialog:146 — 성공하면 세 단계가 순서대로 남고 그 경로를 넘긴다. 답을 기다리는 동안은 [적용 중] 이고 [적용] 이 꺼져
/// 두 번 부르지 않는다. rc 0 단계 줄은 회색이다.
#[wasm_bindgen_test]
async fn new_project_success_logs_three_steps_and_hands_over() {
    let fake = FakeApp::new();
    let root = mount_dialog(&fake).await;
    press_app(&root, "폴더 선택").await;
    let open = hold(&fake, "apply_new");
    click(&root, "new-apply").await;
    assert!(disabled(&root, "new-apply") && root.text_content().expect("글").contains("적용 중"));
    click(&root, "new-apply").await;
    assert_eq!(fake.count("apply_new"), 1);
    assert!(fake.handed.borrow().is_empty());
    open.send(()).expect("적용 답을 연다");
    settle_app().await;
    assert_eq!(*fake.handed.borrow(), [NEW_DEST.to_string()]);
    let log = root.query_selector_all(r#"[data-testid="new-log"] > div"#).expect("선택자");
    let order: Vec<String> = (0..log.length())
        .map(|index| log.item(index).expect("단계").unchecked_into::<web_sys::Element>().get_attribute("data-testid").expect("이름"))
        .collect();
    assert_eq!(order, ["step-import", "step-init", "step-register"]);
    assert!(text_of(&root, "step-init").contains("init 완료") && text_of(&root, "step-init").contains("init — rc 0"));
    assert_eq!(step_class(&root, "step-init"), "text-slate-600");
    assert!(!disabled(&root, "new-apply") && !root.text_content().expect("글").contains("적용 중"));
    assert!(alerts(&root).is_empty());
}

/// NewProjectDialog:160 — 실패하면 그때까지의 로그가 엔진 문구 그대로 남고(rc 1 은 빨강) 넘기지 않는다.
#[wasm_bindgen_test]
async fn new_project_failure_keeps_engine_log_and_stays() {
    let fake = FakeApp::new();
    *fake.apply.borrow_mut() = Ok(ApplyResult { steps: vec![refused_step()], ok: false, path: None });
    let root = mount_dialog(&fake).await;
    press_app(&root, "폴더 선택").await;
    click(&root, "new-apply").await;
    settle_app().await;
    let import = text_of(&root, "step-import");
    assert!(import.contains("비어있지 않습니다") && import.contains("import — rc 1"), "{import}");
    assert_eq!(step_class(&root, "step-import"), "text-red-600");
    assert!(has(&root, "step-import") && !has(&root, "step-init"));
    assert!(fake.handed.borrow().is_empty() && alerts(&root).is_empty());
}

/// NewProjectDialog:177 — 부르기 전 거부(단계 없음)는 경고 한 줄이고 로그가 없다.
#[wasm_bindgen_test]
async fn new_project_pre_call_refusal_is_one_alert_line() {
    let fake = FakeApp::new();
    *fake.apply.borrow_mut() = Err(ApplyFailure { error: bridge_error("invalid-path", "적용할 폴더를 고르지 않았다.", Some(2)),
                                                  steps: Vec::new() });
    let root = mount_dialog(&fake).await;
    press_app(&root, "폴더 선택").await;
    click(&root, "new-apply").await;
    settle_app().await;
    assert_eq!(alerts(&root), ["적용이 거부됐다 — 적용할 폴더를 고르지 않았다."]);
    assert!(!has(&root, "new-log"));
    assert!(fake.handed.borrow().is_empty());
}

/// 부르기 전 거부로 경고가 선 뒤 다시 [적용] 해 결과 쪽 답(ok 거짓, import rc 1)이 오면 경고가 걷히고 그 단계 로그가 선다.
#[wasm_bindgen_test]
async fn new_project_result_after_a_refusal_clears_the_alert() {
    let fake = FakeApp::new();
    *fake.apply.borrow_mut() = Err(ApplyFailure { error: bridge_error("invalid-path", "적용할 폴더를 고르지 않았다.", Some(2)),
                                                  steps: Vec::new() });
    let root = mount_dialog(&fake).await;
    press_app(&root, "폴더 선택").await;
    click(&root, "new-apply").await;
    settle_app().await;
    assert_eq!(alerts(&root), ["적용이 거부됐다 — 적용할 폴더를 고르지 않았다."]);
    *fake.apply.borrow_mut() = Ok(ApplyResult { steps: vec![refused_step()], ok: false, path: None });
    click(&root, "new-apply").await;
    settle_app().await;
    assert_eq!(fake.count("apply_new"), 2);
    assert!(has(&root, "step-import"), "{}", root.inner_html());
    assert!(alerts(&root).is_empty(), "{:?}", alerts(&root));
    assert!(fake.handed.borrow().is_empty());
}

/// 결과 쪽 답으로 로그가 선 뒤 다시 [적용] 해 부르기 전 거부(단계 없음)가 오면 로그가 걷히고 경고만 남는다.
#[wasm_bindgen_test]
async fn new_project_refusal_after_a_result_clears_the_log() {
    let fake = FakeApp::new();
    *fake.apply.borrow_mut() = Ok(ApplyResult { steps: vec![refused_step()], ok: false, path: None });
    let root = mount_dialog(&fake).await;
    press_app(&root, "폴더 선택").await;
    click(&root, "new-apply").await;
    settle_app().await;
    assert!(has(&root, "step-import") && alerts(&root).is_empty());
    *fake.apply.borrow_mut() = Err(ApplyFailure { error: bridge_error("invalid-path", "적용할 폴더를 고르지 않았다.", Some(2)),
                                                  steps: Vec::new() });
    click(&root, "new-apply").await;
    settle_app().await;
    assert_eq!(alerts(&root), ["적용이 거부됐다 — 적용할 폴더를 고르지 않았다."]);
    assert!(!has(&root, "new-log"), "{}", root.inner_html());
}

/// 기본값 조회가 실패하면 경고가 서고 하네스 라디오가 없다.
#[wasm_bindgen_test]
async fn new_project_defaults_failure_shows_the_alert() {
    let fake = FakeApp::new();
    *fake.defaults.borrow_mut() = Err(bridge_error("timeout", "번들을 읽지 못했다", None));
    let root = mount_dialog(&fake).await;
    assert_eq!(alerts(&root), ["적용이 거부됐다 — 번들을 읽지 못했다"]);
    assert!(radios(&root).is_empty());
}

/// ok 와 경로가 둘 다 있을 때만 넘긴다 — ok 이어도 경로가 없거나, 경로가 있어도 ok 가 아니면 넘기지 않는다(로그는 남는다).
#[wasm_bindgen_test]
async fn new_project_ok_without_path_does_not_hand_over() {
    let fake = FakeApp::new();
    *fake.apply.borrow_mut() = Ok(ApplyResult { steps: three_steps(NEW_DEST), ok: true, path: None });
    let root = mount_dialog(&fake).await;
    press_app(&root, "폴더 선택").await;
    click(&root, "new-apply").await;
    settle_app().await;
    assert!(has(&root, "step-register"));
    assert!(fake.handed.borrow().is_empty());
    *fake.apply.borrow_mut() = Ok(ApplyResult { steps: vec![refused_step()], ok: false, path: Some(NEW_DEST.to_string()) });
    click(&root, "new-apply").await;
    settle_app().await;
    assert_eq!(fake.count("apply_new"), 2);
    assert!(has(&root, "step-import") && !has(&root, "step-register"));
    assert!(fake.handed.borrow().is_empty());
}

/// 띄우기 실패·시간 초과(`{error, steps}`)는 경고와 그때까지의 로그를 함께 보이고 넘기지 않는다.
#[wasm_bindgen_test]
async fn new_project_failure_with_steps_shows_alert_and_log() {
    let fake = FakeApp::new();
    *fake.apply.borrow_mut() = Err(ApplyFailure { error: bridge_error("timeout", "init 이 응답하지 않았다", None),
                                                  steps: vec![step("import", 0, "✓ 복사", "")] });
    let root = mount_dialog(&fake).await;
    press_app(&root, "폴더 선택").await;
    click(&root, "new-apply").await;
    settle_app().await;
    assert_eq!(alerts(&root), ["적용이 거부됐다 — init 이 응답하지 않았다"]);
    assert!(text_of(&root, "step-import").contains("✓ 복사") && !has(&root, "step-init"));
    assert!(fake.handed.borrow().is_empty());
}

/// 시간 초과로 끊긴 단계가 그때까지 받은 출력(오류의 `stderr` 칸)은 경고 아래에 보인다(T-1158 P-7).
#[wasm_bindgen_test]
async fn new_project_timeout_shows_the_output_received_before_the_cut() {
    let fake = FakeApp::new();
    let error = BridgeError { stderr: "✓ 보드 만들기\n".to_string(), ..bridge_error("timeout", "300초 안에 응답이 없다", None) };
    *fake.apply.borrow_mut() = Err(ApplyFailure { error, steps: vec![step("import", 0, "✓ 복사", "")] });
    let root = mount_dialog(&fake).await;
    press_app(&root, "폴더 선택").await;
    click(&root, "new-apply").await;
    settle_app().await;
    assert_eq!(alerts(&root), ["적용이 거부됐다 — 300초 안에 응답이 없다"]);
    assert!(text_of(&root, "received-output").contains("✓ 보드 만들기"), "{}", root.inner_html());
}

/// 대화의 폴더 고르기가 실패하면 조용히 넘어가지 않고 경고가 선다(React 와 다른 점 4). 다시 골라 성공하면 경고가 걷힌다.
#[wasm_bindgen_test]
async fn new_project_choose_error_shows_the_alert() {
    let fake = FakeApp::new();
    *fake.chosen.borrow_mut() = Err(bridge_error("not-allowed", "폴더 고르기 대화상자는 창에서만 열린다", Some(2)));
    let root = mount_dialog(&fake).await;
    press_app(&root, "폴더 선택").await;
    assert_eq!(alerts(&root), ["폴더를 고르지 못했다 — 폴더 고르기 대화상자는 창에서만 열린다"]);
    assert_eq!(text_of(&root, "new-dest"), "(고르지 않음)");
    assert!(disabled(&root, "new-apply"));
    *fake.chosen.borrow_mut() = Ok(Some(NEW_DEST.to_string()));
    press_app(&root, "폴더 선택").await;
    assert!(alerts(&root).is_empty());
    assert_eq!(text_of(&root, "new-dest"), NEW_DEST);
}

/// 공백·U+FEFF 뿐인 prefix 는 JS `trim` 처럼 빈 값이라 묻지 않고 승인 값 "" 로 부른다(prefix 칸 값은 그대로 간다).
#[wasm_bindgen_test]
async fn new_project_blank_or_feff_prefix_goes_without_asking() {
    let fake = FakeApp::new();
    let root = mount_dialog(&fake).await;
    press_app(&root, "폴더 선택").await;
    type_into(&root, "prefix", " \u{feff}\u{3000}").await;
    click(&root, "new-apply").await;
    settle_app().await;
    assert!(!has(&root, "prefix-confirm"));
    assert_eq!(fake.args_of("apply_new"), [apply_args(NEW_DEST, " \u{feff}\u{3000}", "", "")]);
}

// ── App.test.tsx ──

/// App:77 — 목록 1회, 가벼운 절은 등록 프로젝트 전부, 원격 대조 1회, 새 판 확인은 홈마다 1회, 고른 프로젝트의 무거운 절 1회. 점이
/// 서고, 새 판이 있는 홈의 행에만 갱신 배지가 선다. 머리글과 새로고침 줄은 고른 홈의 확인 결과다.
#[wasm_bindgen_test]
async fn app_start_reads_list_once_light_for_all_and_checks_each_home_once() {
    let fake = FakeApp::new();
    *fake.registered.borrow_mut() = listed(&[DEMO, OTHER]);
    *fake.check.borrow_mut() = Rc::new(|path| Ok(check_document(if path == OTHER { "newer" } else { "same" })));
    let root = mount_app(&fake).await;
    assert!(has(&root, "project-demo") && has(&root, "project-other"));
    assert_eq!(fake.count("list_projects"), 1);
    assert_eq!((fake.light_reads(DEMO), fake.light_reads(OTHER), fake.all_light_reads()), (1, 1, 2));
    assert_eq!((fake.heavy_reads(DEMO), fake.heavy_reads(OTHER)), (1, 0));
    assert_eq!((fake.status_reads(DEMO, false, true), fake.status_reads(OTHER, false, true)), (1, 1));
    assert_eq!((fake.checks(DEMO), fake.checks(OTHER), fake.count("update_check")), (1, 1, 2));
    assert_eq!(text_of(&root, "check-other"), "갱신 있음 ↑");
    assert!(has(&root, "project-demo") && !has(&root, "check-demo"));
    assert_eq!(text_of(&root, "header-latest"), "최신 v2.1.0");
    assert!(text_of(&root, "area-check").starts_with("최신 판 ") && !text_of(&root, "area-check").ends_with("조회 전"));
    assert_eq!(by_testid(&root, "dot-demo").get_attribute("data-dot").as_deref(), Some("orange"));
    // 알림 구독은 앱이 사는 동안 하나이고 끊지 않는다(React 와 다른 점 1).
    tick(&fake).await;
    assert_eq!((fake.count("subscribe_changes"), fake.count("unsubscribe_changes")), (1, 0));
}

/// App:93 — 가벼운 절은 보드를 부르지 않는다(`[path, false, false, false]`).
#[wasm_bindgen_test]
async fn app_light_read_never_asks_for_the_board() {
    let fake = FakeApp::new();
    let _root = mount_app(&fake).await;
    tick(&fake).await;
    let light: Vec<serde_json::Value> = fake.args_of("status").into_iter().filter(|args| args[3] == false && args[1] == false)
        .collect();
    assert_eq!(light, vec![serde_json::json!([DEMO, false, false, false]); 2]);
    assert_eq!(fake.args_of("status").iter().filter(|args| args[1] == true).count(), 1);
}

/// App:102 — 창이 보이면 주기마다(5초) 가벼운 절을 다시 돈다. 프로젝트가 없으면 주기 조회가 없다.
#[wasm_bindgen_test]
async fn app_visible_window_reads_light_every_five_seconds() {
    let fake = FakeApp::new();
    let _root = mount_app(&fake).await;
    assert_eq!(fake.light_reads(DEMO), 1);
    assert_eq!(fake.args_of("sleep"), [serde_json::json!([5000])]);
    tick(&fake).await;
    assert_eq!(fake.light_reads(DEMO), 2);
    tick(&fake).await;
    assert_eq!(fake.light_reads(DEMO), 3);

    let empty = FakeApp::new();
    *empty.registered.borrow_mut() = Vec::new();
    let _root = mount_app(&empty).await;
    tick(&empty).await;
    assert_eq!((empty.count("sleep"), empty.count("status")), (0, 0));
}

/// App:114 — 창이 안 보이면 주기 조회가 없고, 다시 보이면 곧바로 1회 돈 뒤 주기가 새로 선다. 안 보이게 될 때는 읽지 않는다.
#[wasm_bindgen_test]
async fn app_hidden_window_has_no_periodic_read_and_reads_once_when_shown() {
    let fake = FakeApp::new();
    let _root = mount_app(&fake).await;
    assert_eq!(fake.light_reads(DEMO), 1);
    set_visible(&fake, false).await;
    for _ in 0..4 {
        tick(&fake).await;
    }
    assert_eq!(fake.light_reads(DEMO), 1);
    set_visible(&fake, true).await;
    assert_eq!(fake.light_reads(DEMO), 2);
    tick(&fake).await;
    assert_eq!(fake.light_reads(DEMO), 3);

    let hidden = FakeApp::new();
    hidden.visible.set(false);
    let _root = mount_app(&hidden).await;
    tick(&hidden).await;
    assert_eq!((hidden.count("sleep"), hidden.light_reads(DEMO)), (0, 1));
}

/// App:133 — 고른 표기는 등록 인자로만 가고 새 행의 조회 키는 등록부가 돌려준 표기다.
#[wasm_bindgen_test]
async fn app_added_row_is_read_by_the_registry_path() {
    const PICKED: &str = "/projects/link-to-fresh/";
    let fake = FakeApp::new();
    *fake.chosen.borrow_mut() = Ok(Some(PICKED.to_string()));
    *fake.add_answer.borrow_mut() = Some(Ok(listed(&[DEMO, FRESH])));
    let root = mount_app(&fake).await;
    press_app(&root, "프로젝트 추가").await;
    assert_eq!(fake.args_of("add_project"), [serde_json::json!([PICKED])]);
    assert_eq!((fake.light_reads(FRESH), fake.light_reads(PICKED), fake.light_reads(DEMO)), (1, 0, 1));
    assert!(has(&root, "project-fresh"));
    assert!(alerts(&root).is_empty());
}

/// App:153 — 이미 등록된 폴더를 다시 고르면 새로 읽을 행이 없다.
#[wasm_bindgen_test]
async fn app_adding_a_registered_folder_reads_nothing() {
    let fake = FakeApp::new();
    *fake.chosen.borrow_mut() = Ok(Some(DEMO.to_string()));
    *fake.add_answer.borrow_mut() = Some(Ok(listed(&[DEMO])));
    let root = mount_app(&fake).await;
    press_app(&root, "프로젝트 추가").await;
    assert_eq!(fake.args_of("add_project"), [serde_json::json!([DEMO])]);
    assert_eq!(fake.all_light_reads(), 1);
}

/// App:166 — 화면은 쓰기 동작을 세지 않는다. 갱신 적용이 도는 동안에도 두 프로젝트의 주기 조회가 그대로 돈다.
#[wasm_bindgen_test]
async fn app_periodic_read_continues_while_a_write_is_in_flight() {
    let fake = FakeApp::new();
    *fake.registered.borrow_mut() = listed(&[DEMO, OTHER]);
    let _never = hold(&fake, "update_apply");
    let root = mount_app(&fake).await;
    press_main_tab(&root, "갱신").await;
    settle_app().await;
    click(&root, "update-apply").await;
    click(&root, "busy-continue").await;
    assert_eq!(fake.args_of("update_apply"), [serde_json::json!([DEMO])]);
    tick(&fake).await;
    tick(&fake).await;
    assert!(fake.light_reads(DEMO) >= 3 && fake.light_reads(OTHER) >= 3, "{:?}", fake.args_of("status"));
}

/// App:193 — 서버 알림을 받으면 가벼운 절 전부와 고른 프로젝트의 무거운 절·설정 두 조회를 다시 읽는다. 고른 프로젝트가 없으면
/// 가벼운 절만 읽는다.
#[wasm_bindgen_test]
async fn app_server_event_rereads_all_light_and_selected_heavy_and_settings() {
    let fake = FakeApp::new();
    *fake.registered.borrow_mut() = listed(&[DEMO, OTHER]);
    let _root = mount_app(&fake).await;
    assert_eq!((fake.light_reads(DEMO), fake.light_reads(OTHER), fake.heavy_reads(DEMO), fake.count("conf_keys")), (1, 1, 1, 1));
    emit(&fake).await;
    assert_eq!((fake.light_reads(DEMO), fake.light_reads(OTHER), fake.heavy_reads(DEMO), fake.heavy_reads(OTHER)), (2, 2, 2, 0));
    assert_eq!((fake.count("conf_keys"), fake.count("conf_values")), (2, 2));

    // 목록이 빈 채 시작해 추가한 프로젝트는 고르지 않은 상태다 — 알림은 가벼운 절만 읽는다.
    let unselected = FakeApp::new();
    *unselected.registered.borrow_mut() = Vec::new();
    *unselected.chosen.borrow_mut() = Ok(Some(FRESH.to_string()));
    *unselected.add_answer.borrow_mut() = Some(Ok(listed(&[FRESH])));
    let root = mount_app(&unselected).await;
    press_app(&root, "프로젝트 추가").await;
    assert_eq!(unselected.light_reads(FRESH), 1);
    emit(&unselected).await;
    assert_eq!((unselected.light_reads(FRESH), unselected.heavy_reads(FRESH), unselected.count("conf_keys")), (2, 0, 0));
}

/// App:208 — 배경 조회(주기·알림)가 거절돼도 경고가 없고 마지막 값(배지·점·설정)이 그대로다.
#[wasm_bindgen_test]
async fn app_background_failure_shows_no_alert_and_keeps_last_value() {
    let fake = FakeApp::new();
    let busy = bridge_error("not-allowed", "/projects/demo 에 저장·적용(update_apply)이 도는 중이라 이 요청은 부르지 않았다.", Some(2));
    *fake.status.borrow_mut() = Rc::new(move |_, _, remote, earlier| {
        if earlier >= 1 && !remote { Err(busy.clone()) } else { Ok(fixture()) }
    });
    fake.settings_fail_from.set(Some(1));
    let root = mount_app(&fake).await;
    assert!(root.text_content().expect("글").contains("v1.7.13"));
    tick(&fake).await;
    tick(&fake).await;
    emit(&fake).await;
    assert!(fake.light_reads(DEMO) >= 3 && fake.heavy_reads(DEMO) == 2 && fake.count("conf_keys") == 2);
    let text = root.text_content().expect("글");
    assert!(!text.contains("조회 실패 (마지막 값 유지)") && !text.contains("먼저 갱신"), "{text}");
    assert!(alerts(&root).is_empty(), "{:?}", alerts(&root));
    assert!(text.contains("v1.7.13"));
    assert_eq!(by_testid(&root, "dot-demo").get_attribute("data-dot").as_deref(), Some("orange"));
    press_main_tab(&root, "설정").await;
    assert!(has(&root, "settings-nav") && !root.text_content().expect("글").contains("설정을 읽지 못했습니다"));
}

/// App:234 — 명시 조회(새로고침 단추)가 실패하면 마지막 값을 지우지 않고 빨간 경고를 붙인다.
#[wasm_bindgen_test]
async fn app_explicit_failure_keeps_last_value_with_red_notice() {
    let fake = FakeApp::new();
    let old = BridgeError { kind: "old-generation".to_string(), message: "이 사본의 엔진은 `status --json` 을 모른다 — 먼저 갱신하라.".to_string(),
                            stderr: "pm config: error: unrecognized arguments: --json".to_string(), rc: Some(2) };
    *fake.status.borrow_mut() = Rc::new(move |_, _, _, earlier| if earlier >= 1 { Err(old.clone()) } else { Ok(fixture()) });
    let root = mount_app(&fake).await;
    press_app(&root, "새로고침").await;
    let text = root.text_content().expect("글");
    assert!(text.contains("먼저 갱신") && text.contains("조회 실패 (마지막 값 유지)"), "{text}");
    assert!(text.contains("v1.7.13"));
    assert_eq!(by_testid(&root, "dot-demo").get_attribute("data-dot").as_deref(), Some("orange"));
}

/// App:252 — 한 프로젝트의 실패가 다른 프로젝트 행을 지우지 않는다.
#[wasm_bindgen_test]
async fn app_one_project_failure_keeps_other_rows() {
    let fake = FakeApp::new();
    *fake.registered.borrow_mut() = listed(&[DEMO, OTHER]);
    *fake.status.borrow_mut() = Rc::new(|path, _, _, _| {
        if path == OTHER { Err(bridge_error("old-generation", "먼저 갱신하라", Some(2))) } else { Ok(fixture()) }
    });
    let root = mount_app(&fake).await;
    assert_eq!(by_testid(&root, "dot-demo").get_attribute("data-dot").as_deref(), Some("orange"));
    assert!(text_of(&root, "project-other").contains("먼저 갱신"));
    assert!(!text_of(&root, "project-demo").contains("먼저 갱신") && text_of(&root, "project-demo").contains("v1.7.13"));
}

/// App:270 — 새로고침은 고른 프로젝트의 가벼운 절·무거운 절·원격 대조·설정 두 조회·새 판 확인을 다시 돈다(다른 홈의 확인은 그대로).
#[wasm_bindgen_test]
async fn app_refresh_button_rereads_the_selected_project() {
    let fake = FakeApp::new();
    *fake.registered.borrow_mut() = listed(&[DEMO, OTHER]);
    let root = mount_app(&fake).await;
    assert_eq!((fake.count("conf_keys"), fake.status_reads(DEMO, false, true)), (1, 1));
    assert_eq!((fake.checks(DEMO), fake.checks(OTHER)), (1, 1));
    press_app(&root, "새로고침").await;
    assert_eq!((fake.status_reads(DEMO, false, true), fake.light_reads(DEMO), fake.heavy_reads(DEMO)), (2, 2, 2));
    assert_eq!(fake.count("conf_keys"), 2);
    assert_eq!((fake.checks(DEMO), fake.checks(OTHER)), (2, 1));
}

/// App:291 — 프로젝트를 고를 때 설정 두 조회를 미리 받고, 설정 탭을 여는 것과 주기 조회로는 부르지 않는다.
#[wasm_bindgen_test]
async fn app_selecting_prefetches_settings_and_opening_tab_does_not() {
    let fake = FakeApp::new();
    let root = mount_app(&fake).await;
    assert_eq!((fake.args_of("conf_keys"), fake.args_of("conf_values")),
               (vec![serde_json::json!([DEMO])], vec![serde_json::json!([DEMO])]));
    press_main_tab(&root, "설정").await;
    assert!(has(&root, "settings-nav"));
    tick(&fake).await;
    tick(&fake).await;
    assert_eq!(fake.count("conf_keys"), 1);
    assert!(fake.light_reads(DEMO) > 1);
}

/// App:310 — 저장하면 값과 판정을 다시 읽는다. 화면 값은 다시 읽은 결과다.
#[wasm_bindgen_test]
async fn app_save_rereads_values_and_verdicts() {
    let fake = FakeApp::new();
    let root = mount_app(&fake).await;
    press_main_tab(&root, "설정").await;
    click(&root, "nav-ctx").await;
    find(&root, r#"input[aria-label="ctx.checkpoint_at_pct 직접 정함"]"#).click();
    settle().await;
    type_into(&root, "ctx.checkpoint_at_pct", "76").await;
    click(&root, "save").await;
    settle_app().await;
    assert_eq!(fake.args_of("conf_save"), [serde_json::json!([DEMO, {"ctx.checkpoint_at_pct": "76"}])]);
    assert_eq!(fake.count("conf_keys"), 2);
    assert!(fake.light_reads(DEMO) > 1);
    assert_eq!(value_of(&root, r#"input[aria-label="ctx.checkpoint_at_pct"]"#), "76");
}

/// App:339 — 갱신 탭을 열면 고른 홈의 새 판 확인만 다시 부른다(가벼운 절과 다른 홈은 그대로). 탭 머리는 그 답이다. 적용이 끝나면
/// 그 홈을 한 번 더 확인한다.
#[wasm_bindgen_test]
async fn app_opening_update_tab_checks_the_selected_home_once() {
    let fake = FakeApp::new();
    *fake.registered.borrow_mut() = listed(&[DEMO, OTHER]);
    let root = mount_app(&fake).await;
    assert_eq!((fake.checks(DEMO), fake.checks(OTHER)), (1, 1));
    *fake.check.borrow_mut() = Rc::new(|_| Ok(check_document("newer")));
    press_main_tab(&root, "갱신").await;
    settle_app().await;
    assert!(has(&root, "UpdateTab"));
    assert_eq!((fake.checks(DEMO), fake.checks(OTHER), fake.light_reads(DEMO)), (2, 1, 1));
    assert_eq!((text_of(&root, "update-latest"), text_of(&root, "update-badge")), ("v2.1.0".to_string(), "갱신 있음 ↑".to_string()));
    click(&root, "update-apply").await;
    if has(&root, "busy-continue") {
        click(&root, "busy-continue").await;
    }
    settle_app().await;
    assert_eq!(fake.args_of("update_apply"), [serde_json::json!([DEMO])]);
    assert_eq!((fake.checks(DEMO), fake.checks(OTHER)), (3, 1));
}

/// 등록한 새 행과 새 프로젝트 적용으로 든 행은 그 행만 확인한다. 주기 조회·서버 알림·창 복귀로는 확인하지 않는다.
#[wasm_bindgen_test]
async fn app_checks_new_rows_only_and_never_in_the_background() {
    let fake = FakeApp::new();
    *fake.chosen.borrow_mut() = Ok(Some(FRESH.to_string()));
    *fake.add_answer.borrow_mut() = Some(Ok(listed(&[DEMO, FRESH])));
    let root = mount_app(&fake).await;
    assert_eq!((fake.checks(DEMO), fake.checks(FRESH)), (1, 0));
    press_app(&root, "프로젝트 추가").await;
    assert_eq!((fake.checks(DEMO), fake.checks(FRESH)), (1, 1));
    tick(&fake).await;
    tick(&fake).await;
    emit(&fake).await;
    set_visible(&fake, false).await;
    set_visible(&fake, true).await;
    assert!(fake.light_reads(DEMO) >= 4, "{:?}", fake.args_of("status"));
    assert_eq!((fake.checks(DEMO), fake.checks(FRESH)), (1, 1));

    let applied = FakeApp::new();
    *applied.chosen.borrow_mut() = Ok(Some(NEW_DEST.to_string()));
    let root = mount_app(&applied).await;
    press_app(&root, "새 프로젝트").await;
    press_app(&root, "폴더 선택").await;
    click(&root, "new-apply").await;
    settle_app().await;
    assert_eq!((applied.checks(DEMO), applied.checks(NEW_DEST), applied.count("update_check")), (1, 1, 2));
}

/// 확인 못 한 홈은 행에 `갱신 모름`(마우스 글은 까닭)과 갱신 탭의 `모름`·까닭 줄로 보이고, 받는 곳 없는 홈은 `받는 곳 없음` 이다.
#[wasm_bindgen_test]
async fn app_shows_an_unknown_check_and_a_missing_release_apart() {
    let fake = FakeApp::new();
    *fake.registered.borrow_mut() = listed(&[DEMO, OTHER]);
    *fake.check.borrow_mut() = Rc::new(|path| {
        if path == OTHER {
            Ok(check_document("no-release"))
        } else {
            Err(BridgeError { kind: "engine".to_string(), message: "pm 이 종료 코드 1 로 끝났다: [중단] 못 닿음".to_string(),
                              stderr: "[중단] 못 닿음 (curl 종료 코드 6: x)\n".to_string(), rc: Some(1) })
        }
    });
    let root = mount_app(&fake).await;
    assert_eq!((text_of(&root, "check-demo"), text_of(&root, "check-other")), ("갱신 모름".to_string(), "받는 곳 없음".to_string()));
    assert_eq!(by_testid(&root, "check-demo").get_attribute("title").as_deref(), Some("[중단] 못 닿음 (curl 종료 코드 6: x)\n"));
    assert!(!has(&root, "header-latest") && has(&root, "project-demo"));
    press_main_tab(&root, "갱신").await;
    settle_app().await;
    assert_eq!(text_of(&root, "update-latest"), "모름");
    assert_eq!(text_of(&root, "check-failure"), "최신 판을 확인하지 못했다 — pm 이 종료 코드 1 로 끝났다: [중단] 못 닿음");
}

/// App:373 — 적용이 끝나면 그 프로젝트가 목록에 서고 대화가 닫히며 설정 탭이 질문형으로 열린다.
#[wasm_bindgen_test]
async fn app_applied_project_is_listed_and_opens_question_mode() {
    let fake = FakeApp::new();
    *fake.chosen.borrow_mut() = Ok(Some(FRESH.to_string()));
    *fake.apply.borrow_mut() = Ok(ApplyResult { steps: three_steps(FRESH), ok: true, path: Some(FRESH.to_string()) });
    let root = mount_app(&fake).await;
    press_app(&root, "새 프로젝트").await;
    press_app(&root, "폴더 선택").await;
    assert_eq!(text_of(&root, "new-dest"), FRESH);
    click(&root, "new-apply").await;
    settle_app().await;
    assert!(has(&root, "project-fresh"));
    assert!(!has(&root, "new-project"));
    assert!(has(&root, "question-mode"), "{}", root.inner_html());
    assert_eq!(main_tab(&root, "설정").get_attribute("aria-selected").as_deref(), Some("true"));
    assert!(fake.args_of("conf_values").contains(&serde_json::json!([FRESH])));
    assert_eq!((fake.count("list_projects"), fake.light_reads(FRESH), fake.heavy_reads(FRESH)), (2, 1, 1));
}

// ── 앱의 더한 조건 (설계 10.3절) ──

/// 고른 프로젝트를 해제하면 남은 첫 행을 고른다(그 행의 무거운 절이 돈다). 해제에는 확인 대화가 없다.
#[wasm_bindgen_test]
async fn app_removing_the_selected_project_selects_the_first_remaining() {
    let fake = FakeApp::new();
    *fake.registered.borrow_mut() = listed(&[DEMO, OTHER]);
    let root = mount_app(&fake).await;
    assert!(find(&root, r#"[data-testid="project-demo"]"#).class_name().contains("bg-slate-100"));
    press_app(&root, "demo 등록 해제").await;
    assert_eq!(fake.args_of("remove_project"), [serde_json::json!([DEMO])]);
    assert!(!has(&root, "project-demo") && has(&root, "project-other"));
    assert!(find(&root, r#"[data-testid="project-other"]"#).class_name().contains("bg-slate-100"));
    assert_eq!(fake.heavy_reads(OTHER), 1);
    assert!(alerts(&root).is_empty());
}

/// 다른 프로젝트를 해제하면 고른 것은 그대로이고(남은 첫 행으로 옮기지 않는다), 누름이 그 행 고르기로 번지지 않는다.
#[wasm_bindgen_test]
async fn app_removing_another_project_keeps_selection() {
    const THIRD: &str = "/projects/third";
    let fake = FakeApp::new();
    *fake.registered.borrow_mut() = listed(&[DEMO, OTHER, THIRD]);
    let root = mount_app(&fake).await;
    click(&root, "project-third").await;
    settle_app().await;
    assert_eq!((fake.heavy_reads(DEMO), fake.heavy_reads(THIRD)), (1, 1));
    press_app(&root, "demo 등록 해제").await;
    assert_eq!(fake.args_of("remove_project"), [serde_json::json!([DEMO])]);
    assert!(!has(&root, "project-demo") && has(&root, "project-other") && has(&root, "project-third"));
    assert!(find(&root, r#"[data-testid="project-third"]"#).class_name().contains("bg-slate-100"));
    assert!(!find(&root, r#"[data-testid="project-other"]"#).class_name().contains("bg-slate-100"));
    assert_eq!((fake.heavy_reads(DEMO), fake.heavy_reads(OTHER), fake.heavy_reads(THIRD)), (1, 0, 1));
}

/// 등록이 실패하면 목록 오류 줄이 서고 목록은 그대로다. 다음 등록이 성공하면 오류 줄이 걷힌다.
#[wasm_bindgen_test]
async fn app_add_error_shows_the_list_error() {
    let fake = FakeApp::new();
    *fake.add_answer.borrow_mut() = Some(Err(bridge_error("invalid-path", "PM 홈이 아니다 (.project_manager/ 없음): /x", None)));
    let root = mount_app(&fake).await;
    press_app(&root, "프로젝트 추가").await;
    assert_eq!(alerts(&root), ["등록부를 읽지 못했다 — PM 홈이 아니다 (.project_manager/ 없음): /x"]);
    assert!(has(&root, "project-demo") && !has(&root, "project-new-thing"));
    assert_eq!(fake.all_light_reads(), 1);
    *fake.add_answer.borrow_mut() = Some(Ok(listed(&[DEMO, NEW_DEST])));
    press_app(&root, "프로젝트 추가").await;
    assert!(alerts(&root).is_empty() && has(&root, "project-new-thing"));
}

/// 해제가 실패하면 목록 오류 줄이 서고 행은 남는다.
#[wasm_bindgen_test]
async fn app_remove_error_shows_the_list_error() {
    let fake = FakeApp::new();
    *fake.remove_answer.borrow_mut() = Some(Err(bridge_error("invalid-path", "등록부를 쓰지 못했다", None)));
    let root = mount_app(&fake).await;
    press_app(&root, "demo 등록 해제").await;
    assert_eq!(alerts(&root), ["등록부를 읽지 못했다 — 등록부를 쓰지 못했다"]);
    assert!(has(&root, "project-demo"));
    assert!(find(&root, r#"[data-testid="project-demo"]"#).class_name().contains("bg-slate-100"));
}

/// 해제가 실패해 목록 오류 줄이 선 뒤 다음 해제가 성공하면 오류 줄이 걷히고 행이 빠진다.
#[wasm_bindgen_test]
async fn app_remove_success_clears_the_list_error() {
    let fake = FakeApp::new();
    *fake.remove_answer.borrow_mut() = Some(Err(bridge_error("invalid-path", "등록부를 쓰지 못했다", None)));
    let root = mount_app(&fake).await;
    press_app(&root, "demo 등록 해제").await;
    assert_eq!(alerts(&root), ["등록부를 읽지 못했다 — 등록부를 쓰지 못했다"]);
    *fake.remove_answer.borrow_mut() = None;
    press_app(&root, "demo 등록 해제").await;
    assert_eq!(fake.count("remove_project"), 2);
    assert!(!has(&root, "project-demo"), "{}", root.inner_html());
    assert!(alerts(&root).is_empty(), "{:?}", alerts(&root));
}

/// 시작의 목록 읽기가 실패하면 목록 오류 줄이 서고 행이 없다. 적용 성공 뒤 목록 다시 읽기가 성공하면 오류 줄이 걷히고 행이 선다.
#[wasm_bindgen_test]
async fn app_list_read_error_shows_and_a_later_read_clears_it() {
    let fake = FakeApp::new();
    fake.list_failures.set(1);
    let root = mount_app(&fake).await;
    assert_eq!(alerts(&root), ["등록부를 읽지 못했다 — 등록부가 JSON 이 아니다"]);
    assert!(!has(&root, "project-demo"));
    press_app(&root, "새 프로젝트").await;
    press_app(&root, "폴더 선택").await;
    click(&root, "new-apply").await;
    settle_app().await;
    assert_eq!(fake.count("list_projects"), 2);
    assert!(has(&root, "project-demo") && has(&root, "project-new-thing"), "{}", root.inner_html());
    assert!(alerts(&root).is_empty(), "{:?}", alerts(&root));
}

/// 추가의 폴더 고르기가 실패하면 조용히 넘어가지 않고 목록 오류 줄이 서며 등록을 부르지 않는다(React 와 다른 점 4).
#[wasm_bindgen_test]
async fn app_choose_folder_error_shows_the_list_error() {
    let fake = FakeApp::new();
    *fake.chosen.borrow_mut() = Err(bridge_error("not-allowed", "폴더 고르기 대화상자는 창에서만 열린다", Some(2)));
    let root = mount_app(&fake).await;
    press_app(&root, "프로젝트 추가").await;
    assert_eq!(alerts(&root), ["등록부를 읽지 못했다 — 폴더 고르기 대화상자는 창에서만 열린다"]);
    assert_eq!(fake.count("add_project"), 0);
}

/// 추가의 폴더 고르기를 취소하면 아무것도 부르지 않고 경고도 없다.
#[wasm_bindgen_test]
async fn app_choose_cancel_adds_nothing() {
    let fake = FakeApp::new();
    *fake.chosen.borrow_mut() = Ok(None);
    let root = mount_app(&fake).await;
    press_app(&root, "프로젝트 추가").await;
    assert_eq!((fake.count("choose_folder"), fake.count("add_project")), (1, 0));
    assert!(alerts(&root).is_empty());
}

/// 창 복귀 조회는 배경이고(거절돼도 경고 없이 마지막 값), 추가 뒤·적용 뒤 새 행 조회는 명시다(실패하면 그 행에 '먼저 갱신').
#[wasm_bindgen_test]
async fn app_window_return_is_background_and_reads_after_writes_are_explicit() {
    let fake = FakeApp::new();
    let busy = bridge_error("not-allowed", "/projects/demo 에 저장·적용(update_apply)이 도는 중이라 이 요청은 부르지 않았다.", Some(2));
    let old = bridge_error("old-generation", "먼저 갱신하라", Some(2));
    *fake.status.borrow_mut() = Rc::new(move |path, board, remote, earlier| {
        let light = !board && !remote;
        match path {
            DEMO if light && earlier >= 1 => Err(busy.clone()),
            FRESH | NEW_DEST if light => Err(old.clone()),
            _ => Ok(fixture()),
        }
    });
    *fake.chosen.borrow_mut() = Ok(Some(FRESH.to_string()));
    *fake.add_answer.borrow_mut() = Some(Ok(listed(&[DEMO, FRESH])));
    let root = mount_app(&fake).await;
    assert!(text_of(&root, "project-demo").contains("v1.7.13"));

    set_visible(&fake, false).await;
    set_visible(&fake, true).await;
    assert_eq!(fake.light_reads(DEMO), 2);
    let text = root.text_content().expect("글");
    assert!(text_of(&root, "project-demo").contains("v1.7.13"));
    assert!(!text_of(&root, "project-demo").contains("먼저 갱신") && !text.contains("조회 실패 (마지막 값 유지)"), "{text}");
    assert!(alerts(&root).is_empty(), "{:?}", alerts(&root));

    press_app(&root, "프로젝트 추가").await;
    assert_eq!(fake.light_reads(FRESH), 1);
    assert!(text_of(&root, "project-fresh").contains("먼저 갱신"), "{}", text_of(&root, "project-fresh"));

    *fake.chosen.borrow_mut() = Ok(Some(NEW_DEST.to_string()));
    press_app(&root, "새 프로젝트").await;
    press_app(&root, "폴더 선택").await;
    click(&root, "new-apply").await;
    settle_app().await;
    assert!(!has(&root, "new-project"));
    assert_eq!(fake.light_reads(NEW_DEST), 1);
    assert!(text_of(&root, "project-new-thing").contains("먼저 갱신"), "{}", text_of(&root, "project-new-thing"));
}

/// 시작과 고르기의 조회(무거운 절·설정 두 조회·원격 대조)는 명시다 — 마지막 값이 없을 때 실패하면 그 자리에 실패가 보인다.
#[wasm_bindgen_test]
async fn app_start_reads_are_explicit() {
    let fake = FakeApp::new();
    *fake.status.borrow_mut() = Rc::new(|_, board, remote, _| {
        if board {
            Err(bridge_error("old-generation", "먼저 갱신하라", Some(2)))
        } else if remote {
            Err(bridge_error("timeout", "원격이 응답하지 않았다", None))
        } else {
            Ok(fixture())
        }
    });
    fake.settings_fail_from.set(Some(0));
    let root = mount_app(&fake).await;
    assert_eq!((fake.heavy_reads(DEMO), fake.status_reads(DEMO, false, true), fake.count("conf_keys")), (1, 1, 1));
    assert!(text_of(&root, "area-heavy").contains("조회 실패 (마지막 값 유지)"), "{}", text_of(&root, "area-heavy"));
    press_main_tab(&root, "설정").await;
    assert!(root.text_content().expect("글").contains("설정을 읽지 못했습니다. 도는 중"), "{}", root.inner_html());
    press_main_tab(&root, "구성").await;
    let remote = root.query_selector(r#"[data-testid^="slot-remote-"]"#).expect("선택자").expect("슬롯 원격 줄")
        .text_content().expect("글");
    assert!(remote.contains("원격 확인 실패 — 원격이 응답하지 않았다"), "{remote}");
}

/// 서버 알림의 조회는 마지막 값이 없을 때도 배경이다 — 고른 프로젝트의 설정 조회가 실패해도 실패를 보이지 않고(불러오는 중),
/// 고른 것이 없을 때의 가벼운 절이 실패해도 행에 배지가 서지 않는다.
#[wasm_bindgen_test]
async fn app_event_reads_are_background_without_a_last_value() {
    let fake = FakeApp::new();
    drop(hold(&fake, "conf_keys"));
    fake.settings_fail_from.set(Some(1));
    let root = mount_app(&fake).await;
    emit(&fake).await;
    assert_eq!(fake.count("conf_keys"), 2);
    press_main_tab(&root, "설정").await;
    let text = root.text_content().expect("글");
    assert!(text.contains("설정을 불러오는 중입니다.") && !text.contains("설정을 읽지 못했습니다"), "{text}");

    let unselected = FakeApp::new();
    *unselected.registered.borrow_mut() = Vec::new();
    *unselected.chosen.borrow_mut() = Ok(Some(FRESH.to_string()));
    *unselected.add_answer.borrow_mut() = Some(Ok(listed(&[FRESH])));
    *unselected.status.borrow_mut() = Rc::new(|_, _, _, earlier| {
        if earlier >= 1 { Err(bridge_error("old-generation", "먼저 갱신하라", Some(2))) } else { Ok(fixture()) }
    });
    let root = mount_app(&unselected).await;
    press_app(&root, "프로젝트 추가").await;
    emit(&unselected).await;
    assert_eq!(unselected.light_reads(FRESH), 2);
    let row = text_of(&root, "project-fresh");
    assert!(row.contains("v1.7.13") && !row.contains("먼저 갱신"), "{row}");
}

/// 새로고침 단추의 무거운 절과 설정 두 조회는 명시다 — 무거운 절이 실패하면 보드 칸에 실패가 서고, 마지막 값이 없는 설정 조회가
/// 실패하면 설정 탭이 실패를 보인다.
#[wasm_bindgen_test]
async fn app_refresh_button_reads_heavy_and_settings_explicitly() {
    let fake = FakeApp::new();
    *fake.status.borrow_mut() = Rc::new(|_, board, _, earlier| {
        if board && earlier >= 1 { Err(bridge_error("old-generation", "먼저 갱신하라", Some(2))) } else { Ok(fixture()) }
    });
    drop(hold(&fake, "conf_keys"));
    fake.settings_fail_from.set(Some(1));
    let root = mount_app(&fake).await;
    assert!(!text_of(&root, "area-heavy").contains("조회 실패"));
    press_app(&root, "새로고침").await;
    assert_eq!((fake.heavy_reads(DEMO), fake.count("conf_keys")), (2, 2));
    assert!(text_of(&root, "area-heavy").contains("조회 실패 (마지막 값 유지)"), "{}", text_of(&root, "area-heavy"));
    press_main_tab(&root, "설정").await;
    assert!(root.text_content().expect("글").contains("설정을 읽지 못했습니다. 도는 중"), "{}", root.inner_html());
}

/// 설정을 저장한 뒤 가벼운 절 조회는 명시다 — 실패하면 현황 칸에 실패가 선다.
#[wasm_bindgen_test]
async fn app_save_rereads_light_explicitly() {
    let fake = FakeApp::new();
    *fake.status.borrow_mut() = Rc::new(|_, board, remote, earlier| {
        if !board && !remote && earlier >= 1 { Err(bridge_error("old-generation", "먼저 갱신하라", Some(2))) } else { Ok(fixture()) }
    });
    let root = mount_app(&fake).await;
    press_main_tab(&root, "설정").await;
    click(&root, "nav-ctx").await;
    find(&root, r#"input[aria-label="ctx.checkpoint_at_pct 직접 정함"]"#).click();
    settle().await;
    type_into(&root, "ctx.checkpoint_at_pct", "76").await;
    assert!(!text_of(&root, "area-light").contains("조회 실패"));
    click(&root, "save").await;
    settle_app().await;
    assert_eq!(fake.light_reads(DEMO), 2);
    assert!(text_of(&root, "area-light").contains("조회 실패 (마지막 값 유지)"), "{}", text_of(&root, "area-light"));
}

/// 행 동작 뒤(공용 탭 readonly 행의 [새로고침]) 가벼운 절·무거운 절 조회는 명시다 — 실패하면 두 칸에 실패가 선다.
#[wasm_bindgen_test]
async fn app_row_refresh_reads_light_and_heavy_explicitly() {
    let fake = FakeApp::new();
    *fake.status.borrow_mut() = Rc::new(|_, _, remote, earlier| {
        if !remote && earlier >= 1 { Err(bridge_error("old-generation", "먼저 갱신하라", Some(2))) } else { Ok(fixture()) }
    });
    let root = mount_app(&fake).await;
    press_testid(&root, "task-tab-shared").await;
    assert!(!text_of(&root, "area-light").contains("조회 실패") && !text_of(&root, "area-heavy").contains("조회 실패"));
    click(&root, "refresh-work/app_1").await;
    settle_app().await;
    assert_eq!((fake.light_reads(DEMO), fake.heavy_reads(DEMO)), (2, 2));
    assert!(text_of(&root, "area-light").contains("조회 실패 (마지막 값 유지)"), "{}", text_of(&root, "area-light"));
    assert!(text_of(&root, "area-heavy").contains("조회 실패 (마지막 값 유지)"), "{}", text_of(&root, "area-heavy"));
}

/// 다시 읽는 동안 온 알림 셋은 끝난 뒤 한 번으로 합쳐진다(React 와 다른 점 3).
#[wasm_bindgen_test]
async fn app_events_during_a_reread_are_read_once_after_it() {
    let fake = FakeApp::new();
    let root = mount_app(&fake).await;
    assert_eq!((fake.light_reads(DEMO), fake.heavy_reads(DEMO)), (1, 1));
    let open = hold(&fake, "status");
    emit(&fake).await;
    assert_eq!((fake.light_reads(DEMO), fake.heavy_reads(DEMO)), (2, 2));
    for _ in 0..3 {
        emit_now(&fake);
    }
    settle_app().await;
    assert_eq!((fake.light_reads(DEMO), fake.heavy_reads(DEMO)), (2, 2));
    open.send(()).expect("가벼운 절 답을 연다");
    settle_app().await;
    settle_app().await;
    assert_eq!((fake.light_reads(DEMO), fake.heavy_reads(DEMO), fake.count("conf_keys")), (3, 3, 3));
    assert!(alerts(&root).is_empty());
}

/// 갓 적용한 프로젝트 행을 다시 누르면(같은 행이라 다시 읽지 않는다) 질문형이 풀린다.
#[wasm_bindgen_test]
async fn app_clicking_the_applied_project_again_leaves_question_mode() {
    let fake = FakeApp::new();
    *fake.chosen.borrow_mut() = Ok(Some(FRESH.to_string()));
    *fake.apply.borrow_mut() = Ok(ApplyResult { steps: three_steps(FRESH), ok: true, path: Some(FRESH.to_string()) });
    let root = mount_app(&fake).await;
    press_app(&root, "새 프로젝트").await;
    press_app(&root, "폴더 선택").await;
    click(&root, "new-apply").await;
    settle_app().await;
    assert!(has(&root, "question-mode"));
    let heavy = fake.heavy_reads(FRESH);
    click(&root, "project-fresh").await;
    settle_app().await;
    assert!(!has(&root, "question-mode") && has(&root, "settings-nav"), "{}", root.inner_html());
    assert_eq!(fake.heavy_reads(FRESH), heavy);
    assert_eq!(main_tab(&root, "설정").get_attribute("aria-selected").as_deref(), Some("true"));
}

/// 고른 프로젝트와 같은 경로에 적용이 성공하면(등록부에 이미 있던 행) 그려진 탭 틀이 설정 탭으로 바뀌고 질문형으로 열린다.
#[wasm_bindgen_test]
async fn app_applied_path_equal_to_the_selection_opens_question_mode() {
    let fake = FakeApp::new();
    *fake.chosen.borrow_mut() = Ok(Some(DEMO.to_string()));
    *fake.apply.borrow_mut() = Ok(ApplyResult { steps: three_steps(DEMO), ok: true, path: Some(DEMO.to_string()) });
    let root = mount_app(&fake).await;
    assert_eq!(main_tab(&root, "현황").get_attribute("aria-selected").as_deref(), Some("true"));
    press_app(&root, "새 프로젝트").await;
    press_app(&root, "폴더 선택").await;
    click(&root, "new-apply").await;
    settle_app().await;
    assert_eq!(main_tab(&root, "설정").get_attribute("aria-selected").as_deref(), Some("true"));
    assert!(has(&root, "question-mode"), "{}", root.inner_html());
    assert_eq!(fake.heavy_reads(DEMO), 1);
    // 설정 탭이 편집형으로 열린 채 다시 적용하면 그려진 설정 탭이 질문형으로 바뀐다.
    click(&root, "project-demo").await;
    assert!(!has(&root, "question-mode") && has(&root, "settings-nav"));
    press_app(&root, "새 프로젝트").await;
    press_app(&root, "폴더 선택").await;
    click(&root, "new-apply").await;
    settle_app().await;
    assert!(has(&root, "question-mode"), "{}", root.inner_html());
}

/// 적용 답을 기다리는 동안 대화를 닫아도, 성공하면 그 프로젝트가 목록에 서고 질문형으로 열린다.
#[wasm_bindgen_test]
async fn app_closing_the_dialog_mid_apply_still_opens_the_applied_project() {
    let fake = FakeApp::new();
    *fake.chosen.borrow_mut() = Ok(Some(FRESH.to_string()));
    *fake.apply.borrow_mut() = Ok(ApplyResult { steps: three_steps(FRESH), ok: true, path: Some(FRESH.to_string()) });
    let root = mount_app(&fake).await;
    press_app(&root, "새 프로젝트").await;
    press_app(&root, "폴더 선택").await;
    let open = hold(&fake, "apply_new");
    click(&root, "new-apply").await;
    press_app(&root, "새 프로젝트 닫기").await;
    assert!(!has(&root, "new-project") && !has(&root, "project-fresh"));
    open.send(()).expect("적용 답을 연다");
    settle_app().await;
    settle_app().await;
    assert!(has(&root, "project-fresh") && has(&root, "question-mode"), "{}", root.inner_html());
    assert!(!has(&root, "new-project"));
    assert!(fake.args_of("conf_values").contains(&serde_json::json!([FRESH])));
}

/// 대화를 닫았다 다시 열면 모든 칸이 처음 값이고 기본값을 다시 받는다.
#[wasm_bindgen_test]
async fn app_reopened_dialog_starts_from_first_values() {
    let fake = FakeApp::new();
    let root = mount_app(&fake).await;
    press_app(&root, "새 프로젝트").await;
    press_app(&root, "폴더 선택").await;
    type_into(&root, "prefix", "pay").await;
    click(&root, "new-apply").await;
    assert!(has(&root, "prefix-confirm"));
    press_app(&root, "새 프로젝트 닫기").await;
    press_app(&root, "새 프로젝트").await;
    assert_eq!(text_of(&root, "new-dest"), "(고르지 않음)");
    assert_eq!(value_of(&root, r#"input[aria-label="prefix"]"#), "");
    assert!(disabled(&root, "new-apply") && !has(&root, "prefix-confirm"));
    assert_eq!(fake.count("apply_defaults"), 2);
}

// ── api.test.tsx (진짜 호출 자리와 브라우저 API 감싸개를 JS 가짜로) ──

fn js(body: &str) -> wasm_bindgen::JsValue {
    js_sys::Function::new_no_args(body).call0(&wasm_bindgen::JsValue::NULL).expect("시험 JS")
}

/// 진짜 `fetch` 를 두고 요청마다 [방법, 경로, 손님 머리, 본문] 을 적는 가짜로 바꾼다. 답은 `globalThis.__answer(경로)` 다.
fn fake_fetch(answer: &str) {
    js(&format!("globalThis.__fetched = []; globalThis.__realFetch = globalThis.__realFetch || window.fetch; \
                 globalThis.__answer = {answer}; \
                 window.fetch = async (request) => {{ const path = new URL(request.url).pathname; \
                 globalThis.__fetched.push([request.method, path, request.headers.get('X-Manager-Client'), await request.text()]); \
                 return new Response(globalThis.__answer(path), {{ headers: {{ 'Content-Type': 'application/json' }} }}); }};"));
}

fn restore_fetch() {
    js("window.fetch = globalThis.__realFetch;");
}

/// 가짜 fetch 기록 가운데 그 경로의 것만 (다른 시험의 앱이 부른 것을 섞지 않는다).
fn fetched(path: &str) -> Vec<Vec<String>> {
    let all: Vec<Vec<String>> = serde_json::from_str(&js("return JSON.stringify(globalThis.__fetched)").as_string().expect("기록"))
        .expect("기록 JSON");
    all.into_iter().filter(|request| request[1] == path).collect()
}

/// 이 시험이 바꾼 주소를 시험 전 주소로 되돌린다.
fn restore_address(address: &str) {
    js(&format!("window.history.replaceState({{}}, '', {});", serde_json::Value::String(address.to_string())));
}

fn address() -> String {
    js("return window.location.href").as_string().expect("주소")
}

/// api:35 — 이름 하나를 `POST /api/<이름>` 으로 한 번 부르고 본문은 `{"args": [...]}`, 답 JSON 을 그대로 읽는다.
#[wasm_bindgen_test]
async fn api_one_post_with_args_body() {
    fake_fetch("(path) => '{\"applied\": [\"delegate.model\"]}'");
    let mut updates = Edits::default();
    updates.set("delegate.model", Some("opus".to_string()));
    let reply: Result<ConfSaveResult, BridgeError> =
        pm_manager_ui::api::call(Call::ConfSave { path: DEMO.to_string(), updates }).await;
    restore_fetch();
    assert_eq!(reply.expect("가짜 답").applied, ["delegate.model"]);
    assert_eq!(fetched("/api/conf_save"),
               [strings(&["POST", "/api/conf_save", "browser", r#"{"args":["/projects/demo",{"delegate.model":"opus"}]}"#])]);
}

/// api:49 — 창 손님은 여는 주소의 질의(`?client=window`)로 갈리고 그 표시가 요청 머리에 실린다.
#[wasm_bindgen_test]
async fn api_window_client_header_follows_the_address_query() {
    let before = address();
    fake_fetch("(path) => '{\"projects\": []}'");
    restore_address("/");
    let browser: Result<ProjectsResponse, BridgeError> = pm_manager_ui::api::call(Call::ListProjects).await;
    restore_address("/?client=window");
    let window: Result<ProjectsResponse, BridgeError> = pm_manager_ui::api::call(Call::ListProjects).await;
    restore_address(&before);
    restore_fetch();
    assert!(browser.is_ok() && window.is_ok());
    let clients: Vec<String> = fetched("/api/list_projects").into_iter().map(|request| request[2].clone()).collect();
    assert_eq!(clients, ["browser", "window"]);
}

/// api:65 — 창이면 OS 대화(`pick_folder`)를, 브라우저면 경로 입력 창을 쓴다. 창의 답은 `{path}` 그대로다.
#[wasm_bindgen_test]
async fn api_window_chooses_with_pick_folder_and_browser_with_prompt() {
    let before = address();
    fake_fetch("(path) => '{\"path\": \"/projects/demo\"}'");
    js("globalThis.__prompted = 0; globalThis.__realPrompt = globalThis.__realPrompt || window.prompt; \
        window.prompt = () => { globalThis.__prompted += 1; return ' /projects/demo '; };");
    restore_address("/");
    let typed = pm_manager_ui::api::choose_folder().await;
    let prompted_in_browser = js("return globalThis.__prompted").as_f64();
    let picked_in_browser = fetched("/api/pick_folder").len();
    restore_address("/?client=window");
    let picked = pm_manager_ui::api::choose_folder().await;
    restore_address(&before);
    let prompted = js("return globalThis.__prompted").as_f64();
    js("window.prompt = globalThis.__realPrompt;");
    restore_fetch();
    assert_eq!(typed.expect("경로 입력").as_deref(), Some(DEMO));
    assert_eq!((prompted_in_browser, picked_in_browser), (Some(1.0), 0));
    assert_eq!(picked.expect("창의 폴더 고르기").as_deref(), Some(DEMO));
    assert_eq!(fetched("/api/pick_folder"), [strings(&["POST", "/api/pick_folder", "window", r#"{"args":[]}"#])]);
    assert_eq!(prompted, Some(1.0));
}

/// api:79 — 브라우저 경로 입력은 JS `trim` 과 같이 앞뒤를 빼고(U+FEFF·U+3000 포함), 취소(null)와 공백뿐인 글은 경로 없음이다.
#[wasm_bindgen_test]
fn env_prompt_trims_like_javascript_and_cancel_is_none() {
    js("globalThis.__realPrompt = globalThis.__realPrompt || window.prompt; \
        window.prompt = (label) => { globalThis.__label = label; return '\\uFEFF /p/x \\u3000'; };");
    let typed = pm_manager_ui::browser_env::prompt_folder();
    let label = js("return globalThis.__label").as_string();
    js("window.prompt = () => null;");
    let cancelled = pm_manager_ui::browser_env::prompt_folder();
    js("window.prompt = () => '  \\uFEFF ';");
    let blank = pm_manager_ui::browser_env::prompt_folder();
    js("window.prompt = globalThis.__realPrompt;");
    assert_eq!(typed.as_deref(), Some("/p/x"));
    assert_eq!(label.as_deref(), Some("프로젝트 폴더 경로"));
    assert_eq!((cancelled, blank), (None, None));
}

/// api:87 — 알림 스트림 하나를 `/events` 로 열고 알림마다(내용이 JSON 이 아니어도) 듣는 함수를 부르며, 구독을 버리면 닫는다.
/// 창 보임 감싸개도 문서의 `visibilityState` 를 읽고 바뀔 때마다 넘기며, 구독을 버리면 듣지 않는다.
#[wasm_bindgen_test]
fn env_one_event_stream_each_message_and_close_on_drop() {
    js("globalThis.__opened = []; globalThis.__RealEventSource = globalThis.__RealEventSource || globalThis.EventSource; \
        globalThis.EventSource = class { constructor(url) { this.url = url; this.closed = false; globalThis.__opened.push(this); } \
        close() { this.closed = true; } };");
    let seen = Rc::new(Cell::new(0usize));
    let counter = seen.clone();
    let subscription = pm_manager_ui::browser_env::subscribe_changes(Box::new(move || counter.set(counter.get() + 1)));
    let opened = (js("return globalThis.__opened.length").as_f64(), js("return globalThis.__opened[0].url").as_string());
    js("globalThis.__opened[0].onmessage({ data: '{\"name\": \"conf_save\", \"path\": \"/projects/demo\"}' }); \
        globalThis.__opened[0].onmessage({ data: 'not json' });");
    let open_before_drop = js("return globalThis.__opened[0].closed").as_bool();
    drop(subscription);
    let closed = js("return globalThis.__opened[0].closed").as_bool();
    js("globalThis.EventSource = globalThis.__RealEventSource;");
    assert_eq!(opened, (Some(1.0), Some("/events".to_string())));
    assert_eq!(seen.get(), 2);
    assert_eq!((open_before_drop, closed), (Some(false), Some(true)));

    js("globalThis.__visibility = 'hidden'; Object.defineProperty(document, 'visibilityState', \
        { configurable: true, get: () => globalThis.__visibility });");
    let first = pm_manager_ui::browser_env::visible();
    let changes = Rc::new(RefCell::new(Vec::new()));
    let log = changes.clone();
    let watching = pm_manager_ui::browser_env::on_visibility(Box::new(move |now| log.borrow_mut().push(now)));
    js("globalThis.__visibility = 'visible'; document.dispatchEvent(new Event('visibilitychange'));");
    let now_visible = pm_manager_ui::browser_env::visible();
    drop(watching);
    js("globalThis.__visibility = 'hidden'; document.dispatchEvent(new Event('visibilitychange'));");
    js("delete document.visibilityState;");
    assert_eq!((first, now_visible), (false, true));
    assert_eq!(*changes.borrow(), [true]);
}

/// api:102 — 진짜 `App` 은 알림을 받으면 같은 HTTP 자리(`POST /api/status`)로 다시 읽는다. 창이 안 보이는 채로 띄워 주기 조회를
/// 세우지 않는다(이 앱은 시험 뒤에도 남는다).
#[wasm_bindgen_test]
async fn app_production_wiring_reads_over_http_and_rereads_on_event() {
    let before = address();
    restore_address("/");
    js_sys::Reflect::set(&js_sys::global(), &"__statusFixture".into(),
                         &include_str!("../../pm-manager-model/tests/fixtures/status.sample.json").into())
        .expect("시험 자료 넣기");
    fake_fetch("(path) => path === '/api/list_projects' ? '{\"projects\": [{\"path\": \"/projects/demo\", \"name\": \"demo\"}]}' \
               : path === '/api/status' ? globalThis.__statusFixture \
               : path === '/api/conf_values' ? '{\"values\": {}}' : '{\"error\": {\"kind\": \"invalid-path\", \"message\": \"없음\", \
               \"stderr\": \"\", \"rc\": 2}}'");
    js("globalThis.__opened = []; globalThis.__RealEventSource = globalThis.__RealEventSource || globalThis.EventSource; \
        globalThis.EventSource = class { constructor(url) { this.url = url; this.closed = false; globalThis.__opened.push(this); } \
        close() { this.closed = true; } }; \
        globalThis.__visibility = 'hidden'; Object.defineProperty(document, 'visibilityState', \
        { configurable: true, get: () => globalThis.__visibility });");
    let root = mount(pm_manager_ui::App);
    for _ in 0..20 {
        if has(&root, "project-demo") && fetched("/api/status").len() >= 3 {
            break;
        }
        settle().await;
    }
    settle_app().await;
    let first = fetched("/api/status").len();
    let checks = fetched("/api/update_check");
    let streams = js("return globalThis.__opened.length").as_f64();
    js("globalThis.__opened[0].onmessage({ data: '{\"name\": \"update_apply\", \"path\": \"/projects/demo\"}' });");
    settle_app().await;
    let after = fetched("/api/status");
    let checks_after = fetched("/api/update_check").len();
    let clients: std::collections::BTreeSet<String> = after.iter().map(|request| request[2].clone()).collect();
    js("globalThis.EventSource = globalThis.__RealEventSource; delete document.visibilityState;");
    restore_fetch();
    restore_address(&before);
    assert!(has(&root, "project-demo"), "{}", root.inner_html());
    assert_eq!(streams, Some(1.0));
    assert!(first >= 3 && after.len() == first + 2, "알림 전 {first}, 뒤 {}", after.len());
    assert_eq!(checks, [strings(&["POST", "/api/update_check", "browser", r#"{"args":["/projects/demo"]}"#])]);
    assert_eq!(checks_after, 1);
    assert_eq!(clients.into_iter().collect::<Vec<_>>(), ["browser"]);
}

// ── 세션 목록 읽기, 끝내기, 이름 바꾸기 ─────────────────────────────

/// 가벼운 절을 읽을 때마다 목록을 한 번 읽는다. 다른 탭에서는 읽지 않고, 돌아오면 다시 읽는다. 고른 프로젝트 하나만 읽는다.
#[wasm_bindgen_test]
async fn sessions_are_read_once_per_light_read_while_the_status_tab_is_open() {
    let fake = FakeApp::new();
    *fake.registered.borrow_mut() = listed(&[DEMO, OTHER]);
    let root = mount_app(&fake).await;
    // 탭을 열 때의 것과 가벼운 절이 온 뒤의 것이 이어지면 한 번으로 합친다.
    assert_eq!(fake.args_of("session_list"), [serde_json::json!([DEMO])]);
    assert!(text_of(&root, "sessions-demo").starts_with("세션 5개"), "{}", root.inner_html());
    assert_eq!(["task-tab-live", "task-tab-demo", "task-tab-shared"].map(|tab| text_of(&root, tab)), ["live", "demo", "공용"]);
    tick(&fake).await;
    assert_eq!(fake.count("session_list"), 2);
    press_app(&root, "새로고침").await;
    assert_eq!(fake.count("session_list"), 3);
    press_main_tab(&root, "설정").await;
    tick(&fake).await;
    emit(&fake).await;
    assert_eq!(fake.count("session_list"), 3, "다른 탭에서 읽었다");
    press_main_tab(&root, "현황").await;
    settle_app().await;
    assert_eq!(fake.count("session_list"), 4);
    // 프로젝트를 바꾸면 앞 프로젝트의 목록이 남지 않는다.
    let _open = hold(&fake, "session_list");
    click(&root, "project-other").await;
    settle_app().await;
    assert_eq!(fake.args_of("session_list").last(), Some(&serde_json::json!([OTHER])));
    assert!(text_of(&root, "sessions-demo").starts_with("세션 목록을 읽는 중"), "{}", text_of(&root, "sessions-demo"));
}

/// 창을 가리면 서버 알림이 와도 읽지 않는다. 다시 보이면 한 번 읽는다.
#[wasm_bindgen_test]
async fn a_hidden_window_does_not_read_sessions() {
    let fake = FakeApp::new();
    let _root = mount_app(&fake).await;
    let before = fake.count("session_list");
    set_visible(&fake, false).await;
    let light = fake.light_reads(DEMO);
    emit(&fake).await;
    assert!(fake.light_reads(DEMO) > light, "가벼운 절은 읽는다");
    assert_eq!(fake.count("session_list"), before);
    set_visible(&fake, true).await;
    assert_eq!(fake.count("session_list"), before + 1);
}

/// 앞 읽기가 끝나기 전에는 다시 부르지 않고, 그 사이의 것은 한 번으로 합친다. 실패는 까닭과 마지막 목록이고, 쓰기가 도는 동안의 거절은 말하지
/// 않는다.
#[wasm_bindgen_test]
async fn a_slow_or_failed_read_keeps_the_last_list() {
    let fake = FakeApp::new();
    let open = hold(&fake, "session_list");
    let root = mount_app(&fake).await;
    assert_eq!(fake.count("session_list"), 1);
    tick(&fake).await;
    tick(&fake).await;
    assert_eq!(fake.count("session_list"), 1, "끝나기 전에 다시 불렀다");
    open.send(()).expect("목록 답을 연다");
    settle_app().await;
    assert_eq!(fake.count("session_list"), 2);
    *fake.sessions.borrow_mut() = Err(bridge_error("engine", "pm 이 종료 코드 1 로 끝났다", Some(1)));
    tick(&fake).await;
    assert!(text_of(&root, "progress-error").contains("종료 코드 1") && has(&root, "session-3") && has(&root, "work-C-refund"));
    *fake.sessions.borrow_mut() = Ok(sample_sessions());
    tick(&fake).await;
    assert!(!has(&root, "progress-error"));
    *fake.sessions.borrow_mut() = Err(bridge_error("not-allowed", "도는 중", Some(2)));
    tick(&fake).await;
    assert!(!has(&root, "progress-error") && has(&root, "session-3"));
}

/// 진행은 가벼운 절을 기다리지 않고 보인다. 여는 명령을 복사하고, 번호를 누르면 상세가 열리고 닫으면 그 번호로 돌아온다. 다시 읽어도 펼친 것이
/// 접히지 않는다.
#[wasm_bindgen_test]
async fn progress_is_shown_first_and_opens_what_it_names() {
    let fake = FakeApp::new();
    let light = hold(&fake, "status");
    let root = mount_app(&fake).await;
    assert!(!has(&root, "task-tab-demo"), "가벼운 절이 오지 않았다");
    assert!(text_of(&root, "progress").starts_with("내가 할 것 1") && has(&root, "work-C-coupon"), "{}", root.inner_html());
    let folded = by_testid(&root, "work-tickets-C-coupon");
    folded.set_attribute("open", "").expect("펼치기");
    light.send(()).expect("가벼운 절을 연다");
    settle_app().await;
    assert!(has(&root, "task-tab-demo"));
    let mut document = sample_sessions();
    document.progress.works[1].now = "developer-order 가 하는 중 (10분)".into();
    *fake.sessions.borrow_mut() = Ok(document);
    tick(&fake).await;
    assert!(text_of(&root, "work-C-coupon").contains("(10분)") && by_testid(&root, "work-tickets-C-coupon").has_attribute("open"));

    let root = mount_sessions(ok("")).await;
    COPY_WORKS.with(|works| works.set(false));
    click(&root, "todo-copy-5").await;
    assert_eq!(COPIED.with(|copied| copied.borrow().clone()), ["claude attach 50000000"]);
    assert_eq!(text_of(&root, "todo-command-5"), "claude attach 50000000");
    COPY_WORKS.with(|works| works.set(true));
    click(&root, "todo-copy-5").await;
    assert!(text_of(&root, "todo-5").ends_with("복사했다") && !has(&root, "todo-command-5"));
    click(&root, "work-open-T-0430").await;
    settle_app().await;
    assert_eq!(SHOWN.with(|asked| asked.borrow()[0].0.clone()), "T-0430");
    click(&root, "ticket-close").await;
    settle_app().await;
    assert_eq!(js("return document.activeElement.getAttribute('data-testid')").as_string().as_deref(), Some("work-open-T-0430"));
}

/// `demo` task 의 화면. 다시 읽기를 부르면 `RENAMED` 의 이름으로 바뀐 문서를 준다(이름 바꾸기 뒤의 앱과 같다). `leave` 는 가운데 탭이나
/// 프로젝트를 바꾼 것처럼 이 화면을 내린다.
fn session_tabs() -> Element {
    let mut shown = use_signal(|| true);
    let mut document = use_signal(fixture);
    let on_changed = use_callback(move |path: String| {
        CHANGED.with(|changed| changed.borrow_mut().push(path));
        if let Some(name) = RENAMED.with(|renamed| renamed.borrow().clone()) {
            document.write().tasks[0].name = name;
        }
    });
    let run = ProjectRun { runner: use_hook(fake_runner), path: DEMO.to_string(), status: Some(document()), on_changed, now: NOW_MS,
                           home: use_hook(fake_home), visible: true };
    let entry = Some(Entry { status: Some(document()), error: None, at: Some(1.0) });
    rsx! {
        ProjectRunProvider { run: Some(run),
            button { "data-testid": "leave", onclick: move |_| shown.set(false) }
            if shown() {
                StatusTab { light: entry.clone(), heavy: entry, remote: None }
            }
        }
    }
}

thread_local! {
    static RENAMED: RefCell<Option<String>> = const { RefCell::new(None) };
}

fn session_row(name: &str) -> SessionRow {
    sample_sessions().sessions.into_iter().find(|row| row.name == name).expect(name)
}

/// 다음 읽기가 `change` 로 고친 목록을 준다.
fn next_sessions(change: impl Fn(&mut Vec<SessionRow>)) {
    let mut document = sample_sessions();
    change(&mut document.sessions);
    SESSION_LISTS.with(|lists| *lists.borrow_mut() = vec![Ok(document)]);
}

async fn mount_sessions(reply: Outcome) -> web_sys::HtmlElement {
    reset(reply);
    RENAMED.with(|renamed| *renamed.borrow_mut() = None);
    let root = mount(session_tabs);
    settle_app().await;
    root
}

async fn approve(root: &web_sys::HtmlElement) {
    click(root, "confirm-approve").await;
    settle_app().await;
}

fn end_call(parts: &[&str]) -> (String, Vec<String>) {
    (DEMO.to_string(), strings(&[&["session", "end"], parts].concat()))
}

/// 맡은 일을 보인 뒤에만 강제로 끝낸다. 취소하면 부르지 않는다. 결과에는 엔진의 글이 접히지 않고 선다.
#[wasm_bindgen_test]
async fn ending_a_session_with_work_is_confirmed_then_forced() {
    let root = mount_sessions(ok("끝냄: developer-order (등록 번호 3)\n끄지 못함: 까닭\n")).await;
    click(&root, "session-end-3").await;
    let asked = text_of(&root, "confirm-dialog");
    assert!(asked.contains("developer-order 를 끝낸다. 계속?") && asked.contains("맡은 일: T-0012 구현 (65분).") && asked.contains("지금 일하는 중이다."), "{asked}");
    click(&root, "confirm-cancel").await;
    assert!(calls().is_empty() && !has(&root, "confirm-dialog"));
    // 분만 바뀐 것은 본 것과 같다.
    next_sessions(|rows| rows[2].work[0].text = "T-0012 구현 (66분)".into());
    click(&root, "session-end-3").await;
    let reads = SESSION_READS.with(Cell::get);
    approve(&root).await;
    assert_eq!(SESSION_READS.with(Cell::get), reads + 1, "승인한 뒤 다시 읽는다");
    assert_eq!(calls(), [end_call(&["developer-order", "--task", "demo", "--force"])]);
    assert_eq!(changed(), [DEMO]);
    let result = by_testid(&root, "session-end-result");
    assert!(result.text_content().expect("글").contains("끄지 못함: 까닭") && result.query_selector("details").expect("선택자").is_none());
}

/// 맡은 일이 없으면 강제하지 않는다. 엔진이 거절하면 그 글을 보이고, 다시 승인해야 강제한다.
#[wasm_bindgen_test]
async fn an_engine_refusal_is_shown_before_forcing() {
    let refusal = CommandResult { rc: 1, stdout: String::new(), stderr: REFUSAL.into() };
    let root = mount_sessions(Ok(refusal)).await;
    click(&root, "session-end-4").await;
    approve(&root).await;
    assert_eq!(calls(), [end_call(&["developer-order-hard", "--task", "demo"])]);
    let asked = text_of(&root, "confirm-dialog");
    assert!(asked.contains("그래도 끝낸다. 계속?") && asked.contains("멈춤: 기다리는 리뷰가 있다"), "{asked}");
    REPLY.with(|slot| *slot.borrow_mut() = Some(ok("끝냄\n")));
    approve(&root).await;
    assert_eq!(calls().last(), Some(&end_call(&["developer-order-hard", "--task", "demo", "--force"])));
    assert!(!has(&root, "confirm-dialog") && text_of(&root, "session-end-result").contains("끝냄"));
}

/// 승인한 사이에 보지 못한 일이 생기면 부르지 않고 새 내용으로 다시 묻는다. 없어진 세션과 읽지 못한 목록에서도 부르지 않는다. 본 일이 끝났으면
/// 강제하지 않는다.
#[wasm_bindgen_test]
async fn what_changed_after_the_question_is_asked_again() {
    let root = mount_sessions(ok("끝냄\n")).await;
    click(&root, "session-end-3").await;
    let new_work = SessionWork { target: "T-0013".into(), role: "developer".into(), since: "2026-12-25T12:47:00+09:00".into(), text: "T-0013 구현 (0분)".into() };
    next_sessions(|rows| rows[2].work.push(new_work.clone()));
    approve(&root).await;
    let asked = text_of(&root, "confirm-dialog");
    assert!(calls().is_empty() && asked.contains("그 사이 바뀌었다. 다시 확인한다.") && asked.contains("T-0013 구현 (0분)"), "{asked}");
    approve(&root).await;
    assert_eq!(calls().len(), 1, "새 내용을 보고 승인하면 부른다");

    click(&root, "session-end-4").await;
    next_sessions(|rows| rows[3].state = SessionState::Working);
    approve(&root).await;
    assert!(calls().len() == 1 && text_of(&root, "confirm-dialog").contains("지금 일하는 중이다."));
    click(&root, "confirm-cancel").await;

    click(&root, "session-end-3").await;
    next_sessions(|rows| rows.retain(|row| row.id != 3));
    approve(&root).await;
    assert!(calls().len() == 1 && text_of(&root, "session-end-result").contains("이미 끝난 세션이다"));

    click(&root, "session-end-3").await;
    SESSION_LISTS.with(|lists| *lists.borrow_mut() = vec![Err(bridge_error("timeout", "60초 안에 응답이 없다", None))]);
    approve(&root).await;
    assert!(calls().len() == 1 && text_of(&root, "session-end-result").contains("60초 안에 응답이 없다"));

    click(&root, "session-end-3").await;
    next_sessions(|rows| rows[2].work.clear());
    approve(&root).await;
    assert_eq!(calls().last(), Some(&end_call(&["developer-order", "--task", "demo"])));
}

const REFUSAL: &str = "멈춤: 기다리는 리뷰가 있다\n";

fn hold_next_list() -> oneshot::Sender<()> {
    let (open, gate) = oneshot::channel();
    LIST_GATE.with(|slot| *slot.borrow_mut() = Some(gate));
    open
}

/// 세션 표를 내린다. 다른 task 로 옮기거나 화면을 떠난다.
async fn leave_table(root: &web_sys::HtmlElement, to: &str) {
    if to == "leave" { click(root, to).await } else { press_testid(root, to).await }
    assert!(!has(root, "session-3"));
}

/// 끝내기를 승인하고 목록을 다시 읽는 동안 표를 떠난 뒤, 목록의 답을 놓는다. 답을 기다리는 일이 남아 있었는지를 돌려준다.
async fn approve_then_leave(root: &web_sys::HtmlElement, id: i64, to: &str) -> bool {
    click(root, &format!("session-end-{id}")).await;
    let open = hold_next_list();
    click(root, "confirm-approve").await;
    assert!(disabled(root, "session-end-3") && disabled(root, "session-end-4"), "도는 동안 끝내기를 끈다");
    leave_table(root, to).await;
    assert!(calls().is_empty());
    let waited = open.send(()).is_ok();
    settle_app().await;
    waited
}

/// 승인한 끝내기는 표를 떠나도 끝까지 가고, 한 번만 부른다.
#[wasm_bindgen_test]
async fn an_approved_end_goes_on_after_the_table_is_left() {
    for to in ["task-tab-live", "leave"] {
        let root = mount_sessions(ok("끝냄\n")).await;
        let waited = approve_then_leave(&root, 3, to).await;
        assert_eq!((waited, calls(), changed()), (true, vec![end_call(&["developer-order", "--task", "demo", "--force"])], strings(&[DEMO])), "{to}");
    }
}

/// 표를 떠난 뒤에도 승인한 것만 부른다. 그 사이 바뀌었거나 없어졌거나 읽지 못했으면 부르지 않고, 엔진이 거절해도 강제하지 않는다. 취소는 아무것도
/// 남기지 않는다.
#[wasm_bindgen_test]
async fn leaving_the_table_never_ends_what_was_not_approved() {
    let new_work = SessionWork { target: "T-0013".into(), role: "developer".into(), since: "2026-12-25T12:47:00+09:00".into(), text: "T-0013 구현 (0분)".into() };
    for to in ["task-tab-live", "leave"] {
        let root = mount_sessions(ok("끝냄\n")).await;
        next_sessions(|rows| rows[2].work.push(new_work.clone()));
        assert!(approve_then_leave(&root, 3, to).await && calls().is_empty(), "바뀜 {to}");

        let root = mount_sessions(ok("끝냄\n")).await;
        next_sessions(|rows| rows.retain(|row| row.id != 3));
        assert!(approve_then_leave(&root, 3, to).await && calls().is_empty(), "없어짐 {to}");

        let root = mount_sessions(ok("끝냄\n")).await;
        SESSION_LISTS.with(|lists| *lists.borrow_mut() = vec![Err(bridge_error("timeout", "60초 안에 응답이 없다", None))]);
        assert!(approve_then_leave(&root, 3, to).await && calls().is_empty(), "읽지 못함 {to}");

        let root = mount_sessions(Ok(CommandResult { rc: 1, stdout: String::new(), stderr: REFUSAL.into() })).await;
        assert!(approve_then_leave(&root, 4, to).await);
        assert_eq!(calls(), [end_call(&["developer-order-hard", "--task", "demo"])], "거절 {to}");

        let root = mount_sessions(ok("끝냄\n")).await;
        click(&root, "session-end-3").await;
        let reads = SESSION_READS.with(Cell::get);
        click(&root, "confirm-cancel").await;
        leave_table(&root, to).await;
        settle_app().await;
        assert!(calls().is_empty() && SESSION_READS.with(Cell::get) == reads, "취소 {to}");
    }
}

/// 프로젝트의 Reviewer 는 `공용` 탭에서 끝내고 이름을 바꾼다. 둘 다 확인을 거치고 명령에 `--task` 가 없다.
#[wasm_bindgen_test]
async fn the_reviewer_is_managed_in_the_shared_tab() {
    let root = mount_sessions(ok("끝냄\n")).await;
    assert!(!has(&root, "session-5"));
    press_testid(&root, "task-tab-shared").await;
    assert_eq!(text_of(&root, "task-tab-shared"), "공용");
    click(&root, "session-end-5").await;
    let asked = text_of(&root, "confirm-dialog");
    assert!(calls().is_empty() && asked.contains("code-reviewer 를 끝낸다. 계속?") && asked.contains("C-refund 리뷰 (12분, demo)"), "{asked}");
    approve(&root).await;
    assert_eq!(calls(), [end_call(&["code-reviewer", "--force"])]);
    preview_reply(Err(bridge_error("engine", "까닭", Some(1))));
    click(&root, "session-rename-5").await;
    fill(&root, "rename-new", "code-reviewer#2").await;
    click(&root, "rename-preview").await;
    settle_app().await;
    assert_eq!(previewed().last(), Some(&strings(&["session", "rename", "code-reviewer", "code-reviewer#2"])));
    assert_eq!(calls().len(), 1);
}

/// 여는 명령을 그대로 복사한다. 복사하지 못하면 골라 복사할 글로 보인다.
#[wasm_bindgen_test]
async fn the_open_command_is_copied_or_shown() {
    let root = mount_sessions(ok("")).await;
    click(&root, "session-copy-3").await;
    let command = session_row("developer-order").open_command.expect("여는 명령");
    assert_eq!(COPIED.with(|copied| copied.borrow().clone()), [command]);
    assert!(text_of(&root, "session-3").contains("복사했다") && !has(&root, "session-command-3"));
    COPY_WORKS.with(|works| works.set(false));
    click(&root, "session-copy-4").await;
    assert_eq!(text_of(&root, "session-command-4"), "claude attach 40000000");
    assert!(!text_of(&root, "session-3").contains("복사했다"), "마지막에 누른 줄에만 보인다");
}

fn preview_reply(reply: Result<serde_json::Value, BridgeError>) {
    let reply = reply.map(|value| serde_json::from_value(value).expect("미리보기"));
    FIX_REPLY.with(|slot| *slot.borrow_mut() = Some(reply));
}

fn previewed() -> Vec<Vec<String>> {
    PREVIEWED.with(|asked| asked.borrow().clone())
}

async fn fill(root: &web_sys::HtmlElement, testid: &str, value: &str) {
    change(root, &format!(r#"[data-testid="{testid}"]"#), value, "input").await;
}

/// 미리보기를 본 뒤에만 바꾼다. 칸을 고치면 다시 꺼진다. 거절이나 바꿀 것이 없는 답에서는 켜지지 않는다. 실행은 엔진이 준 낱말 그대로다.
#[wasm_bindgen_test]
async fn renaming_runs_only_what_the_preview_gave() {
    let root = mount_sessions(ok("바꾼 것\n")).await;
    click(&root, "rename-tickets-demo").await;
    assert!(disabled(&root, "rename-apply") && disabled(&root, "rename-preview"));
    fill(&root, "rename-old", "T-0012").await;
    fill(&root, "rename-new", " T-0112 ").await;
    let refusal = "멈춤: T-0112 는 이미 있다\n바뀐 것 없음\n";
    preview_reply(Err(BridgeError { stderr: refusal.into(), ..bridge_error("engine", "pm 이 종료 코드 1 로 끝났다", Some(1)) }));
    click(&root, "rename-preview").await;
    assert_eq!(previewed(), [strings(&["board", "reid", "T-0012=T-0112"])]);
    assert!(text_of(&root, "rename-refused") == refusal && disabled(&root, "rename-apply"));

    preview_reply(Ok(serde_json::json!({"changes": [], "lines": ["프리픽스 GHOST 를 쓰는 티켓이 없다"], "argv": ["board", "prefix", "rename", "GHOST", "SHOP"]})));
    change(&root, r#"[data-testid="rename-kind"]"#, "prefix", "change").await;
    assert!(!has(&root, "rename-refused"));
    fill(&root, "rename-old", "GHOST").await;
    fill(&root, "rename-new", "SHOP").await;
    enter(&root, r#"[data-testid="rename-new"]"#).await;
    assert!(text_of(&root, "rename-lines").contains("티켓이 없다") && disabled(&root, "rename-apply"));

    let words = ["board", "prefix", "rename", "ACME", "SHOP", "--user-ack", "SHOP"];
    preview_reply(Ok(serde_json::json!({"changes": [["T-ACME-1", "T-SHOP-1"], ["T-ACME-2", "T-SHOP-2"]],
                                        "lines": ["바꿀 것", "  새 프리픽스 SHOP 가 생긴다. 사용자가 확인하면 실행한다"], "argv": words})));
    fill(&root, "rename-old", "ACME").await;
    click(&root, "rename-preview").await;
    assert_eq!(previewed().last(), Some(&strings(&["board", "prefix", "rename", "ACME", "SHOP"])));
    assert!(text_of(&root, "rename-lines").contains("새 프리픽스 SHOP") && !disabled(&root, "rename-apply"));
    fill(&root, "rename-new", "SHOPS").await;
    assert!(disabled(&root, "rename-apply") && !has(&root, "rename-lines"), "고친 칸의 옛 미리보기가 남았다");
    fill(&root, "rename-new", "SHOP").await;
    click(&root, "rename-preview").await;
    assert!(calls().is_empty(), "미리보기는 실행하지 않는다");
    let open = hold_next_reply();
    click(&root, "rename-apply").await;
    assert!(disabled(&root, "rename-close") && disabled(&root, "rename-apply") && text_of(&root, "rename-dialog").contains("바꾸는 중"));
    open.send(()).expect("바꾸기 답을 연다");
    settle_app().await;
    assert_eq!(calls(), [(DEMO.to_string(), strings(&words))]);
    assert!(text_of(&root, "rename-done").contains("바뀐 이름: T-ACME-1 → T-SHOP-1 등 2개"));
    assert!(disabled(&root, "rename-apply") && !disabled(&root, "rename-close"));
    click(&root, "rename-close").await;
    assert!(!has(&root, "rename-dialog"));
}

/// task 이름을 바꾸면 창과 결과가 남고 새 이름의 탭이 골라진다. 실패하면 엔진의 글이 남고 탭은 그대로다. 세션은 그 task 를 함께 준다.
#[wasm_bindgen_test]
async fn a_renamed_task_stays_selected() {
    let root = mount_sessions(Ok(CommandResult { rc: 1, stdout: String::new(), stderr: "멈춤: 까닭\n바뀐 것 없음\n".into() })).await;
    let argv = ["config", "task", "rename", "demo", "shop"];
    preview_reply(Ok(serde_json::json!({"changes": [["demo", "shop"]], "lines": ["바꿀 것"], "argv": argv})));
    click(&root, "rename-task-demo").await;
    assert!(disabled(&root, "rename-old") && !disabled(&root, "rename-preview"));
    fill(&root, "rename-new", "shop").await;
    click(&root, "rename-preview").await;
    assert_eq!(previewed(), [strings(&argv)]);
    click(&root, "rename-apply").await;
    assert_eq!(previewed().len(), 2, "부르기 앞에 한 번 더 본다");
    assert!(text_of(&root, "rename-done").contains("바뀐 것 없음") && !text_of(&root, "rename-done").contains("바뀐 이름") && has(&root, "task-demo"));

    REPLY.with(|slot| *slot.borrow_mut() = Some(ok("바꾼 것\n")));
    RENAMED.with(|renamed| *renamed.borrow_mut() = Some("shop".to_string()));
    click(&root, "rename-preview").await;
    click(&root, "rename-apply").await;
    settle_app().await;
    assert!(has(&root, "task-shop") && text_of(&root, "rename-done").contains("바뀐 이름: demo → shop"), "{}", root.inner_html());
    click(&root, "rename-close").await;

    let root = mount_sessions(ok("")).await;
    preview_reply(Ok(serde_json::json!({"changes": [["order", "cart"]], "lines": ["바꿀 것"], "argv": ["session", "rename"]})));
    click(&root, "session-rename-3").await;
    fill(&root, "rename-new", "developer-cart").await;
    click(&root, "rename-preview").await;
    assert_eq!(previewed(), [strings(&["session", "rename", "developer-order", "developer-cart", "--task", "demo"])]);
}

/// 바꾸는 동안 화면을 떠나도 한 번 부르고 다시 읽는다. 미리보기만 하고 떠나면 부르지 않는다.
#[wasm_bindgen_test]
async fn a_rename_goes_on_after_the_screen_is_left() {
    let argv = ["config", "task", "rename", "demo", "shop"];
    for applies in [true, false] {
        let root = mount_sessions(ok("바꾼 것\n")).await;
        preview_reply(Ok(serde_json::json!({"changes": [["demo", "shop"]], "lines": ["바꿀 것"], "argv": argv})));
        click(&root, "rename-task-demo").await;
        fill(&root, "rename-new", "shop").await;
        click(&root, "rename-preview").await;
        if !applies {
            click(&root, "leave").await;
            settle_app().await;
            assert!(calls().is_empty() && changed().is_empty());
            continue;
        }
        let open = hold_next_reply();
        click(&root, "rename-apply").await;
        click(&root, "leave").await;
        let waited = open.send(()).is_ok();
        settle_app().await;
        assert_eq!((waited, calls(), changed()), (true, vec![(DEMO.to_string(), strings(&argv))], strings(&[DEMO])));
    }
}

/// 창이 열린 채 다른 대상을 고르면 그 대상의 새 창이다. 앞의 칸과 미리보기가 남지 않는다.
#[wasm_bindgen_test]
async fn another_target_opens_a_fresh_dialog() {
    let root = mount_sessions(ok("")).await;
    let words = ["session", "rename", "developer-order", "developer-cart", "--task", "demo"];
    preview_reply(Ok(serde_json::json!({"changes": [["developer-order", "developer-cart"]], "lines": ["바꿀 것"], "argv": words})));
    click(&root, "session-rename-3").await;
    fill(&root, "rename-new", "developer-cart").await;
    click(&root, "rename-preview").await;
    assert!(!disabled(&root, "rename-apply"));
    click(&root, "rename-task-demo").await;
    let value = |testid: &str| by_testid(&root, testid).unchecked_into::<web_sys::HtmlInputElement>().value();
    assert_eq!((value("rename-old"), value("rename-new"), has(&root, "rename-lines"), disabled(&root, "rename-apply")),
               ("demo".to_string(), "demo".to_string(), false, true));
}

/// 브라우저의 클립보드에 그 글을 넣는다. 거절과 클립보드가 없는 자리는 거짓이다.
#[wasm_bindgen_test]
async fn env_copy_answers_whether_it_worked() {
    let clipboard = |value: &str| js(&format!("Object.defineProperty(navigator, 'clipboard', {{ configurable: true, value: {value} }});"));
    clipboard("{ writeText: (text) => { globalThis.__copied = text; return Promise.resolve(); } }");
    let copied = pm_manager_ui::browser_env::copy_text("claude attach 1\n둘째 줄".to_string());
    assert_eq!(js("return globalThis.__copied").as_string().as_deref(), Some("claude attach 1\n둘째 줄"), "기다리기 전에 넘긴다");
    assert!(copied.await);
    clipboard("{ writeText: () => Promise.reject(new Error('no')) }");
    assert!(!pm_manager_ui::browser_env::copy_text("x".to_string()).await);
    clipboard("undefined");
    assert!(!pm_manager_ui::browser_env::copy_text("x".to_string()).await);
    js("delete navigator.clipboard;");
}

// ── 티켓 ──

/// 현황 탭 전체. `reread` 는 두 절을 다시 읽은 것과 같다.
fn ticket_tab() -> Element {
    let mut at = use_signal(|| 1.0);
    let mut shown = use_signal(|| true);
    let on_changed = use_callback(move |path: String| {
        CHANGED.with(|changed| changed.borrow_mut().push(path));
        at += 1.0;
    });
    let mut document = fixture();
    document.tasks[1].name = "coupon".to_string();
    let run = ProjectRun { runner: use_hook(fake_runner), path: DEMO.to_string(), status: Some(document.clone()), on_changed, now: NOW_MS,
                           home: use_hook(fake_home), visible: true };
    let entry = Some(Entry { status: Some(document), error: None, at: Some(at()) });
    rsx! {
        ProjectRunProvider { run: Some(run),
            button { "data-testid": "reread", onclick: move |_| at += 1.0 }
            button { "data-testid": "leave", onclick: move |_| shown.set(false) }
            if shown() {
                StatusTab { light: entry.clone(), heavy: entry, remote: None }
            }
        }
    }
}

async fn mount_tickets(reply: Outcome) -> web_sys::HtmlElement {
    reset(reply);
    let root = mount(ticket_tab);
    settle_app().await;
    root
}

async fn tap(root: &web_sys::HtmlElement, testid: &str) {
    click(root, testid).await;
    settle_app().await;
}

async fn choose(root: &web_sys::HtmlElement, testid: &str, value: &str) {
    change(root, &format!(r#"[data-testid="{testid}"]"#), value, "change").await;
    settle_app().await;
}

fn ticket_reads() -> Vec<bool> {
    TICKET_READS.with(|reads| reads.borrow().clone())
}

/// 그려진 줄의 번호.
fn drawn(root: &web_sys::HtmlElement) -> Vec<String> {
    let found = root.query_selector_all(r#"[data-testid^="open-"]"#).expect("선택자");
    (0..found.length()).map(|at| found.item(at).expect("번호").text_content().expect("글")).collect()
}

fn picked(root: &web_sys::HtmlElement, testid: &str) -> bool {
    by_testid(root, testid).unchecked_into::<web_sys::HtmlInputElement>().checked()
}

fn field(root: &web_sys::HtmlElement, testid: &str) -> String {
    by_testid(root, testid).unchecked_into::<web_sys::HtmlInputElement>().value()
}

fn focused(testid: &str) -> bool {
    let document = web_sys::window().expect("창").document().expect("문서");
    document.active_element().and_then(|element| element.get_attribute("data-testid")).as_deref() == Some(testid)
}

/// 꺼진 자리의 초점은 브라우저가 다음에 그릴 때 거둔다. 시험은 그 그리기를 기다리지 않는다.
fn lose_focus_of_disabled() {
    let active = web_sys::window().expect("창").document().expect("문서").active_element().expect("초점 요소");
    assert!(active.has_attribute("disabled") || active.tag_name() == "BODY", "{}", active.outer_html());
    active.unchecked_into::<web_sys::HtmlElement>().blur().expect("초점 거두기");
}

fn fix_preview(changes: &[&str], argv: &[&str], blocked: &[(&str, &str)]) {
    let changes: Vec<_> = changes.iter().map(|id| (id, "task demo → coupon")).collect();
    preview_reply(Ok(serde_json::json!({"changes": changes, "lines": ["바꿀 것", "  T-0421 task demo → coupon"], "argv": argv, "blocked": blocked})));
}

fn fix_answer(rc: i64, lines: &[&str], undo: Option<&[&str]>) -> Outcome {
    let stdout = serde_json::json!({"changes": [], "lines": lines, "undo": undo, "blocked": []}).to_string();
    Ok(CommandResult { rc, stdout, stderr: String::new() })
}

fn set_reply(reply: Outcome) {
    REPLY.with(|slot| *slot.borrow_mut() = Some(reply));
}

const MOVE: [&str; 4] = ["board", "edit", "T-0421", "--move-to=coupon"];

/// T-0421 을 골라 coupon 으로 옮기는 미리보기까지.
async fn preview_move(root: &web_sys::HtmlElement) {
    tap(root, "pick-T-0421").await;
    tap(root, "tickets-move").await;
    assert!(disabled(root, "tickets-preview") && disabled(root, "tickets-apply"));
    choose(root, "tickets-task", "coupon").await;
    fix_preview(&["T-0421"], &MOVE, &[]);
    tap(root, "tickets-preview").await;
    assert_eq!(previewed().last(), Some(&strings(&MOVE)));
}

/// task 마다 모아 보인다. 끝난 것은 사람이 고른 뒤에만 읽고, 없을 때 찾는 단추가 있다.
#[wasm_bindgen_test]
async fn tickets_are_found_and_ended_ones_are_read_on_request() {
    let root = mount_tickets(ok("")).await;
    assert_eq!((drawn(&root), ticket_reads()), (strings(&["T-0420", "T-0421", "T-0422", "T-0430"]), vec![false]));
    assert!(text_of(&root, "tickets-of-demo").contains("demo (3)") && text_of(&root, "ticket-T-0420").contains("먼저: T-0419"));
    fill(&root, "tickets-text", "결제 화면").await;
    assert_eq!((drawn(&root), text_of(&root, "tickets-count")), (strings(&["T-0420", "T-0422"]), "2장".to_string()));
    fill(&root, "tickets-text", "결제 API").await;
    assert!(text_of(&root, "tickets-none").contains("끝나지 않은 티켓에는 없다") && ticket_reads() == [false]);
    let (open, gate) = oneshot::channel();
    TICKET_GATE.with(|slot| *slot.borrow_mut() = Some(gate));
    tap(&root, "tickets-find-ended").await;
    assert!(has(&root, "tickets-waiting") && !has(&root, "tickets-none"));
    open.send(()).expect("목록 답을 연다");
    settle_app().await;
    assert_eq!((drawn(&root), ticket_reads()), (strings(&["T-0419", "T-0418"]), vec![false, true]));
    assert!(text_of(&root, "ticket-T-0418").contains("(두 번 냄 (T-0419 에 합침))") && !has(&root, "tickets-waiting"));
    fill(&root, "tickets-text", "없는 글").await;
    assert_eq!(text_of(&root, "tickets-none"), "없다");
    choose(&root, "tickets-state", "끝나지 않은 것").await;
    tap(&root, "reread").await;
    assert_eq!(ticket_reads(), [false, true, false, false]);
    TICKETS.with(|list| *list.borrow_mut() = Err(bridge_error("timeout", "60초 안에 응답이 없다", None)));
    fill(&root, "tickets-text", "").await;
    tap(&root, "reread").await;
    assert!(text_of(&root, "tickets-error").contains("60초 안에 응답이 없다") && drawn(&root).len() == 4, "마지막 목록은 남는다");
}

/// 고른 것은 다시 읽어도 남고, 사라지거나 걸러진 것은 빠진다.
#[wasm_bindgen_test]
async fn the_selection_follows_what_is_shown() {
    let root = mount_tickets(ok("")).await;
    tap(&root, "pick-of-demo").await;
    assert!(text_of(&root, "tickets-chosen").contains("3장") && picked(&root, "pick-of-demo"));
    tap(&root, "reread").await;
    assert!(text_of(&root, "tickets-chosen").contains("3장") && picked(&root, "pick-T-0421"));
    TICKETS.with(|list| list.borrow_mut().as_mut().expect("목록").tickets.retain(|row| row.id != "T-0421"));
    tap(&root, "reread").await;
    assert!(text_of(&root, "tickets-chosen").contains("2장"));
    TICKETS.with(|list| *list.borrow_mut() = Ok(sample_tickets()));
    tap(&root, "reread").await;
    assert!(text_of(&root, "tickets-chosen").contains("2장") && !picked(&root, "pick-T-0421"), "돌아온 것이 저절로 골라졌다");
    fill(&root, "tickets-text", "T-0420").await;
    fill(&root, "tickets-text", "").await;
    assert!(text_of(&root, "tickets-chosen").contains("1장") && !picked(&root, "pick-T-0422"), "보이지 않던 것이 골라져 있다");
    tap(&root, "pick-T-0420").await;
    assert!(!has(&root, "tickets-chosen") && !has(&root, "tickets-move"));
}

/// 미리 본 것만 옮기고, 이어서 되돌린다. 되돌리기도 먼저 보인다.
#[wasm_bindgen_test]
async fn a_move_is_previewed_applied_and_undone() {
    let root = mount_tickets(fix_answer(0, &["바꾼 것", "  T-0421 task demo → coupon"], Some(&["undo", "1a2b3c4"]))).await;
    preview_move(&root).await;
    assert!(calls().is_empty() && text_of(&root, "tickets-lines").contains("T-0421 task demo → coupon") && text_of(&root, "tickets-apply") == "옮기기");
    let open = hold_next_reply();
    by_testid(&root, "tickets-apply").click();
    tap(&root, "tickets-apply").await;
    assert!(disabled(&root, "tickets-apply") && disabled(&root, "pick-T-0420") && disabled(&root, "tickets-task") && text_of(&root, "tickets").contains("바꾸는 중"));
    open.send(()).expect("답을 연다");
    settle_app().await;
    let ran = |words: &[&str]| (DEMO.to_string(), strings(words));
    assert_eq!(calls(), [ran(&["board", "edit", "--json", "T-0421", "--move-to=coupon"])], "두 번 눌러도 한 번이다");
    assert_eq!((changed(), ticket_reads().len()), (strings(&[DEMO]), 2), "끝나면 다시 읽는다");
    assert!(text_of(&root, "tickets-done").contains("바꾼 것") && text_of(&root, "tickets-chosen").contains("0장") && !has(&root, "tickets-lines"));

    preview_reply(Ok(serde_json::json!({"changes": [["T-0421", "task coupon → demo"]], "lines": ["바꿀 것", "  T-0421 task coupon → demo"],
                                        "argv": ["undo", "1a2b3c4"], "blocked": []})));
    set_reply(fix_answer(0, &["되돌린 것"], None));
    tap(&root, "tickets-undo").await;
    assert_eq!((previewed().last(), calls().len()), (Some(&strings(&["undo", "1a2b3c4"])), 1));
    assert!(text_of(&root, "tickets-lines").contains("coupon → demo") && text_of(&root, "tickets-apply") == "되돌리기" && has(&root, "tickets-done"));
    tap(&root, "tickets-apply").await;
    assert_eq!(calls().last(), Some(&ran(&["undo", "--json", "1a2b3c4"])));
    assert!(text_of(&root, "tickets-done").contains("되돌린 것") && !has(&root, "tickets-undo"));
    tap(&root, "tickets-close").await;
    assert!(!has(&root, "tickets-done") && !has(&root, "tickets-close"));
}

/// 못 하는 것이 있으면 까닭과 할 수 있는 것만의 단추가 나온다. 하나도 못 하면 켜지지 않는다.
#[wasm_bindgen_test]
async fn only_the_possible_ones_run_when_some_are_blocked() {
    let root = mount_tickets(fix_answer(0, &["바꾼 것"], Some(&["undo", "1a2b3c4"]))).await;
    tap(&root, "pick-T-0420").await;
    tap(&root, "pick-T-0421").await;
    tap(&root, "tickets-discard").await;
    fill(&root, "tickets-into", "T-0419").await;
    assert!(disabled(&root, "tickets-preview"), "까닭이 없다");
    fill(&root, "tickets-reason", "--force").await;
    fix_preview(&["T-0421"], &["board", "discard", "T-0421", "--into=T-0419", "--reason=--force"], &[("T-0420", "잡은 티켓이다")]);
    by_testid(&root, "tickets-reason").focus().expect("초점");
    let (open, gate) = oneshot::channel();
    PREVIEW_GATE.with(|slot| *slot.borrow_mut() = Some(gate));
    enter(&root, r#"[data-testid="tickets-reason"]"#).await;
    lose_focus_of_disabled();
    open.send(()).expect("미리보기 답을 연다");
    settle_app().await;
    assert!(focused("tickets-apply"), "칸이 꺼지며 잃은 초점이 다음에 누를 단추로 간다");
    assert_eq!(previewed(), [strings(&["board", "discard", "T-0420", "T-0421", "--into=T-0419", "--reason=--force"])]);
    assert_eq!(text_of(&root, "tickets-apply"), "할 수 있는 1장만 버리기");
    by_testid(&root, "tickets-apply").focus().expect("초점");
    let open = hold_next_reply();
    tap(&root, "tickets-apply").await;
    lose_focus_of_disabled();
    open.send(()).expect("답을 연다");
    settle_app().await;
    assert_eq!(calls(), [(DEMO.to_string(), strings(&["board", "discard", "--json", "T-0421", "--into=T-0419", "--reason=--force"]))]);
    assert!(text_of(&root, "tickets-left") == "T-0420: 잡은 티켓이다" && focused("tickets-undo"));
    assert_eq!((field(&root, "tickets-reason"), field(&root, "tickets-into")), (String::new(), String::new()));

    tap(&root, "pick-T-0420").await;
    tap(&root, "tickets-reopen").await;
    assert!(!has(&root, "tickets-done") && !has(&root, "tickets-into"));
    fill(&root, "tickets-reason", "필요하다").await;
    fix_preview(&[], &[], &[("T-0420", "끝나지 않은 티켓이다")]);
    tap(&root, "tickets-preview").await;
    assert!(has(&root, "tickets-lines") && disabled(&root, "tickets-apply") && text_of(&root, "tickets-apply") == "다시 열기");
}

/// 프리픽스를 붙이고 뗀다. 처음 쓰는 프리픽스는 미리보기가 알리고, 엔진이 준 확인이 든 낱말을 그대로 부른다.
#[wasm_bindgen_test]
async fn a_prefix_is_put_on_and_taken_off() {
    let root = mount_tickets(fix_answer(0, &["바꾼 것", "  T-0421 → T-pay-0001"], Some(&["undo", "1a2b3c4"]))).await;
    tap(&root, "pick-T-0421").await;
    tap(&root, "tickets-prefix").await;
    assert!(!has(&root, "tickets-reason") && !disabled(&root, "tickets-preview"), "비우면 뗀다");
    fill(&root, "tickets-prefix-name", " pay ").await;
    let argv = ["board", "prefix", "set", "pay", "T-0421", "--user-ack", "pay"];
    preview_reply(Ok(serde_json::json!({"changes": [["T-0421", "T-pay-0001"]], "argv": argv, "blocked": [],
                                        "lines": ["바꿀 것", "  T-0421 → T-pay-0001", "  새 프리픽스 pay 가 생긴다. 사용자가 확인하면 실행한다"]})));
    tap(&root, "tickets-preview").await;
    assert_eq!(previewed(), [strings(&["board", "prefix", "set", "--", "pay", "T-0421"])]);
    assert!(text_of(&root, "tickets-lines").contains("새 프리픽스 pay 가 생긴다") && text_of(&root, "tickets-apply") == "프리픽스 바꾸기");
    tap(&root, "tickets-apply").await;
    assert_eq!(calls(), [(DEMO.to_string(), strings(&["board", "prefix", "set", "--json", "pay", "T-0421", "--user-ack", "pay"]))]);
    assert!(text_of(&root, "tickets-done").contains("T-pay-0001") && has(&root, "tickets-undo") && field(&root, "tickets-prefix-name").is_empty());

    tap(&root, "pick-T-0420").await;
    preview_reply(Ok(serde_json::json!({"changes": [], "lines": ["T-0420 는 이미 프리픽스가 없다", "바꿀 것이 없다"],
                                        "argv": ["board", "prefix", "set", "none", "T-0420"], "blocked": []})));
    tap(&root, "tickets-preview").await;
    assert_eq!(previewed().last(), Some(&strings(&["board", "prefix", "set", "--", "none", "T-0420"])));
    assert!(text_of(&root, "tickets-lines").contains("이미 프리픽스가 없다") && disabled(&root, "tickets-apply"));
}

/// 미리 본 뒤 바뀌었으면 부르지 않고 새것을 보인다. 그것을 보고 다시 눌러야 부른다.
#[wasm_bindgen_test]
async fn what_changed_after_the_preview_is_shown_again() {
    let root = mount_tickets(fix_answer(1, &["못 하는 것", "  T-0421: 그 사이 끝났다"], None)).await;
    preview_move(&root).await;
    fix_preview(&["T-0421"], &MOVE, &[("T-0420", "잡은 티켓이다")]);
    tap(&root, "tickets-apply").await;
    assert!(calls().is_empty() && changed().is_empty() && text_of(&root, "tickets-again").contains("그 사이 바뀌어"));
    assert!(has(&root, "tickets-lines") && text_of(&root, "tickets-apply") == "할 수 있는 1장만 옮기기");
    tap(&root, "tickets-apply").await;
    assert_eq!(calls().len(), 1);
    // 부르는 사이에 바뀌어 엔진이 거절했다. 고른 것과 글이 남고 다시 미리 봐야 한다.
    assert!(text_of(&root, "tickets-done").contains("그 사이 끝났다") && !has(&root, "tickets-left") && !has(&root, "tickets-undo"));
    assert!(text_of(&root, "tickets-chosen").contains("1장") && disabled(&root, "tickets-apply") && !disabled(&root, "tickets-preview"));

    // 부르기 앞의 미리보기가 실패하면 부르지 않는다.
    fix_preview(&["T-0421"], &MOVE, &[]);
    tap(&root, "tickets-preview").await;
    preview_reply(Err(bridge_error("engine", "원격을 읽지 못했다", Some(1))));
    tap(&root, "tickets-apply").await;
    assert!(calls().len() == 1 && text_of(&root, "tickets-refused").contains("실행하지 않았다. 원격을 읽지 못했다") && disabled(&root, "tickets-apply"));

    for (reply, text) in [(Ok(CommandResult { rc: 1, stdout: String::new(), stderr: "멈춤: 원격에 닿지 못했다\n".into() }), "원격에 닿지 못했다"),
                          (Err(bridge_error("timeout", "900초 안에 응답이 없다", None)), "목록에서 확인한다")] {
        set_reply(reply);
        fix_preview(&["T-0421"], &MOVE, &[]);
        tap(&root, "tickets-preview").await;
        tap(&root, "tickets-apply").await;
        assert!(text_of(&root, "tickets-done").contains(text) && text_of(&root, "tickets-chosen").contains("1장"), "{}", text_of(&root, "tickets-done"));
    }
}

/// 답을 기다리는 사이 칸을 고치면 옛 답을 보이지 않는다.
#[wasm_bindgen_test]
async fn a_late_preview_of_old_fields_is_dropped() {
    let root = mount_tickets(fix_answer(0, &["바꾼 것"], None)).await;
    tap(&root, "pick-T-0421").await;
    tap(&root, "pick-T-0420").await;
    tap(&root, "tickets-move").await;
    choose(&root, "tickets-task", "coupon").await;
    fix_preview(&["T-0421"], &MOVE, &[]);
    let (open, gate) = oneshot::channel();
    PREVIEW_GATE.with(|slot| *slot.borrow_mut() = Some(gate));
    tap(&root, "tickets-preview").await;
    assert!(text_of(&root, "tickets").contains("바뀔 것을 읽는 중") && disabled(&root, "tickets-preview"));
    TICKETS.with(|list| list.borrow_mut().as_mut().expect("목록").tickets.retain(|row| row.id != "T-0420"));
    tap(&root, "reread").await;
    open.send(()).expect("미리보기 답을 연다");
    settle_app().await;
    assert!(!has(&root, "tickets-lines") && disabled(&root, "tickets-apply") && !disabled(&root, "tickets-preview"));
}

/// 누른 일은 화면을 떠나도 끝까지 가고 한 번만 부른다.
#[wasm_bindgen_test]
async fn an_applied_fix_goes_on_after_the_screen_is_left() {
    let root = mount_tickets(fix_answer(0, &["바꾼 것"], None)).await;
    preview_move(&root).await;
    let (open, gate) = oneshot::channel();
    PREVIEW_GATE.with(|slot| *slot.borrow_mut() = Some(gate));
    tap(&root, "tickets-apply").await;
    tap(&root, "leave").await;
    assert!(!has(&root, "tickets") && calls().is_empty());
    open.send(()).expect("떠난 뒤에도 답을 기다린다");
    settle_app().await;
    assert_eq!((calls().len(), changed()), (1, strings(&[DEMO])));
}

/// 상세는 바뀐 칸만 보낸다. 목록이 다시 읽혀도 고치던 칸을 덮지 않고, 고친 뒤에는 그 티켓을 다시 읽는다.
#[wasm_bindgen_test]
async fn the_detail_edits_only_what_was_changed() {
    let root = mount_tickets(fix_answer(0, &["바꾼 것"], Some(&["undo", "1a2b3c4"]))).await;
    tap(&root, "open-T-0421").await;
    assert!(focused("ticket-detail"));
    assert!(text_of(&root, "ticket-detail").contains("이어받은 티켓"), "{}", text_of(&root, "ticket-detail"));
    assert!(disabled(&root, "ticket-preview"));
    assert_eq!((field(&root, "ticket-title"), field(&root, "ticket-touches")), ("쿠폰 만료 문구".to_string(), "crates, docs".to_string()));
    fill(&root, "ticket-title", "새 제목").await;
    fill(&root, "ticket-depends", "").await;
    tap(&root, "reread").await;
    assert_eq!((field(&root, "ticket-title"), SHOWN.with(|asked| asked.borrow().len())), ("새 제목".to_string(), 1));
    let words = ["board", "edit", "T-0421", "--title=새 제목", "--depends=-T-0419"];
    fix_preview(&["T-0421"], &words, &[]);
    tap(&root, "ticket-preview").await;
    assert_eq!(previewed(), [strings(&words)]);
    TICKETS.with(|list| list.borrow_mut().as_mut().expect("목록").tickets[1].title = "새 제목".to_string());
    tap(&root, "ticket-apply").await;
    assert_eq!(calls(), [(DEMO.to_string(), strings(&["board", "edit", "--json", "T-0421", "--title=새 제목", "--depends=-T-0419"]))]);
    assert_eq!(SHOWN.with(|asked| asked.borrow().clone()), vec![("T-0421".to_string(), false); 2]);
    assert!(field(&root, "ticket-depends") == "T-0419" && disabled(&root, "ticket-preview") && has(&root, "ticket-undo"), "다시 읽은 값이다");
    tap(&root, "ticket-close").await;
    assert!(!has(&root, "ticket-detail") && focused("open-T-0421"));
}

/// 이어진 번호를 눌러 옮겨 가고 [뒤로] 로 돌아온다. 적은 곳은 펼칠 때 읽는다. Escape 로 닫는다.
#[wasm_bindgen_test]
async fn related_tickets_open_and_go_back() {
    let root = mount_tickets(ok("")).await;
    tap(&root, "open-T-0421").await;
    tap(&root, "ticket-links").await;
    assert_eq!(SHOWN.with(|asked| asked.borrow().last().cloned()), Some(("T-0421".to_string(), true)));
    assert!(text_of(&root, "ticket-mentions").contains("T-0430-환불-안내.md:12 (2곳) T-0421 의 글을 따른다"), "{}", text_of(&root, "ticket-mentions"));
    tap(&root, "ticket-links").await;
    assert!(!has(&root, "ticket-mentions") && !has(&root, "ticket-back"));
    fill(&root, "ticket-title", "고치던 것").await;
    let (open, gate) = oneshot::channel();
    SHOW_GATE.with(|slot| *slot.borrow_mut() = Some(gate));
    tap(&root, "go-T-0430").await;
    assert!(text_of(&root, "ticket-detail").contains("티켓을 읽는 중") && !has(&root, "ticket-title"), "앞 티켓의 칸이 남았다");
    tap(&root, "ticket-back").await;
    open.send(()).expect("늦은 답");
    settle_app().await;
    assert_eq!(field(&root, "ticket-title"), "쿠폰 만료 문구", "늦은 답이 덮었다");
    SHOW_ERROR.with(|error| *error.borrow_mut() = Some(bridge_error("engine", "T-0430 을 읽지 못했다", Some(1))));
    tap(&root, "go-T-0430").await;
    assert!(text_of(&root, "ticket-error").contains("T-0430 을 읽지 못했다") && has(&root, "ticket-back"));
    let init = web_sys::KeyboardEventInit::new();
    init.set_bubbles(true);
    init.set_key("Escape");
    by_testid(&root, "ticket-detail").dispatch_event(&web_sys::KeyboardEvent::new_with_keyboard_event_init_dict("keydown", &init).expect("사건")).expect("보내기");
    settle_app().await;
    assert!(!has(&root, "ticket-detail"));
}

/// 티켓 1,224장: 처음에는 200줄만 그린다. 고르는 것도 그린 줄까지다. 읽고 거르는 시간을 적는다.
#[wasm_bindgen_test]
async fn a_large_board_draws_a_part_first() {
    let sample = sample_tickets().tickets;
    let tickets: Vec<TicketRow> = (0..1224).map(|at| {
        let mut row = sample[1].clone();
        (row.id, row.title) = (format!("T-{at:04}"), format!("{at}번째 티켓의 조금 긴 제목이며 결제와 쿠폰을 함께 다룬다"));
        row.task = if at % 3 == 0 { "coupon".into() } else { "demo".into() };
        row.touches = vec!["crates/pm-cli/src/board_edit.rs".into(); 12];
        row
    }).collect();
    reset(ok(""));
    TICKETS.with(|list| *list.borrow_mut() = Ok(TicketsDocument { tickets }));
    let root = mount(ticket_tab);
    settle_app().await;
    assert_eq!((drawn(&root).len(), text_of(&root, "tickets-count")), (200, "1224장".to_string()));
    tap(&root, "pick-of-demo").await;
    assert!(text_of(&root, "tickets-chosen").contains("200장"), "{}", text_of(&root, "tickets-chosen"));
    tap(&root, "tickets-more").await;
    assert_eq!(drawn(&root).len(), 400);
    fill(&root, "tickets-text", "1223번째").await;
    assert_eq!(drawn(&root), ["T-1223"]);
}
