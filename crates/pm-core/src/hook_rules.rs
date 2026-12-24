//! 하네스 훅 진입의 규칙 (Python 어댑터 `.claude/pm_orch_claude.py`·`ctx_stop_hook.py`·`ctx_guard.py`·`ctx_statusline.py` 의 응답
//! 꼴과 `.codex/pm_orch_codex.py` 의 기능 표·경로 고르기·실패 응답·응답 합치기, `cli/hooks.py` 의 기계 입력 검사).
//!
//! 판정 규칙은 이 모듈 밖이다(R7-02·R7-03·R7-04). 여기서는 하네스 입력 값에서 판정 입력을 고르고, 판정 결과를 하네스가 읽는 응답
//! 값으로 옮긴다. 키 차례는 Python 사전 차례와 같다(쓰기는 부르는 쪽이 `JsonLayout` 을 고른다). camelCase 별칭은 읽지 않는다(K6).
//! 상수 `CLAUDE_HOOK_NAMES`·`CODEX_ENTRYPOINT_EVENTS`·`CODEX_FEATURES` 는 R7-09 훅 세트 판정이 그대로 쓴다.

use crate::ctx_recovery::inflight_safe_text;
use crate::hook_wire::{check_wire_type, WireError, WireKind};
use crate::principle_rules::RecallOn;
use crate::reviewer_budget::python_type_name;
use pm_pycompat::pyfmt::{py_isspace, py_repr_str, py_repr_str_list, py_strip};
use pm_pycompat::pyjson::{py_repr_value, py_str_value, py_truthy, JValue};
use regex::Regex;

/// `pm hook claude <이름>` 의 이름 다섯. 판 사이에 바꾸지 않는다(채택자 설정 파일이 부른다, I-10).
pub const CLAUDE_HOOK_NAMES: [&str; 5] = [CLAUDE_CTX, CLAUDE_GIT_CHECK, CLAUDE_DELEGATE_CHANNEL, CLAUDE_STATUSLINE, CLAUDE_STOP];
pub const CLAUDE_CTX: &str = "ctx";
pub const CLAUDE_GIT_CHECK: &str = "git-check";
pub const CLAUDE_DELEGATE_CHANNEL: &str = "delegate-channel";
pub const CLAUDE_STATUSLINE: &str = "statusline";
/// 턴이 끝난 뒤 뒤에서 편지를 기다리는 훅.
pub const CLAUDE_STOP: &str = "stop";
/// Codex 진입 이벤트 여섯(Python `CODEX_HOOK_ENTRYPOINT_EVENTS`).
pub const CODEX_ENTRYPOINT_EVENTS: [&str; 6] = [PRE_TOOL_USE, USER_PROMPT_SUBMIT, "PostToolUse", "SubagentStart", PRE_COMPACT, POST_COMPACT];
/// `pm hook codex features` — 기능 표를 내는 이름(이벤트 자리의 글).
pub const CODEX_FEATURES_COMMAND: &str = "features";
/// 판정을 다른 스레드에서 돌리는 진입(Codex, agy) 하나의 예산(초). 하네스 훅 항목 상한 15초보다 작다.
pub const HOOK_BUDGET_SECS: u64 = 12;
/// `additionalContext` 최종 길이 상한(코드 포인트 수).
pub const ADDITIONAL_CONTEXT_MAX_CHARS: usize = 10_000;
/// 어느 층이 답했는지 보이는 표지.
pub const ADAPTER_FALLBACK_MARKER: &str = "adapter-fallback";
/// 합치기 규칙이 없는 키를 남기는 표지.
pub const MERGE_UNHANDLED_KEY_MARKER: &str = "merge-unhandled-key";
/// 감시 스레드가 예산을 넘겼을 때의 실패 내용.
pub const DISPATCH_TIMEOUT_DETAIL: &str = "시간 초과: 디스패처 예산 12초를 넘겼다";

pub const PRE_TOOL_USE: &str = "PreToolUse";
pub const USER_PROMPT_SUBMIT: &str = "UserPromptSubmit";
pub const PRE_COMPACT: &str = "PreCompact";
pub const POST_COMPACT: &str = "PostCompact";

const HOOK_SPECIFIC_OUTPUT: &str = "hookSpecificOutput";
const HOOK_EVENT_NAME: &str = "hookEventName";
const ADDITIONAL_CONTEXT: &str = "additionalContext";
const SYSTEM_MESSAGE: &str = "systemMessage";
const SUPPRESS_OUTPUT: &str = "suppressOutput";
const PERMISSION_DECISION: &str = "permissionDecision";
const PERMISSION_DECISION_REASON: &str = "permissionDecisionReason";
const DECISION: &str = "decision";
const REASON: &str = "reason";
const BLOCK: &str = "block";
const DENY: &str = "deny";
/// 합치기 규칙이 있는 `hookSpecificOutput` 키와 최상위 키.
const HANDLED_HOOK_SPECIFIC_KEYS: [&str; 2] = [HOOK_EVENT_NAME, ADDITIONAL_CONTEXT];
const HANDLED_TOP_LEVEL_KEYS: [&str; 3] = [SYSTEM_MESSAGE, SUPPRESS_OUTPUT, HOOK_SPECIFIC_OUTPUT];
/// 상한을 넘은 `additionalContext` 를 바꾸는 글.
const CONTEXT_OVER_CAP: &str = "[principle-recall] 문안 생략 — 합본 상한(10000자) 초과";
const NO_VERDICT_TAIL: &str = "같은 호출을 한 번 다시 실행하라. 다시 실행해도 이 문구가 나오면 멈추고 사용자에게 이 문구를 그대로 보여라.";
const EVENT_KEY: &str = "hook_event_name";
const SESSION_KEY: &str = "session_id";
const TOOL_NAME_KEY: &str = "tool_name";
const TOOL_INPUT_KEY: &str = "tool_input";
const PROMPT_KEY: &str = "prompt";

