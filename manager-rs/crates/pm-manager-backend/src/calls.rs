//! `/api` 호출 하나의 차례 — 손님 표시, 본문, 이름과 인자(`Call`), 창 전용 판정, 프로젝트 키 잡기, 실행 (Python `ManagerServer.call`,
//! `BaseApi`). 실행 전 거절은 띄우는 프로세스 0개, 파일 쓰기 0이고, 응답은 언제나 JSON 객체 하나다.

use crate::engine;
use crate::new_project;
use crate::settings_calls;
use crate::update_calls;
use crate::events::Events;
use crate::failure::{io_text, reply, unresolvable, Failure};
use crate::registry::{projects_json, Registry};
use crate::server::{FolderPicker, Limits};
use pm_core::platform::Os;
use pm_infra::env::Env;
use pm_infra::paths::display;
use pm_manager_model::{Call, ErrorKind, RequestShape};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

/// 손님 표시 머리와 그 두 값(창, 브라우저). 다른 값이나 없음은 부르지 않는다.
pub(crate) const CLIENT_HEADER: &str = "X-Manager-Client";
pub(crate) const WINDOW_CLIENT: &str = "window";
pub(crate) const BROWSER_CLIENT: &str = "browser";
/// 요청 본문 상한(바이트).
pub(crate) const BODY_LIMIT: usize = 1_048_576;
/// 요청 본문 객체의 인자 칸. 없으면 빈 배열이다.
const ARGS_KEY: &str = "args";

/// 서버 하나의 공용 값 — 등록부 자리, 환경 표, 시간 상한, 폴더 고르기, 알림, 도는 쓰기.
pub(crate) struct Backend {
    pub registry_file: Option<PathBuf>,
    pub env: Env,
    pub limits: Limits,
    pub folder_picker: Option<Arc<dyn FolderPicker>>,
    /// 모든 홈과 새 프로젝트를 부르는 pm(관리자 옆 하나).
    pub pm: PathBuf,
    pub events: Events,
    /// 프로젝트 키 → 지금 도는 쓰기 이름.
    writes: Mutex<HashMap<String, &'static str>>,
}

/// 요청 본문 — 상한 안에서 읽은 바이트이거나 상한을 넘은 길이.
pub(crate) enum Body {
    Bytes(Vec<u8>),
    TooLarge,
}

/// 실행에 들어간 쓰기 하나. 버리면(성공·실패·처리 스레드 panic 모두) 키를 놓고 알림 하나를 낸다.
struct WriteClaim<'a> {
    backend: &'a Backend,
    key: String,
    name: &'static str,
}

impl Drop for WriteClaim<'_> {
    fn drop(&mut self) {
        self.backend.locked_writes().remove(&self.key);
        self.backend.events.publish(json!({"name": self.name, "path": self.key}));
    }
}

impl Backend {
    pub fn new(registry_file: Option<PathBuf>, env: Env, limits: Limits, folder_picker: Option<Arc<dyn FolderPicker>>,
               pm: PathBuf) -> Backend {
        Backend { registry_file, env, limits, folder_picker, pm, events: Events::new(), writes: Mutex::new(HashMap::new()) }
    }

