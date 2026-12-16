//! 하네스 모델 한도 조회 (Python `app/harness_ctx.py` 의 `_ctx_native_protocol`, Claude·Codex·opencode 한도 읽기, R7-05 설계 4.3·5.6·5.7절).
//!
//! 조회는 `CtxQueries` 로 갈라 둔다 — 실제 구현(`ProcessCtxQueries`)은 줄을 주고받는 자식(`process::LineSession`)과 R4-05 모델 목록 조회를
//! 쓰고, 시험은 가짜로 바꿔 낀다. 응답 전체의 한도는 30초, 줄 꺼내기 간격은 0.25초, 간격마다 Ctrl+C 깃발을 본다. 성공·실패 모두 끝에 자식을
//! 닫는다(표준 입력을 닫고 2초 뒤 남은 트리를 끊는다, D5). 요청 줄은 Python `json.dumps` 기본 꼴(ensure_ascii 참)이다. 응답 줄이 UTF-8 이
//! 아니면 그 줄에서 형식 손상이다(Python 은 읽기 스레드가 죽고 기다린다, D3). `control_response` 의 `response` 가 객체가 아니면 형식 손상이다
//! (Python 은 traceback, D11).

use crate::env::Env;
use crate::harness::contract::{model_source, ListingError, ModelListing, ModelListings};
use crate::process::{child_env_of, child_path, ChildEnv, ExecSearch, InterruptGuard, LineRead, LineSession, MonotonicClock, SpawnSpec, KILL_GRACE, LINE_SESSION_CLOSE_WAIT};
use pm_core::exit::EngineError;
use pm_core::harness_ctx_rules::{Basis, CtxHarness, ModelRow, OPENCODE_OUTPUT_TOKEN_MAX};
use pm_pycompat::pyjson::{dumps, dumps_ascii, loads, py_eq, py_repr_value, py_truthy, JValue, JsonLayout};
use std::cell::RefCell;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// 무턴 조회 응답 대기 상한(초) — 실측 Claude Code 1.6초·Codex 0.2초.
pub const CTX_PROTOCOL_TIMEOUT_SECONDS: f64 = 30.0;
/// 줄 꺼내기 간격(초).
const PROTOCOL_POLL_SECONDS: f64 = 0.25;
/// Claude Code 무턴 조회 — 설정 파일 세 층만 읽고 MCP·도구를 비운 채 제어 요청만 보낸다(뒤에 `--autocompact <값>`).
pub const CLAUDE_CONTEXT_QUERY: [&str; 18] = [
    "claude", "-p", "--verbose", "--input-format", "stream-json", "--output-format", "stream-json", "--no-session-persistence", "--safe-mode",
    "--setting-sources", "user,project,local", "--strict-mcp-config", "--mcp-config", "{\"mcpServers\":{}}", "--permission-mode", "plan", "--tools", "",
];
/// Codex 앱 서버.
pub const CODEX_APP_SERVER_QUERY: [&str; 3] = ["codex", "app-server", "--stdio"];
/// opencode 모델 조회 환경.
pub const OPENCODE_DISABLE_PROJECT_CONFIG: (&str, &str) = ("OPENCODE_DISABLE_PROJECT_CONFIG", "1");
pub const OPENCODE_CONFIG_CONTENT: &str = "OPENCODE_CONFIG_CONTENT";
const CODEX_HOME: &str = "CODEX_HOME";
const CODEX_DEFAULT_DIR: &str = ".codex";
const CODEX_MODEL_CACHE: &str = "models_cache.json";
const PERCENT_SCALE: i128 = 100;

/// 요청 하나 — 이름, 보낼 메시지, 응답 뒤 보낼 알림.
#[derive(Clone, Debug)]
pub struct CtxRequest {
    pub name: &'static str,
    pub message: JValue,
    pub notification: Option<JValue>,
}

/// 조회 실패.
#[derive(Debug)]
pub enum QueryError {
    /// Python 이 잡던 실패(OSError·ValueError·HarnessContractError) — 그 글.
    Failed(String),
    /// Ctrl+C 깃발.
    Interrupted,
    /// 그 밖(정리 실패 등) — 엔진 오류.
    Engine(EngineError),
}

/// 한도 읽기 실패 — 조회 실패, 조회 결과 형식 위반(`… 형식이 맞지 않습니다.`), Ctrl+C, 엔진 오류.
#[derive(Debug)]
pub enum ReadError {
    Failed(String),
    Malformed,
    Interrupted,
    Engine(EngineError),
}

impl From<QueryError> for ReadError {
    fn from(error: QueryError) -> Self {
        match error {
            QueryError::Failed(text) => ReadError::Failed(text),
            QueryError::Interrupted => ReadError::Interrupted,
            QueryError::Engine(error) => ReadError::Engine(error),
        }
    }
}

/// 조회 바꿔 끼우기 자리(Python 교체 지점 `_ctx_native_protocol`·모델 목록 조회).
pub trait CtxQueries {
    /// 명령을 띄워 요청을 차례로 보내고 (이름, 응답 본문) 을 낸다.
    fn exchange(&self, command: &[String], root: &Path, requests: &[CtxRequest]) -> Result<Vec<(&'static str, JValue)>, QueryError>;
    /// opencode 모델 목록 — 프로젝트 설정 찾기를 끄고 `content` 를 설정으로 싣는다.
    fn opencode_listing(&self, root: &Path, content: &str) -> Result<ModelListing, QueryError>;
}

/// 실제 조회 — 이 프로세스 환경으로 자식을 띄운다.
pub struct ProcessCtxQueries<'a> {
    pub env: &'a Env,
    /// 상대 PATH 항목을 붙일 폴더(이 프로세스의 현재 폴더).
    pub base: &'a Path,
    pub clock: Arc<dyn MonotonicClock>,
    pub interrupt: Option<&'a InterruptGuard>,
    pub listings: RefCell<ModelListings>,
}

