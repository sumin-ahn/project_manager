//! 화면 조립과 조회 (`App.tsx`). wasm 전용.
//!
//! 시작 때 목록 1회 뒤 가벼운 절·원격 대조·새 판 확인(홈마다 한 번)을 함께 부른다. 고른 프로젝트가 바뀌면 무거운 절 1회와 설정
//! 두 조회, 새로고침 단추는 고른 프로젝트의 가벼운 절·무거운 절·설정 두 조회·원격 대조·새 판 확인이다. 갱신 탭을 열면 고른
//! 프로젝트의 새 판 확인, 프로젝트를 등록하거나 새 프로젝트를 적용하면 새로 든 행의 새 판 확인이다. 새 판 확인은 받는 곳에 닿는
//! 일이라 주기 조회·창 복귀·서버 알림으로는 부르지 않는다.
//! 설정 두 조회가 성공하면 위임 칸의 하네스 값마다 모델 목록을 배경으로 받아 둔다(실패는 말하지 않는다). 설정을 저장한
//! 뒤에는 그 프로젝트의 설정 두 조회와 가벼운 절을 다시 읽는다. 갱신을 적용한 뒤에는 그 프로젝트를 새로고침 단추와 같이 다시
//! 읽는다(적용 답을 기다리는 동안 탭이나 프로젝트를 바꿔도 적용한 프로젝트다). 어댑터 전체 보기는 프로젝트 목록의 [전체 보기] 로 열고 닫기 단추로 닫는다(닫으면 그 표를 버린다).
//!
//! 프로젝트 추가는 폴더를 골라 등록하고 등록부가 돌려준 새 행만 가벼운 절로 읽는다. 해제는 등록을 지우고, 고른 프로젝트를
//! 해제했으면 남은 첫 행을 고른다. 새 프로젝트 적용이 성공하면(대화를 닫았어도) 등록부를 다시 읽고 그 프로젝트를 골라 설정
//! 탭을 질문형으로 연다. 목록에서 행을 고르면 질문형 표시가 풀린다.
//!
//! 배경 조회(주기·창 복귀·서버 알림)는 실패해도 경고를 띄우지 않고 마지막 값을 둔다. 주기 조회는 창이 보이고 프로젝트가 있을
//! 때만 앞 조회가 끝난 뒤 `LIGHT_INTERVAL_MS` 를 기다려 가벼운 절을 부른다. 창이 다시 보이면 곧바로 가벼운 절을 한 번 읽는다.
//! 서버 알림(다른 손님의 저장·적용)은 내용을 읽지 않고 가벼운 절 전부와 고른 프로젝트의 무거운 절·설정 두 조회를 다시 읽는다.
//! 다시 읽는 동안 온 알림은 끝난 뒤 한 번으로 합친다. 현황 탭이 열려 있으면 가벼운 절을 읽을 때마다 고른 프로젝트의 세션과 끝나지 않은
//! 티켓의 목록도 한 번 읽는다(`session_table.rs`, `ticket_table.rs`). 끝난 티켓까지의 목록은 사람이 고른 뒤 무거운 절을 읽을 때마다다.
//!
//! `AppView` 는 바깥(뒤쪽 호출, 서버 알림, 창 보임, 기다림)을 주입 묶음으로 받는다. `App` 은 진짜 묶음을 만들어 넘긴다.

use crate::{api, browser_env, AdapterMatrix, AppBridge, AppCalls, AreaState, Header, MainTabs, NewProjectDialog, ProjectList,
            HomeBridge, HomeCalls, ProjectRun, RefreshBar, Runner, SettingsBridge, SettingsCalls, UpdateBridge, UpdateCalls};
use dioxus::prelude::*;
use futures::channel::{mpsc, oneshot};
use futures::future::join_all;
use futures::StreamExt;
use pm_manager_model::{merged, merged_settings, new_rows, prefetch_harnesses, selected_after_remove, BridgeError, CheckEntry,
                       ConfKeysDocument, ConfValues, Entry, Project, SettingsEntry};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use wasm_bindgen::JsCast;