// ── 값 다루기 ───────────────────────────────────────────────────────────

fn text(value: &str) -> JValue {
    JValue::Str(value.to_string())
}

fn object(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

/// Python `d[key] = value` — 있는 키는 그 자리에서 바꾸고 없으면 끝에 더한다.
fn set_key(pairs: &mut Vec<(String, JValue)>, key: &str, value: JValue) {
    match pairs.iter_mut().find(|(name, _)| name == key) {
        Some(slot) => slot.1 = value,
        None => pairs.push((key.to_string(), value)),
    }
}

/// Python `d.setdefault(key, value)`.
fn set_default(pairs: &mut Vec<(String, JValue)>, key: &str, value: JValue) {
    if !pairs.iter().any(|(name, _)| name == key) {
        pairs.push((key.to_string(), value));
    }
}

fn pairs_of(value: &JValue) -> Option<&Vec<(String, JValue)>> {
    match value {
        JValue::Obj(pairs) => Some(pairs),
        _ => None,
    }
}

/// 입력 칸 글(글이 아니면 None).
fn field<'a>(payload: &'a JValue, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(JValue::as_str)
}

/// Python `payload.get("tool_input") or {}` — 객체면 그 객체, 거짓 값(없음·null·빈 글 등)은 빈 객체, 참인 객체 아님은 None.
pub fn tool_input_object(payload: &JValue) -> Option<JValue> {
    match payload.get(TOOL_INPUT_KEY) {
        Some(value) if py_truthy(value) => matches!(value, JValue::Obj(_)).then(|| value.clone()),
        _ => Some(JValue::Obj(Vec::new())),
    }
}

/// 훅 입력의 이벤트 이름(`hook_event_name`, 글이 아니면 None).
pub fn hook_event(payload: &JValue) -> Option<&str> {
    field(payload, EVENT_KEY)
}

/// 훅 입력의 세션 ID(`session_id` 가 글이 아니면 빈 글).
pub fn hook_session(payload: &JValue) -> &str {
    field(payload, SESSION_KEY).unwrap_or_default()
}

/// Python `" ".join(text.split())` — 공백 무리를 한 칸으로 줄인다(줄을 나누는 글자도 공백이다).
pub fn collapse_whitespace(text: &str) -> String {
    text.split(py_isspace).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
}

/// 모델 문맥으로 나가는 글에 바깥에서 온 칸을 넣을 때 — 공백 무리를 한 칸으로 줄이고, 남은 제어 문자(Cc)는 `\u{XXXX}` 꼴 글로 바꾼다.
pub fn model_text_field(text: &str) -> String {
    spell_out_controls(&collapse_whitespace(text))
}

/// 제어 문자(Cc, 줄바꿈 포함)를 `\u{XXXX}` 꼴 글로 바꾸고 그 밖의 글자는 그대로 둔다(공백 무리는 줄이지 않는다).
pub fn spell_out_controls(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { format!("\\u{:04x}", c as u32) } else { c.to_string() }).collect()
}

// ── Claude ───────────────────────────────────────────────────────────────

/// 가드 진입이 판정을 얻지 못했을 때 표준 오류에 쓰는 한 줄(끝 줄바꿈은 쓰는 쪽). 내용은 공백 무리를 줄이고 제어 문자를 바꾼다.
pub fn no_verdict_text(guard: &str, kind: &str, detail: &str) -> String {
    format!("[{guard}/판정 실패] 이 도구 호출의 판정을 얻지 못해 실행하지 않았다({kind}: {}). {NO_VERDICT_TAIL}", model_text_field(detail))
}

/// `_pre_tool_use_output` — 거부는 `permissionDecision`, 경고는 `additionalContext`, 통과는 None.
pub fn claude_pre_tool_use_output(verdict: &str, reason: &str) -> Option<JValue> {
    let inner = match verdict {
        DENY => vec![
            (HOOK_EVENT_NAME, text(PRE_TOOL_USE)),
            (PERMISSION_DECISION, text(DENY)),
            (PERMISSION_DECISION_REASON, JValue::Str(format!("[git-check/deny] {reason}"))),
        ],
        "warn" => vec![(HOOK_EVENT_NAME, text(PRE_TOOL_USE)), (ADDITIONAL_CONTEXT, JValue::Str(format!("[git-check/warn] {reason}")))],
        _ => return None,
    };
    Some(object(vec![(HOOK_SPECIFIC_OUTPUT, object(inner))]))
}

/// 허용 줄의 꼴이 틀렸을 때의 글.
pub fn grant_refusal_text(refusal: &str) -> String {
    format!("[git-check/허용 거부] {refusal} — `git 허용: <명령 원문>` 한 줄에 한 명령을 값 그대로 적어 다시 보낸다")
}

/// 허용 줄 형식 오류 — 그 프롬프트를 막는다.
pub fn claude_grant_refusal(refusal: &str) -> JValue {
    object(vec![(DECISION, text(BLOCK)), (REASON, JValue::Str(grant_refusal_text(refusal)))])
}

