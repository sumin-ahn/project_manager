//! 하네스 드라이버 계약 (Python `infra/harness/contract.py` 대응).
//!
//! 설치 때 문서를 채우는 codex·opencode 의 회신 판독, 모델 원천 조회, 추론 값의 허용 값을 한 번 소유한다. 글과 값은 Python 원문
//! 그대로다(대조 자료 `hrun_cases.hex`).

use crate::env::Env;
use crate::process::{
    child_path, run_captured, CaptureError, Captured, ChildEnv, ExecSearch, InterruptGuard, LaunchError, MonotonicClock, SpawnSpec,
    INTERRUPTED_TYPE_NAME,
};
use pm_core::conf_schema::{HARNESS_CHOICES, REASONING_ALLOWED};
use pm_core::exit::EngineError;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use pm_pycompat::pyjson::{loads, py_repr_value, py_str_value, JValue};
use std::cell::RefCell;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

// ── 오류 ─────────────────────────────────────────────────────────────────

/// 하네스·추론 값이 드라이버 허용집합 밖이거나 조회·판독이 실패했다(Python `HarnessContractError`). 문구는 이 모듈이 소유한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessContractError {
    message: String,
}

impl HarnessContractError {
    pub const TYPE_NAME: &'static str = "HarnessContractError";

    pub fn new(message: impl Into<String>) -> Self {
        HarnessContractError { message: message.into() }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for HarnessContractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HarnessContractError {}

impl From<HarnessContractError> for EngineError {
    fn from(error: HarnessContractError) -> Self {
        EngineError::new(HarnessContractError::TYPE_NAME, error.message)
    }
}

// ── 값 표 ────────────────────────────────────────────────────────────────

/// opencode `run` 의 고정 positional message.
pub const OPENCODE_ATTACHED_MSG: &str = "첨부된 프롬프트 파일(--file)의 지시를 그대로 수행하라.";

// ── 검증 ─────────────────────────────────────────────────────────────────

/// `known` 에 있는 하네스만 통과시킨다.
pub fn known_harness<'h>(harness: &'h str, known: &[&str]) -> Result<&'h str, HarnessContractError> {
    if known.contains(&harness) {
        return Ok(harness);
    }
    Err(HarnessContractError::new(format!(
        "미지원 harness {} — 지원: {}. 말없는 대체 동작 금지(명시 등록 요구).",
        py_repr_str(harness),
        known.join(", ")
    )))
}

/// 추론 값 정리 — Python 공백 규칙으로 앞뒤를 떼고 빈 값은 None.
pub fn normalize_reasoning(value: Option<&str>) -> Option<&str> {
    value.map(py_strip).filter(|text| !text.is_empty())
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

// ── 출력 판독 ────────────────────────────────────────────────────────────

/// stdout 을 줄 객체로 — `\n` 에서만 나누고(D6) Python 공백 규칙으로 다듬어 빈 줄·JSON 이 아닌 줄·객체가 아닌 줄을 건너뛴다
/// (두 판독 공통 계약, 표 7-1 F1~F3).
fn json_object_lines(stdout: &str) -> impl Iterator<Item = JValue> + '_ {
    stdout
        .split('\n')
        .map(py_strip)
        .filter(|line| !line.is_empty())
        .filter_map(|line| loads(line).ok())
        .filter(|event| matches!(event, JValue::Obj(_)))
}

fn field_text<'a>(event: &'a JValue, key: &str) -> Option<&'a str> {
    event.get(key).and_then(JValue::as_str)
}

/// 빈 글이 아닌 글(Python 의 참).
fn truthy_text(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.is_empty())
}

/// `codex exec --json` 의 회신 — 마지막 `agent_message` 의 빈 글이 아닌 글.
pub fn parse_codex_json(stdout: &str) -> Option<String> {
    let mut reply = None;
    for event in json_object_lines(stdout) {
        if !field_text(&event, "type").is_some_and(|kind| kind.starts_with("item")) {
            continue;
        }
        let item = event.get("item").filter(|item| field_text(item, "type") == Some("agent_message"));
        if let Some(text) = item.and_then(|item| truthy_text(field_text(item, "text"))) {
            reply = Some(text.to_string());
        }
    }
    reply
}

