//! 화면이 프로젝트 사본을 부르는 자리 (`lib/run.ts`) — 뒤쪽 `run` 하나와 그 상태.
//!
//! 현황 탭의 읽기 구조(행 그리기)를 고치지 않고 행 동작에 바깥을 주려고 컨텍스트로 내린다. 행 동작 부품은 표가 넘겨 주는
//! 행 하나만 받는다.

use dioxus::prelude::*;
use futures::future::LocalBoxFuture;
use futures::StreamExt;
use pm_manager_model::{merged_list, BridgeError, CommandResult, Listed, Preview, SessionsDocument, StatusDocument, TicketDocument, TicketsDocument};
use std::rc::Rc;

/// `run` 한 번의 결과 — 사본 명령의 산출 또는 뒤쪽 오류(부르기를 거절한 자리·서버에 닿지 못한 호출 포함).
pub type Outcome = Result<CommandResult, BridgeError>;

/// 뒤쪽 `run(path, argv)` 를 부르는 함수. 화면은 `POST /api/run` 을, 시험은 가짜를 넣는다.
#[derive(Clone)]
pub struct Runner(Rc<dyn Fn(String, Vec<String>) -> LocalBoxFuture<'static, Outcome>>);

impl Runner {
    pub fn new(call: impl Fn(String, Vec<String>) -> LocalBoxFuture<'static, Outcome> + 'static) -> Self {
        Self(Rc::new(call))
    }

    pub fn run(&self, path: String, argv: Vec<String>) -> LocalBoxFuture<'static, Outcome> {
        (self.0)(path, argv)
    }
}