/// 허용을 기록했다는 안내.
/// 폴더는 훅 입력의 cwd(셸의 `cd` 로 바뀌는 값)라 줄 나눔·제어 문자를 접어 넣는다(`inflight_safe_text`). 명령 목록은 사용자 프롬프트 원문이다.
pub fn grant_notice_text(target: &str, granted: &[String]) -> String {
    let listed: Vec<String> = granted.iter().map(|command| format!("`{command}`")).collect();
    format!(
        "[git-check/허용] 사용자가 폴더 {} 에서 다음 명령의 1회 실행을 허용했다: {} — 그 명령을 원문 그대로 한 번만 실행한다",
        inflight_safe_text(target),
        listed.join(", ")
    )
}

/// 역할로 등록한 세션에 온 허용 줄의 답.
pub fn role_grant_text(task: &str, name: &str) -> String {
    format!("1회 허용은 PM 세션에 적는다. 이 세션은 {task} 의 {name} 라 기록하지 않았다.")
}

/// 압축 뒤 글을 만들지 못한 때의 글.
pub fn recovery_failure_text(reason: &str) -> String {
    format!("[pm-snapshot] 압축 뒤 안내를 만들지 못했다({}). `pm session` 으로 맡은 일을 본다", model_text_field(reason))
}

/// 허용 기록 안내(UserPromptSubmit).
pub fn claude_grant_notice(target: &str, granted: &[String]) -> JValue {
    let notice = grant_notice_text(target, granted);
    object(vec![(HOOK_SPECIFIC_OUTPUT, object(vec![(HOOK_EVENT_NAME, text(USER_PROMPT_SUBMIT)), (ADDITIONAL_CONTEXT, JValue::Str(notice))]))])
}

/// `_git_target_repo_advisory_text` — 세션 1회로 줄이는 PreToolUse 경고 글(거부·허용 안내는 None).
pub fn claude_advisory_text(output: &JValue) -> Option<&str> {
    let hook = output.get(HOOK_SPECIFIC_OUTPUT).filter(|value| matches!(value, JValue::Obj(_)))?;
    if hook.get(PERMISSION_DECISION).is_some_and(py_truthy) || field(hook, HOOK_EVENT_NAME) != Some(PRE_TOOL_USE) {
        return None;
    }
    field(hook, ADDITIONAL_CONTEXT).filter(|context| !context.is_empty())
}

/// `warn_output` — PreToolUse·UserPromptSubmit 의 `additionalContext` 안내(그 밖 이벤트는 None).
pub fn claude_warn_output(event: Option<&str>, guidance: &str) -> Option<JValue> {
    let event = event.filter(|event| [PRE_TOOL_USE, USER_PROMPT_SUBMIT].contains(event))?;
    Some(object(vec![(HOOK_SPECIFIC_OUTPUT, object(vec![(HOOK_EVENT_NAME, text(event)), (ADDITIONAL_CONTEXT, text(guidance))]))]))
}

/// 압축 기록 실패 신호 — 사람(`systemMessage`)과 모델(`additionalContext`)에 같은 한 줄.
pub fn claude_compaction_failure(event: Option<&str>, reason: &str) -> JValue {
    let line = format!("[ctx-checkpoint] 압축 기록 실패: {reason}");
    object(vec![
        (SYSTEM_MESSAGE, text(&line)),
        (HOOK_SPECIFIC_OUTPUT, object(vec![(HOOK_EVENT_NAME, event.map_or(JValue::Null, text)), (ADDITIONAL_CONTEXT, text(&line))])),
    ])
}

/// `_budget_notice` 의 UserPromptSubmit 갈래 — `{**output, "systemMessage": text}`.
pub fn with_system_message(output: Option<JValue>, message: &str) -> JValue {
    let mut pairs = output.and_then(|value| pairs_of(&value).cloned()).unwrap_or_default();
    set_key(&mut pairs, SYSTEM_MESSAGE, text(message));
    JValue::Obj(pairs)
}

fn joined_text(first: Option<&str>, second: &str) -> String {
    match first.filter(|first| !first.is_empty()) {
        Some(first) => format!("{first}\n{second}"),
        None => second.to_string(),
    }
}

/// `_combine_outputs` — `systemMessage`·`additionalContext` 는 앞 것 뒤에 줄바꿈으로 잇는다.
pub fn claude_combine_outputs(first: Option<JValue>, second: Option<JValue>) -> Option<JValue> {
    let (first, second) = match (first, second) {
        (None, second) => return second,
        (first, None) => return first,
        (Some(first), Some(second)) => (first, second),
    };
    let mut combined = pairs_of(&first).cloned().unwrap_or_default();
    if let Some(message) = field(&second, SYSTEM_MESSAGE).filter(|message| !message.is_empty()) {
        let joined = joined_text(field(&first, SYSTEM_MESSAGE), message);
        set_key(&mut combined, SYSTEM_MESSAGE, JValue::Str(joined));
    }
    if let Some(second_hook) = second.get(HOOK_SPECIFIC_OUTPUT).filter(|value| matches!(value, JValue::Obj(_))) {
        let mut hook = first.get(HOOK_SPECIFIC_OUTPUT).filter(|value| py_truthy(value)).and_then(pairs_of).cloned().unwrap_or_default();
        set_default(&mut hook, HOOK_EVENT_NAME, second_hook.get(HOOK_EVENT_NAME).cloned().unwrap_or(JValue::Null));
        if let Some(context) = field(second_hook, ADDITIONAL_CONTEXT).filter(|context| !context.is_empty()) {
            let existing = hook.iter().find(|(key, _)| key == ADDITIONAL_CONTEXT).and_then(|(_, value)| value.as_str()).map(str::to_string);
            set_key(&mut hook, ADDITIONAL_CONTEXT, JValue::Str(joined_text(existing.as_deref(), context)));
        }
        set_key(&mut combined, HOOK_SPECIFIC_OUTPUT, JValue::Obj(hook));
    }
    Some(JValue::Obj(combined))
}

