//! 화면 조립과 조회 (`App.tsx` 의 이 티켓 범위). wasm 전용.
//!
//! 시작 때 목록 1회 뒤 가벼운 절·최신 태그·원격 대조를 함께 부른다. 고른 프로젝트가 바뀌면 무거운 절 1회,
//! 새로고침 단추는 고른 프로젝트의 가벼운 절·무거운 절·최신 태그·원격 대조, 갱신 탭을 열면 최신 태그다.
//! 주기 조회는 앞 조회가 끝난 뒤 `LIGHT_INTERVAL_MS` 를 기다려 가벼운 절을 부르는 배경 조회다.

use crate::{api, AreaState, Header, MainTabs, ProjectList, ProjectRun, RefreshBar, Runner};
use dioxus::prelude::*;
use futures::future::join_all;
use pm_manager_model::{latest_tag_of, merged, BridgeError, Entry, Project, TagsResponse};
use std::collections::HashMap;

/// 가벼운 절 주기 (밀리초).
const LIGHT_INTERVAL_MS: u32 = 5000;
/// 시각 글의 로케일 (`toLocaleTimeString("ko-KR", { hour12: false })`).
const CLOCK_LOCALE: &str = "ko-KR";

fn now_ms() -> f64 {
    js_sys::Date::now()
}

fn clock(at: Option<f64>) -> String {
    let Some(at) = at else { return "조회 전".to_string() };
    let options = js_sys::Object::new();
    js_sys::Reflect::set(&options, &"hour12".into(), &false.into()).expect("시각 글 설정(hour12)을 넣지 못했다");
    js_sys::Date::new(&at.into()).to_locale_time_string_with_options(CLOCK_LOCALE, &options).into()
}

/// 영역별 조회 중 표시.
#[derive(Clone, Copy, Default)]
struct Busy {
    light: bool,
    heavy: bool,
    tags: bool,
}

#[derive(Clone, Copy)]
struct State {
    projects: Signal<Vec<Project>>,
    list_error: Signal<Option<BridgeError>>,
    light: Signal<HashMap<String, Entry>>,
    heavy: Signal<HashMap<String, Entry>>,
    /// 원격 대조 — 네트워크라 시작·새로고침 때만 돈다(주기 조회 없음).
    remote: Signal<HashMap<String, Entry>>,
    tags: Signal<Option<TagsResponse>>,
    tags_error: Signal<Option<BridgeError>>,
    tags_at: Signal<Option<f64>>,
    busy: Signal<Busy>,
    selected: Signal<Option<String>>,
}

impl State {
    fn use_state() -> Self {
        Self {
            projects: use_signal(Vec::new),
            list_error: use_signal(|| None),
            light: use_signal(HashMap::new),
            heavy: use_signal(HashMap::new),
            remote: use_signal(HashMap::new),
            tags: use_signal(|| None),
            tags_error: use_signal(|| None),
            tags_at: use_signal(|| None),
            busy: use_signal(Busy::default),
            selected: use_signal(|| None),
        }
    }

    fn paths(self) -> Vec<String> {
        self.projects.peek().iter().map(|project| project.path.clone()).collect()
    }

