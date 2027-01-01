//! 화면이 뒤쪽을 부르는 유일한 자리 — `POST /api/<호출 이름>` (`api.ts` 의 `httpBridge`)와 폴더 고르기(`chooseFolder`). wasm 전용.
//! 호출 이름과 인자 순서는 `pm_manager_model::Call` 한 곳에서 정한다. 답은 `Reply<T>` 로 읽고, 실패 쪽에 단계 목록이 실릴 수
//! 있는 새 프로젝트 적용만 `ApplyReply` 로 읽는다.

use crate::browser_env;
use pm_manager_model::{AdapterMatrixDocument, AdapterResponse, ApplyDefaults, ApplyFailure, ApplyReply, ApplyResult, BridgeError,
                       Call, CommandResult, ErrorKind, ConfKeysDocument, ConfSaveResult, ConfValuesDocument, DelegateModelsDocument, Edits,
                       NewProject, PickedFolder, Preview, ProjectsResponse, Reply, SessionsDocument, StatusDocument, TicketDocument, TicketsDocument,
                       UpdateCheckDocument};
use serde::de::DeserializeOwned;

/// 창이 자기를 밝히는 표시 — 창이 여는 주소의 질의 하나다(그 밖의 손님은 브라우저다).
const CLIENT_QUERY: &str = "client";
const CLIENT_HEADER: &str = "X-Manager-Client";
const WINDOW_CLIENT: &str = "window";
const BROWSER_CLIENT: &str = "browser";

/// 서버에 닿지 못했거나 응답이 두 모양 어느 쪽도 아닌 호출의 오류 종류(화면이 만든다).
const TRANSPORT_ERROR_KIND: &str = ErrorKind::Transport.as_str();

fn is_window_client() -> bool {
    let window = web_sys::window().expect("브라우저 창 객체가 없다");
    let search = window.location().search().expect("주소의 질의를 읽지 못했다");
    let query = web_sys::UrlSearchParams::new_with_str(&search).expect("주소의 질의를 풀지 못했다");
    query.get(CLIENT_QUERY).as_deref() == Some(WINDOW_CLIENT)
}

fn transport_error(message: String) -> BridgeError {
    BridgeError { kind: TRANSPORT_ERROR_KIND.to_string(), message, stderr: String::new(), rc: None }
}

/// 호출 하나를 보내고 답 본문을 `D` 로 읽는다. 서버에 닿지 못했거나 본문이 `D` 가 아니면 `transport` 오류다.
async fn post<D: DeserializeOwned>(call: &Call) -> Result<D, BridgeError> {
    use gloo_net::http::Request;
    let client = if is_window_client() { WINDOW_CLIENT } else { BROWSER_CLIENT };
    let response = Request::post(&format!("/api/{}", call.name()))
        .header(CLIENT_HEADER, client)
        .json(&serde_json::json!({ "args": call.args() }))
        .map_err(|error| transport_error(error.to_string()))?
        .send()
        .await
        .map_err(|error| transport_error(error.to_string()))?;
    response.json::<D>().await.map_err(|error| transport_error(error.to_string()))
}

pub async fn call<T: DeserializeOwned>(call: Call) -> Result<T, BridgeError> {
    post::<Reply<T>>(&call).await?.into_result()
}

pub async fn list_projects() -> Result<ProjectsResponse, BridgeError> {
    call(Call::ListProjects).await
}

pub async fn add_project(path: String) -> Result<ProjectsResponse, BridgeError> {
    call(Call::AddProject { path }).await
}

pub async fn remove_project(path: String) -> Result<ProjectsResponse, BridgeError> {
    call(Call::RemoveProject { path }).await
}

pub async fn status(path: String, with_board: bool, with_adapters: bool, with_remote: bool)
    -> Result<StatusDocument, BridgeError> {
    call(Call::Status { path, with_board, with_adapters, with_remote }).await
}

pub async fn session_list(path: String) -> Result<SessionsDocument, BridgeError> {
    call(Call::SessionList { path }).await
}

pub async fn ticket_list(path: String, ended: bool) -> Result<TicketsDocument, BridgeError> {
    call(Call::TicketList { path, ended }).await
}

pub async fn ticket_show(path: String, id: String, links: bool) -> Result<TicketDocument, BridgeError> {
    call(Call::TicketShow { path, id, links }).await
}

pub async fn preview(path: String, argv: Vec<String>) -> Result<Preview, BridgeError> {
    call(Call::Preview { path, argv }).await
}

pub async fn run(path: String, argv: Vec<String>) -> Result<CommandResult, BridgeError> {
    call(Call::Run { path, argv }).await
}

pub async fn conf_keys(path: String) -> Result<ConfKeysDocument, BridgeError> {
    call(Call::ConfKeys { path }).await
}

pub async fn conf_values(path: String) -> Result<ConfValuesDocument, BridgeError> {
    call(Call::ConfValues { path }).await
}

pub async fn conf_save(path: String, updates: Edits) -> Result<ConfSaveResult, BridgeError> {
    call(Call::ConfSave { path, updates }).await
}

pub async fn conf_reset(path: String, key: String) -> Result<ConfSaveResult, BridgeError> {
    call(Call::ConfReset { path, key }).await
}

pub async fn delegate_models(path: String, harness: String) -> Result<DelegateModelsDocument, BridgeError> {
    call(Call::DelegateModels { path, harness }).await
}

pub async fn upstream_set(path: String, value: String) -> Result<CommandResult, BridgeError> {
    call(Call::UpstreamSet { path, value }).await
}

pub async fn update_preview(path: String) -> Result<CommandResult, BridgeError> {
    call(Call::UpdatePreview { path }).await
}

pub async fn update_apply(path: String) -> Result<CommandResult, BridgeError> {
    call(Call::UpdateApply { path }).await
}

pub async fn update_check(path: String) -> Result<UpdateCheckDocument, BridgeError> {
    call(Call::UpdateCheck { path }).await
}

pub async fn adapters(path: String) -> Result<AdapterResponse, BridgeError> {
    call(Call::Adapters { path }).await
}

pub async fn adapter_accept(path: String, relpath: String) -> Result<CommandResult, BridgeError> {
    call(Call::AdapterAccept { path, relpath }).await
}

pub async fn adapter_matrix() -> Result<AdapterMatrixDocument, BridgeError> {
    call(Call::AdapterMatrix).await
}

pub async fn apply_defaults() -> Result<ApplyDefaults, BridgeError> {
    call(Call::ApplyDefaults).await
}

/// 새 프로젝트 적용. 서버에 닿지 못한 실패는 단계 없는 거부와 같은 모양이다.
pub async fn apply_new(project: NewProject) -> Result<ApplyResult, ApplyFailure> {
    post::<ApplyReply>(&Call::ApplyNew(project)).await
        .map_err(|error| ApplyFailure { error, steps: Vec::new() })?
        .into_result()
}

/// 폴더 고르기 — 창 손님은 OS 대화(`pick_folder`), 브라우저 손님은 경로 직접 입력이다(창에서만 되는 것을 흉내 내지 않는다.
/// 서버도 창 아닌 손님의 `pick_folder` 를 거절한다). 취소는 None.
pub async fn choose_folder() -> Result<Option<String>, BridgeError> {
    if is_window_client() {
        return Ok(call::<PickedFolder>(Call::PickFolder).await?.path);
    }
    Ok(browser_env::prompt_folder())
}