/// 같은 함수(같은 할당)일 때만 같다.
impl PartialEq for Runner {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

type Reply<T> = LocalBoxFuture<'static, Result<T, BridgeError>>;

/// 현황 탭이 고른 프로젝트를 읽고 미리 보는 자리.
pub struct HomeCalls {
    pub sessions: Box<dyn Fn(String) -> Reply<SessionsDocument>>,
    /// (경로, 끝난 것까지인가).
    pub tickets: Box<dyn Fn(String, bool) -> Reply<TicketsDocument>>,
    /// (경로, 번호, 적은 곳까지인가).
    pub ticket: Box<dyn Fn(String, String, bool) -> Reply<TicketDocument>>,
    pub preview: Box<dyn Fn(String, Vec<String>) -> Reply<Preview>>,
    /// 클립보드에 넣고, 됐는지를 돌려준다. 부르는 즉시 브라우저에 넘긴다(미루면 사람이 누른 것으로 치지 않는다).
    pub copy: Box<dyn Fn(String) -> LocalBoxFuture<'static, bool>>,
}

#[derive(Clone)]
pub struct HomeBridge(pub(crate) Rc<HomeCalls>);

impl HomeBridge {
    pub fn new(calls: HomeCalls) -> Self {
        Self(Rc::new(calls))
    }
}

/// 같은 할당일 때만 같다.
impl PartialEq for HomeBridge {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// 고른 프로젝트를 부르는 데 필요한 전부 (`ProjectRun`).
#[derive(Clone, PartialEq)]
pub struct ProjectRun {
    pub runner: Runner,
    pub path: String,
    /// 가벼운 절의 마지막 값 — 대여할 repo·task 목록의 출처다.
    pub status: Option<StatusDocument>,
    /// 동작 직후 그 프로젝트(인자)의 가벼운 절과 무거운 절을 다시 읽는다(낙관적 갱신 없음).
    pub on_changed: EventHandler<String>,
    /// 이 값을 만든 때의 시각(밀리초) — todo 나이. 화면은 그릴 때마다 브라우저 시계를 읽어 넣는다.
    pub now: f64,
    /// 세션과 티켓의 목록, 미리보기, 명령 복사.
    pub home: HomeBridge,
    /// 창이 보이는가. 보이지 않으면 세션과 티켓의 목록을 읽지 않는다.
    pub visible: bool,
}

impl ProjectRun {
    /// `pm <argv…>` 한 번. 끝나면 언제나 그 프로젝트를 다시 읽게 한다.
    pub(crate) async fn pm(&self, argv: Vec<String>) -> Outcome {
        let outcome = self.runner.run(self.path.clone(), argv).await;
        self.on_changed.call(self.path.clone());
        outcome
    }
}

/// 행 동작에 바깥을 주는 자리 (`ProjectRunContext.Provider`). 값이 바뀌면 받아 쓰는 부품이 다시 그린다.
#[component]
pub fn ProjectRunProvider(run: Option<ProjectRun>, children: Element) -> Element {
    let mut shared = use_context_provider(|| Signal::new(run.clone()));
    if *shared.peek() != run {
        shared.set(run);
    }
    children
}

/// 고른 프로젝트의 실행 값, 프로젝트를 고르기 전이면 None (`useContext(ProjectRunContext)`). 실행 값 자리
/// (`ProjectRunProvider`) 밖에서 부르면 멈춘다.
pub(crate) fn use_optional_project_run() -> Option<ProjectRun> {
    let shared = use_context::<Signal<Option<ProjectRun>>>();
    let value = shared.read().clone();
    value
}

/// 고른 프로젝트의 실행 값 (`useProjectRun`). 없으면 멈춘다 — 빈 값으로 내려가면 단추가 조용히 아무것도 안 하는 화면이 된다.
pub fn use_project_run() -> ProjectRun {
    use_optional_project_run().expect("프로젝트 실행 값이 없다 — ProjectRunProvider 안에서 고른 프로젝트가 있을 때 그린다")
}

/// `key` 가 바뀔 때마다 한 번 읽는다(창이 보일 때만). 읽는 동안 바뀐 것은 끝난 뒤 마지막 것 한 번으로 합친다. 답이 앞의 것과 같으면 다시 그리지
/// 않는다.
pub(crate) fn use_listed<K, T>(key: Option<K>, read: Callback<K, Reply<T>>) -> Signal<Listed<T>>
where
    K: Clone + PartialEq + 'static,
    T: Clone + PartialEq + 'static,
{
    let run = use_project_run();
    let mut entry = use_signal(Listed::default);
    // 효과는 처음 그릴 때의 닫힌 값을 계속 쓴다. 그릴 때마다 새 값을 적어 두고, 신호가 아니어서 창이 보이게 된 것만으로는 읽지 않는다(그때는
    // 앱이 가벼운 절을 읽어 `key` 가 바뀐다).
    let mut visible = use_hook(|| CopyValue::new(false));
    visible.set(run.visible);
    let reader = use_coroutine(move |mut asked: UnboundedReceiver<K>| async move {
        while let Some(mut key) = asked.next().await {
            while let Ok(later) = asked.try_recv() {
                key = later;
            }
            let next = merged_list(&entry.peek(), read.call(key).await);
            if *entry.peek() != next {
                entry.set(next);
            }
        }
    });
    use_effect(use_reactive!(|key| {
        if let Some(key) = key.filter(|_| visible()) {
            reader.send(key);
        }
    }));
    entry
}

/// `pm config` 명령 한 번의 상태 (`useCommand`): 마지막 산출 하나만 들고, 부른 뒤에는 언제나 그 프로젝트를 다시 읽는다.
#[derive(Clone, Copy)]
pub struct Command {
    pub outcome: Signal<Option<Outcome>>,
    pub busy: Signal<bool>,
    call: Callback<Vec<String>>,
}

impl Command {
    pub fn call(&self, argv: Vec<String>) {
        self.call.call(argv);
    }
}

pub fn use_command() -> Command {
    let run = use_project_run();
    let mut outcome = use_signal(|| None);
    let mut busy = use_signal(|| false);
    let call = use_callback(move |argv: Vec<String>| {
        let run = run.clone();
        busy.set(true);
        spawn(async move {
            let words = std::iter::once("config".to_string()).chain(argv).collect();
            outcome.set(Some(run.pm(words).await));
            busy.set(false);
        });
    });
    Command { outcome, busy, call }
}