/// 가벼운 절 주기 (밀리초).
const LIGHT_INTERVAL_MS: u32 = 5000;
/// 시각 글의 로케일 (`toLocaleTimeString("ko-KR", { hour12: false })`).
const CLOCK_LOCALE: &str = "ko-KR";
/// "설정 안 함 항목 보기" 를 남기는 브라우저 저장소 키 — 값은 "1" 또는 "0".
const SHOW_UNSET_KEY: &str = "pm.settings.showUnset";

fn now_ms() -> f64 {
    js_sys::Date::now()
}

fn clock(at: Option<f64>) -> String {
    let Some(at) = at else { return "조회 전".to_string() };
    let options = js_sys::Object::new();
    js_sys::Reflect::set(&options, &"hour12".into(), &false.into()).expect("시각 글 설정(hour12)을 넣지 못했다");
    js_sys::Date::new(&at.into()).to_locale_time_string_with_options(CLOCK_LOCALE, &options).into()
}

/// 브라우저 저장소의 함수 하나를 부른다(`localStorage.<name>(...)`).
fn storage_call(name: &str, args: &[wasm_bindgen::JsValue]) -> wasm_bindgen::JsValue {
    let storage = js_sys::Reflect::get(&js_sys::global(), &"localStorage".into()).expect("브라우저 저장소를 읽지 못했다");
    let function: js_sys::Function = js_sys::Reflect::get(&storage, &name.into()).expect("브라우저 저장소 함수가 없다")
        .dyn_into().expect("브라우저 저장소 함수가 함수가 아니다");
    function.apply(&storage, &args.iter().cloned().collect()).expect("브라우저 저장소 함수가 실패했다")
}

fn load_show_unset() -> bool {
    storage_call("getItem", &[SHOW_UNSET_KEY.into()]).as_string().as_deref() == Some("1")
}

fn save_show_unset(value: bool) {
    storage_call("setItem", &[SHOW_UNSET_KEY.into(), if value { "1" } else { "0" }.into()]);
}

/// 시각 글 (`new Date(iso).toLocaleString()`, 브라우저 기본 로케일).
fn local_time(iso: &str) -> String {
    let date = js_sys::Date::new(&iso.into());
    let function: js_sys::Function = js_sys::Reflect::get(&date, &"toLocaleString".into()).expect("toLocaleString 이 없다")
        .dyn_into().expect("toLocaleString 이 함수가 아니다");
    function.call0(&date).expect("시각 글을 만들지 못했다").as_string().expect("시각 글이 글이 아니다")
}

/// 영역별 조회 중 표시.
#[derive(Clone, Copy, Default)]
struct Busy {
    light: bool,
    heavy: bool,
    check: bool,
}

#[derive(Clone, Copy)]
struct State {
    calls: CopyValue<AppBridge>,
    /// 모델 목록 배경 선읽기가 쓰는 설정 탭 묶음(같은 함수를 두 묶음에 두지 않는다).
    settings_calls: CopyValue<SettingsBridge>,
    projects: Signal<Vec<Project>>,
    list_error: Signal<Option<BridgeError>>,
    light: Signal<HashMap<String, Entry>>,
    heavy: Signal<HashMap<String, Entry>>,
    /// 원격 대조 — 네트워크라 시작·새로고침 때만 돈다(주기 조회 없음).
    remote: Signal<HashMap<String, Entry>>,
    /// 새 판 확인 — 홈마다 마지막 답(실패도 그대로 넣는다).
    check: Signal<HashMap<String, CheckEntry>>,
    busy: Signal<Busy>,
    selected: Signal<Option<String>>,
    /// 프로젝트별 설정 두 조회의 마지막 값.
    settings: Signal<HashMap<String, SettingsEntry>>,
}

impl State {
    fn use_state(calls: AppBridge, settings_calls: SettingsBridge) -> Self {
        Self {
            calls: use_hook(|| CopyValue::new(calls)),
            settings_calls: use_hook(|| CopyValue::new(settings_calls)),
            projects: use_signal(Vec::new),
            list_error: use_signal(|| None),
            light: use_signal(HashMap::new),
            heavy: use_signal(HashMap::new),
            remote: use_signal(HashMap::new),
            check: use_signal(HashMap::new),
            busy: use_signal(Busy::default),
            selected: use_signal(|| None),
            settings: use_signal(HashMap::new),
        }
    }