impl<'a> ProcessCtxQueries<'a> {
    pub fn new(env: &'a Env, base: &'a Path, clock: Arc<dyn MonotonicClock>, interrupt: Option<&'a InterruptGuard>) -> Self {
        ProcessCtxQueries { env, base, clock, interrupt, listings: RefCell::new(ModelListings::new()) }
    }

    fn interrupted(&self) -> bool {
        self.interrupt.is_some_and(InterruptGuard::interrupted)
    }
}

/// Python `dict.get`(같은 키는 마지막 값).
fn get<'v>(value: &'v JValue, key: &str) -> Option<&'v JValue> {
    match value {
        JValue::Obj(pairs) => pairs.iter().rev().find(|(name, _)| name == key).map(|(_, item)| item),
        _ => None,
    }
}

/// `get` 의 Python None(없음·null).
fn get_some<'v>(value: &'v JValue, key: &str) -> Option<&'v JValue> {
    get(value, key).filter(|item| **item != JValue::Null)
}

fn is_object(value: Option<&JValue>) -> bool {
    matches!(value, Some(JValue::Obj(_)))
}

/// `type(v) is int and v > 0`(i128 안, 설계 D10).
fn positive(value: Option<&JValue>) -> Option<i128> {
    match value {
        Some(JValue::Int(number)) if *number > 0 => Some(*number),
        _ => None,
    }
}

impl CtxQueries for ProcessCtxQueries<'_> {
    fn exchange(&self, command: &[String], root: &Path, requests: &[CtxRequest]) -> Result<Vec<(&'static str, JValue)>, QueryError> {
        let child_env = child_env_of(self.env);
        let pathext = self.env.get("PATHEXT").map_err(QueryError::Engine)?;
        let path = child_path(&child_env).map(|path| path.to_os_string());
        let search = ExecSearch { path: path.as_deref(), pathext, base: self.base };
        let spec = SpawnSpec { argv: command.to_vec(), cwd: Some(root.to_path_buf()), env: child_env, stdin: None, grace: KILL_GRACE };
        let mut session = LineSession::start(&spec, &search).map_err(|error| QueryError::Failed(error.to_string()))?;
        let result = converse(&mut session, &command[0], requests, self.clock.as_ref(), &|| self.interrupted());
        // Ctrl+C 면 기다리지 않고 트리를 끊는다.
        let wait = if matches!(result, Err(QueryError::Interrupted)) { Duration::ZERO } else { LINE_SESSION_CLOSE_WAIT };
        let closed = session.close(wait);
        match (result, closed) {
            (Err(QueryError::Interrupted), _) => Err(QueryError::Interrupted),
            (_, Err(message)) => Err(QueryError::Engine(EngineError::new("ProcessCleanupError", message))),
            (result, Ok(())) => result,
        }
    }

    fn opencode_listing(&self, root: &Path, content: &str) -> Result<ModelListing, QueryError> {
        let mut child_env: ChildEnv = child_env_of(self.env);
        for (name, value) in [OPENCODE_DISABLE_PROJECT_CONFIG, (OPENCODE_CONFIG_CONTENT, content)] {
            child_env.retain(|(existing, _)| existing != name);
            child_env.push((OsString::from(name), OsString::from(value)));
        }
        let source = model_source(CtxHarness::Opencode.as_str()).expect("opencode 는 모델 원천 표에 있다");
        let listed = self.listings.borrow_mut().get(source, root, &child_env, self.env, self.base, Arc::clone(&self.clock), self.interrupt);
        listed.map_err(|error| match error {
            ListingError::Contract(error) => QueryError::Failed(error.to_string()),
            ListingError::Engine(error) if error.kind == crate::process::INTERRUPTED_TYPE_NAME => QueryError::Interrupted,
            ListingError::Engine(error) => QueryError::Engine(error),
        })
    }
}

/// 요청 줄(Python `json.dumps(message)` 기본 꼴).
pub fn request_line(message: &JValue) -> String {
    dumps_ascii(message, JsonLayout::OneLine)
}