/// `opencode run --format json` 의 회신 — `text` 이벤트의 글을 이은 것.
pub fn parse_opencode_json(stdout: &str) -> Option<String> {
    let parts: String = json_object_lines(stdout)
        .filter(|event| field_text(event, "type") == Some("text"))
        .filter_map(|event| event.get("part").and_then(|part| field_text(part, "text")).map(str::to_string))
        .collect();
    (!parts.is_empty()).then_some(parts)
}

// ── 모델 원천과 목록 ─────────────────────────────────────────────────────

/// 조회 산출을 읽는 방식(Python `ModelSource.parse` 이름).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListingParse {
    /// `codex debug models` — `models[].slug`.
    JsonSlug,
    /// `opencode api GET /api/model --standalone` — `data[]` 의 `providerID/id`, `variants[].id`, `limit`.
    OpencodeApiModel,
    /// `agy models` — 줄마다 모델 이름, 탭, 표시 이름.
    AgyModels,
}

/// 모델 값이 어디서 오는가.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelSourceKind {
    /// CLI 가 계약한 별칭.
    Alias(&'static [&'static str]),
    /// 조회 명령이 목록을 준다.
    Live { command: &'static [&'static str], parse: ListingParse },
}

/// 하네스별 모델 원천 선언(안내 문구 포함).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelSource {
    pub kind: ModelSourceKind,
    pub value_format: &'static str,
    pub how_to_check: &'static str,
    /// 조회 rc≠0 사유 앞에 붙는 고정 문구(없으면 빈 글).
    pub failure_note: &'static str,
}

/// 모델 원천 표(선언 순서).
pub static MODEL_SOURCE: [(&str, ModelSource); 4] = [
    (
        "claude",
        ModelSource {
            kind: ModelSourceKind::Alias(&["fable", "opus", "sonnet"]),
            value_format: "별칭 또는 풀네임",
            how_to_check: "`claude --help` 의 모델 옵션 설명",
            failure_note: "",
        },
    ),
    (
        "codex",
        ModelSource {
            kind: ModelSourceKind::Live { command: &["codex", "debug", "models"], parse: ListingParse::JsonSlug },
            value_format: "카탈로그의 slug 또는 풀네임",
            how_to_check: "`codex debug models`",
            failure_note: "",
        },
    ),
    (
        "opencode",
        ModelSource {
            kind: ModelSourceKind::Live { command: &["opencode", "api", "GET", "/api/model", "--standalone"], parse: ListingParse::OpencodeApiModel },
            value_format: "provider/model",
            how_to_check: "`opencode api GET /api/model --standalone`",
            failure_note: " (opencode 2.x 가 있어야 합니다)",
        },
    ),
    (
        "agy",
        ModelSource {
            kind: ModelSourceKind::Live { command: &["agy", "models"], parse: ListingParse::AgyModels },
            value_format: "agy 가 보이는 모델 id",
            how_to_check: "`agy models`",
            failure_note: "",
        },
    ),
];

pub fn model_source(harness: &str) -> Option<&'static ModelSource> {
    MODEL_SOURCE.iter().find(|(name, _)| *name == harness).map(|(_, source)| source)
}

/// 모델 목록 조회 시간 상한 기본(초).
pub const MODELS_TIMEOUT_SECONDS: u64 = 60;
pub const MODELS_TIMEOUT_ENV: &str = "PM_OPENCODE_MODELS_TIMEOUT";
/// rc≠0 사유에 싣는 stderr 글자 수.
const LISTING_STDERR_CHARS: usize = 200;
/// 판독 실패 글에 싣는 항목 글자 수.
const LISTING_ENTRY_CHARS: usize = 120;