    fn bridge(self) -> AppBridge {
        self.calls.read().clone()
    }

    fn paths(self) -> Vec<String> {
        self.projects.peek().iter().map(|project| project.path.clone()).collect()
    }

    async fn load_projects(mut self) -> Vec<Project> {
        match (self.bridge().0.list_projects)().await {
            Err(error) => {
                self.list_error.set(Some(error));
                Vec::new()
            }
            Ok(response) => {
                self.list_error.set(None);
                self.projects.set(response.projects.clone());
                if self.selected.peek().is_none() {
                    self.selected.set(response.projects.first().map(|project| project.path.clone()));
                }
                response.projects
            }
        }
    }

    async fn refresh_many(self, mut target: Signal<HashMap<String, Entry>>, paths: Vec<String>, with_remote: bool,
                          explicit: bool) {
        let bridge = self.bridge();
        let responses = join_all(paths.iter().map(|path| (bridge.0.status)(path.clone(), false, false, with_remote))).await;
        let at = now_ms();
        let mut map = target.write();
        for (path, response) in paths.into_iter().zip(responses) {
            let next = merged(map.get(&path), response, at, explicit);
            map.insert(path, next);
        }
    }

    async fn refresh_light(mut self, paths: Vec<String>, explicit: bool) {
        if paths.is_empty() {
            return;
        }
        self.busy.write().light = true;
        self.refresh_many(self.light, paths, false, explicit).await;
        self.busy.write().light = false;
    }

    async fn refresh_remote(self, paths: Vec<String>) {
        self.refresh_many(self.remote, paths, true, true).await;
    }

    async fn refresh_heavy(mut self, path: String, explicit: bool) {
        self.busy.write().heavy = true;
        let response = (self.bridge().0.status)(path.clone(), true, false, false).await;
        let at = now_ms();
        {
            let mut map = self.heavy.write();
            let next = merged(map.get(&path), response, at, explicit);
            map.insert(path, next);
        }
        self.busy.write().heavy = false;
    }

    /// 새 판 확인 — 홈마다 한 번 부르고 답(실패 포함)으로 바꿔 넣는다.
    async fn refresh_check(mut self, paths: Vec<String>) {
        if paths.is_empty() {
            return;
        }
        self.busy.write().check = true;
        let bridge = self.bridge();
        let replies = join_all(paths.iter().map(|path| (bridge.0.update_check)(path.clone()))).await;
        let at = now_ms();
        {
            let mut map = self.check.write();
            for (path, reply) in paths.into_iter().zip(replies) {
                map.insert(path, CheckEntry { reply, at });
            }
        }
        self.busy.write().check = false;
    }

    /// 설정 두 조회 — 키 레지스트리와 값 파일이다(판정은 가벼운 절의 `conf` 절이다). 둘 다 성공하면 모델 목록을 배경으로 받는다.
    /// 배경 조회(`explicit` 거짓)의 실패는 마지막 값을 그대로 둔다.
    async fn refresh_settings(mut self, path: String, explicit: bool) {
        let bridge = self.bridge();
        let (keys, values) = futures::join!((bridge.0.conf_keys)(path.clone()), (bridge.0.conf_values)(path.clone()));
        let ready = match (&keys, &values) {
            (Ok(keys), Ok(values)) => Some((keys.clone(), values.values.clone())),
            _ => None,
        };
        {
            let mut map = self.settings.write();
            let next = merged_settings(map.get(&path), keys, values, explicit);
            map.insert(path.clone(), next);
        }
        if let Some((keys, values)) = ready {
            self.prefetch_models(path, &keys, &values);
        }
    }