/// `_cap_merged_context` — 합친 글이 상한을 넘으면 `extra` 를 생략 표시로 바꾼다(앞 안내는 그대로).
pub fn claude_cap_merged_context(existing: &str, extra: &str) -> String {
    let join = |tail: &str| if existing.is_empty() { tail.to_string() } else { format!("{existing}\n{tail}") };
    let combined = join(extra);
    if combined.chars().count() <= ADDITIONAL_CONTEXT_MAX_CHARS {
        return combined;
    }
    let reduced = join(CONTEXT_OVER_CAP);
    if reduced.chars().count() <= ADDITIONAL_CONTEXT_MAX_CHARS {
        return reduced;
    }
    reduced.chars().take(ADDITIONAL_CONTEXT_MAX_CHARS).collect()
}

/// `_merge_additional_context` — recall 글을 ctx 안내 뒤에 줄바꿈으로 잇는다(상한 검사 포함).
pub fn claude_merge_additional_context(output: Option<JValue>, event: &str, extra: &str) -> JValue {
    let Some(output) = output else {
        let context = claude_cap_merged_context("", extra);
        return object(vec![(HOOK_SPECIFIC_OUTPUT, object(vec![(HOOK_EVENT_NAME, text(event)), (ADDITIONAL_CONTEXT, JValue::Str(context))]))]);
    };
    let mut pairs = pairs_of(&output).cloned().unwrap_or_default();
    let mut hook = match output.get(HOOK_SPECIFIC_OUTPUT) {
        Some(JValue::Obj(hook)) => hook.clone(),
        _ => vec![(HOOK_EVENT_NAME.to_string(), text(event))],
    };
    let existing = hook.iter().find(|(key, _)| key == ADDITIONAL_CONTEXT).and_then(|(_, value)| value.as_str()).unwrap_or_default().to_string();
    set_key(&mut hook, ADDITIONAL_CONTEXT, JValue::Str(claude_cap_merged_context(&existing, extra)));
    set_key(&mut pairs, HOOK_SPECIFIC_OUTPUT, JValue::Obj(hook));
    JValue::Obj(pairs)
}

/// 원칙 recall 판독 실패를 모델 문맥에 보이는 경고 글(Q-08). 원인 글의 줄바꿈·제어 문자는 바꾼다.
pub fn recall_failure_text(kind: &str, detail: &str) -> String {
    format!("[principle-recall] 판정 실패({kind}: {}) — 원칙 recall 없이 진행", model_text_field(detail))
}

/// `is_subagent_hook` — `agent_id` 가 공백 아닌 글이면 서브에이전트(Claude).
pub fn claude_is_subagent(payload: &JValue) -> bool {
    field(payload, "agent_id").is_some_and(|value| !py_strip(value).is_empty())
}

/// `hook_is_subagent` — `agent_type`·`agent_id` 가운데 하나라도 공백 아닌 글이면 서브에이전트(Codex).
pub fn codex_is_subagent(payload: &JValue) -> bool {
    ["agent_type", "agent_id"].iter().any(|key| field(payload, key).is_some_and(|value| !py_strip(value).is_empty()))
}

/// Claude 의 recall 기준과 대조 글(`_principle_recall_signal`). 판별할 수 없으면 None.
pub fn claude_recall_signal(payload: &JValue) -> Option<(RecallOn, String)> {
    match hook_event(payload) {
        Some(USER_PROMPT_SUBMIT) => return field(payload, PROMPT_KEY).map(|prompt| (RecallOn::Prompt, prompt.to_string())),
        Some(PRE_TOOL_USE) => {}
        _ => return None,
    }
    let tool_input = tool_input_object(payload).unwrap_or(JValue::Obj(Vec::new()));
    match field(payload, TOOL_NAME_KEY)? {
        "Bash" => field(&tool_input, "command").map(|command| (RecallOn::Shell, command.to_string())),
        "Edit" | "Write" | "NotebookEdit" | "MultiEdit" => {
            let path = tool_input.get("file_path").filter(|value| py_truthy(value)).or_else(|| tool_input.get("path"));
            path.and_then(JValue::as_str).map(|path| (RecallOn::Edit, path.to_string()))
        }
        "Agent" => {
            let role = ["subagent_type", "description"].iter().find_map(|key| tool_input.get(key).filter(|value| py_truthy(value)));
            Some((RecallOn::Delegate, role.map_or_else(String::new, |value| py_str_value(Some(value)))))
        }
        _ => None,
    }
}

/// Codex 의 recall 기준과 대조 글 — UserPromptSubmit 의 프롬프트만.
pub fn codex_recall_signal(payload: &JValue) -> Option<(RecallOn, String)> {
    (hook_event(payload) == Some(USER_PROMPT_SUBMIT)).then(|| field(payload, PROMPT_KEY)).flatten().map(|prompt| (RecallOn::Prompt, prompt.to_string()))
}

// ── 상태줄 ──────────────────────────────────────────────────────────────

const ANSI_RESET: &str = "\x1b[0m";
const ANSI_GREY: &str = "\x1b[90m";
const ANSI_YELLOW: &str = "\x1b[33m";
const ANSI_RED: &str = "\x1b[31m";