/// 모델 목록 조회 시간 상한 — 환경 변수가 없으면 60, 있으면 앞뒤 공백을 뗀 ASCII 양의 정수만(그 밖은 오류).
pub fn models_timeout(env: &Env) -> Result<u64, HarnessContractError> {
    let Some(raw) = env.get_os(MODELS_TIMEOUT_ENV) else { return Ok(MODELS_TIMEOUT_SECONDS) };
    let raw = raw.to_string_lossy();
    let text = py_strip(&raw);
    let value = if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) { text.parse::<u64>().ok() } else { None };
    value.filter(|value| *value > 0).ok_or_else(|| {
        HarnessContractError::new(format!(
            "{MODELS_TIMEOUT_ENV} 값 {} 이 양의 정수가 아니다 — 초 단위 양의 정수로 고치거나 지운 뒤 다시 실행한다",
            py_repr_str(&raw)
        ))
    })
}

/// 모델 목록 조회 한 번의 결과. `limits` 는 `OpencodeApiModel` 판독만 채우고, `variants` 는 `AgyModels` 도 빈 목록으로 채운다(모델 이름
/// 순서, 같은 이름은 뒤 값).
#[derive(Clone, Debug, PartialEq)]
pub struct ModelListing {
    pub models: Vec<String>,
    pub variants: Option<Vec<(String, Vec<String>)>>,
    pub limits: Option<Vec<(String, JValue)>>,
}

/// Python 사전 넣기 — 있는 키는 그 자리에서 바꾸고 없으면 끝에 더한다.
fn dict_insert<V>(entries: &mut Vec<(String, V)>, key: String, value: V) {
    match entries.iter_mut().find(|(name, _)| *name == key) {
        Some((_, existing)) => *existing = value,
        None => entries.push((key, value)),
    }
}

fn not_json(error: &pm_pycompat::pyjson::JsonError) -> HarnessContractError {
    HarnessContractError::new(format!("JSON 이 아니다 ({error})"))
}

impl ListingParse {
    pub fn name(self) -> &'static str {
        match self {
            ListingParse::JsonSlug => "json-slug",
            ListingParse::OpencodeApiModel => "opencode-api-model",
            ListingParse::AgyModels => "agy-models",
        }
    }

    /// 조회 산출 → 모델 목록. 형식이 다르면 오류(빈 목록으로 바꾸지 않는다).
    pub fn parse(self, output: &str) -> Result<ModelListing, HarnessContractError> {
        let json = || loads(output).map_err(|error| not_json(&error));
        match self {
            ListingParse::AgyModels => {
                let models: Vec<String> = output.lines().filter(|line| !line.trim().is_empty()).map(agy_model).collect::<Result<_, _>>()?;
                // 모델 이름이 추론까지 정해 따로 받는 추론 값이 없다.
                let variants = models.iter().map(|model| (model.clone(), Vec::new())).collect();
                Ok(ModelListing { models, variants: Some(variants), limits: None })
            }
            ListingParse::JsonSlug => {
                let document = json()?;
                let Some(JValue::Arr(entries)) = document.get("models") else {
                    return Err(HarnessContractError::new("`models` 배열이 없다"));
                };
                let mut slugs = Vec::new();
                for entry in entries {
                    match entry.get("slug").and_then(JValue::as_str) {
                        Some(slug) if !py_strip(slug).is_empty() => slugs.push(slug.to_string()),
                        _ => return Err(HarnessContractError::new(format!("slug 형식이 아닌 항목 {}", py_repr_value(entry)))),
                    }
                }
                Ok(ModelListing { models: slugs, variants: None, limits: None })
            }
            ListingParse::OpencodeApiModel => {
                let document = json()?;
                let Some(JValue::Arr(entries)) = document.get("data") else {
                    return Err(HarnessContractError::new("`data` 배열이 없다"));
                };
                let (mut models, mut variants, mut limits) = (Vec::new(), Vec::new(), Vec::new());
                for entry in entries {
                    let provider = truthy_text(field_text(entry, "providerID"));
                    let model_id = truthy_text(field_text(entry, "id"));
                    let named = match entry.get("variants") {
                        Some(JValue::Arr(items)) => items.iter().map(|item| field_text(item, "id")).collect::<Option<Vec<&str>>>(),
                        _ => None,
                    };
                    let limit = entry.get("limit").filter(|limit| matches!(limit, JValue::Obj(_)));
                    let (Some(provider), Some(model_id), Some(named), Some(limit)) = (provider, model_id, named, limit) else {
                        let shown: String = py_str_value(Some(entry)).chars().take(LISTING_ENTRY_CHARS).collect();
                        return Err(HarnessContractError::new(format!("모델 항목 형식이 아니다: {shown}")));
                    };
                    let name = format!("{provider}/{model_id}");
                    models.push(name.clone());
                    dict_insert(&mut variants, name.clone(), named.into_iter().map(str::to_string).collect());
                    dict_insert(&mut limits, name, limit.clone());
                }
                Ok(ModelListing { models, variants: Some(variants), limits: Some(limits) })
            }
        }
    }
}