    /// 모델 목록 배경 선읽기 — 기다리지 않는다. 실패는 말하지 않는다(그 칸의 [목록 불러오기] 가 사유를 보인다).
    fn prefetch_models(self, path: String, keys: &ConfKeysDocument, values: &ConfValues) {
        let settings_calls = self.settings_calls.read().clone();
        for harness in prefetch_harnesses(keys, values) {
            let (mut settings, path) = (self.settings, path.clone());
            let models = (settings_calls.0.delegate_models)(path.clone(), harness.clone());
            spawn(async move {
                if let Ok(document) = models.await {
                    if let Some(entry) = settings.write().get_mut(&path) {
                        entry.models.insert(harness, document);
                    }
                }
            });
        }
    }

    /// 설정을 저장한 직후 — 설정 두 조회와 가벼운 절을 다시 읽는다(낙관적 갱신 없음).
    async fn reload_settings(self, path: String) {
        futures::join!(self.refresh_settings(path.clone(), true), self.refresh_light(vec![path], true));
    }

    /// 관리자가 그 프로젝트에 쓰기 동작을 한 직후 — 가벼운 절과 무거운 절 둘만 다시 읽는다.
    async fn refresh_after_action(self, path: String) {
        futures::join!(self.refresh_light(vec![path.clone()], true), self.refresh_heavy(path, true));
    }

    async fn refresh_selected(self) {
        let Some(path) = self.selected.peek().clone() else { return };
        self.refresh_project(path).await;
    }

    /// 새로고침 단추와 갱신 적용 뒤 — 그 프로젝트의 가벼운 절·무거운 절·설정 두 조회·원격 대조·새 판 확인을 다시 읽는다.
    async fn refresh_project(self, path: String) {
        futures::join!(self.refresh_light(vec![path.clone()], true), self.refresh_heavy(path.clone(), true),
                       self.refresh_settings(path.clone(), true), self.refresh_remote(vec![path.clone()]),
                       self.refresh_check(vec![path]));
    }

    /// 새로 든 행 — 가벼운 절과 새 판 확인.
    async fn read_new_rows(self, paths: Vec<String>) {
        futures::join!(self.refresh_light(paths.clone(), true), self.refresh_check(paths));
    }

    /// 서버 알림 — 가벼운 절 전부와, 고른 프로젝트가 있으면 그 무거운 절·설정 두 조회를 배경으로 다시 읽는다. 고른 프로젝트는
    /// 다시 읽는 지금의 값이다.
    async fn reread_on_event(self) {
        let paths = self.paths();
        let selected = self.selected.peek().clone();
        match selected {
            Some(path) => {
                futures::join!(self.refresh_light(paths, false), self.refresh_heavy(path.clone(), false),
                               self.refresh_settings(path, false));
            }
            None => self.refresh_light(paths, false).await,
        }
    }
}

fn area(entry: Option<&Entry>, busy: bool) -> AreaState {
    AreaState { clock: clock(entry.and_then(|last| last.at)), error: entry.and_then(|last| last.error.clone()), busy }
}

/// 브라우저 사건(Dioxus 밖)에서 불리는 듣는 함수의 신호를 앱 작업으로 넘기는 구독 하나. 구독은 앱과 함께 살고, 받는 쪽은 앱의
/// 작업이 한 번 꺼내 쓴다.
struct Listened<T> {
    _subscription: crate::Subscription,
    received: RefCell<Option<mpsc::UnboundedReceiver<T>>>,
}

impl<T> Listened<T> {
    fn take(&self) -> mpsc::UnboundedReceiver<T> {
        self.received.borrow_mut().take().expect("구독의 받는 쪽은 한 번만 꺼낸다")
    }
}

/// 주기 조회 — 창이 보이고 프로젝트가 있는 동안만 그려진다. 내려가면 기다림을 버리고, 다시 그려지면 새로 센다. 조회 자체는
/// App 의 작업이 하므로(`on_tick` 이 끝을 알리는 받는 쪽을 준다) 이 부품이 내려가도 조회 중 표시가 남지 않는다.
#[component]
fn LightTimer(calls: AppBridge, on_tick: Callback<(), oneshot::Receiver<()>>) -> Element {
    use_future(move || {
        let calls = calls.clone();
        async move {
            loop {
                (calls.0.sleep)(LIGHT_INTERVAL_MS).await;
                if on_tick.call(()).await.is_err() {
                    // 조회 작업이 끝을 알리지 않고 사라졌다 — 앱이 내려가는 중이다.
                    return;
                }
            }
        }
    });
    rsx! {}
}