/// `render_line` — 쓴 % 와 구간의 ANSI 한 줄.
pub fn statusline_line(used_pct: i64, level: &str) -> String {
    let (color, tail) = match level {
        "stop" => (ANSI_RED, " — checkpoint 최종 알림"),
        "warn2" => (ANSI_RED, " — checkpoint 권고"),
        "warn" => (ANSI_YELLOW, " — checkpoint 준비"),
        _ => (ANSI_GREY, ""),
    };
    format!("{color}ctx {used_pct}%{tail}{ANSI_RESET}")
}

/// 한도 기록 문제(부재·손상·입력 불일치)의 빨강 줄. 안내 글(모델 이름·경로가 든다)의 줄 나눔·제어 문자(ESC 포함)는 접는다.
pub fn statusline_unavailable(notice: &str) -> String {
    format!("{ANSI_RED}ctx 한도 기록 오류 — {}{ANSI_RESET}", inflight_safe_text(notice))
}

/// 상태줄을 만들지 못한 까닭의 빨강 줄.
pub fn statusline_failure(detail: &str) -> String {
    format!("{ANSI_RED}ctx 알 수 없음: {}{ANSI_RESET}", inflight_safe_text(detail))
}

/// 홈의 고정 판과 실행 파일 정체가 어긋났을 때 상태줄에 덧붙이는 꼬리(T-1162).
pub const PIN_DRIFT_STATUSLINE: &str = "판 어긋남: 터미널에서 pm config status 로 본다";

/// 모델 불일치 등 안내를 노랑으로 덧붙인다(안내 글은 `statusline_unavailable` 과 같이 접는다).
pub fn statusline_with_notice(line: &str, notice: &str) -> String {
    format!("{line} {ANSI_YELLOW}{}{ANSI_RESET}", inflight_safe_text(notice))
}

/// `[ctx-budget] <안내>` 한 줄(Claude 표준 오류·`systemMessage`, Codex `systemMessage`). 안내가 없으면 Python 과 같이 `None`. 안내 글은 접는다.
pub fn ctx_budget_line(notice: Option<&str>) -> String {
    format!("[ctx-budget] {}", notice.map_or_else(|| "None".to_string(), inflight_safe_text))
}

// ── Codex 기능 표 ────────────────────────────────────────────────────────

/// 기능이 하는 일(Python 표의 handler·argv 대응).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeatureKind {
    DelegateChannel,
    CtxWarn,
    PrincipleRecall,
    PrincipleRecallReset,
    SubagentObserve,
    CheckpointPre,
    CompactionGuidance,
    CheckpointPost,
    CompactionSnapshot,
    GitCheck,
}

/// 진입 뒤에 등록된 기능 하나(Python `CodexHookFeature`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodexFeature {
    pub id: &'static str,
    pub event: &'static str,
    /// `match_field` 값의 정규식(fullmatch). None 이면 그 이벤트 전부.
    pub tool_pattern: Option<&'static str>,
    pub match_field: &'static str,
    /// 답하지 않는 부작용 기능(성공은 `{}`, 실패는 경고, K3).
    pub side_effect_only: bool,
    pub kind: FeatureKind,
}

const fn feature(id: &'static str, event: &'static str, tool_pattern: Option<&'static str>, side_effect_only: bool, kind: FeatureKind) -> CodexFeature {
    CodexFeature { id, event, tool_pattern, match_field: TOOL_NAME_KEY, side_effect_only, kind }
}

/// 등록된 기능 전부(Python `CODEX_HOOK_FEATURES` 의 차례와 판별식 그대로).
pub const CODEX_FEATURES: [CodexFeature; 10] = [
    feature("delegate-channel", PRE_TOOL_USE, Some("^.*spawn_agent$"), false, FeatureKind::DelegateChannel),
    feature("ctx-warn-userpromptsubmit", USER_PROMPT_SUBMIT, None, false, FeatureKind::CtxWarn),
    feature("principle-recall-userpromptsubmit", USER_PROMPT_SUBMIT, None, false, FeatureKind::PrincipleRecall),
    feature("principle-recall-reset", POST_COMPACT, None, true, FeatureKind::PrincipleRecallReset),
    feature("delegate-channel-subagent", "SubagentStart", None, false, FeatureKind::SubagentObserve),
    feature("compaction-checkpoint-pre", PRE_COMPACT, None, true, FeatureKind::CheckpointPre),
    feature("compaction-guidance", PRE_COMPACT, None, false, FeatureKind::CompactionGuidance),
    feature("compaction-checkpoint-post", POST_COMPACT, None, true, FeatureKind::CheckpointPost),
    feature("compaction-snapshot", POST_COMPACT, None, false, FeatureKind::CompactionSnapshot),
    feature("git-check", PRE_TOOL_USE, Some("^(Bash|apply_patch)$"), false, FeatureKind::GitCheck),
];

/// `--hook-features` 의 문서 — 키를 정렬한 객체(Python `indent=2, sort_keys=True`).
pub fn codex_features_document() -> JValue {
    let features = CODEX_FEATURES
        .iter()
        .map(|feature| {
            object(vec![("event", text(feature.event)), ("feature_id", text(feature.id)), ("tool_pattern", feature.tool_pattern.map_or(JValue::Null, text))])
        })
        .collect();
    object(vec![("entrypoint_events", JValue::Arr(CODEX_ENTRYPOINT_EVENTS.iter().map(|event| text(event)).collect())), ("features", JValue::Arr(features))])
}

