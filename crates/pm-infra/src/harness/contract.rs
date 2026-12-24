//! 하네스 드라이버 계약 (Python `infra/harness/contract.py` 대응).
//!
//! claude·codex·opencode CLI 의 argv 조립, 출력(stream-json·jsonl) 판독, 회신 추출, 세션 재사용, 모델 원천 조회, 추론 값
//! 검증을 위임·추가 리뷰어 공용으로 한 번 소유한다. 글과 값은 Python 원문 그대로다(대조 자료 `hrun_cases.hex`).

use crate::env::Env;
use crate::process::{
    child_path, run_captured, CaptureError, Captured, ChildEnv, ExecSearch, InterruptGuard, LaunchError, MonotonicClock, SpawnSpec,
    INTERRUPTED_TYPE_NAME,
};
use pm_core::conf_schema::{HARNESS_CHOICES, REASONING_ALLOWED};
use pm_core::delegate_run_rules::RUN_HARNESSES;
use pm_core::delegate_run_rules::WRITE_ROLES;
use pm_core::exit::EngineError;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use pm_pycompat::pyjson::{dumps_str, loads, py_repr_value, py_str_value, JValue};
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

/// claude assistant usage wire 키 → 기록 필드 이름(선언 순서).
pub const CLAUDE_USAGE_WIRE_FIELDS: [(&str, &str); 4] = [
    ("input_tokens", "input"),
    ("cache_creation_input_tokens", "cache_creation"),
    ("cache_read_input_tokens", "cache_read"),
    ("output_tokens", "output"),
];
/// codex sandbox 모드(권한 종류 → 값).
pub const CODEX_SANDBOX: [(&str, &str); 2] = [("write", "workspace-write"), ("read", "read-only")];
/// 모든 codex 실행의 exec 앞 전역 네트워크 override.
pub const CODEX_WORKSPACE_EXEC_OPTIONS: [&str; 2] = ["-c", "sandbox_workspace_write.network_access=true"];
/// exec 앞 전역 구간의 값을 받는 옵션(`_CODEX_GLOBAL_VALUE_OPTIONS`).
const CODEX_GLOBAL_VALUE_OPTIONS: [&str; 5] = ["-a", "-s", "-c", "-C", "--add-dir"];
const CODEX_EXEC_SUBCOMMAND: &str = "exec";
/// opencode 역할 → `--agent` 값(선언 순서).
pub const OPENCODE_AGENT: [(&str, &str); 4] =
    [("developer", "developer"), ("researcher", "researcher"), ("architect", "architect"), ("code-reviewer", "code-reviewer")];
/// opencode 역할 설정의 bash 권한(`_OPENCODE_DANGEROUS_BASH_PERMISSION`, 선언 순서).
const OPENCODE_DANGEROUS_BASH_PERMISSION: [(&str, &str); 6] = [
    ("*", "allow"),
    ("rm *", "deny"),
    ("git push --force*", "deny"),
    ("git push -f*", "deny"),
    ("git clean -f*", "deny"),
    ("git reset --hard*", "ask"),
];
/// opencode 역할 설정의 도구 권한(bash 밖, 선언 순서).
const OPENCODE_TOOL_PERMISSION: [(&str, &str); 7] = [
    ("read", "allow"),
    ("edit", "allow"),
    ("glob", "allow"),
    ("grep", "allow"),
    ("list", "allow"),
    ("task", "deny"),
    ("webfetch", "deny"),
];
const OPENCODE_BASH_PERMISSION_KEY: &str = "bash";
/// opencode 역할 설정을 싣는 환경 변수.
pub const OPENCODE_CONFIG_CONTENT_ENV: &str = "OPENCODE_CONFIG_CONTENT";
/// opencode `run` 의 고정 positional message.
pub const OPENCODE_ATTACHED_MSG: &str = "첨부된 프롬프트 파일(--file)의 지시를 그대로 수행하라.";
pub const CLAUDE_TOOLS_WRITE: &str = "Read,Glob,Grep,Bash,Write,Edit";
pub const CLAUDE_TOOLS_RESEARCHER: &str = "Read,Glob,Grep,Edit";
pub const CLAUDE_TOOLS_REVIEWER: &str = "Read,Glob,Grep,Bash";
const RESEARCHER_ROLE: &str = "researcher";
/// 재개 지원 선언표.
pub const HARNESS_RESUME_SUPPORT: [(&str, bool); 3] = [("claude", true), ("codex", true), ("opencode", false)];
/// `SESSION_ID_RE` 의 글(`is_resumable_session_id` 가 손으로 같은 규칙을 본다).
pub const SESSION_ID_RE: &str = r"\A[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}\Z";
/// uuid 표기의 마디 길이.
const SESSION_ID_GROUPS: [usize; 5] = [8, 4, 4, 4, 12];