/// 화면 전체. `calls` 는 앱과 새 프로젝트 대화가 바깥을 쓰는 자리, 나머지 넷은 행 동작·설정 탭·갱신 탭·현황 탭의 자리다.
#[component]
pub fn AppView(calls: AppBridge, runner: Runner, settings: SettingsBridge, update: UpdateBridge, home: HomeBridge) -> Element {
    let state = State::use_state(calls.clone(), settings.clone());
    let mut new_open = use_signal(|| false);
    // 갓 적용한 프로젝트 — 이 값이 서 있는 동안만 설정 탭이 질문형으로 열린다(목록에서 무엇이든 고르면 풀린다).
    let mut applied_path = use_signal(|| None::<String>);
    let mut visible = use_signal({
        let calls = calls.clone();
        move || (calls.0.visible)()
    });

    use_future(move || async move {
        let loaded = state.load_projects().await;
        let paths: Vec<String> = loaded.iter().map(|project| project.path.clone()).collect();
        futures::join!(state.refresh_light(paths.clone(), true), state.refresh_remote(paths.clone()), state.refresh_check(paths));
    });
    use_effect(move || {
        if let Some(path) = (state.selected)() {
            spawn(state.refresh_heavy(path.clone(), true));
            spawn(state.refresh_settings(path, true));
        }
    });

    // 서버 알림 — 신호 하나를 받으면 쌓인 신호를 모두 비운 뒤 다시 읽기 한 번을 끝까지 기다린다.
    let events = use_hook({
        let calls = calls.clone();
        move || {
            let (signal, received) = mpsc::unbounded::<()>();
            let subscription = (calls.0.subscribe_changes)(Box::new(move || {
                if signal.unbounded_send(()).is_err() {
                    // 받는 쪽(앱의 작업)이 없다 — 앱이 내려가는 중이라 다시 읽을 화면이 없다.
                }
            }));
            Rc::new(Listened { _subscription: subscription, received: RefCell::new(Some(received)) })
        }
    });
    use_future(move || {
        let events = events.clone();
        async move {
            let mut received = events.take();
            while received.next().await.is_some() {
                while received.try_recv().is_ok() {}
                state.reread_on_event().await;
            }
        }
    });

    // 창 보임 — 보이게 되면 곧바로 가벼운 절 한 번(배경), 안 보이면 주기 조회가 멈춘다.
    let shown = use_hook({
        let calls = calls.clone();
        move || {
            let (signal, received) = mpsc::unbounded::<bool>();
            let subscription = (calls.0.on_visibility)(Box::new(move |now| {
                if signal.unbounded_send(now).is_err() {
                    // 받는 쪽(앱의 작업)이 없다 — 앱이 내려가는 중이다.
                }
            }));
            Rc::new(Listened { _subscription: subscription, received: RefCell::new(Some(received)) })
        }
    });
    use_future(move || {
        let shown = shown.clone();
        async move {
            let mut received = shown.take();
            while let Some(now) = received.next().await {
                visible.set(now);
                if now {
                    spawn(state.refresh_light(state.paths(), false));
                }
            }
        }
    });
    let read_light_in_background = use_callback(move |_: ()| {
        let (finished, done) = oneshot::channel();
        spawn(async move {
            state.refresh_light(state.paths(), false).await;
            if finished.send(()).is_err() {
                // 주기 부품이 내려갔다 — 끝을 기다리는 쪽이 없다.
            }
        });
        done
    });

    let mut list_error = state.list_error;
    let mut projects = state.projects;
    let mut chosen = state.selected;
    let add_project = use_callback({
        let calls = calls.clone();
        move |_: ()| {
            let calls = calls.clone();
            spawn(async move {
                let picked = match (calls.0.choose_folder)().await {
                    Err(error) => {
                        list_error.set(Some(error));
                        return;
                    }
                    Ok(None) => return,
                    Ok(Some(picked)) => picked,
                };
                let before = projects.peek().clone();
                // 고른 표기는 등록 인자로만 쓴다 — 새 행의 조회 키는 등록부가 돌려준 표기다(심볼릭 링크·끝 슬래시가 풀린다).
                match (calls.0.add_project)(picked).await {
                    Err(error) => list_error.set(Some(error)),
                    Ok(response) => {
                        list_error.set(None);
                        projects.set(response.projects.clone());
                        state.read_new_rows(new_rows(&before, &response.projects)).await;
                    }
                }
            });
        }
    });
    let remove_project = use_callback({
        let calls = calls.clone();
        move |path: String| {
            let calls = calls.clone();
            spawn(async move {
                match (calls.0.remove_project)(path.clone()).await {
                    Err(error) => list_error.set(Some(error)),
                    Ok(response) => {
                        list_error.set(None);
                        let next = selected_after_remove(chosen.peek().as_deref(), &path, &response.projects);
                        projects.set(response.projects);
                        if *chosen.peek() != next {
                            chosen.set(next);
                        }
                    }
                }
            });
        }
    });
    // 적용 성공 — 대화를 닫고 등록부를 다시 읽어 그 프로젝트를 골라 질문형 설정으로 넘긴다.
    let open_applied = use_callback(move |path: String| {
        new_open.set(false);
        spawn(async move {
            state.load_projects().await;
            if chosen.peek().as_deref() != Some(path.as_str()) {
                chosen.set(Some(path.clone()));
            }
            applied_path.set(Some(path.clone()));
            state.read_new_rows(vec![path]).await;
        });
    });

    let selected = (state.selected)();
    let pick = |map: Signal<HashMap<String, Entry>>| selected.as_ref().and_then(|path| map.read().get(path).cloned());
    let light = pick(state.light);
    let heavy = pick(state.heavy);
    let remote = pick(state.remote);
    let check = selected.as_ref().and_then(|path| state.check.read().get(path).cloned());
    let name = state.projects.read().iter()
        .find(|project| Some(&project.path) == selected.as_ref())
        .map(|project| project.name.clone())
        .unwrap_or_default();
    let busy = (state.busy)();
    let on_changed = use_callback(move |path: String| {
        spawn(state.refresh_after_action(path));
    });
    let on_reload_settings = use_callback(move |path: String| {
        spawn(state.reload_settings(path));
    });
    let on_applied = use_callback(move |path: String| {
        spawn(state.refresh_project(path));
    });
    let on_open_update = use_callback(move |_: ()| {
        if let Some(path) = state.selected.peek().clone() {
            spawn(state.refresh_check(vec![path]));
        }
    });
    let mut matrix_open = use_signal(|| false);
    let project_settings = selected.as_ref().and_then(|path| state.settings.read().get(path).cloned());
    let run = selected.clone().map(|path| ProjectRun {
        runner: runner.clone(),
        path,
        status: light.as_ref().and_then(|last| last.status.clone()),
        on_changed: on_changed.into(),
        now: now_ms(),
        home: home.clone(),
        visible: visible(),
    });
    let start_asking = selected.is_some() && selected == applied_path();
    let timer_on = visible() && !state.projects.read().is_empty();

    rsx! {
        div { class: "flex h-screen bg-white text-[13px] text-slate-800",
            ProjectList {
                projects: (state.projects)(),
                light: (state.light)(),
                check: (state.check)(),
                selected: selected.clone(),
                list_error: (state.list_error)(),
                // 고르면 질문형 표시가 풀린다. 같은 프로젝트를 다시 골라도 무거운 절을 다시 부르지 않는다(React 의 같은 값 상태와 같음).
                on_select: move |path: String| {
                    if applied_path.peek().is_some() {
                        applied_path.set(None);
                    }
                    if chosen.peek().as_deref() != Some(path.as_str()) {
                        chosen.set(Some(path));
                    }
                },
                on_open_matrix: move |_| matrix_open.set(true),
                on_new: move |_| new_open.set(true),
                on_add: move |_| add_project.call(()),
                on_remove: move |path: String| remove_project.call(path),
            }
            main { class: "relative flex min-w-0 flex-1 flex-col",
                Header { name, entry: light.clone(), check: check.clone() }
                RefreshBar {
                    light: area(light.as_ref(), busy.light),
                    heavy: area(heavy.as_ref(), busy.heavy),
                    check: AreaState { clock: clock(check.as_ref().map(|last| last.at)), error: None, busy: busy.check },
                    on_refresh: move |_| { spawn(state.refresh_selected()); },
                }
                MainTabs { light, heavy, remote, run, settings: project_settings, settings_bridge: settings, on_reload_settings,
                           check, update_bridge: update.clone(), on_applied, on_open_update, start_asking }
                if matrix_open() {
                    AdapterMatrix { bridge: update, on_close: move |_| matrix_open.set(false) }
                }
                if new_open() {
                    NewProjectDialog { bridge: calls.clone(), on_close: move |_| new_open.set(false), on_applied: open_applied }
                }
            }
            if timer_on {
                LightTimer { calls: calls.clone(), on_tick: read_light_in_background }
            }
        }
    }
}