/// 기능 하나에 대한 판별 — 걸림, 안 걸림, 판정 불능(사유).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    Match,
    Skip,
    Undecidable(String),
}

/// `_feature_route` — `payload` 가 `Err` 면 못 읽은 사유다.
pub fn feature_route(feature: &CodexFeature, payload: Result<&JValue, &str>) -> Route {
    let Some(pattern) = feature.tool_pattern else { return Route::Match };
    let field_name = feature.match_field;
    let payload = match payload {
        Ok(payload) => payload,
        Err(reason) => return Route::Undecidable(format!("payload 를 못 읽어 {field_name} 판별 불가({reason})")),
    };
    let Some(name) = field(payload, field_name).filter(|name| !name.is_empty()) else {
        return Route::Undecidable(format!("payload 에 {field_name} 이 없어 판별 불가"));
    };
    match Regex::new(&format!("^(?:{pattern})$")) {
        Ok(regex) if regex.is_match(name) => Route::Match,
        Ok(_) => Route::Skip,
        Err(error) => Route::Undecidable(format!("registry tool_pattern {} 정규식 오류({error})", py_repr_str(pattern))),
    }
}

/// 판정을 얻지 못한 도구 호출을 막는 글.
pub fn hook_refusal_text(subject: &str, detail: &str) -> String {
    format!("[hook-dispatch/판정 실패] 이 도구 호출의 판정을 얻지 못해 실행하지 않았다({subject} 판정 불가: {detail}). {NO_VERDICT_TAIL}")
}

/// 기능을 돌리지 못했을 때의 응답. PreToolUse 는 그 도구 호출을 막는 다섯 칸, 그 밖은 표지 붙은 두 칸 경고다.
pub fn hook_failure_envelope(event: &str, subject: &str, detail: &str) -> JValue {
    if event == PRE_TOOL_USE {
        return codex_block_envelope(&hook_refusal_text(subject, detail));
    }
    let line = format!("[hook-dispatch/warn] {ADAPTER_FALLBACK_MARKER}: {subject} 판정 불가({detail}) — 가드 없이 통과(fail-open)");
    object(vec![(SYSTEM_MESSAGE, JValue::Str(line)), (SUPPRESS_OUTPUT, JValue::Bool(false))])
}

/// Codex 의 막는 다섯 칸(세 사유 칸이 같다).
fn codex_block_envelope(line: &str) -> JValue {
    object(vec![
        (DECISION, text(BLOCK)),
        (REASON, text(line)),
        (HOOK_SPECIFIC_OUTPUT, object(vec![(HOOK_EVENT_NAME, text(PRE_TOOL_USE)), (PERMISSION_DECISION, text(DENY)), (PERMISSION_DECISION_REASON, text(line))])),
        (SYSTEM_MESSAGE, text(line)),
        (SUPPRESS_OUTPUT, JValue::Bool(false)),
    ])
}

/// Codex `git-check` 기능의 응답 — 거부는 다섯 칸, 경고는 `systemMessage`(세션 1회 빼기는 부르는 쪽), 통과는 `{}`.
pub fn codex_git_check_envelope(verdict: &str, reason: &str) -> JValue {
    match verdict {
        DENY => codex_block_envelope(&format!("[git-check/deny] {reason}")),
        "warn" => object(vec![(SYSTEM_MESSAGE, JValue::Str(format!("[git-check/warn] {reason}"))), (SUPPRESS_OUTPUT, JValue::Bool(false))]),
        _ => JValue::Obj(Vec::new()),
    }
}

/// Codex `ctx-warn` 기능 응답 — 한도 기록 문제(`unavailable`)는 `systemMessage` 만, 안내는 `additionalContext`, 안내 글은 덧붙인다.
pub fn codex_ctx_warn_envelope(event: &str, available: bool, guidance: Option<&str>, notice: Option<&str>) -> JValue {
    let notice_line = |notice: Option<&str>| JValue::Str(ctx_budget_line(notice));
    if !available {
        return object(vec![(SYSTEM_MESSAGE, notice_line(notice))]);
    }
    let mut pairs: Vec<(String, JValue)> = match guidance {
        Some(guidance) => vec![(HOOK_SPECIFIC_OUTPUT.into(), object(vec![(HOOK_EVENT_NAME, text(event)), (ADDITIONAL_CONTEXT, text(guidance))]))],
        None => Vec::new(),
    };
    if notice.is_some_and(|notice| !notice.is_empty()) {
        set_key(&mut pairs, SYSTEM_MESSAGE, notice_line(notice));
    }
    JValue::Obj(pairs)
}

/// `{"systemMessage": text}` — Claude 가드 응답에 합쳐 싣는 사람용 안내(판이 어긋난 홈의 경고, T-1162).
pub fn claude_system_message(message: &str) -> JValue {
    object(vec![(SYSTEM_MESSAGE, text(message))])
}

/// `{"systemMessage": text, "suppressOutput": false}` — 압축 안내·snapshot 응답(Python `pm_log.py … --json` 의 봉투).
pub fn system_message_envelope(message: &str) -> JValue {
    object(vec![(SYSTEM_MESSAGE, text(message)), (SUPPRESS_OUTPUT, JValue::Bool(false))])
}

/// `additionalContext` 하나를 넣은 응답(Codex recall).
pub fn additional_context_envelope(event: &str, context: &str) -> JValue {
    object(vec![(HOOK_SPECIFIC_OUTPUT, object(vec![(HOOK_EVENT_NAME, text(event)), (ADDITIONAL_CONTEXT, text(context))]))])
}