fn lookup<V: Copy>(table: &[(&str, V)], key: &str) -> Option<V> {
    table.iter().find(|(name, _)| *name == key).map(|(_, value)| *value)
}

// ── 검증·권한 ────────────────────────────────────────────────────────────

/// `pm delegate` 와 추가 리뷰가 띄우는 하네스만 통과시킨다.
pub fn validate_harness(harness: &str) -> Result<&str, HarnessContractError> {
    if HARNESS_CHOICES.contains(&harness) && !RUN_HARNESSES.contains(&harness) {
        return Err(HarnessContractError::new(format!(
            "이 명령은 {harness} 를 띄우지 않는다(띄우는 하네스: {}). {harness} 는 세션으로만 돈다. `pm session assign` 으로 맡긴다.",
            RUN_HARNESSES.join(", ")
        )));
    }
    known_harness(harness, &RUN_HARNESSES)
}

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

/// 역할 → 권한 종류. 모르는 역할은 read.
pub fn perm_kind(role: &str) -> &'static str {
    if WRITE_ROLES.contains(&role) { "write" } else { "read" }
}

/// 역할 → claude `--tools` 값.
pub fn claude_tools(role: &str) -> &'static str {
    if WRITE_ROLES.contains(&role) {
        CLAUDE_TOOLS_WRITE
    } else if role == RESEARCHER_ROLE {
        CLAUDE_TOOLS_RESEARCHER
    } else {
        CLAUDE_TOOLS_REVIEWER
    }
}

/// opencode `--agent` 값. 모르는 역할은 오류(Python `KeyError`, 설계 E10·D15).
fn opencode_agent(role: &str) -> Result<&'static str, HarnessContractError> {
    lookup(&OPENCODE_AGENT, role).ok_or_else(|| {
        let known: Vec<&str> = OPENCODE_AGENT.iter().map(|(name, _)| *name).collect();
        HarnessContractError::new(format!("미지원 역할 {} — 지원: {}", py_repr_str(role), known.join(", ")))
    })
}

fn resume_id_rejected(session_id: &str) -> HarnessContractError {
    HarnessContractError::new(format!(
        "세션 id 형식 불일치로 재개 argv 를 만들지 않는다: {} — 형식(uuid 표기)이 맞는 값만 실린다(플래그 오소비 차단).",
        py_repr_str(session_id)
    ))
}

// ── argv 조립 ────────────────────────────────────────────────────────────

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

/// codex argv. `-a never -s <mode>` 와 `-c` 는 모두 exec 앞 전역 옵션이다.
pub fn build_codex_argv(
    model: &str,
    reasoning: Option<&str>,
    role: &str,
    cwd: Option<&str>,
    resume_session_id: Option<&str>,
) -> Result<Vec<String>, HarnessContractError> {
    let mode = lookup(&CODEX_SANDBOX, perm_kind(role)).expect("두 권한 종류는 표에 있다");
    let mut argv = strings(&["codex", "-a", "never", "-s", mode]);
    argv.extend(strings(&CODEX_WORKSPACE_EXEC_OPTIONS));
    if let Some(reasoning) = reasoning.filter(|value| !value.is_empty()) {
        argv.extend(["-c".to_string(), format!("model_reasoning_effort={reasoning}")]);
    }
    match resume_session_id {
        None => {
            argv.extend(strings(&["exec", "--json", "--skip-git-repo-check"]));
            if let Some(cwd) = cwd {
                argv.extend(["-C".to_string(), cwd.to_string()]);
            }
        }
        Some(session_id) => {
            if !is_resumable_session_id(session_id) {
                return Err(resume_id_rejected(session_id));
            }
            if let Some(cwd) = cwd {
                argv.extend(["-C".to_string(), cwd.to_string()]);
            }
            argv.extend(strings(&["exec", "resume", "--json", "--skip-git-repo-check"]));
        }
    }
    if !model.is_empty() {
        argv.extend(["-m".to_string(), model.to_string()]);
    }
    if let Some(session_id) = resume_session_id {
        argv.extend([session_id.to_string(), "-".to_string()]);
    }
    Ok(argv)
}

/// codex argv 의 exec 위치와 그 앞 전역 구간의 (옵션, 값) 쌍.
pub fn read_codex_global_section(argv: &[String]) -> Result<(usize, Vec<(String, String)>), HarnessContractError> {
    let mut pairs = Vec::new();
    let mut index = 1;
    while index < argv.len() && argv[index] != CODEX_EXEC_SUBCOMMAND {
        if !CODEX_GLOBAL_VALUE_OPTIONS.contains(&argv[index].as_str()) {
            return Err(HarnessContractError::new(format!(
                "codex argv 의 exec 앞 전역 구간이 손상됨(위치 {index}: {})",
                py_repr_str(&argv[index])
            )));
        }
        let Some(value) = argv.get(index + 1) else {
            return Err(HarnessContractError::new(format!("codex argv 의 전역 옵션 {} 에 값이 없음", py_repr_str(&argv[index]))));
        };
        pairs.push((argv[index].clone(), value.clone()));
        index += 2;
    }
    if index >= argv.len() {
        return Err(HarnessContractError::new("codex argv 에 exec 하위 명령이 없음"));
    }
    Ok((index, pairs))
}