/// `agy models` 한 줄의 모델 이름. 뒤에 표시 이름이 없거나 이름의 꼴이 아니면 다른 글(로그인하라는 말 따위)이다.
fn agy_model(line: &str) -> Result<String, HarnessContractError> {
    let name = line.trim_start().split_whitespace().next().unwrap_or_default();
    let named = name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c))
        && line.split_whitespace().nth(1).is_some();
    if !named {
        let shown: String = line.trim().chars().take(LISTING_ENTRY_CHARS).collect();
        return Err(HarnessContractError::new(format!("모델 줄 형식이 아니다: {shown}")));
    }
    Ok(name.to_string())
}

/// 원천의 조회 명령을 사람이 보는 꼴(빈칸으로 이음).
fn shown_command(command: &[&str]) -> String {
    command.join(" ")
}

/// Python `text=True` 의 줄 끝 바꾸기(`\r\n`·`\r` → `\n`).
fn translate_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// 끝난 조회의 출력 → 모델 목록(Python `model_listing` 의 실행 뒤 부분). 별칭 원천은 표의 값이다.
pub fn read_listing(source: &ModelSource, captured: &Captured) -> Result<ModelListing, HarnessContractError> {
    let (command, parse) = match source.kind {
        ModelSourceKind::Alias(values) => return Ok(ModelListing { models: strings(values), variants: None, limits: None }),
        ModelSourceKind::Live { command, parse } => (command, parse),
    };
    let shown = shown_command(command);
    let decode = |bytes: &[u8]| {
        std::str::from_utf8(bytes).map(translate_newlines).map_err(|error| {
            HarnessContractError::new(format!("{shown} 출력 판독 실패 — UTF-8 이 아니다 ({})", crate::fs::utf8_error_message(bytes, &error)))
        })
    };
    let stdout = decode(&captured.stdout)?;
    let stderr = decode(&captured.stderr)?;
    if captured.returncode != 0 {
        let reason: String = py_strip(&stderr).chars().take(LISTING_STDERR_CHARS).collect();
        return Err(HarnessContractError::new(format!("{shown} 실패 rc={}{}: {reason}", captured.returncode, source.failure_note)));
    }
    let listing = parse.parse(&stdout).map_err(|error| HarnessContractError::new(format!("{shown} 출력 판독 실패 — {error}")))?;
    if listing.models.is_empty() {
        return Err(HarnessContractError::new(format!("{shown} 출력에서 모델 0개 — 형식을 확인한다")));
    }
    Ok(listing)
}

/// 모델 목록 조회의 실패 — 계약 실패(문구는 이 모듈 소유)와 그 밖의 실패(작업 폴더 문제 등, Python 이 그대로 올리는 것).
#[derive(Debug)]
pub enum ListingError {
    Contract(HarnessContractError),
    Engine(EngineError),
}

impl From<HarnessContractError> for ListingError {
    fn from(error: HarnessContractError) -> Self {
        ListingError::Contract(error)
    }
}

impl From<ListingError> for EngineError {
    fn from(error: ListingError) -> Self {
        match error {
            ListingError::Contract(error) => error.into(),
            ListingError::Engine(error) => error,
        }
    }
}

impl fmt::Display for ListingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ListingError::Contract(error) => write!(f, "{error}"),
            ListingError::Engine(error) => write!(f, "{}: {}", error.kind, error.detail),
        }
    }
}