/// `_is_blocking_envelope`.
pub fn is_blocking_envelope(value: &JValue) -> bool {
    if field(value, DECISION) == Some(BLOCK) {
        return true;
    }
    value.get(HOOK_SPECIFIC_OUTPUT).is_some_and(|hook| field(hook, PERMISSION_DECISION) == Some(DENY))
}

/// `_cap_envelope_additional_context` — 상한을 넘은 `additionalContext` 를 생략 표시로 바꾼다.
fn cap_envelope(value: JValue) -> JValue {
    let over = value
        .get(HOOK_SPECIFIC_OUTPUT)
        .and_then(|hook| field(hook, ADDITIONAL_CONTEXT))
        .is_some_and(|context| context.chars().count() > ADDITIONAL_CONTEXT_MAX_CHARS);
    if !over {
        return value;
    }
    let mut pairs = pairs_of(&value).cloned().unwrap_or_default();
    if let Some((_, JValue::Obj(hook))) = pairs.iter_mut().find(|(key, _)| key == HOOK_SPECIFIC_OUTPUT) {
        set_key(hook, ADDITIONAL_CONTEXT, text(CONTEXT_OVER_CAP));
    }
    JValue::Obj(pairs)
}

/// `merge_hook_envelopes` — 기능들의 응답을 하네스가 읽는 한 응답으로 합친다(Python 규칙 1~8). 상한 검사는 모든 반환 갈래에 있다.
pub fn merge_hook_envelopes(answers: &[JValue]) -> JValue {
    let answered: Vec<&JValue> = answers.iter().filter(|item| pairs_of(item).is_some_and(|pairs| !pairs.is_empty())).collect();
    match answered.len() {
        0 => return JValue::Obj(Vec::new()),
        1 => return cap_envelope(answered[0].clone()),
        _ => {}
    }
    let base_index = answered.iter().position(|item| is_blocking_envelope(item)).unwrap_or(0);
    let mut merged = pairs_of(answered[base_index]).cloned().unwrap_or_default();
    let mut messages: Vec<String> = Vec::new();
    let mut contexts: Vec<String> = Vec::new();
    let mut unhandled: Vec<String> = Vec::new();
    let mut event_name: Option<String> = None;
    for (index, item) in answered.iter().enumerate() {
        let is_base = index == base_index;
        if let Some(message) = field(item, SYSTEM_MESSAGE).filter(|message| !py_strip(message).is_empty()) {
            if !messages.iter().any(|seen| seen == message) {
                messages.push(message.to_string());
            }
        }
        let pairs = pairs_of(item).expect("응답은 객체다");
        if !is_base {
            unhandled.extend(pairs.iter().map(|(key, _)| key).filter(|key| !HANDLED_TOP_LEVEL_KEYS.contains(&key.as_str())).cloned());
        }
        let Some(JValue::Obj(hook)) = item.get(HOOK_SPECIFIC_OUTPUT) else { continue };
        if event_name.is_none() {
            event_name = hook.iter().find(|(key, _)| key == HOOK_EVENT_NAME).and_then(|(_, value)| value.as_str()).map(str::to_string);
        }
        if let Some((_, context)) = hook.iter().find(|(key, _)| key == ADDITIONAL_CONTEXT) {
            match context {
                JValue::Str(context) => {
                    if !py_strip(context).is_empty() && !contexts.contains(context) {
                        contexts.push(context.clone());
                    }
                }
                other => unhandled.push(format!("additionalContext(비-str:{})", python_type_name(other))),
            }
        }
        if !is_base {
            unhandled.extend(hook.iter().map(|(key, _)| key).filter(|key| !HANDLED_HOOK_SPECIFIC_KEYS.contains(&key.as_str())).cloned());
        }
    }
    if !contexts.is_empty() {
        let mut hook = match merged.iter().find(|(key, _)| key == HOOK_SPECIFIC_OUTPUT) {
            Some((_, JValue::Obj(hook))) => hook.clone(),
            _ => Vec::new(),
        };
        set_default(&mut hook, HOOK_EVENT_NAME, event_name.map_or(JValue::Null, JValue::Str));
        set_key(&mut hook, ADDITIONAL_CONTEXT, JValue::Str(contexts.join("\n")));
        set_key(&mut merged, HOOK_SPECIFIC_OUTPUT, JValue::Obj(hook));
    }
    if !unhandled.is_empty() {
        unhandled.sort();
        unhandled.dedup();
        messages.push(format!("[hook-dispatch/warn] {MERGE_UNHANDLED_KEY_MARKER}: {} 합본 규칙 없음 — 값 유실", unhandled.join(", ")));
    }
    if !messages.is_empty() {
        let combined = messages.join("\n");
        set_key(&mut merged, SYSTEM_MESSAGE, JValue::Str(combined.clone()));
        if is_blocking_envelope(&JValue::Obj(merged.clone())) {
            set_key(&mut merged, REASON, JValue::Str(combined.clone()));
            if let Some((_, JValue::Obj(hook))) = merged.iter_mut().find(|(key, _)| key == HOOK_SPECIFIC_OUTPUT) {
                if hook.iter().any(|(key, _)| key == PERMISSION_DECISION_REASON) {
                    set_key(hook, PERMISSION_DECISION_REASON, JValue::Str(combined));
                }
            }
        }
    }
    if answered.iter().any(|item| item.get(SUPPRESS_OUTPUT) == Some(&JValue::Bool(false))) {
        set_key(&mut merged, SUPPRESS_OUTPUT, JValue::Bool(false));
    }
    cap_envelope(JValue::Obj(merged))
}