    /// 잠금 안의 일은 표 한 번 고치기라 반쯤 고친 상태가 남지 않는다 — 다른 스레드가 잠금을 쥔 채 끝났어도 그대로 쓴다.
    fn locked_writes(&self) -> MutexGuard<'_, HashMap<String, &'static str>> {
        self.writes.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 상대 경로를 붙일 이 프로세스의 작업 폴더. 읽지 못하면 그 경로를 풀지 못한 것이다(F14).
    pub fn cwd(&self, path: &str) -> Result<PathBuf, Failure> {
        std::env::current_dir().map_err(|error| unresolvable(path, format!("작업 폴더를 읽지 못했다: {}", io_text(error))))
    }

    pub fn registry<'a>(&'a self, cwd: &'a std::path::Path) -> Registry<'a> {
        Registry { os: Os::CURRENT, env: &self.env, file: self.registry_file.as_deref(), cwd }
    }

    fn claim(&self, key: &str, name: &'static str) -> Result<WriteClaim<'_>, Failure> {
        let mut writes = self.locked_writes();
        if let Some(running) = writes.get(key) {
            return Err(busy(key, running));
        }
        writes.insert(key.to_string(), name);
        Ok(WriteClaim { backend: self, key: key.to_string(), name })
    }

    fn running(&self, key: &str) -> Option<&'static str> {
        self.locked_writes().get(key).copied()
    }
}

fn busy(key: &str, running: &str) -> Failure {
    Failure::refused(
        ErrorKind::NotAllowed,
        format!("{key} 에 저장·적용({running})이 도는 중이라 이 요청은 부르지 않았다 — 끝난 뒤 다시 불러라."),
    )
}

/// 그 호출이 건드리는 프로젝트 — 첫 인자가 `path`·`dest` 인 호출의 그 글(풀지 않은 글 그대로).
fn project_key(call: &Call) -> Option<&str> {
    match call {
        Call::ListProjects | Call::AdapterMatrix | Call::PickFolder | Call::ApplyDefaults => None,
        Call::ApplyNew(project) => Some(&project.dest),
        Call::Status { path, .. }
        | Call::Run { path, .. }
        | Call::SessionList { path }
        | Call::TicketList { path, .. }
        | Call::TicketShow { path, .. }
        | Call::Preview { path, .. }
        | Call::ConfKeys { path }
        | Call::ConfValues { path }
        | Call::ConfSave { path, .. }
        | Call::ConfReset { path, .. }
        | Call::DelegateModels { path, .. }
        | Call::UpstreamSet { path, .. }
        | Call::UpdatePreview { path }
        | Call::UpdateApply { path }
        | Call::UpdateCheck { path }
        | Call::Adapters { path }
        | Call::AdapterAccept { path, .. }
        | Call::AddProject { path }
        | Call::RemoveProject { path } => Some(path),
    }
}

/// 같은 키에서 하나만 도는 쓰기인가.
fn is_write(call: &Call) -> bool {
    match call {
        Call::Run { .. }
        | Call::ConfSave { .. }
        | Call::ConfReset { .. }
        | Call::AdapterAccept { .. }
        | Call::UpdateApply { .. }
        | Call::ApplyNew(_)
        | Call::UpstreamSet { .. } => true,
        Call::ListProjects
        | Call::Status { .. }
        | Call::SessionList { .. }
        | Call::TicketList { .. }
        | Call::TicketShow { .. }
        | Call::Preview { .. }
        | Call::ConfKeys { .. }
        | Call::ConfValues { .. }
        | Call::DelegateModels { .. }
        | Call::UpdatePreview { .. }
        | Call::UpdateCheck { .. }
        | Call::Adapters { .. }
        | Call::AdapterMatrix
        | Call::AddProject { .. }
        | Call::RemoveProject { .. }
        | Call::PickFolder
        | Call::ApplyDefaults => false,
    }
}

/// 본문 `{"args":[…]}` 의 인자. 빈 본문은 빈 인자다.
fn request_args(body: Body) -> Result<Vec<Value>, Failure> {
    let bytes = match body {
        Body::TooLarge => {
            return Err(Failure::refused(
                ErrorKind::NotAllowed,
                format!("요청 본문이 {BODY_LIMIT} 바이트를 넘어 부르지 않았다."),
            ))
        }
        Body::Bytes(bytes) => bytes,
    };
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let shape = |reason: String| {
        Failure::refused(ErrorKind::NotAllowed, format!("요청 본문이 {{\"args\":[…]}} 꼴의 JSON 객체가 아니다: {reason}"))
    };
    let mut object = match serde_json::from_slice::<Value>(&bytes) {
        Err(error) => return Err(shape(error.to_string())),
        Ok(Value::Object(object)) => object,
        Ok(_) => return Err(shape("객체가 아니다".to_string())),
    };
    match object.remove(ARGS_KEY) {
        None => Ok(Vec::new()),
        Some(Value::Array(args)) => Ok(args),
        Some(_) => Err(shape("args 가 배열이 아니다".to_string())),
    }
}

/// `/api/<호출 이름>` 호출 하나. `client` 는 손님 표시 머리의 첫 값이다.
pub(crate) fn api(backend: &Backend, name: &str, client: Option<&str>, body: Body) -> Value {
    reply(api_result(backend, name, client, body))
}

fn api_result(backend: &Backend, name: &str, client: Option<&str>, body: Body) -> Result<Value, Failure> {
    if !matches!(client, Some(WINDOW_CLIENT | BROWSER_CLIENT)) {
        return Err(Failure::refused(
            ErrorKind::NotAllowed,
            format!("{CLIENT_HEADER} 머리가 없거나 모르는 값이라 부르지 않았다 — 이 서버의 이름은 관리자 화면(창·브라우저)만 부른다."),
        ));
    }
    let args = request_args(body)?;
    let call = Call::from_request(name, &args).map_err(|shape| match shape {
        RequestShape::UnknownName => {
            Failure::refused(ErrorKind::NotAllowed, format!("화면이 부르는 브리지 이름이 아니다: '{name}'"))
        }
        RequestShape::WrongArgs => Failure::refused(
            ErrorKind::NotAllowed,
            format!("{name} 의 인자가 화면이 보내는 꼴이 아니다: {}", Value::Array(args.clone())),
        ),
    })?;
    if call == Call::PickFolder && client != Some(WINDOW_CLIENT) {
        return Err(Failure::refused(
            ErrorKind::NotAllowed,
            "폴더 고르기 대화상자는 창에서만 열린다 — 브라우저에서는 경로를 직접 입력하라.",
        ));
    }
    let Some(key) = project_key(&call) else {
        return execute(backend, &call);
    };
    if is_write(&call) {
        let _claim = backend.claim(key, call.name())?;
        return execute(backend, &call);
    }
    if let Some(running) = backend.running(key) {
        return Err(busy(key, running));
    }
    execute(backend, &call)
}

fn execute(backend: &Backend, call: &Call) -> Result<Value, Failure> {
    match call {
        Call::ListProjects => {
            let cwd = backend.cwd("")?;
            backend.registry(&cwd).load().map(|entries| projects_json(&entries))
        }
        Call::AddProject { path } => {
            let cwd = backend.cwd(path)?;
            backend.registry(&cwd).add(path).map(|entries| projects_json(&entries))
        }
        Call::RemoveProject { path } => {
            let cwd = backend.cwd(path)?;
            backend.registry(&cwd).remove(path).map(|entries| projects_json(&entries))
        }
        Call::Status { path, with_board, with_adapters, with_remote } => {
            engine::status(backend, path, *with_board, *with_adapters, *with_remote)
        }
        Call::ConfKeys { path } => engine::conf_keys(backend, path),
        Call::ConfValues { path } => engine::conf_values(backend, path),
        Call::Run { path, argv } => engine::run(backend, path, argv),
        Call::SessionList { path } => engine::session_list(backend, path),
        Call::TicketList { path, ended } => engine::ticket_list(backend, path, *ended),
        Call::TicketShow { path, id, links } => engine::ticket_show(backend, path, id, *links),
        Call::Preview { path, argv } => engine::preview(backend, path, argv),
        Call::PickFolder => pick_folder(backend),
        Call::ConfSave { path, updates } => settings_calls::conf_save(backend, path, updates),
        Call::ConfReset { path, key } => settings_calls::conf_reset(backend, path, key),
        Call::DelegateModels { path, harness } => settings_calls::delegate_models(backend, path, harness),
        Call::Adapters { path } => settings_calls::adapters(backend, path),
        Call::AdapterAccept { path, relpath } => settings_calls::adapter_accept(backend, path, relpath),
        Call::AdapterMatrix => settings_calls::adapter_matrix(backend),
        Call::UpstreamSet { path, value } => settings_calls::upstream_set(backend, path, value),
        Call::UpdatePreview { path } => update_calls::update_preview(backend, path),
        Call::UpdateApply { path } => update_calls::update_apply(backend, path),
        Call::UpdateCheck { path } => engine::update_check(backend, path),
        Call::ApplyDefaults => Ok(new_project::apply_defaults()),
        Call::ApplyNew(project) => Ok(new_project::apply_new(backend, project)),
    }
}

/// 창 손님의 폴더 고르기 — 취소는 `{"path":null}`.
fn pick_folder(backend: &Backend) -> Result<Value, Failure> {
    let Some(picker) = &backend.folder_picker else {
        return Err(Failure::refused(ErrorKind::NotAllowed, "이 실행에는 폴더 고르기 대화가 없다. 경로를 직접 입력하라."));
    };
    match picker.pick() {
        Ok(None) => Ok(json!({ "path": null })),
        Ok(Some(path)) => match path.to_str() {
            Some(text) => Ok(json!({ "path": text })),
            None => Err(Failure::new(ErrorKind::InvalidPath, format!("고른 폴더 경로가 UTF-8 이 아니다: {}", display(&path)))),
        },
        Err(reason) => Err(Failure::new(ErrorKind::Spawn, format!("폴더 고르기 대화를 열지 못했다: {reason}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn every_call() -> Vec<Call> {
        let names = ["list_projects", "adapter_matrix", "pick_folder", "apply_defaults"];
        let mut calls: Vec<Call> = names.iter().map(|name| Call::from_request(name, &[]).expect("이름")).collect();
        for name in ["add_project", "remove_project", "conf_keys", "conf_values", "update_preview", "update_apply", "update_check",
                     "adapters", "session_list"] {
            calls.push(Call::from_request(name, &[json!("/p")]).expect("이름"));
        }
        for name in ["conf_reset", "delegate_models", "upstream_set", "adapter_accept"] {
            calls.push(Call::from_request(name, &[json!("/p"), json!("v")]).expect("이름"));
        }
        calls.push(Call::from_request("status", &[json!("/p"), json!(false), json!(false), json!(false)]).expect("이름"));
        for name in ["run", "preview"] {
            calls.push(Call::from_request(name, &[json!("/p"), json!([])]).expect("이름"));
        }
        calls.push(Call::from_request("ticket_list", &[json!("/p"), json!(true)]).expect("이름"));
        calls.push(Call::from_request("ticket_show", &[json!("/p"), json!("T-0001"), json!(false)]).expect("이름"));
        calls.push(Call::from_request("conf_save", &[json!("/p"), json!({})]).expect("이름"));
        let apply: Vec<Value> = ["/d", "", "", "", "", "", ""].iter().map(|arg| json!(arg)).collect();
        calls.push(Call::from_request("apply_new", &apply).expect("이름"));
        calls
    }

    #[test]
    fn the_seven_writes_and_the_project_keys_are_classified() {
        let calls = every_call();
        let mut writes: Vec<&str> = calls.iter().filter(|call| is_write(call)).map(Call::name).collect();
        writes.sort();
        assert_eq!(writes, ["adapter_accept", "apply_new", "conf_reset", "conf_save", "run", "update_apply", "upstream_set"]);
        let keyless: Vec<&str> = calls.iter().filter(|call| project_key(call).is_none()).map(Call::name).collect();
        assert_eq!(keyless, ["list_projects", "adapter_matrix", "pick_folder", "apply_defaults"]);
        let keys: HashMap<&str, &str> = calls.iter().filter_map(|call| project_key(call).map(|key| (call.name(), key))).collect();
        assert_eq!(keys["apply_new"], "/d");
        assert_eq!(keys["status"], "/p");
        for name in ["update_check", "session_list", "ticket_list", "ticket_show", "preview"] {
            assert_eq!(keys[name], "/p", "{name}");
        }
    }

    #[test]
    fn the_request_body_shapes() {
        assert_eq!(request_args(Body::Bytes(Vec::new())), Ok(Vec::new()));
        assert_eq!(request_args(Body::Bytes(b"{}".to_vec())), Ok(Vec::new()));
        assert_eq!(request_args(Body::Bytes(br#"{"args":[1],"x":2}"#.to_vec())), Ok(vec![json!(1)]));
        let refused = |body: &[u8]| request_args(Body::Bytes(body.to_vec())).unwrap_err().message;
        assert_eq!(refused(b"[1]"), r#"요청 본문이 {"args":[…]} 꼴의 JSON 객체가 아니다: 객체가 아니다"#);
        assert_eq!(refused(br#"{"args":"s"}"#), r#"요청 본문이 {"args":[…]} 꼴의 JSON 객체가 아니다: args 가 배열이 아니다"#);
        assert_eq!(refused(b"nope"), r#"요청 본문이 {"args":[…]} 꼴의 JSON 객체가 아니다: expected ident at line 1 column 2"#);
        assert_eq!(request_args(Body::TooLarge).unwrap_err().message, "요청 본문이 1048576 바이트를 넘어 부르지 않았다.");
    }
}
