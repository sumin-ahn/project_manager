//! 앱이 바깥을 쓰는 자리 (`App.tsx` 의 `bridge` 가운데 앱·새 프로젝트 대화가 부르는 것과 `subscribeChanges`·`chooseFolder`·창 보임·
//! 주기 조회의 기다림). 화면은 `app.rs` 가 뒤쪽 호출과 브라우저 API 로 만들고, 시험은 가짜를 넣는다.

use futures::future::LocalBoxFuture;
use pm_manager_model::{ApplyDefaults, ApplyFailure, ApplyResult, BridgeError, ConfKeysDocument, ConfValuesDocument,
                       NewProject, ProjectsResponse, StatusDocument, UpdateCheckDocument};
use std::rc::Rc;

type Reply<T> = LocalBoxFuture<'static, Result<T, BridgeError>>;

/// 구독 하나 — 버리면 끝난다(알림 스트림을 닫고, 창 보임 듣기를 뗀다).
pub struct Subscription(Option<Box<dyn FnOnce()>>);

impl Subscription {
    pub fn new(stop: impl FnOnce() + 'static) -> Self {
        Self(Some(Box::new(stop)))
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(stop) = self.0.take() {
            stop();
        }
    }
}

pub struct AppCalls {
    pub list_projects: Box<dyn Fn() -> Reply<ProjectsResponse>>,
    pub add_project: Box<dyn Fn(String) -> Reply<ProjectsResponse>>,
    pub remove_project: Box<dyn Fn(String) -> Reply<ProjectsResponse>>,
    /// `[path, with_board, with_adapters, with_remote]`.
    pub status: Box<dyn Fn(String, bool, bool, bool) -> Reply<StatusDocument>>,
    pub conf_keys: Box<dyn Fn(String) -> Reply<ConfKeysDocument>>,
    pub conf_values: Box<dyn Fn(String) -> Reply<ConfValuesDocument>>,
    /// 그 홈의 새 판 확인(`update --check --json`).
    pub update_check: Box<dyn Fn(String) -> Reply<UpdateCheckDocument>>,
    pub apply_defaults: Box<dyn Fn() -> Reply<ApplyDefaults>>,
    pub apply_new: Box<dyn Fn(NewProject) -> LocalBoxFuture<'static, Result<ApplyResult, ApplyFailure>>>,
    /// 폴더 고르기 — 창 손님은 OS 대화(`pick_folder`), 브라우저 손님은 경로 직접 입력(앞뒤 공백을 뺀다). 취소는 None.
    pub choose_folder: Box<dyn Fn() -> Reply<Option<String>>>,
    /// 서버 알림 구독 — 알림 하나마다(내용은 읽지 않는다) 듣는 함수를 부른다. 듣는 함수는 Dioxus 밖(브라우저 사건)에서 불린다.
    pub subscribe_changes: Box<dyn Fn(Box<dyn Fn()>) -> Subscription>,
    /// 창이 지금 보이는가.
    pub visible: Box<dyn Fn() -> bool>,
    /// 창 보임이 바뀔 때. 듣는 함수는 Dioxus 밖에서 불린다.
    pub on_visibility: Box<dyn Fn(Box<dyn Fn(bool)>) -> Subscription>,
    /// 주기 조회 사이의 기다림 (밀리초).
    pub sleep: Box<dyn Fn(u32) -> LocalBoxFuture<'static, ()>>,
}

#[derive(Clone)]
pub struct AppBridge(pub(crate) Rc<AppCalls>);

impl AppBridge {
    pub fn new(calls: AppCalls) -> Self {
        Self(Rc::new(calls))
    }
}

/// 같은 할당일 때만 같다.
impl PartialEq for AppBridge {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}