// ── 기계 입력(`board hook-tool`·`hook-context`) ──────────────────────────

/// 기계 입력 형식 번호.
pub const HOOK_WIRE_VERSION: i128 = 1;
/// `hook-context` 입력 키.
pub const HOOK_CONTEXT_KEYS: [&str; 5] = ["version", "tokens", "model", "main_thread", "boundary"];
/// `hook-tool` 입력 키.
pub const HOOK_TOOL_KEYS: [&str; 9] = ["version", "cwd", "tool_name", "tool_input", "shell_command", "shell", "main_thread", "context", "recall"];
/// `hook-tool` 의 `context`·`recall` 칸 키.
pub const HOOK_TOOL_CONTEXT_KEYS: [&str; 5] = ["session", "tokens", "model", "main_thread", "boundary"];
pub const HOOK_RECALL_KEYS: [&str; 4] = ["session", "on", "text", "main_thread"];

fn sorted_keys(keys: impl Iterator<Item = String>) -> String {
    let mut keys: Vec<String> = keys.collect();
    keys.sort();
    keys.dedup();
    py_repr_str_list(&keys)
}

/// 키 집합이 `expected` 와 같은가. 다르면 `<앞말> 키 집합이 다름: [보낸 키] (기대 [기대 키])`.
pub fn check_key_set(value: &JValue, expected: &[&str], prefix: &str) -> Result<(), WireError> {
    let pairs = pairs_of(value).expect("객체를 넘긴다");
    let mut sent: Vec<&str> = pairs.iter().map(|(key, _)| key.as_str()).collect();
    sent.sort_unstable();
    sent.dedup();
    let mut wanted: Vec<&str> = expected.to_vec();
    wanted.sort_unstable();
    if sent == wanted {
        return Ok(());
    }
    let shown = |keys: Vec<&str>| sorted_keys(keys.into_iter().map(str::to_string));
    Err(WireError::Value(format!("{prefix}키 집합이 다름: {} (기대 {})", shown(sent), shown(wanted))))
}

/// `_read_wire_object` 의 객체 갈래 뒤 — 키 집합과 version(정수 1·실수 1.0, 불은 거절).
pub fn check_wire_object(value: &JValue, keys: &[&str]) -> Result<(), WireError> {
    if !matches!(value, JValue::Obj(_)) {
        return Err(WireError::Value(format!("JSON 객체가 아님: {}", python_type_name(value))));
    }
    check_key_set(value, keys, "")?;
    let version = value.get("version").expect("키 집합에 있다");
    let accepted = match version {
        JValue::Int(number) => *number == HOOK_WIRE_VERSION,
        JValue::Float(number) => *number == HOOK_WIRE_VERSION as f64,
        _ => false,
    };
    if !accepted {
        return Err(WireError::Value(format!("지원하지 않는 version: {}", py_repr_value(version))));
    }
    Ok(())
}

/// `_check_context_input` 의 하네스 밖 몫(세션·토큰·모델·주 스레드·경계). 토큰은 u64 로 돌려준다.
pub fn check_context_input(session: &JValue, tokens: &JValue, model: &JValue, main_thread: &JValue, boundary: &JValue) -> Result<u64, WireError> {
    check_wire_type("session", session, &[WireKind::Str])?;
    check_wire_type("tokens", tokens, &[WireKind::Int])?;
    let count = match tokens {
        JValue::Int(count) => *count,
        JValue::BigInt(text) if text.starts_with('-') => -1,
        _ => i128::MAX,
    };
    if count < 0 {
        return Err(WireError::Value(format!("tokens 는 음수일 수 없다: {}", py_repr_value(tokens))));
    }
    check_wire_type("model", model, &[WireKind::Str, WireKind::None])?;
    check_wire_type("main_thread", main_thread, &[WireKind::Bool])?;
    check_wire_type("boundary", boundary, &[WireKind::Str, WireKind::None])?;
    if boundary.as_str() == Some("") {
        return Err(WireError::Value("boundary 는 빈 문자열일 수 없다".into()));
    }
    u64::try_from(count).map_err(|_| WireError::Value(format!("tokens 가 너무 크다: {}", py_repr_value(tokens))))
}

/// `_check_recall_input` — 기준은 `RecallOn` 으로 돌려준다.
pub fn check_recall_input(session: &JValue, on: &JValue, text_value: &JValue, main_thread: &JValue) -> Result<RecallOn, WireError> {
    check_wire_type("session", session, &[WireKind::Str])?;
    check_wire_type("on", on, &[WireKind::Str])?;
    let parsed = on.as_str().unwrap_or_default().parse::<RecallOn>().map_err(|()| WireError::Value(format!("지원하지 않는 recall 기준: {}", py_repr_value(on))))?;
    check_wire_type("text", text_value, &[WireKind::Str])?;
    check_wire_type("main_thread", main_thread, &[WireKind::Bool])?;
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitespace_collapses_like_python_split_and_controls_are_spelled_out() {
        assert_eq!(collapse_whitespace("  a\n b\u{2028}c\u{85}\td  "), "a b c d");
        assert_eq!(model_text_field("x\u{7}y\u{0}"), "x\\u0007y\\u0000");
        assert_eq!(model_text_field("줄\r\n둘"), "줄 둘");
        assert_eq!(spell_out_controls("a  b\n\u{1b}\u{9f}\u{a0}"), "a  b\\u000a\\u001b\\u009f\u{a0}");
    }
}
