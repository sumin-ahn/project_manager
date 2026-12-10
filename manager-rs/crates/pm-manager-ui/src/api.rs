//! 화면이 뒤쪽을 부르는 유일한 자리 — `POST /api/<이름>` (`api.ts` 의 `httpBridge`). wasm 전용.
//! 호출 이름과 인자 순서는 `pm_manager_model::Call` 한 곳에서 정한다.

use pm_manager_model::{AdapterMatrixDocument, AdapterResponse, BridgeError, Call, CommandResult, ConfKeysDocument, ConfSaveResult,
                       ConfValuesDocument, DelegateModelsDocument, Edits, ProjectsResponse, Reply, StatusDocument, TagsResponse};
use serde::de::DeserializeOwned;

/// 창이 자기를 밝히는 표시 — 창이 여는 주소의 질의 하나다(그 밖의 손님은 브라우저다).
const CLIENT_QUERY: &str = "client";
const CLIENT_HEADER: &str = "X-Manager-Client";
const WINDOW_CLIENT: &str = "window";
const BROWSER_CLIENT: &str = "browser";

/// 서버에 닿지 못했거나 응답이 두 모양 어느 쪽도 아닌 호출의 오류 종류(화면이 만든다).
const TRANSPORT_ERROR_KIND: &str = "transport";

fn is_window_client() -> bool {
    let window = web_sys::window().expect("브라우저 창 객체가 없다");
    let search = window.location().search().expect("주소의 질의를 읽지 못했다");
    let query = web_sys::UrlSearchParams::new_with_str(&search).expect("주소의 질의를 풀지 못했다");
    query.get(CLIENT_QUERY).as_deref() == Some(WINDOW_CLIENT)
}

fn transport_error(message: String) -> BridgeError {
    BridgeError { kind: TRANSPORT_ERROR_KIND.to_string(), message, stderr: String::new(), rc: None }
}

async fn call<T: DeserializeOwned>(call: Call) -> Result<T, BridgeError> {
    use gloo_net::http::Request;
    let client = if is_window_client() { WINDOW_CLIENT } else { BROWSER_CLIENT };
    let response = Request::post(&format!("/api/{}", call.name()))
        .header(CLIENT_HEADER, client)
        .json(&serde_json::json!({ "args": call.args() }))
        .map_err(|error| transport_error(error.to_string()))?
        .send()
        .await
        .map_err(|error| transport_error(error.to_string()))?;
    response.json::<Reply<T>>().await.map_err(|error| transport_error(error.to_string()))?.into_result()
}

pub async fn list_projects() -> Result<ProjectsResponse, BridgeError> {
    call(Call::ListProjects).await
}

pub async fn status(path: &str, with_board: bool, with_adapters: bool, with_remote: bool)
    -> Result<StatusDocument, BridgeError> {
    call(Call::Status { path: path.to_string(), with_board, with_adapters, with_remote }).await
}

pub async fn latest_tags() -> Result<TagsResponse, BridgeError> {
    call(Call::LatestTags).await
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

pub async fn adapters(path: String) -> Result<AdapterResponse, BridgeError> {
    call(Call::Adapters { path }).await
}

pub async fn adapter_accept(path: String, relpath: String) -> Result<CommandResult, BridgeError> {
    call(Call::AdapterAccept { path, relpath }).await
}

pub async fn adapter_matrix() -> Result<AdapterMatrixDocument, BridgeError> {
    call(Call::AdapterMatrix).await
}