/// 진짜 묶음 다섯(뒤쪽 호출, 서버 알림, 창 보임, 브라우저 타이머·저장소·시각 글·클립보드)을 만들어 `AppView` 에 넘긴다.
#[component]
pub fn App() -> Element {
    let calls = use_hook(|| AppBridge::new(AppCalls {
        list_projects: Box::new(|| Box::pin(api::list_projects())),
        add_project: Box::new(|path| Box::pin(api::add_project(path))),
        remove_project: Box::new(|path| Box::pin(api::remove_project(path))),
        status: Box::new(|path, with_board, with_adapters, with_remote| {
            Box::pin(api::status(path, with_board, with_adapters, with_remote))
        }),
        conf_keys: Box::new(|path| Box::pin(api::conf_keys(path))),
        conf_values: Box::new(|path| Box::pin(api::conf_values(path))),
        update_check: Box::new(|path| Box::pin(api::update_check(path))),
        apply_defaults: Box::new(|| Box::pin(api::apply_defaults())),
        apply_new: Box::new(|project| Box::pin(api::apply_new(project))),
        choose_folder: Box::new(|| Box::pin(api::choose_folder())),
        subscribe_changes: Box::new(browser_env::subscribe_changes),
        visible: Box::new(browser_env::visible),
        on_visibility: Box::new(browser_env::on_visibility),
        sleep: Box::new(|milliseconds| Box::pin(gloo_timers::future::TimeoutFuture::new(milliseconds))),
    }));
    let runner = use_hook(|| Runner::new(|path, argv| Box::pin(api::run(path, argv))));
    let settings = use_hook(|| SettingsBridge::new(SettingsCalls {
        conf_save: Box::new(|path, updates| Box::pin(api::conf_save(path, updates))),
        conf_reset: Box::new(|path, key| Box::pin(api::conf_reset(path, key))),
        delegate_models: Box::new(|path, harness| Box::pin(api::delegate_models(path, harness))),
        upstream_set: Box::new(|path, value| Box::pin(api::upstream_set(path, value))),
        load_show_unset: Box::new(load_show_unset),
        save_show_unset: Box::new(save_show_unset),
        local_time: Box::new(local_time),
    }));
    let update = use_hook(|| UpdateBridge::new(UpdateCalls {
        update_preview: Box::new(|path| Box::pin(api::update_preview(path))),
        update_apply: Box::new(|path| Box::pin(api::update_apply(path))),
        adapters: Box::new(|path| Box::pin(api::adapters(path))),
        adapter_accept: Box::new(|path, relpath| Box::pin(api::adapter_accept(path, relpath))),
        adapter_matrix: Box::new(|| Box::pin(api::adapter_matrix())),
    }));
    let home = use_hook(|| HomeBridge::new(HomeCalls {
        sessions: Box::new(|path| Box::pin(api::session_list(path))),
        tickets: Box::new(|path, ended| Box::pin(api::ticket_list(path, ended))),
        ticket: Box::new(|path, id, links| Box::pin(api::ticket_show(path, id, links))),
        preview: Box::new(|path, argv| Box::pin(api::preview(path, argv))),
        copy: Box::new(browser_env::copy_text),
    }));
    rsx! { AppView { calls, runner, settings, update, home } }
}