/// codex argv 의 exec 앞에 경로마다 `--add-dir <경로>` 를 넣은 새 argv.
pub fn with_codex_workspace_dirs(argv: &[String], roots: &[String]) -> Result<Vec<String>, HarnessContractError> {
    let (index, _global) = read_codex_global_section(argv)?;
    let mut inserted = Vec::new();
    for root in roots {
        if root.is_empty() {
            return Err(HarnessContractError::new("codex --add-dir 경로가 비었다"));
        }
        inserted.extend(["--add-dir".to_string(), root.clone()]);
    }
    Ok(argv[..index].iter().cloned().chain(inserted).chain(argv[index..].iter().cloned()).collect())
}

/// claude argv(`stream-json` + 필수 `--verbose`).
pub fn build_claude_argv(
    model: &str,
    reasoning: Option<&str>,
    role: &str,
    resume_session_id: Option<&str>,
) -> Result<Vec<String>, HarnessContractError> {
    let mut argv = strings(&["claude", "-p", "--output-format", "stream-json", "--verbose", "--model", model, "--tools", claude_tools(role)]);
    if let Some(reasoning) = reasoning.filter(|value| !value.is_empty()) {
        argv.extend(["--effort".to_string(), reasoning.to_string()]);
    }
    if WRITE_ROLES.contains(&role) {
        argv.extend(strings(&["--permission-mode", "acceptEdits"]));
    }
    if let Some(session_id) = resume_session_id {
        if !is_resumable_session_id(session_id) {
            return Err(resume_id_rejected(session_id));
        }
        argv.extend(["--resume".to_string(), session_id.to_string()]);
    }
    Ok(argv)
}

/// opencode argv(`--file` 프롬프트, `--agent <역할>`, 실행 전용 서버). 추론 강도는 `-m 모델#강도`.
pub fn build_opencode_argv(model: &str, reasoning: Option<&str>, role: &str, prompt_file: &str)
    -> Result<Vec<String>, HarnessContractError> {
    let agent = opencode_agent(role)?;
    let mut argv = strings(&["opencode", "run", OPENCODE_ATTACHED_MSG, "--file", prompt_file, "--agent", agent, "--format", "json", "--standalone"]);
    if !model.is_empty() {
        let shown = match reasoning.filter(|value| !value.is_empty()) {
            Some(reasoning) => format!("{model}#{reasoning}"),
            None => model.to_string(),
        };
        argv.extend(["-m".to_string(), shown]);
    }
    Ok(argv)
}

/// `json.dumps({..}, sort_keys=True, separators=(",", ":"), ensure_ascii=False)` — 글 값만 든 한 단계 객체.
fn sorted_flat_object(pairs: &[(&str, &str)]) -> String {
    let mut sorted = pairs.to_vec();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    let body: Vec<String> = sorted.iter().map(|(key, value)| format!("{}:{}", dumps_str(key), dumps_str(value))).collect();
    format!("{{{}}}", body.join(","))
}

/// opencode `OPENCODE_CONFIG_CONTENT` 역할 설정 한 줄(키 정렬, 구분자 압축). 모르는 역할은 E10.
pub fn opencode_runtime_role_config(role: &str) -> Result<String, HarnessContractError> {
    let agent = opencode_agent(role)?;
    let bash = sorted_flat_object(&OPENCODE_DANGEROUS_BASH_PERMISSION);
    let mut permission: Vec<(&str, String)> =
        OPENCODE_TOOL_PERMISSION.iter().map(|(key, value)| (*key, dumps_str(value))).collect();
    permission.push((OPENCODE_BASH_PERMISSION_KEY, bash));
    permission.sort_by(|a, b| a.0.cmp(b.0));
    let permission: Vec<String> = permission.iter().map(|(key, value)| format!("{}:{value}", dumps_str(key))).collect();
    let description = format!("project-manager runtime {role} delegation role");
    Ok(format!(
        "{{\"agent\":{{{}:{{\"description\":{},\"mode\":\"all\",\"permission\":{{{}}}}}}}}}",
        dumps_str(agent),
        dumps_str(&description),
        permission.join(",")
    ))
}