type ListingKey = (Vec<&'static str>, PathBuf, Vec<(OsString, OsString)>);

/// 한 명령 동안 쥐는 조회 기억 — (명령, 작업 폴더 실경로, 정렬한 자식 환경)마다 성공한 목록만 둔다. 디스크에 두지 않는다.
#[derive(Default)]
pub struct ModelListings {
    memo: Vec<(ListingKey, ModelListing)>,
}

impl ModelListings {
    pub fn new() -> Self {
        ModelListings::default()
    }

    /// 원천 한 행의 모델 목록. 조회는 `run_captured`(시간을 넘기면 트리째 끊는다, D2)로 작업 폴더·자식 환경에서 돌린다.
    /// `cwd` 와 `base` 는 절대 경로다. `ctx_env` 는 이 프로세스 환경(조회 시간 상한과 PATHEXT). `interrupt` 는 호출부가 명령마다
    /// 건 Ctrl+C 처리기다. 조회 중 깃발이 서면 트리를 끊고 `ListingError::Engine`(종류 `KeyboardInterrupt`)이다.
    pub fn get(
        &mut self,
        source: &ModelSource,
        cwd: &Path,
        child_env: &ChildEnv,
        ctx_env: &Env,
        base: &Path,
        clock: Arc<dyn MonotonicClock>,
        interrupt: Option<&InterruptGuard>,
    ) -> Result<ModelListing, ListingError> {
        let command = match source.kind {
            ModelSourceKind::Alias(values) => return Ok(ModelListing { models: strings(values), variants: None, limits: None }),
            ModelSourceKind::Live { command, .. } => command,
        };
        let real_cwd = crate::paths::resolve_lenient(cwd).map_err(ListingError::Engine)?;
        let mut sorted_env = child_env.clone();
        sorted_env.sort();
        let key: ListingKey = (command.to_vec(), real_cwd, sorted_env);
        if let Some((_, remembered)) = self.memo.iter().find(|(existing, _)| *existing == key) {
            return Ok(remembered.clone());
        }
        let shown = shown_command(command);
        let timeout = models_timeout(ctx_env)?;
        let pathext = ctx_env.get("PATHEXT").map_err(ListingError::Engine)?;
        let search = ExecSearch { path: child_path(child_env), pathext, base };
        let spec = SpawnSpec {
            argv: strings(command),
            cwd: Some(cwd.to_path_buf()),
            env: child_env.clone(),
            stdin: None,
            grace: crate::process::KILL_GRACE,
        };
        let captured = run_captured(&spec, &search, Duration::from_secs(timeout), clock, interrupt).map_err(|error| match error {
            CaptureError::Launch(LaunchError::NotFound { name }) if name == command[0] => ListingError::Contract(HarnessContractError::new(format!(
                "{name} 실행 파일 PATH 부재 — 이 프로세스의 PATH 에서 찾지 못해 모델 목록과 variant 를 확인할 수 없다. {name} 를 설치하거나 PATH 에 넣은 뒤 다시 실행한다"
            ))),
            CaptureError::Launch(launch) => ListingError::Engine(EngineError::new(launch.type_name(), launch.to_string())),
            CaptureError::TimedOut => {
                ListingError::Contract(HarnessContractError::new(format!("{shown} {timeout}s timeout 초과 — {MODELS_TIMEOUT_ENV} 로 늘린다")))
            }
            CaptureError::Cleanup(message) => ListingError::Engine(EngineError::new("ProcessCleanupError", message)),
            CaptureError::Io(message) => ListingError::Engine(EngineError::new("OS 오류", message)),
            CaptureError::Interrupted => ListingError::Engine(EngineError::new(INTERRUPTED_TYPE_NAME, "")),
        })?;
        let listing = read_listing(source, &captured)?;
        self.memo.push((key, listing.clone()));
        Ok(listing)
    }
}

/// 모델 목록 조회가 필요한 함수들이 함께 받는 꾸러미.
pub struct ListingCtx<'a> {
    pub listings: RefCell<&'a mut ModelListings>,
    pub env: &'a Env,
    pub base: &'a Path,
    pub clock: Arc<dyn MonotonicClock>,
    /// 호출부가 명령마다 건 Ctrl+C 처리기(없으면 조회가 깃발을 보지 않는다).
    pub interrupt: Option<&'a InterruptGuard>,
}

