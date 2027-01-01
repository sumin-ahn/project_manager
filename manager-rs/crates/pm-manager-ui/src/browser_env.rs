//! 브라우저 API 감싸개 (`api.ts` 의 `subscribeChanges`·`chooseFolder` 의 경로 입력, `App.tsx` 의 창 보임). wasm 전용.
//! 서버 알림 구독, 창 보임, 클립보드, 초점, 경로 직접 입력. web-sys 기능을 더하지 않고 `js_sys::Reflect` 로 부른다(`app.rs` 의 브라우저 저장소와 같다).

use crate::app_bridge::Subscription;
use futures::future::LocalBoxFuture;
use pm_manager_model::trim_input;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};

const EVENTS_PATH: &str = "/events";
const VISIBILITY_EVENT: &str = "visibilitychange";
const FOLDER_PROMPT: &str = "프로젝트 폴더 경로";

fn get(target: &JsValue, name: &str) -> JsValue {
    js_sys::Reflect::get(target, &name.into()).unwrap_or_else(|error| panic!("{name} 를 읽지 못했다: {error:?}"))
}

fn function(target: &JsValue, name: &str) -> js_sys::Function {
    get(target, name).dyn_into().unwrap_or_else(|_| panic!("{name} 가 함수가 아니다"))
}

/// `GET /events` 를 연다. 알림 하나마다(내용은 읽지 않는다) `on_change` 를 부른다. 구독을 버리면 스트림을 닫는다.
pub fn subscribe_changes(on_change: Box<dyn Fn()>) -> Subscription {
    let constructor = function(&js_sys::global(), "EventSource");
    let source = js_sys::Reflect::construct(&constructor, &js_sys::Array::of1(&EVENTS_PATH.into()))
        .expect("알림 스트림을 열지 못했다");
    let on_message = Closure::<dyn Fn(JsValue)>::new(move |_message: JsValue| on_change());
    js_sys::Reflect::set(&source, &"onmessage".into(), on_message.as_ref()).expect("알림 듣기를 걸지 못했다");
    Subscription::new(move || {
        function(&source, "close").call0(&source).expect("알림 스트림을 닫지 못했다");
        drop(on_message);
    })
}

fn document() -> JsValue {
    get(&js_sys::global(), "document")
}

/// 창이 지금 보이는가 (`document.visibilityState == "visible"`).
pub fn visible() -> bool {
    get(&document(), "visibilityState").as_string().as_deref() == Some("visible")
}

/// 창 보임이 바뀔 때마다 지금 보이는지를 넘긴다. 구독을 버리면 듣기를 뗀다.
pub fn on_visibility(listener: Box<dyn Fn(bool)>) -> Subscription {
    let document = document();
    let handler = Closure::<dyn Fn()>::new(move || listener(visible()));
    function(&document, "addEventListener").call2(&document, &VISIBILITY_EVENT.into(), handler.as_ref())
        .expect("창 보임 듣기를 걸지 못했다");
    Subscription::new(move || {
        function(&document, "removeEventListener").call2(&document, &VISIBILITY_EVENT.into(), handler.as_ref())
            .expect("창 보임 듣기를 떼지 못했다");
        drop(handler);
    })
}

/// 클립보드에 글을 넣고 됐는지를 돌려준다(`navigator.clipboard.writeText`). 이 함수를 부른 자리에서 바로 브라우저에 넘긴다. 클립보드가
/// 없는 자리(안전하지 않은 주소)이거나 브라우저가 거절하면 거짓이다.
pub fn copy_text(text: String) -> LocalBoxFuture<'static, bool> {
    let clipboard = get(&get(&js_sys::global(), "navigator"), "clipboard");
    if clipboard.is_null() || clipboard.is_undefined() {
        return Box::pin(async { false });
    }
    let asked = function(&clipboard, "writeText").call1(&clipboard, &text.into()).and_then(|answer| answer.dyn_into::<js_sys::Promise>());
    Box::pin(async move {
        match asked {
            Ok(promise) => js_sys::futures::JsFuture::from(promise).await.is_ok(),
            Err(_) => false,
        }
    })
}

/// `data-testid` 가 그것인 자리에 초점을 둔다. 그 자리가 없으면 그대로 둔다.
pub fn focus(testid: &str) {
    let document = document();
    let found = function(&document, "querySelector").call1(&document, &format!("[data-testid=\"{testid}\"]").into()).expect("자리를 찾지 못했다");
    if !found.is_null() {
        function(&found, "focus").call0(&found).expect("초점을 두지 못했다");
    }
}

/// 누른 자리가 꺼져 초점을 잃었으면 `testids` 가운데 처음으로 켜져 있는 자리에 둔다. 사람이 다른 곳에 둔 초점은 옮기지 않는다.
pub fn restore_focus(testids: &[String]) {
    let document = document();
    let (active, body) = (get(&document, "activeElement"), get(&document, "body"));
    if !active.is_null() && active != body && get(&active, "disabled").as_bool() != Some(true) {
        return;
    }
    for testid in testids {
        let selector = format!("[data-testid=\"{testid}\"]:not([disabled])");
        let found = function(&document, "querySelector").call1(&document, &selector.into()).expect("자리를 찾지 못했다");
        if !found.is_null() {
            function(&found, "focus").call0(&found).expect("초점을 두지 못했다");
            return;
        }
    }
}

/// 브라우저 손님의 폴더 고르기 — 경로를 직접 받는다. 취소나 공백뿐인 글은 None.
pub fn prompt_folder() -> Option<String> {
    let window = js_sys::global();
    let typed = function(&window, "prompt").call1(&window, &FOLDER_PROMPT.into()).expect("경로 입력 창을 띄우지 못했다");
    if typed.is_null() {
        return None;
    }
    let typed = typed.as_string().expect("경로 입력 창이 글이 아닌 값을 돌려줬다");
    let trimmed = trim_input(&typed);
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}