    async fn load_projects(mut self) -> Vec<Project> {
        match api::list_projects().await {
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

    async fn refresh_many(mut target: Signal<HashMap<String, Entry>>, paths: Vec<String>, with_remote: bool,
                          explicit: bool) {
        let responses = join_all(paths.iter().map(|path| api::status(path, false, false, with_remote))).await;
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
        Self::refresh_many(self.light, paths, false, explicit).await;
        self.busy.write().light = false;
    }

    async fn refresh_remote(self, paths: Vec<String>) {
        Self::refresh_many(self.remote, paths, true, true).await;
    }

    async fn refresh_heavy(mut self, path: String, explicit: bool) {
        self.busy.write().heavy = true;
        let response = api::status(&path, true, false, false).await;
        let at = now_ms();
        {
            let mut map = self.heavy.write();
            let next = merged(map.get(&path), response, at, explicit);
            map.insert(path, next);
        }
        self.busy.write().heavy = false;
    }

    async fn refresh_tags(mut self) {
        self.busy.write().tags = true;
        let response = api::latest_tags().await;
        self.tags_at.set(Some(now_ms()));
        match response {
            Err(error) => self.tags_error.set(Some(error)),
            Ok(tags) => {
                self.tags_error.set(None);
                self.tags.set(Some(tags));
            }
        }
        self.busy.write().tags = false;
    }

    /// 관리자가 그 프로젝트에 쓰기 동작을 한 직후 — 가벼운 절과 무거운 절 둘만 다시 읽는다(최신 태그는 네트워크라 뺀다).
    async fn refresh_after_action(self, path: String) {
        futures::join!(self.refresh_light(vec![path.clone()], true), self.refresh_heavy(path, true));
    }

    async fn refresh_selected(self) {
        let Some(path) = self.selected.peek().clone() else { return };
        futures::join!(self.refresh_light(vec![path.clone()], true), self.refresh_heavy(path.clone(), true),
                       self.refresh_tags(), self.refresh_remote(vec![path]));
    }
}

fn area(entry: Option<&Entry>, busy: bool) -> AreaState {
    AreaState { clock: clock(entry.and_then(|last| last.at)), error: entry.and_then(|last| last.error.clone()), busy }
}

#[component]
pub fn App() -> Element {
    let state = State::use_state();

    use_future(move || async move {
        let loaded = state.load_projects().await;
        let paths: Vec<String> = loaded.iter().map(|project| project.path.clone()).collect();
        futures::join!(state.refresh_light(paths.clone(), true), state.refresh_tags(), state.refresh_remote(paths));
    });
    use_future(move || async move {
        loop {
            gloo_timers::future::TimeoutFuture::new(LIGHT_INTERVAL_MS).await;
            state.refresh_light(state.paths(), false).await;
        }
    });
    use_effect(move || {
        if let Some(path) = (state.selected)() {
            spawn(state.refresh_heavy(path, true));
        }
    });

    let selected = (state.selected)();
    let pick = |map: Signal<HashMap<String, Entry>>| selected.as_ref().and_then(|path| map.read().get(path).cloned());
    let light = pick(state.light);
    let heavy = pick(state.heavy);
    let remote = pick(state.remote);
    let name = state.projects.read().iter()
        .find(|project| Some(&project.path) == selected.as_ref())
        .map(|project| project.name.clone())
        .unwrap_or_default();
    let latest = selected.as_ref().and_then(|path| latest_tag_of(state.tags.read().as_ref(), path));
    let busy = (state.busy)();
    let mut chosen = state.selected;
    let runner = use_hook(|| Runner::new(|path, argv| Box::pin(api::run(path, argv))));
    let on_changed = use_callback(move |path: String| {
        spawn(state.refresh_after_action(path));
    });
    let run = selected.clone().map(|path| ProjectRun {
        runner: runner.clone(),
        path,
        status: light.as_ref().and_then(|last| last.status.clone()),
        on_changed: on_changed.into(),
        now: now_ms(),
    });

    rsx! {
        div { class: "flex h-screen bg-white text-[13px] text-slate-800",
            ProjectList {
                projects: (state.projects)(),
                light: (state.light)(),
                tags: (state.tags)(),
                selected: selected.clone(),
                list_error: (state.list_error)(),
                // 같은 프로젝트를 다시 골라도 무거운 절을 다시 부르지 않는다(React 의 같은 값 상태와 같음).
                on_select: move |path: String| {
                    if chosen.peek().as_deref() != Some(path.as_str()) {
                        chosen.set(Some(path));
                    }
                },
            }
            main { class: "relative flex min-w-0 flex-1 flex-col",
                Header { name, entry: light.clone(), latest }
                RefreshBar {
                    light: area(light.as_ref(), busy.light),
                    heavy: area(heavy.as_ref(), busy.heavy),
                    tags: AreaState { clock: clock((state.tags_at)()), error: (state.tags_error)(), busy: busy.tags },
                    on_refresh: move |_| { spawn(state.refresh_selected()); },
                }
                MainTabs { light, heavy, remote, run, on_open_update: move |_| { spawn(state.refresh_tags()); } }
            }
        }
    }
}