/// 프로토콜 고리 — 요청마다 줄을 보내고 기다리는 id 의 응답을 받는다(`_ctx_native_protocol` 의 본문).
fn converse(
    session: &mut LineSession,
    name: &str,
    requests: &[CtxRequest],
    clock: &dyn MonotonicClock,
    interrupted: &dyn Fn() -> bool,
) -> Result<Vec<(&'static str, JValue)>, QueryError> {
    let failed = |text: String| Err(QueryError::Failed(text));
    let deadline = clock.now() + CTX_PROTOCOL_TIMEOUT_SECONDS;
    let mut responses: Vec<(&'static str, JValue)> = Vec::new();
    for request in requests {
        session.send(&request_line(&request.message)).map_err(|error| request_send_failure(name, &error))?;
        let expected = get(&request.message, "request_id").or_else(|| get(&request.message, "id")).cloned().unwrap_or(JValue::Null);
        while !responses.iter().any(|(got, _)| *got == request.name) {
            if interrupted() {
                return Err(QueryError::Interrupted);
            }
            let remaining = deadline - clock.now();
            if remaining <= 0.0 {
                return failed(format!("{name} 응답 시간 초과"));
            }
            let wait = Duration::from_secs_f64(remaining.min(PROTOCOL_POLL_SECONDS));
            let line = match session.next(wait) {
                LineRead::Line(line) => line,
                LineRead::Pending | LineRead::Ended => {
                    if session.exited().map_err(|message| QueryError::Engine(EngineError::new("OSError", message)))? {
                        return failed(format!("{name} 가 응답 전에 종료됨"));
                    }
                    continue;
                }
            };
            if let Some(response) = judge_line(name, request, &expected, &line)? {
                responses.push((request.name, response));
            }
        }
        if let Some(notification) = &request.notification {
            session.send(&request_line(notification)).map_err(|error| QueryError::Failed(crate::fs::os_error_text(&error)))?;
        }
    }
    Ok(responses)
}

/// 요청 쓰기 실패의 글 — 읽는 쪽이 사라진 관(`BrokenPipe`)은 하네스가 응답 전에 끝난 것이다. 요청을 받기 전에 끝났든 받은 뒤에
/// 끝났든 같은 글을 낸다(쓰기와 종료의 앞뒤는 시각에 달렸다). 그 밖의 쓰기 실패는 OS 오류 글이다.
fn request_send_failure(name: &str, error: &std::io::Error) -> QueryError {
    if error.kind() == std::io::ErrorKind::BrokenPipe {
        return QueryError::Failed(format!("{name} 가 응답 전에 종료됨"));
    }
    QueryError::Failed(crate::fs::os_error_text(error))
}

/// 응답 줄 하나의 판정 — 기다리는 응답이면 그 본문, 다른 id 면 None.
pub fn judge_line(name: &str, request: &CtxRequest, expected: &JValue, line: &[u8]) -> Result<Option<JValue>, QueryError> {
    let broken = || QueryError::Failed(format!("{name} 응답 형식 손상"));
    let text = std::str::from_utf8(line).map_err(|_| broken())?;
    let frame = loads(text).map_err(|_| broken())?;
    if !matches!(frame, JValue::Obj(_)) {
        return Err(broken());
    }
    if matches!(get(&frame, "type"), Some(JValue::Str(kind)) if ["user", "assistant", "result"].contains(&kind.as_str())) {
        return Err(QueryError::Failed(format!("{name} 조회에서 모델 답변이 시작됨")));
    }
    let control = match get(&frame, "type") {
        Some(JValue::Str(kind)) if kind == "control_response" => get_some(&frame, "response"),
        _ => None,
    };
    let identifier = match control {
        Some(control @ JValue::Obj(_)) => get(control, "request_id"),
        _ => get(&frame, "id"),
    }
    .unwrap_or(&JValue::Null);
    if !py_eq(identifier, expected) {
        return Ok(None);
    }
    let refused = || QueryError::Failed(format!("{name} 가 {} 요청을 거부함", request.name));
    if get(&frame, "error").is_some() {
        return Err(refused());
    }
    let response = match control {
        Some(control @ JValue::Obj(_)) => {
            if !matches!(get(control, "subtype"), Some(JValue::Str(subtype)) if subtype == "success") {
                return Err(refused());
            }
            get(control, "response")
        }
        Some(_) => None,
        None => get(&frame, "result"),
    };
    match response {
        Some(body @ JValue::Obj(_)) => Ok(Some(body.clone())),
        _ => Err(QueryError::Failed(format!("{name} {} 응답 형식 손상", request.name))),
    }
}

fn obj(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

fn text(value: &str) -> JValue {
    JValue::Str(value.to_string())
}

fn response<'r>(responses: &'r [(&'static str, JValue)], name: &str) -> &'r JValue {
    &responses.iter().find(|(got, _)| *got == name).expect("고리는 요청마다 응답을 모은 뒤 끝난다").1
}

/// Claude 무턴 조회 — (initialize 응답, 확인한 context 응답의 창·기준·모델 칸).
fn claude_query(queries: &dyn CtxQueries, root: &Path, autocompact: &str) -> Result<(JValue, JValue, i128, i128), QueryError> {
    let mut command: Vec<String> = CLAUDE_CONTEXT_QUERY.iter().map(|part| part.to_string()).collect();
    command.extend(["--autocompact".to_string(), autocompact.to_string()]);
    let requests = [
        CtxRequest {
            name: "initialize",
            message: obj(vec![
                ("type", text("control_request")),
                ("request_id", text("ctx-init")),
                ("request", obj(vec![("subtype", text("initialize")), ("hooks", obj(Vec::new())), ("skills", JValue::Arr(Vec::new()))])),
            ]),
            notification: None,
        },
        CtxRequest {
            name: "context",
            message: obj(vec![
                ("type", text("control_request")),
                ("request_id", text("ctx-context")),
                ("request", obj(vec![("subtype", text("get_context_usage")), ("detail", text("summary"))])),
            ]),
            notification: None,
        },
    ];
    let responses = queries.exchange(&command, root, &requests)?;
    let context = response(&responses, "context").clone();
    match (positive(get(&context, "rawMaxTokens")), positive(get(&context, "autoCompactThreshold"))) {
        (Some(raw), Some(threshold)) if threshold < raw => Ok((response(&responses, "initialize").clone(), context, raw, threshold)),
        _ => Err(QueryError::Failed("Claude Code 조회 응답에 모델 창·압축 기준이 없습니다".into())),
    }
}

fn non_empty_text(value: Option<&JValue>) -> Option<&str> {
    match value {
        Some(JValue::Str(text)) if !text.is_empty() => Some(text),
        _ => None,
    }
}

/// `_ctx_claude_capacity` — C = 기본 창 조회의 압축 기준.
pub fn claude_rows(queries: &dyn CtxQueries, root: &Path) -> Result<Vec<ModelRow>, ReadError> {
    let (initialize, context, raw, threshold) = claude_query(queries, root, "auto")?;
    let account = get(&initialize, "account");
    let provider = account.filter(|account| is_object(Some(account))).and_then(|account| non_empty_text(get(account, "apiProvider")));
    let (Some(model), Some(provider)) = (non_empty_text(get(&context, "model")), provider) else {
        return Err(ReadError::Failed("Claude Code 조회 응답에 모델·provider 가 없습니다".into()));
    };
    Ok(vec![ModelRow { id: model.into(), provider: provider.into(), c: threshold, basis: Basis::Claude { model_window: raw, auto_compact_threshold: threshold } }])
}

/// `_ctx_claude_threshold` — `autoCompactWindow = window` 일 때의 압축 기준(확인 조회).
pub fn claude_threshold(queries: &dyn CtxQueries, root: &Path, window: i128) -> Result<i128, QueryError> {
    claude_query(queries, root, &window.to_string()).map(|(_, _, _, threshold)| threshold)
}

/// Codex 모델 캐시 자리 — `CODEX_HOME`(비면 없는 것), 없으면 `<사용자 홈>/.codex`.
pub fn codex_cache_path(env: &Env) -> Result<PathBuf, EngineError> {
    let configured = env.get_os(CODEX_HOME).filter(|value| !value.is_empty());
    let folder = match configured {
        Some(value) => PathBuf::from(value),
        None => user_home(env)?.join(CODEX_DEFAULT_DIR),
    };
    Ok(folder.join(CODEX_MODEL_CACHE))
}

/// Python `Path.home()`.
pub fn user_home(env: &Env) -> Result<PathBuf, EngineError> {
    crate::user_home::expanded_user_path(env, "~").map_err(|error| match error {
        crate::user_home::UserPathError::Engine(error) => error,
        _ => EngineError::new("RuntimeError", "Could not determine home directory."),
    })
}

/// `_ctx_codex_capacity` — C = floor(실효 창 × 유효 비율 ÷ 100). 앱 서버의 실효 설정과 Codex 모델 캐시의 그 모델 행.
pub fn codex_rows(queries: &dyn CtxQueries, root: &Path, env: &Env) -> Result<Vec<ModelRow>, ReadError> {
    let failed = |text: String| Err(ReadError::Failed(text));
    let command: Vec<String> = CODEX_APP_SERVER_QUERY.iter().map(|part| part.to_string()).collect();
    let requests = [
        CtxRequest {
            name: "initialize",
            message: obj(vec![
                ("id", JValue::Int(1)),
                ("method", text("initialize")),
                (
                    "params",
                    obj(vec![
                        ("clientInfo", obj(vec![("name", text("pm-ctx")), ("version", text("1"))])),
                        ("capabilities", obj(vec![("experimentalApi", JValue::Bool(true))])),
                    ]),
                ),
            ]),
            notification: Some(obj(vec![("method", text("initialized"))])),
        },
        CtxRequest {
            name: "config",
            message: obj(vec![
                ("id", JValue::Int(2)),
                ("method", text("config/read")),
                ("params", obj(vec![("includeLayers", JValue::Bool(true)), ("cwd", text(&crate::paths::display(root)))])),
            ]),
            notification: None,
        },
        CtxRequest {
            name: "models",
            message: obj(vec![
                ("id", JValue::Int(3)),
                ("method", text("model/list")),
                ("params", obj(vec![("includeHidden", JValue::Bool(true)), ("limit", JValue::Int(100))])),
            ]),
            notification: None,
        },
    ];
    let responses = queries.exchange(&command, root, &requests)?;
    let config = get(response(&responses, "config"), "config").filter(|config| is_object(Some(config)));
    let mut model = config.and_then(|config| get(config, "model")).cloned().unwrap_or(JValue::Null);
    if model == JValue::Null && config.is_some() {
        let defaults: Vec<JValue> = match get(response(&responses, "models"), "data") {
            Some(JValue::Arr(rows)) => rows
                .iter()
                .filter(|row| is_object(Some(row)) && get(row, "isDefault").is_some_and(py_truthy))
                .map(|row| get(row, "model").cloned().unwrap_or(JValue::Null))
                .collect(),
            _ => Vec::new(),
        };
        if defaults.len() != 1 {
            return failed(format!("Codex 모델 목록의 기본 모델이 정확히 하나가 아닙니다 ({})", py_repr_value(&JValue::Arr(defaults))));
        }
        model = defaults[0].clone();
    }
    let Some(model) = non_empty_text(Some(&model)).map(str::to_string) else { return failed("Codex 실효 설정에 모델이 없습니다".into()) };
    let config = config.expect("모델이 있으면 실효 설정은 객체다");
    let cache = codex_cache_path(env).map_err(ReadError::Engine)?;
    let shown = crate::paths::display(&cache);
    let raw = match crate::fs::read_bytes(&cache) {
        Ok(raw) => raw,
        Err(crate::fs::FsError::Io { error, .. }) if crate::fs::is_absent(&error) => {
            return failed(format!(
                "Codex 가 모델 목록을 받지 못했습니다({shown} 없음). 로그인하지 않았으면 `codex login` 으로 로그인하고, 로그인했으면 네트워크를 쓸 수 있는 곳(샌드박스 밖)에서 다시 실행하십시오"
            ))
        }
        Err(error) => return failed(error.to_string()),
    };
    let decoded = std::str::from_utf8(&raw).map_err(|error| ReadError::Failed(crate::fs::utf8_error_message(&raw, &error)))?;
    let document = loads(decoded).map_err(|error| ReadError::Failed(error.to_string()))?;
    let rows: Vec<&JValue> = match get(&document, "models") {
        Some(JValue::Arr(listed)) => listed.iter().filter(|row| is_object(Some(row)) && get(row, "slug") == Some(&JValue::Str(model.clone()))).collect(),
        _ => Vec::new(),
    };
    let [row] = rows.as_slice() else { return failed(format!("Codex 모델 캐시({shown})에 {model} 행이 없거나 둘 이상입니다")) };
    let optional = |value: Option<&JValue>| -> Result<Option<i128>, ()> {
        match value {
            None | Some(JValue::Null) => Ok(None),
            some => positive(some).map(Some).ok_or(()),
        }
    };
    let shape = || ReadError::Failed(format!("Codex 모델 캐시·설정의 {model} 창 크기 형식 오류"));
    let context_window = positive(get(row, "context_window")).ok_or_else(shape)?;
    let percent = positive(get(row, "effective_context_window_percent")).filter(|percent| *percent <= PERCENT_SCALE).ok_or_else(shape)?;
    let max_context_window = optional(get(row, "max_context_window")).map_err(|()| shape())?;
    let model_context_window = optional(get(config, "model_context_window")).map_err(|()| shape())?;
    let basis = Basis::Codex { context_window, max_context_window, model_context_window, percent };
    let provider = match get(config, "model_provider") {
        Some(value) if py_truthy(value) => match value {
            JValue::Str(text) => text.clone(),
            _ => return Err(ReadError::Malformed),
        },
        _ => "openai".to_string(),
    };
    let c = pm_core::harness_ctx_rules::codex_window(&basis) * percent / PERCENT_SCALE;
    Ok(vec![ModelRow { id: model, provider, c, basis }])
}

/// `_ctx_opencode_capacity` — 대상 모델마다 C = min(input, context − 실효 출력). 목록에 없는 모델은 행을 내지 않는다.
pub fn opencode_rows(queries: &dyn CtxQueries, root: &Path, project: &JValue, models: &[(String, String)]) -> Result<Vec<ModelRow>, ReadError> {
    let content = dumps(&pm_core::harness_ctx_rules::without_managed_input(project), JsonLayout::OneLine);
    let listing = queries.opencode_listing(root, &content)?;
    let limits = listing.limits.unwrap_or_default();
    let mut rows = Vec::new();
    for (provider, model) in models {
        let key = format!("{provider}/{model}");
        let Some((_, limit)) = limits.iter().find(|(name, _)| *name == key) else { continue };
        let input = get_some(limit, "input");
        let (Some(context), Some(output), true) = (positive(get(limit, "context")), positive(get(limit, "output")), input.is_none() || positive(input).is_some()) else {
            return Err(ReadError::Failed(format!(
                "opencode 모델 목록의 {key} limit 이 양의 정수가 아닙니다 ({}). opencode 설정의 그 모델 항목에 limit.context·limit.output 을 적으십시오",
                py_repr_value(limit)
            )));
        };
        let input = positive(input);
        let effective = output.min(OPENCODE_OUTPUT_TOKEN_MAX);
        let capacity = input.map_or(context - effective, |input| input.min(context - effective));
        if capacity <= 0 {
            return Err(ReadError::Failed(format!("{key} 의 출력 예약 {effective} 가 창 {context} 이상입니다")));
        }
        rows.push(ModelRow { id: model.clone(), provider: provider.clone(), c: capacity, basis: Basis::Opencode { context, output: effective, input } });
    }
    Ok(rows)
}

#[cfg(test)]
pub(crate) mod fake {
    //! 시험용 조회 — 명령 첫 인자마다 정한 응답을 돌려주고 받은 명령을 적는다.
    use super::*;
    use std::cell::RefCell;

    /// 가짜 조회. `claude` 는 `--autocompact` 값으로 창·기준을 만든다(auto 면 1,000,000/967,000, 아니면 창/창 − 예약).
    pub struct FakeQueries {
        pub claude_reserve: i128,
        pub codex_config: JValue,
        pub codex_models: JValue,
        pub listing: Result<Vec<(String, JValue)>, String>,
        pub fail: Option<(&'static str, QueryError)>,
        pub calls: RefCell<Vec<String>>,
        pub contents: RefCell<Vec<String>>,
    }

    impl Default for FakeQueries {
        fn default() -> Self {
            FakeQueries {
                claude_reserve: 33_000,
                codex_config: loads(r#"{"config": {"model": "gpt-fixture", "model_context_window": 600000}}"#).unwrap(),
                codex_models: loads(r#"{"data": [{"model": "gpt-fixture", "isDefault": true}]}"#).unwrap(),
                listing: Ok(Vec::new()),
                fail: None,
                calls: RefCell::new(Vec::new()),
                contents: RefCell::new(Vec::new()),
            }
        }
    }

    fn clone_error(error: &QueryError) -> QueryError {
        match error {
            QueryError::Failed(text) => QueryError::Failed(text.clone()),
            QueryError::Interrupted => QueryError::Interrupted,
            QueryError::Engine(error) => QueryError::Engine(EngineError::new(error.kind.clone(), error.detail.clone())),
        }
    }

    impl CtxQueries for FakeQueries {
        fn exchange(&self, command: &[String], _root: &Path, requests: &[CtxRequest]) -> Result<Vec<(&'static str, JValue)>, QueryError> {
            let tag = match command[0].as_str() {
                "claude" => format!("claude {}", command.last().unwrap()),
                other => other.to_string(),
            };
            self.calls.borrow_mut().push(tag.clone());
            if let Some((name, error)) = &self.fail {
                if tag.starts_with(name) {
                    return Err(clone_error(error));
                }
            }
            if command[0] == "claude" {
                let window = command.last().unwrap();
                let (raw, threshold) = if window == "auto" { (1_000_000, 967_000) } else { let raw: i128 = window.parse().unwrap(); (raw, raw - self.claude_reserve) };
                let names: Vec<&str> = requests.iter().map(|request| request.name).collect();
                assert_eq!(names, ["initialize", "context"]);
                return Ok(vec![
                    ("initialize", loads(r#"{"account": {"apiProvider": "firstParty"}}"#).unwrap()),
                    ("context", loads(&format!(r#"{{"model": "claude-fixture", "rawMaxTokens": {raw}, "autoCompactThreshold": {threshold}}}"#)).unwrap()),
                ]);
            }
            Ok(vec![("initialize", JValue::Obj(Vec::new())), ("config", self.codex_config.clone()), ("models", self.codex_models.clone())])
        }

        fn opencode_listing(&self, _root: &Path, content: &str) -> Result<ModelListing, QueryError> {
            self.calls.borrow_mut().push("opencode".into());
            self.contents.borrow_mut().push(content.to_string());
            if let Some((name, error)) = &self.fail {
                if *name == "opencode" {
                    return Err(clone_error(error));
                }
            }
            match &self.listing {
                Ok(limits) => Ok(ModelListing { models: limits.iter().map(|(name, _)| name.clone()).collect(), variants: None, limits: Some(limits.clone()) }),
                Err(text) => Err(QueryError::Failed(text.clone())),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeQueries;
    use super::*;
    use crate::tempdir::TempDir;

    fn request(name: &'static str, id: JValue) -> CtxRequest {
        CtxRequest { name, message: obj(vec![("id", id)]), notification: None }
    }

    /// 하네스가 요청을 받기 전에 끝나면 요청 쓰기가 닫힌 관에 닿는다. 읽다가 끝을 본 때와 같은 글이어야 한다(쓰기와 종료의 앞뒤는
    /// 시각에 달렸다: 글이 그에 따라 갈리면 안 된다).
    #[cfg(unix)]
    #[test]
    fn request_write_to_an_exited_harness_reads_as_ended_before_answering() {
        let d = TempDir::new();
        let program = d.path().join("gone");
        crate::fake_exec::write_executable(&program, "#!/bin/sh\nexit 3\n");
        let env = vec![(OsString::from("PATH"), std::env::var_os("PATH").unwrap_or_default())];
        let spec = SpawnSpec { argv: vec![program.to_string_lossy().into_owned()], cwd: Some(d.path().to_path_buf()), env, stdin: None, grace: Duration::from_secs(3) };
        let mut session = LineSession::start(&spec, &ExecSearch { path: None, pathext: None, base: d.path() }).unwrap();
        let started = std::time::Instant::now();
        while !session.exited().unwrap() {
            assert!(started.elapsed() < Duration::from_secs(20), "가짜 하네스가 끝나지 않았다");
            std::thread::sleep(Duration::from_millis(10));
        }
        let result = converse(&mut session, "claude", &[request("config", JValue::Int(1))], &crate::process::SystemClock, &|| false);
        match result {
            Err(QueryError::Failed(text)) => assert_eq!(text, "claude 가 응답 전에 종료됨"),
            other => panic!("{other:?}"),
        }
    }

    fn judge(line: &str) -> Result<Option<String>, String> {
        let request = request("config", JValue::Int(2));
        let expected = JValue::Int(2);
        match judge_line("codex", &request, &expected, line.as_bytes()) {
            Ok(found) => Ok(found.map(|body| dumps(&body, JsonLayout::Compact))),
            Err(QueryError::Failed(text)) => Err(text),
            Err(other) => panic!("{other:?}"),
        }
    }

    /// 줄 판정 — 형식 손상, 답변 시작, id 는 Python `==`(1·1.0·true), error 키·subtype 은 거부, 본문 객체 아님, D11.
    #[test]
    fn line_judgment_follows_python() {
        assert_eq!(judge("not json"), Err("codex 응답 형식 손상".into()));
        assert_eq!(judge("[1]"), Err("codex 응답 형식 손상".into()));
        assert_eq!(judge(""), Err("codex 응답 형식 손상".into()));
        assert_eq!(judge(r#"{"type": "assistant"}"#), Err("codex 조회에서 모델 답변이 시작됨".into()));
        assert_eq!(judge(r#"{"id": 1, "result": {}}"#), Ok(None));
        assert_eq!(judge(r#"{"id": 2.0, "result": {"a": 1}}"#), Ok(Some(r#"{"a":1}"#.into())));
        assert_eq!(judge(r#"{"id": 2, "error": {"code": 1}}"#), Err("codex 가 config 요청을 거부함".into()));
        assert_eq!(judge(r#"{"id": 2, "result": 3}"#), Err("codex config 응답 형식 손상".into()));
        assert_eq!(judge(r#"{"type": "control_response", "id": 2, "response": "x"}"#), Err("codex config 응답 형식 손상".into()));
        assert_eq!(judge(r#"{"type": "control_response", "response": {"request_id": 2, "subtype": "error"}}"#), Err("codex 가 config 요청을 거부함".into()));
        assert_eq!(judge(r#"{"type": "control_response", "response": {"request_id": 2, "subtype": "success", "response": {"b": 2}}}"#), Ok(Some(r#"{"b":2}"#.into())));
        let one = request("initialize", JValue::Int(1));
        assert!(judge_line("codex", &one, &JValue::Int(1), br#"{"id": true, "result": {}}"#).unwrap().is_some());
        assert!(matches!(judge_line("claude", &one, &JValue::Int(1), b"\xff\n"), Err(QueryError::Failed(text)) if text == "claude 응답 형식 손상"));
        assert_eq!(request_line(&obj(vec![("cwd", text("/\u{ac00}/x"))])), "{\"cwd\": \"/\\uac00/x\"}");
    }

    fn env_with(codex_home: &Path) -> Env {
        Env::from_pairs([("CODEX_HOME", codex_home.as_os_str()), ("HOME", codex_home.as_os_str())])
    }

    fn write_cache(dir: &Path, text: &str) {
        std::fs::write(dir.join("models_cache.json"), text).unwrap();
    }

    const CACHE: &str = r#"{"models": [{"slug": "gpt-fixture", "context_window": 272000, "max_context_window": 872000, "effective_context_window_percent": 95}]}"#;

    /// Claude 두 조회의 행과 확인 조회, Codex 앱 서버 응답과 캐시 행, 기본 모델 행, 캐시 없음의 로그인 안내, opencode 목록의 행·뺀 모델.
    #[test]
    fn readers_build_model_rows() {
        let d = TempDir::new();
        let fake = FakeQueries::default();
        let claude = claude_rows(&fake, d.path()).unwrap();
        assert_eq!((claude[0].c, claude[0].provider.as_str()), (967_000, "firstParty"));
        assert_eq!(claude_threshold(&fake, d.path(), 213_000).unwrap(), 180_000);
        write_cache(d.path(), CACHE);
        let codex = codex_rows(&fake, d.path(), &env_with(d.path())).unwrap();
        assert_eq!((codex[0].c, codex[0].provider.as_str()), (570_000, "openai"));
        let none = FakeQueries { codex_config: loads(r#"{"config": {"model": null}}"#).unwrap(), ..FakeQueries::default() };
        assert_eq!(codex_rows(&none, d.path(), &env_with(d.path())).unwrap()[0].id, "gpt-fixture");
        let opencode = FakeQueries {
            listing: Ok(vec![
                ("mine/m1".into(), loads(r#"{"context": 128000, "output": 16000, "input": 100000}"#).unwrap()),
                ("o/big".into(), loads(r#"{"context": 300000, "output": 300000}"#).unwrap()),
            ]),
            ..FakeQueries::default()
        };
        let targets = [("mine".to_string(), "m1".to_string()), ("o".into(), "big".into()), ("x".into(), "gone".into())];
        let project = loads(r#"{"provider": {"mine": {"models": {"m1": {"limit": {"input": 5}}}}}}"#).unwrap();
        let rows = opencode_rows(&opencode, d.path(), &project, &targets).unwrap();
        assert_eq!(rows.iter().map(|row| row.c).collect::<Vec<_>>(), [100_000, 44_000]);
        assert_eq!(opencode.contents.borrow()[0], r#"{"provider": {"mine": {"models": {"m1": {"limit": {}}}}}}"#);
    }

    fn failure(result: Result<Vec<ModelRow>, ReadError>) -> String {
        match result {
            Err(ReadError::Failed(text)) => text,
            other => panic!("{other:?}"),
        }
    }

    /// `t1082_codex_default_model_must_be_unique`(옮김, 둘), `t1082_codex_without_model_cache_names_codex_login`(옮김) 의 판정 —
    /// 기본 모델 행이 둘이면 고르지 않는다. 캐시가 없거나 `CODEX_HOME` 이 파일이면(D12) 로그인 안내다. 캐시 형식·창 형식 오류.
    #[test]
    fn codex_failures_name_the_cause() {
        let d = TempDir::new();
        let env = env_with(d.path());
        let two = FakeQueries { codex_config: loads(r#"{"config": {}}"#).unwrap(), codex_models: loads(r#"{"data": [{"model": "a", "isDefault": true}, {"model": "b", "isDefault": 1}]}"#).unwrap(), ..FakeQueries::default() };
        assert_eq!(failure(codex_rows(&two, d.path(), &env)), "Codex 모델 목록의 기본 모델이 정확히 하나가 아닙니다 (['a', 'b'])");
        let missing = failure(codex_rows(&FakeQueries::default(), d.path(), &env));
        assert!(missing.starts_with(&format!("Codex 가 모델 목록을 받지 못했습니다({} 없음). 로그인하지 않았으면 `codex login`", crate::paths::display(&d.path().join("models_cache.json")))), "{missing}");
        std::fs::write(d.path().join("file"), "x").unwrap();
        let file_home = env_with(&d.path().join("file"));
        assert!(failure(codex_rows(&FakeQueries::default(), d.path(), &file_home)).starts_with("Codex 가 모델 목록을 받지 못했습니다("));
        write_cache(d.path(), r#"{"models": [{"slug": "gpt-fixture", "context_window": 0, "effective_context_window_percent": 95}]}"#);
        assert_eq!(failure(codex_rows(&FakeQueries::default(), d.path(), &env)), "Codex 모델 캐시·설정의 gpt-fixture 창 크기 형식 오류");
        write_cache(d.path(), r#"{"models": []}"#);
        assert!(failure(codex_rows(&FakeQueries::default(), d.path(), &env)).ends_with("에 gpt-fixture 행이 없거나 둘 이상입니다"));
        write_cache(d.path(), "{");
        assert_eq!(failure(codex_rows(&FakeQueries::default(), d.path(), &env)), "Expecting property name enclosed in double quotes: line 1 column 2 (char 1)");
        write_cache(d.path(), CACHE);
        let no_model = FakeQueries { codex_config: loads(r#"{"config": 3}"#).unwrap(), ..FakeQueries::default() };
        assert_eq!(failure(codex_rows(&no_model, d.path(), &env)), "Codex 실효 설정에 모델이 없습니다");
        let odd_provider = FakeQueries { codex_config: loads(r#"{"config": {"model": "gpt-fixture", "model_provider": 5}}"#).unwrap(), ..FakeQueries::default() };
        assert!(matches!(codex_rows(&odd_provider, d.path(), &env), Err(ReadError::Malformed)));
        // 비거나 없는 CODEX_HOME 은 사용자 홈 아래 `.codex` 다(시험은 HOME 과 Windows 의 USERPROFILE 을 임시 폴더로 준다).
        let empty = Env::from_pairs([("CODEX_HOME", ""), ("HOME", d.path().to_str().unwrap()), ("USERPROFILE", d.path().to_str().unwrap())]);
        assert_eq!(codex_cache_path(&empty).unwrap(), d.path().join(".codex").join("models_cache.json"));
    }

    /// opencode 목록의 limit 형식 오류와 출력 예약이 창 이상인 모델은 거부 글이다.
    #[test]
    fn opencode_limit_failures() {
        let d = TempDir::new();
        let targets = [("p".to_string(), "m".to_string())];
        for (limit, want) in [
            (r#"{"context": 0, "output": 1}"#, "opencode 모델 목록의 p/m limit 이 양의 정수가 아닙니다 ({'context': 0, 'output': 1}). opencode 설정의 그 모델 항목에 limit.context·limit.output 을 적으십시오"),
            (r#"{"context": 1000, "output": 1000}"#, "p/m 의 출력 예약 1000 가 창 1000 이상입니다"),
        ] {
            let fake = FakeQueries { listing: Ok(vec![("p/m".into(), loads(limit).unwrap())]), ..FakeQueries::default() };
            assert_eq!(failure(opencode_rows(&fake, d.path(), &JValue::Obj(Vec::new()), &targets)), want);
        }
    }
    /// Ctrl+C 깃발이 서면 조회를 멈추고(`Interrupted`) 자식과 손자를 남기지 않는다(Unix, 가짜가 손자를 띄우고 잠).
    #[cfg(unix)]
    #[test]
    fn interrupt_stops_the_exchange_and_kills_the_tree() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let d = TempDir::new();
        let bin = d.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        crate::fake_exec::write_executable(&bin.join("claude"), "#!/bin/sh\n/bin/sleep 60 &\necho $! > \"$(/usr/bin/dirname \"$0\")/pid\"\nexec /bin/sleep 60\n");
        let env = Env::from_pairs([("PATH", bin.as_os_str()), ("HOME", d.path().as_os_str())]);
        let flag = Arc::new(AtomicBool::new(false));
        let guard = InterruptGuard::with_flag(Arc::clone(&flag));
        let queries = ProcessCtxQueries::new(&env, d.path(), Arc::new(crate::process::SystemClock), Some(&guard));
        let raiser = {
            let (flag, pid) = (Arc::clone(&flag), bin.join("pid"));
            std::thread::spawn(move || {
                let started = std::time::Instant::now();
                while !std::fs::read_to_string(&pid).is_ok_and(|text| text.ends_with('\n')) && started.elapsed() < Duration::from_secs(10) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                flag.store(true, Ordering::SeqCst);
            })
        };
        let started = std::time::Instant::now();
        let result = claude_rows(&queries, d.path());
        assert!(matches!(result, Err(ReadError::Interrupted)), "{result:?}");
        raiser.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(10));
        let grandchild: libc::pid_t = std::fs::read_to_string(bin.join("pid")).unwrap().trim().parse().unwrap();
        let since = std::time::Instant::now();
        while crate::unix_sys::kill_probe(grandchild).is_ok() && since.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(crate::unix_sys::kill_probe(grandchild).is_err(), "손자가 남았다");
    }
}