/// 하네스의 실행 역할 설정을 얹은 자식 환경 복사본. opencode 만 `OPENCODE_CONFIG_CONTENT` 를 넣고(있으면 그 자리에서
/// 바꾼다) claude·codex 는 그대로다. 모르는 하네스는 `validate_harness` 글이다.
pub fn with_harness_runtime_role(env: &ChildEnv, harness: &str, role: &str) -> Result<ChildEnv, HarnessContractError> {
    validate_harness(harness)?;
    let mut configured = env.clone();
    if harness == "opencode" {
        let value = OsString::from(opencode_runtime_role_config(role)?);
        match configured.iter_mut().find(|(name, _)| name == OPENCODE_CONFIG_CONTENT_ENV) {
            Some((_, existing)) => *existing = value,
            None => configured.push((OsString::from(OPENCODE_CONFIG_CONTENT_ENV), value)),
        }
    }
    Ok(configured)
}

// ── 프롬프트 경로 검사 ───────────────────────────────────────────────────

/// 경로 마디 비교로 `child` 가 `parent` 아래인가 — 아래면 남은 마디 수. Windows 는 마디를 소문자로 견준다(`PureWindowsPath`).
fn relative_depth(parent: &Path, child: &Path) -> Option<usize> {
    let fold = |component: std::path::Component<'_>| {
        let text = component.as_os_str().to_string_lossy().into_owned();
        if cfg!(windows) { text.to_lowercase() } else { text }
    };
    let parent: Vec<String> = parent.components().map(fold).collect();
    let child: Vec<String> = child.components().map(fold).collect();
    (child.len() >= parent.len() && child[..parent.len()] == parent[..]).then(|| child.len() - parent.len())
}

/// opencode `--file` 프롬프트가 작업 폴더(sandbox)의 실제 하위 파일 경로인가. 두 경로 모두 절대 경로여야 한다(E11, D16).
pub fn assert_opencode_prompt_in_cwd(cwd: &Path, prompt_file: &Path) -> Result<(), HarnessContractError> {
    let shown_prompt = crate::paths::display(prompt_file);
    let shown_cwd = crate::paths::display(cwd);
    if !cwd.is_absolute() || !prompt_file.is_absolute() {
        return Err(HarnessContractError::new(format!(
            "opencode --file/작업 폴더는 절대 경로여야 한다 — --file={shown_prompt} · 작업 폴더={shown_cwd}"
        )));
    }
    let resolved = crate::paths::resolve_lenient(cwd).and_then(|sandbox| Ok((sandbox, crate::paths::resolve_lenient(prompt_file)?)));
    let (sandbox, attached) = resolved.map_err(|error| {
        HarnessContractError::new(format!(
            "opencode --file/작업 폴더 실경로 해소 실패 — --file={shown_prompt} · 작업 폴더={shown_cwd} · {}: {}",
            error.kind, error.detail
        ))
    })?;
    let (shown_attached, shown_sandbox) = (crate::paths::display(&attached), crate::paths::display(&sandbox));
    match relative_depth(&sandbox, &attached) {
        None => Err(HarnessContractError::new(format!(
            "opencode 전달 프롬프트가 작업 폴더 sandbox 밖입니다 — --file={shown_attached} · 작업 폴더={shown_sandbox}"
        ))),
        Some(0) => Err(HarnessContractError::new(format!(
            "opencode 전달 프롬프트는 작업 폴더 sandbox의 파일 하위 경로여야 합니다 — --file={shown_attached} · 작업 폴더={shown_sandbox}"
        ))),
        Some(_) => Ok(()),
    }
}

// ── 세션 재사용 ──────────────────────────────────────────────────────────

/// 이 하네스로 세션 재사용을 시도해도 되는가(모르는 하네스는 거짓).
pub fn harness_supports_resume(harness: &str) -> bool {
    lookup(&HARNESS_RESUME_SUPPORT, harness).unwrap_or(false)
}

/// 재개 argv 에 실을 수 있는 세션 id 꼴인가(uuid 표기 완전 일치, `SESSION_ID_RE`).
pub fn is_resumable_session_id(value: &str) -> bool {
    let groups: Vec<&str> = value.split('-').collect();
    groups.len() == SESSION_ID_GROUPS.len()
        && groups.iter().zip(SESSION_ID_GROUPS).all(|(group, length)| group.len() == length && group.bytes().all(|b| b.is_ascii_hexdigit()))
}

// ── 출력 판독 ────────────────────────────────────────────────────────────

/// claude 기록 usage(있는 필드만).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClaudeUsage {
    pub input: Option<u64>,
    pub cache_creation: Option<u64>,
    pub cache_read: Option<u64>,
    pub output: Option<u64>,
}

impl ClaudeUsage {
    /// (기록 필드 이름, 값) — 선언 순서, 있는 필드만.
    pub fn fields(&self) -> Vec<(&'static str, u64)> {
        let values = [self.input, self.cache_creation, self.cache_read, self.output];
        CLAUDE_USAGE_WIRE_FIELDS.iter().zip(values).filter_map(|((_, field), value)| value.map(|value| (*field, value))).collect()
    }

    fn total(&self) -> u128 {
        self.fields().iter().map(|(_, value)| u128::from(*value)).sum()
    }
}