/// 모델과 상관없이 정해진 추론 강도. 모델마다 다른 하네스는 None 이다.
pub fn fixed_reasoning(harness: &str) -> Option<&'static [&'static str]> {
    REASONING_ALLOWED.iter().find(|(name, _)| *name == harness).map(|(_, values)| values.as_slice())
}

/// 역할 세션에 줄 수 없는 추론 값이면 까닭. 추론 강도가 정해진 하네스만 본다. `settings` 는 값을 읽은 설정 묶음이다.
pub fn fixed_reasoning_problem(harness: &str, settings: &str, value: Option<&str>) -> Option<String> {
    let (value, allowed) = (value?, fixed_reasoning(harness)?);
    (!allowed.contains(&value)).then(|| {
        format!(
            "{harness} 가 받지 않는 추론 값이다(지금 {value}). 받는 값: {}. `pm config apply --set {settings}.reasoning=<값>` 으로 고친다. 값을 비우면 하네스의 기본값을 쓴다",
            allowed.join(", ")
        )
    })
}

/// 그 하네스·모델이 받는 추론 강도 — 정적 표가 있으면 그 값, 없으면 모델 목록 조회의 variants.
pub fn reasoning_allowed(harness: &str, model: Option<&str>, cwd: &Path, child_env: &ChildEnv, ctx: &ListingCtx)
    -> Result<Vec<String>, ListingError> {
    known_harness(harness, &HARNESS_CHOICES)?;
    if let Some(values) = fixed_reasoning(harness) {
        return Ok(strings(values));
    }
    let source = model_source(harness).expect("지원 하네스는 모델 원천 표에 있다");
    let name = py_strip(model.unwrap_or(""));
    if name.is_empty() {
        return Err(HarnessContractError::new(format!(
            "{harness} 추론 강도는 모델마다 다르다 — 모델 값이 없어 허용집합을 정할 수 없다. 같은 프로필의 모델을 채운다."
        ))
        .into());
    }
    let listing = ctx.listings.borrow_mut().get(source, cwd, child_env, ctx.env, ctx.base, Arc::clone(&ctx.clock), ctx.interrupt)?;
    let Some(variants) = listing.variants else {
        return Err(HarnessContractError::new(format!(
            "{harness} 모델 원천({})은 모델별 추론 강도를 내지 않는다 — MODEL_SOURCE 선언과 이 판정이 갈렸다.",
            source.how_to_check
        ))
        .into());
    };
    variants.into_iter().find(|(model, _)| model == name).map(|(_, values)| values).ok_or_else(|| {
        HarnessContractError::new(format!(
            "{harness} 모델 목록({})에 {name} 이 없다 — 그 모델의 추론 강도를 확인할 수 없다. 모델 이름을 고치거나 그 모델을 쓸 수 있게 설정한다.",
            source.how_to_check
        ))
        .into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 하네스 CLI 에 넘기는 실행 인자(모델 목록 조회 명령, opencode 첨부 안내)에는 여러 줄 값이 없다. Windows `.cmd` 는 cmd.exe 가 인자를
    /// 해석해 첫 줄 뒤를 조용히 버린다(Python `test_pm_relay_opencode.py::test_engine_spawn_argv_carries_no_multiline_value` 의 엔진 몫).
    #[test]
    fn engine_spawn_argv_carries_no_multiline_value() {
        let mut argvs: Vec<Vec<String>> = MODEL_SOURCE
            .iter()
            .filter_map(|(_, source)| match source.kind {
                ModelSourceKind::Live { command, .. } => Some(strings(command)),
                ModelSourceKind::Alias(_) => None,
            })
            .collect();
        assert!(!argvs.is_empty(), "조회 명령이 있는 모델 원천");
        argvs.push(strings(&[OPENCODE_ATTACHED_MSG]));
        let multiline: Vec<(&Vec<String>, &String)> =
            argvs.iter().flat_map(|argv| argv.iter().map(move |part| (argv, part))).filter(|(_, part)| part.contains('\n') || part.contains('\r')).collect();
        assert!(multiline.is_empty(), "{multiline:?}");
    }

    /// D6: JSON 글 안의 U+2028·U+0085 는 줄을 나누지 않는다(Python `splitlines` 는 나눠 이벤트를 잃는다).
    #[test]
    fn u2028_inside_reply_keeps_the_event() {
        let codex = "{\"type\":\"thread.started\",\"thread_id\":\"t\u{2029}\"}\n{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"x\u{2028}y\"}}\n";
        assert_eq!(parse_codex_json(codex).as_deref(), Some("x\u{2028}y"));
        // `\r`·`\x1c` 로만 나뉜 두 이벤트는 한 줄이라 둘 다 못 읽는다(D6 의 뒤 경우).
        let joined = "{\"type\":\"text\",\"part\":{\"text\":\"a\"}}\r{\"type\":\"text\",\"part\":{\"text\":\"b\"}}";
        assert_eq!(parse_opencode_json(joined), None);
    }

    /// 모델 원천 표 = 지원 하네스(같은 차례), codex 는 카탈로그 조회다(Python
    /// `test_every_supported_harness_is_declared_in_the_model_source_table`, `test_the_codex_source_is_a_catalog_query_not_a_config_read`).
    #[test]
    fn model_source_table_covers_every_harness() {
        let names: Vec<&str> = MODEL_SOURCE.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, pm_core::conf_schema::HARNESS_CHOICES);
        assert_eq!(
            model_source("codex").unwrap().kind,
            ModelSourceKind::Live { command: &["codex", "debug", "models"], parse: ListingParse::JsonSlug }
        );
        assert_eq!(ListingParse::JsonSlug.name(), "json-slug");
    }

    /// agy 의 목록은 줄이다. 표시 이름은 섞이지 않고, 로그인하라는 글은 모델 이름이 아니다.
    #[test]
    fn agy_models_are_lines() {
        let models = |output: &str| ListingParse::AgyModels.parse(output).map(|listing| listing.models);
        let listed = models("gemini-4-neon-high\tGemini 4 Neon (High)\r\n\nclaude-opus-5-5-low\tClaude Opus 5.5 (Low)\n").unwrap();
        assert_eq!(listed, ["gemini-4-neon-high", "claude-opus-5-5-low"]);
        for bad in ["Please sign in to view available models.", "gemini-4-neon-high", "-x\tX", "a/b\tX", "ok-1\tOK\nerror: 끊김"] {
            assert!(models(bad).unwrap_err().message().starts_with("모델 줄 형식이 아니다: "), "{bad}");
        }
    }

    /// F-003: 조회 중 Ctrl+C 깃발이 서 있으면 조회 트리를 끊고 종류 `KeyboardInterrupt` 엔진 오류로 올린다(기억에 남기지 않는다).
    #[cfg(unix)]
    #[test]
    fn listing_interrupt_is_a_keyboard_interrupt() {
        use crate::process::SystemClock;
        use crate::tempdir::TempDir;
        use std::sync::atomic::AtomicBool;
        let d = TempDir::new();
        crate::fake_exec::write_executable(&d.path().join("codex"), "#!/bin/sh\nexec sleep 30\n");
        // 시스템 폴더를 더한다: 가짜 codex 가 `sleep` 을 못 찾아 바로 127 로 끝나면 중단 깃발 판정과 종료 판정이 경합한다.
        let child_env = vec![(OsString::from("PATH"), OsString::from(format!("{}:/usr/bin:/bin", d.path().display())))];
        let guard = InterruptGuard::with_flag(Arc::new(AtomicBool::new(true)));
        let mut listings = ModelListings::new();
        let env = Env::from_pairs(Vec::<(String, String)>::new());
        let error = listings
            .get(model_source("codex").unwrap(), d.path(), &child_env, &env, d.path(), Arc::new(SystemClock), Some(&guard))
            .unwrap_err();
        assert!(matches!(&error, ListingError::Engine(engine) if engine.kind == INTERRUPTED_TYPE_NAME), "{error}");
        assert!(listings.memo.is_empty());
    }
}