/// codex 기록 usage(다섯 필드, 정수가 아닌 값은 0).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CodexUsage {
    pub input: u64,
    pub cached_input: u64,
    pub cache_write_input: u64,
    pub output: u64,
    pub reasoning_output: u64,
}

impl CodexUsage {
    /// (기록 필드 이름, 값) — Python 사전 순서.
    pub fn fields(&self) -> [(&'static str, u64); 5] {
        [
            ("input", self.input),
            ("cached_input", self.cached_input),
            ("cache_write_input", self.cache_write_input),
            ("output", self.output),
            ("reasoning_output", self.reasoning_output),
        ]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Usage {
    Claude(ClaudeUsage),
    Codex(CodexUsage),
}

/// 하네스 wire 한 번의 관측 — 최종 회신·세션 id·기록 usage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HarnessReply {
    pub reply: Option<String>,
    pub session_id: Option<String>,
    pub usage: Option<Usage>,
}

/// stdout 을 줄 객체로 — `\n` 에서만 나누고(D6) Python 공백 규칙으로 다듬어 빈 줄·JSON 이 아닌 줄·객체가 아닌 줄을 건너뛴다
/// (세 파서 공통 계약, 표 7-1 F1~F3).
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

/// 음이 아닌 u64 정수(bool 아님)인 값.
fn unsigned(value: &JValue) -> Option<u64> {
    value.as_int().and_then(|number| u64::try_from(number).ok())
}

/// claude `message.usage` → 기록 필드. 있는 키의 값이 하나라도 음이 아닌 u64 정수가 아니면(D8) 전체 없음, 하나도 없으면 없음.
fn claude_usage_fields(usage: Option<&JValue>) -> Option<ClaudeUsage> {
    let usage = usage?;
    if !matches!(usage, JValue::Obj(_)) {
        return None;
    }
    let mut values = [None; 4];
    for (slot, (wire_key, _)) in values.iter_mut().zip(CLAUDE_USAGE_WIRE_FIELDS) {
        if let Some(value) = usage.get(wire_key) {
            *slot = Some(unsigned(value)?);
        }
    }
    let [input, cache_creation, cache_read, output] = values;
    let fields = ClaudeUsage { input, cache_creation, cache_read, output };
    (!fields.fields().is_empty()).then_some(fields)
}

/// Python 참/거짓 — 세션 id 자리는 글만 받으므로(D7) 빈 글이 아닌 글이 참이다.
fn truthy_text(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.is_empty())
}

/// claude stream-json 한 번 판독 — (세션 id, 회신, 사용량 합, usage 필드).
pub fn parse_stream_json_events(stdout: &str) -> (Option<String>, Option<String>, Option<u128>, Option<ClaudeUsage>) {
    let mut session_id: Option<String> = None;
    let mut result: Option<String> = None;
    let mut used_tokens = None;
    let mut usage = None;
    for event in json_object_lines(stdout) {
        let kind = field_text(&event, "type");
        if kind == Some("system") && field_text(&event, "subtype") == Some("init") {
            if let Some(found) = truthy_text(field_text(&event, "session_id")) {
                session_id = Some(found.to_string());
            }
        }
        if kind == Some("assistant") {
            usage = claude_usage_fields(event.get("message").and_then(|message| message.get("usage")));
            used_tokens = usage.as_ref().map(ClaudeUsage::total);
        }
        if kind == Some("result") {
            result = field_text(&event, "result").map(str::to_string);
            if truthy_text(session_id.as_deref()).is_none() {
                session_id = field_text(&event, "session_id").map(str::to_string);
            }
        }
    }
    (session_id, result, used_tokens, usage)
}

/// codex wire usage(`*_tokens`) → 기록 다섯 필드. 음이 아닌 u64 정수가 아니면 0(D8).
fn codex_usage_contract(wire: &JValue) -> CodexUsage {
    let number = |key: &str| wire.get(key).and_then(unsigned).unwrap_or(0);
    CodexUsage {
        input: number("input_tokens"),
        cached_input: number("cached_input_tokens"),
        cache_write_input: number("cache_write_input_tokens"),
        output: number("output_tokens"),
        reasoning_output: number("reasoning_output_tokens"),
    }
}

/// `codex exec --json` 판독 — (thread id, 회신, usage).
pub fn parse_codex_json(stdout: &str) -> (Option<String>, Option<String>, Option<CodexUsage>) {
    let mut thread_id = None;
    let mut reply = None;
    let mut usage = None;
    for event in json_object_lines(stdout) {
        let kind = field_text(&event, "type");
        if kind == Some("thread.started") {
            if thread_id.is_none() {
                thread_id = truthy_text(field_text(&event, "thread_id")).map(str::to_string);
            }
        } else if kind.is_some_and(|kind| kind.starts_with("item")) {
            let item = event.get("item").filter(|item| matches!(item, JValue::Obj(_)));
            if let Some(item) = item.filter(|item| field_text(item, "type") == Some("agent_message")) {
                if let Some(text) = truthy_text(field_text(item, "text")) {
                    reply = Some(text.to_string());
                }
            }
        } else if kind == Some("turn.completed") {
            if let Some(wire @ JValue::Obj(_)) = event.get("usage") {
                usage = Some(codex_usage_contract(wire));
            }
        }
    }
    (thread_id, reply, usage)
}

/// `opencode run --format json` 판독 — (세션 id, 회신). 사용량 합은 이 티켓에 없다(PM 확인 5).
pub fn parse_opencode_json(stdout: &str) -> (Option<String>, Option<String>) {
    let mut session_id: Option<String> = None;
    let mut parts: Vec<String> = Vec::new();
    for event in json_object_lines(stdout) {
        if session_id.is_none() {
            session_id = truthy_text(field_text(&event, "sessionID")).map(str::to_string);
        }
        if field_text(&event, "type") == Some("text") {
            if let Some(text) = event.get("part").and_then(|part| truthy_text(field_text(part, "text"))) {
                parts.push(text.to_string());
            }
        }
    }
    (session_id, (!parts.is_empty()).then(|| parts.concat()))
}

/// 하네스 stdout 에서 회신·세션 id·usage. 회신은 Python 공백 규칙으로 비면 없음이고 있으면 원문 그대로다.
pub fn extract_harness_result(harness: &str, stdout: &str) -> Result<HarnessReply, HarnessContractError> {
    let (reply, session_id, usage) = match harness {
        "claude" => {
            let (session_id, reply, _total, usage) = parse_stream_json_events(stdout);
            (reply, session_id, usage.map(Usage::Claude))
        }
        "codex" => {
            let (thread_id, reply, usage) = parse_codex_json(stdout);
            (reply, thread_id, usage.map(Usage::Codex))
        }
        "opencode" => {
            let (session_id, reply) = parse_opencode_json(stdout);
            (reply, session_id, None)
        }
        other => {
            return Err(HarnessContractError::new(format!("미지원 harness {} — reply 추출 불가.", py_repr_str(other))));
        }
    };
    Ok(HarnessReply { reply: reply.filter(|text| !py_strip(text).is_empty()), session_id, usage })
}

/// 회신만.
pub fn extract_harness_reply(harness: &str, stdout: &str) -> Result<Option<String>, HarnessContractError> {
    Ok(extract_harness_result(harness, stdout)?.reply)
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

/// 그 하네스·모델이 받는 추론 강도 — 정적 표가 있으면 그 값, 없으면 모델 목록 조회의 variants.
pub fn reasoning_allowed(harness: &str, model: Option<&str>, cwd: &Path, child_env: &ChildEnv, ctx: &ListingCtx)
    -> Result<Vec<String>, ListingError> {
    validate_harness(harness)?;
    if let Some((_, values)) = REASONING_ALLOWED.iter().find(|(name, _)| *name == harness) {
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

/// 실행 직전 확인 — 추론 값이 그 하네스·모델의 허용집합 원소인가. 비면 None(조회 없음).
pub fn validate_reasoning(
    harness: &str,
    reasoning: Option<&str>,
    model: Option<&str>,
    cwd: &Path,
    child_env: &ChildEnv,
    ctx: &ListingCtx,
) -> Result<Option<String>, ListingError> {
    let Some(value) = normalize_reasoning(reasoning) else { return Ok(None) };
    let allowed = reasoning_allowed(harness, model, cwd, child_env, ctx)?;
    if allowed.iter().any(|item| item == value) {
        return Ok(Some(value.to_string()));
    }
    let known = if allowed.is_empty() { "없음".to_string() } else { allowed.join(", ") };
    Err(HarnessContractError::new(format!(
        "reasoning {} 은 {harness} {} 허용집합 ({known}) 밖 — 허용집합 밖 값은 하네스마다 버림·경고·실행 실패로 다르게 다뤄지므로 실행 전에 멈춘다. 추론 강도를 비우거나 허용집합 안 값으로 고친다.",
        py_repr_str(value),
        model.unwrap_or("None")
    ))
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 하네스 CLI 에 넘기는 실행 인자(위임·추가 리뷰어의 claude·codex·opencode 조립, 모델 목록 조회 명령, opencode 첨부 안내)에는 여러 줄
    /// 값이 없다. Windows `.cmd` 는 cmd.exe 가 인자를 해석해 첫 줄 뒤를 조용히 버린다. 프롬프트는 표준 입력이나 `--file` 이다(Python
    /// `test_pm_relay_opencode.py::test_engine_spawn_argv_carries_no_multiline_value` 의 엔진 몫. relay 드라이버 셋은 7단계 U5 A 가정으로 옮기지
    /// 않았다).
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
        for role in pm_core::delegate_run_rules::WRITE_ROLES.iter().chain(pm_core::delegate_run_rules::READ_ROLES.iter()) {
            argvs.push(build_claude_argv("sonnet", Some("high"), role, None).unwrap());
            argvs.push(build_codex_argv("gpt-6", Some("high"), role, Some("/tmp/work"), None).unwrap());
            argvs.push(build_opencode_argv("ollama/m", Some("high"), role, "/tmp/work/prompt.md").unwrap());
        }
        let multiline: Vec<(&Vec<String>, &String)> =
            argvs.iter().flat_map(|argv| argv.iter().map(move |part| (argv, part))).filter(|(_, part)| part.contains('\n') || part.contains('\r')).collect();
        assert!(multiline.is_empty(), "{multiline:?}");
    }

    /// D6: JSON 글 안의 U+2028·U+0085 는 줄을 나누지 않는다(Python `splitlines` 는 나눠 이벤트를 잃는다).
    #[test]
    fn u2028_inside_reply_keeps_the_event() {
        let claude = "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"s1\"}\n{\"type\":\"result\",\"result\":\"a\u{2028}b\u{85}c\"}\n";
        let observed = extract_harness_result("claude", claude).unwrap();
        assert_eq!(observed.reply.as_deref(), Some("a\u{2028}b\u{85}c"));
        assert_eq!(observed.session_id.as_deref(), Some("s1"));
        let codex = "{\"type\":\"thread.started\",\"thread_id\":\"t\u{2029}\"}\n{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"x\u{2028}y\"}}\n";
        assert_eq!(parse_codex_json(codex).1.as_deref(), Some("x\u{2028}y"));
        // `\r`·`\x1c` 로만 나뉜 두 이벤트는 한 줄이라 둘 다 못 읽는다(D6 의 뒤 경우).
        let joined = "{\"type\":\"result\",\"result\":\"a\"}\r{\"type\":\"result\",\"result\":\"b\"}";
        assert_eq!(parse_stream_json_events(joined).1, None);
    }

    /// D7·D8: 글이 아닌 세션 id 는 없음이고 다음 후보를 쓴다. u64 를 넘는 사용량은 깨진 값이다. 음수 codex 사용량도 0 이다.
    #[test]
    fn typed_fields_reject_non_text_ids_and_out_of_range_usage() {
        let wire = "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":123}\n{\"type\":\"result\",\"result\":\"r\",\"session_id\":\"s2\"}\n";
        assert_eq!(parse_stream_json_events(wire).0.as_deref(), Some("s2"));
        let big = "{\"type\":\"assistant\",\"message\":{\"usage\":{\"input_tokens\":18446744073709551616}}}\n";
        assert_eq!(parse_stream_json_events(big).3, None);
        let max = "{\"type\":\"assistant\",\"message\":{\"usage\":{\"input_tokens\":18446744073709551615,\"output_tokens\":1}}}\n";
        assert_eq!(parse_stream_json_events(max).2, Some(u128::from(u64::MAX) + 1));
        let codex = "{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":-5,\"output_tokens\":18446744073709551616,\"cached_input_tokens\":3}}\n";
        assert_eq!(parse_codex_json(codex).2, Some(CodexUsage { cached_input: 3, ..CodexUsage::default() }));
    }

    /// D16·E11: 상대 경로는 풀기 전에 거절한다.
    #[test]
    fn relative_prompt_paths_are_rejected_before_resolving() {
        let error = assert_opencode_prompt_in_cwd(Path::new("rel"), Path::new("rel/p.md")).unwrap_err();
        assert_eq!(error.message(), "opencode --file/작업 폴더는 절대 경로여야 한다 — --file=rel/p.md · 작업 폴더=rel");
    }

    /// 프롬프트 경로는 심볼릭 링크를 풀어 작업 폴더와 견준다 — 밖의 파일, 안에서 밖을 가리키는 링크는 거절하고, 풀 수 없는 링크
    /// 고리는 계약 실패다(Python `test_opencode_transport_guard_rejects_external_and_symlink_paths`,
    /// `test_opencode_prompt_guard_converts_cwd_symlink_loop`).
    #[cfg(unix)]
    #[test]
    fn prompt_outside_through_symlink_is_rejected() {
        use crate::tempdir::TempDir;
        let d = TempDir::new();
        let (cwd, outside) = (d.path().join("sandbox"), d.path().join("outside"));
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("prompt.md"), "지시").unwrap();
        std::fs::write(cwd.join("prompt.md"), "지시").unwrap();
        assert!(assert_opencode_prompt_in_cwd(&cwd, &cwd.join("prompt.md")).is_ok());
        let outside_error = assert_opencode_prompt_in_cwd(&cwd, &outside.join("prompt.md")).unwrap_err();
        assert!(outside_error.message().contains("sandbox 밖"), "{outside_error}");
        std::os::unix::fs::symlink(&outside, cwd.join("linked-outside")).unwrap();
        let linked = assert_opencode_prompt_in_cwd(&cwd, &cwd.join("linked-outside").join("prompt.md")).unwrap_err();
        assert!(linked.message().contains("sandbox 밖"), "{linked}");
        let looped = d.path().join("cwd-loop");
        std::os::unix::fs::symlink(&looped, &looped).unwrap();
        let loop_error = assert_opencode_prompt_in_cwd(&looped, &looped.join("prompt.md")).unwrap_err();
        assert!(loop_error.message().contains("실경로 해소 실패"), "{loop_error}");
    }

    /// YAML 값과 JSON 값이 같은 Python 값인가(카드 머리말 ↔ 역할 설정).
    fn same_value(card: &pm_pycompat::pyyaml::Value, fragment: &JValue) -> bool {
        use pm_pycompat::pyyaml::Value;
        match (card, fragment) {
            (Value::Str(a), JValue::Str(b)) => a == b,
            (Value::Bool(a), JValue::Bool(b)) => a == b,
            (Value::Null, JValue::Null) => true,
            (Value::Map(pairs), JValue::Obj(entries)) => {
                pairs.len() == entries.len()
                    && pairs.iter().all(|(key, value)| match key {
                        Value::Str(key) => entries.iter().any(|(name, item)| name == key && same_value(value, item)),
                        _ => false,
                    })
            }
            _ => false,
        }
    }

    /// 역할 설정의 권한 == 출하 opencode 카드 머리말 권한(카드의 모든 키), webfetch 는 deny 로 고정(Python
    /// `test_opencode_runtime_role_fragment_matches_shipped_card_permission`, 역할 넷).
    #[test]
    fn role_config_matches_shipped_cards() {
        use pm_pycompat::pyyaml::{safe_load, Value};
        let agents = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates/opencode/.opencode/agents");
        for (role, agent) in OPENCODE_AGENT {
            let fragment = loads(&opencode_runtime_role_config(role).unwrap()).unwrap();
            let permission = fragment.get("agent").and_then(|agents| agents.get(agent)).and_then(|entry| entry.get("permission")).unwrap();
            assert_eq!(permission.get("webfetch").and_then(JValue::as_str), Some("deny"), "{role}");
            let text = std::fs::read_to_string(agents.join(format!("{role}.md"))).unwrap();
            let body = text.strip_prefix("---\n").expect("머리말");
            let end = body.find("\n---\n").expect("머리말 끝");
            let Value::Map(front) = safe_load(&body[..end]).unwrap() else { panic!("{role}: 머리말이 매핑이 아니다") };
            let Some((_, Value::Map(card))) = front.iter().find(|(key, _)| *key == Value::Str("permission".into())) else {
                panic!("{role}: 카드에 permission 이 없다")
            };
            for (key, value) in card {
                let Value::Str(key) = key else { panic!("{role}: 글 아닌 권한 키") };
                let item = permission.get(key).unwrap_or_else(|| panic!("{role}: 카드에만 있는 권한 키 {key}"));
                assert!(same_value(value, item), "{role}.{key}: fragment={item:?} card={value:?}");
            }
        }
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

    /// agy 의 목록은 줄이다. 표시 이름은 섞이지 않고, 로그인하라는 글은 모델 이름이 아니다. `pm delegate` 가 띄우는 하네스는 셋 그대로다.
    #[test]
    fn agy_models_are_lines() {
        let models = |output: &str| ListingParse::AgyModels.parse(output).map(|listing| listing.models);
        let listed = models("gemini-4-neon-high\tGemini 4 Neon (High)\r\n\nclaude-opus-5-5-low\tClaude Opus 5.5 (Low)\n").unwrap();
        assert_eq!(listed, ["gemini-4-neon-high", "claude-opus-5-5-low"]);
        for bad in ["Please sign in to view available models.", "gemini-4-neon-high", "-x\tX", "a/b\tX", "ok-1\tOK\nerror: 끊김"] {
            assert!(models(bad).unwrap_err().message().starts_with("모델 줄 형식이 아니다: "), "{bad}");
        }
        assert!(validate_harness("agy").unwrap_err().message().contains("(띄우는 하네스: claude, codex, opencode)"));
        assert_eq!(known_harness("agy", &HARNESS_CHOICES).unwrap(), "agy");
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

    #[test]
    fn session_id_form_is_a_full_uuid_match() {
        assert!(is_resumable_session_id("0123abcd-0000-4000-8000-00000000ABCD"));
        for bad in ["", "--resume", "0123abcd-0000-4000-8000-00000000abc", "0123abcd-0000-4000-8000-00000000abcd\n", "g123abcd-0000-4000-8000-00000000abcd"] {
            assert!(!is_resumable_session_id(bad), "{bad:?}");
        }
    }
}
