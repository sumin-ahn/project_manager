//! 하네스 훅 진입의 몸통 (Python 어댑터 훅의 판정 연결과 `cli/hooks.py` 의 `cmd_hook_tool`·`cmd_hook_context`·`_read_wire_object`).
//!
//! 판정은 R7-02(`guard`)·R7-03(`delegate_channel_hook`)·R7-04(`ctx_hooks`·`checkpoint`·`session_snapshot`)의 공개 함수에 맡긴다. 여기서는
//! 하네스 입력에서 판정 입력을 고르고, 판정 결과를 응답 값(`pm_core::hook_rules`)으로 옮긴다. 출력기에 쓰지 않는다 — 실패 경계와
//! 쓰기는 명령 층(`pm-cli` 의 `hook.rs`)이 진입마다 정한다. 판정을 얻지 못하면 `Err` 이고 다른 값으로 바꾸지 않는다. 보이는 경고로
//! 남기는 실패는 둘이다: Claude ctx 의 원칙 recall 판독 실패(Q-08)와 `hook-tool` 의 `context_error`·`recall_error` 칸.

use crate::checkpoint::{append_checkpoint, CheckpointOutcome, CheckpointRequest};
use crate::compaction_store::{new_implicit_boundary_id, CompactionPhase};
use crate::ctx::Ctx;
use crate::ctx_hooks::{claim_notice, context_status, judge_context, recall_principles, reset_principles, CtxDecision, NoticeClaim};
use crate::delegate_channel_hook::{claude_delegate_hook, codex_pretooluse, codex_subagent_start, read_hook_object};
use crate::fs::utf8_error_message;
use crate::guard::{judge_git_check_command, judge_tool_input, record_git_grants, GrantError, GuardSite, Judgment, ShellName};
use crate::hook_readers::{claude_transcript_reading, codex_rollout_tokens, statusline_tokens, TranscriptReading};
use crate::paths::display;
use crate::pool_store::read_records;
use crate::session_snapshot::{build_snapshot, SnapshotOutcome};
use crate::session_store::write_seen;
use crate::session_wake::{wait_for_mail, WaitEnd, WaitFor, WaitTiming};
use crate::user_home::{expanduser_text, Expansion, SystemPasswd};
use pm_core::ctx_recovery::{build_ctx_guard_guidance, CheckpointTrigger, CtxHarness, GuidanceLevel};
use pm_core::exit::{EngineError, PmError};
use pm_core::hook_rules::{
    additional_context_envelope, check_context_input, check_key_set, check_recall_input, check_wire_object, claude_advisory_text,
    claude_combine_outputs, claude_compaction_failure, claude_grant_notice, claude_grant_refusal, claude_is_subagent,
    claude_merge_additional_context, claude_pre_tool_use_output, claude_recall_signal, claude_warn_output, codex_ctx_warn_envelope,
    codex_git_check_envelope, codex_is_subagent, codex_recall_signal, hook_event, hook_session, model_text_field, recall_failure_text,
    statusline_line, statusline_unavailable, statusline_with_notice, system_message_envelope, tool_input_object, CodexFeature, FeatureKind,
    HOOK_CONTEXT_KEYS, HOOK_RECALL_KEYS, HOOK_TOOL_CONTEXT_KEYS, HOOK_TOOL_KEYS, HOOK_WIRE_VERSION, PRE_TOOL_USE, USER_PROMPT_SUBMIT,
};
use pm_core::hook_wire::{check_wire_type, wire_shell, WireError, WireKind};
use pm_core::platform::Os;
use pm_core::principle_rules::{RecallOn, RecallResult};
use pm_core::reviewer_budget::python_type_name;
use pm_core::session_rules::wake_line;
use pm_pycompat::pyfmt::py_splitlines;
use pm_pycompat::pyjson::{dumps, loads, py_truthy, JValue, JsonErrorKind, JsonLayout};
use regex::Regex;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

/// 사용자 1회 허용 표시 — 사용자 프롬프트 훅이 허용 기록으로 갈지 고르는 데만 쓴다(Python `GIT_GRANT_MARKER`).
static GRANT_MARKER: LazyLock<Regex> = LazyLock::new(|| Regex::new("git[ \t]+허용[ \t]*:").expect("상수 정규식"));
/// 일하는 중에 온 편지를 도구 사이에 알리는 줄.
const UNREAD_NOTICE: &str = "읽지 않은 메시지가 있다. `pm session inbox` 를 실행한다";
/// 거절(`PmError::Reject`)을 실패 글에 넣을 때의 종류.
pub const REJECT_KIND: &str = "거절";
/// OS 오류·UTF-8 오류 종류 — 보이는 경고로 남기는 실패 갈래.
const OS_OR_UNICODE_KINDS: [&str; 2] = ["OS 오류", "UTF-8 오류"];
/// 훅 입력이 객체가 아닐 때(Python 어댑터 `TypeError` 글).
const NOT_OBJECT: &str = "훅 입력이 JSON 객체가 아님";
/// 짝 없는 대리 코드가 든 입력의 오류 종류(R7-03 과 같다).
const HOOK_INPUT_KIND: &str = "훅 입력";
/// 압축 기록 실패 사유가 비었을 때.
const COMPACTION_NO_REASON: &str = "pm log rc=1";

/// 실패 하나의 (종류, 내용) — 거절은 `거절`, 엔진 오류는 그 종류와 글(원인은 `; 원인: ` 으로 잇는다).
pub fn failure_parts(error: &PmError) -> (String, String) {
    match error {
        PmError::Reject(text) => (REJECT_KIND.to_string(), text.clone()),
        PmError::Engine(error) => {
            let mut detail = error.detail.clone();
            for cause in &error.causes {
                detail.push_str("; 원인: ");
                detail.push_str(cause);
            }
            (error.kind.clone(), detail)
        }
    }
}

fn is_os_or_unicode(error: &PmError) -> bool {
    matches!(error, PmError::Engine(error) if OS_OR_UNICODE_KINDS.contains(&error.kind.as_str()))
}

fn json_error(error: pm_pycompat::pyjson::JsonError) -> EngineError {
    let kind = match error.kind {
        JsonErrorKind::Invalid => "JSON 오류",
        JsonErrorKind::TooDeep => "깊이 초과",
        JsonErrorKind::LoneSurrogate => HOOK_INPUT_KIND,
    };
    EngineError::new(kind, error.message)
}

/// Claude 훅 표준 입력을 JSON 객체로 읽는다(UTF-8 아님 `UTF-8 오류`, JSON 아님 `JSON 오류`, 객체 아님 `형식 오류`).
pub fn read_claude_payload(raw: &[u8]) -> Result<JValue, EngineError> {
    let text = std::str::from_utf8(raw).map_err(|error| EngineError::new("UTF-8 오류", utf8_error_message(raw, &error)))?;
    match loads(text).map_err(json_error)? {
        value @ JValue::Obj(_) => Ok(value),
        _ => Err(EngineError::new("형식 오류", NOT_OBJECT)),
    }
}

/// `_parse_hook_payload` — Codex 훅 입력. 못 읽으면 사유 글(빈 입력, `<예외 이름>: <글>`, 객체 아님).
pub fn parse_hook_payload(raw: &[u8]) -> Result<JValue, String> {
    if raw.iter().all(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)) {
        return Err("빈 stdin(payload 없음)".into());
    }
    let parsed = std::str::from_utf8(raw)
        .map_err(|error| EngineError::new("UTF-8 오류", utf8_error_message(raw, &error)))
        .and_then(|text| loads(text).map_err(json_error));
    match parsed {
        Err(error) => {
            let detail = py_splitlines(&error.detail, false).join(" ");
            let detail = match pm_pycompat::pyfmt::py_strip(&detail) {
                "" => error.kind.clone(),
                text => text.to_string(),
            };
            Err(format!("{}: {detail}", error.kind))
        }
        Ok(value @ JValue::Obj(_)) => Ok(value),
        Ok(other) => Err(format!("payload 가 JSON 객체가 아님({})", python_type_name(&other))),
    }
}

/// 실행 폴더 칸 — 공백 아닌 글이면 그 글, 아니면 훅 홈.
fn cwd_or_root(ctx: &Ctx, payload: &JValue) -> String {
    payload.get("cwd").and_then(JValue::as_str).filter(|cwd| !cwd.is_empty()).map_or_else(|| display(&ctx.home.root), str::to_string)
}

fn site<'a>(harness: &'a str, payload: &'a JValue, session: &'a str, cwd: &'a Path, main_thread: bool, passwd: &'a SystemPasswd) -> GuardSite<'a> {
    let permission = payload.get("permission_mode").and_then(JValue::as_str).filter(|mode| !mode.is_empty());
    GuardSite { session, cwd, main_thread, harness, permission, os: Os::CURRENT, passwd }
}

// ── Claude ───────────────────────────────────────────────────────────────

/// `pm hook claude git-check` — PreToolUse 는 셸 도구(Bash·PowerShell)를 git 판정에, 그 밖 도구를 도구 입력 판정에 넘기고,
/// UserPromptSubmit 은 허용 줄을 기록한다. 같은 세션의 같은 경고는 한 번만 낸다(기록을 쓸 수 없으면 그대로 낸다). 거부는 줄이지 않는다.
pub fn claude_git_check(ctx: &Ctx, payload: &JValue) -> Result<Option<JValue>, PmError> {
    let session = hook_session(payload);
    let output = match hook_event(payload) {
        Some(USER_PROMPT_SUBMIT) => claude_grant_prompt(ctx, payload)?,
        Some(PRE_TOOL_USE) => claude_tool_judgment(ctx, payload)?,
        _ => None,
    };
    if let Some(text) = output.as_ref().and_then(claude_advisory_text) {
        if claim_notice(&ctx.home, session, text) == NoticeClaim::Seen {
            return Ok(None);
        }
    }
    Ok(output)
}

fn claude_tool_judgment(ctx: &Ctx, payload: &JValue) -> Result<Option<JValue>, PmError> {
    let Some(tool_input) = tool_input_object(payload) else { return Ok(None) };
    let cwd = cwd_or_root(ctx, payload);
    let passwd = SystemPasswd;
    let session = hook_session(payload);
    let site = site("claude", payload, session, Path::new(&cwd), !claude_is_subagent(payload), &passwd);
    let tool = payload.get("tool_name").and_then(JValue::as_str).unwrap_or_default();
    let shell = match tool {
        "Bash" => ShellName::Bash,
        "PowerShell" => ShellName::PowerShell,
        _ => return Ok(output_of(&judge_tool_input(ctx, &site, tool, &tool_input)?)),
    };
    let Some(command) = tool_input.get("command").and_then(JValue::as_str) else { return Ok(None) };
    Ok(output_of(&judge_git_check_command(ctx, &site, command, shell, !session.is_empty())?))
}

fn output_of(judgment: &Judgment) -> Option<JValue> {
    claude_pre_tool_use_output(judgment.verdict.as_str(), &judgment.reason)
}

/// `git_grant_prompt_evaluate` — 허용 표시가 든 프롬프트만 기록한다. 형식 오류는 프롬프트를 막는 응답이다.
fn claude_grant_prompt(ctx: &Ctx, payload: &JValue) -> Result<Option<JValue>, PmError> {
    let Some(prompt) = payload.get("prompt").and_then(JValue::as_str).filter(|prompt| GRANT_MARKER.is_match(prompt)) else { return Ok(None) };
    if let Some(role) = read_records(&ctx.home).map_err(EngineError::from)?.by_session(hook_session(payload)).filter(|row| !row.is_pm()) {
        let text = format!("1회 허용은 PM 세션에 적는다. 이 세션은 {} 의 {} 라 기록하지 않았다.", role.task, role.name);
        return Ok(Some(pm_core::hook_rules::with_system_message(None, &text)));
    }
    let target = cwd_or_root(ctx, payload);
    let passwd = SystemPasswd;
    let site = site("claude", payload, hook_session(payload), Path::new(&target), true, &passwd);
    match record_git_grants(ctx, &site, prompt) {
        Ok(granted) if granted.is_empty() => Ok(None),
        Ok(granted) => Ok(Some(claude_grant_notice(&target, &granted))),
        Err(GrantError::Rejected(refusal)) => Ok(Some(claude_grant_refusal(&refusal))),
        Err(GrantError::Engine(error)) => Err(error.into()),
    }
}

/// `pm hook claude delegate-channel` — 표준 입력 바이트를 R7-03 판정에 넘긴다.
pub fn claude_delegate_channel(ctx: &Ctx, raw: &[u8]) -> Result<Option<JValue>, PmError> {
    Ok(claude_delegate_hook(&ctx.home, &read_hook_object(raw)?, ctx.env)?)
}

/// `pm hook claude ctx` 의 결과 — 응답(없을 수 있음)과 표준 오류에 낼 줄.
#[derive(Debug, Default)]
pub struct ClaudeCtxOutcome {
    pub output: Option<JValue>,
    pub stderr: Vec<String>,
}

fn token_count(tokens: i128) -> Result<u64, EngineError> {
    u64::try_from(tokens).map_err(|_| EngineError::new("값 오류", format!("토큰 수를 다룰 수 없다: {tokens}")))
}

/// `pm hook claude ctx` — 주 스레드의 PreToolUse·UserPromptSubmit 만 판정한다. 압축 경계 처리, 구간 안내, 원칙 recall 을 합친다(모두 막지 않음).
pub fn claude_ctx(ctx: &Ctx, payload: &JValue) -> Result<ClaudeCtxOutcome, PmError> {
    let event = match hook_event(payload) {
        Some(event @ (PRE_TOOL_USE | USER_PROMPT_SUBMIT)) if !claude_is_subagent(payload) => event,
        _ => return Ok(ClaudeCtxOutcome::default()),
    };
    let session = hook_session(payload);
    let reading = match payload.get("transcript_path").and_then(JValue::as_str).filter(|path| !path.is_empty()) {
        Some(path) => claude_transcript_reading(Path::new(path))?,
        None => TranscriptReading { tokens: 0, model: None, boundary: None },
    };
    let decision = judge_context(&ctx.home, CtxHarness::Claude, session, token_count(reading.tokens)?, reading.model.as_deref(), true, reading.boundary.as_deref())?;
    let records = read_records(&ctx.home).map_err(EngineError::from)?;
    let row = records.by_session(session);
    let mut stderr = Vec::new();
    let mut output = None;
    // 압축 기록과 찬 정도의 안내는 PM 의 것이다. 역할 세션은 그 기록을 이어받지 않는다.
    if row.is_none_or(|row| row.is_pm()) {
        if let (true, Some(boundary)) = (decision.compaction_new, &decision.compaction_boundary_id) {
            output = Some(claude_compaction_output(ctx, event, session, boundary)?);
        }
        output = claude_combine_outputs(output, claude_ctx_levels(event, &decision, &mut stderr));
    }
    let recall = claude_recall_text(ctx, payload)?;
    if !recall.is_empty() {
        output = Some(claude_merge_additional_context(output, event, &recall));
    }
    if let Some(row) = row {
        let permission = payload.get("permission_mode").and_then(JValue::as_str).filter(|mode| !mode.is_empty());
        write_seen(&ctx.home, session, decision.status.used_pct, reading.model.as_deref(), permission)?;
        if row.mail_to > row.read_to {
            output = Some(claude_merge_additional_context(output, event, UNREAD_NOTICE));
        }
    }
    Ok(ClaudeCtxOutcome { output, stderr })
}

/// 하네스가 `Stop` 훅의 환경에 두는 진입 이름. 터미널과 창 없는 세션이 `cli` 다.
const CLAUDE_ENTRY_ENV: &str = "CLAUDE_CODE_ENTRYPOINT";
const CLAUDE_ENTRY_SESSION: &str = "cli";

/// `pm hook claude stop` — 턴이 끝난 뒤 이 세션의 편지를 기다린다. 오면 깨우는 줄이고, 기다릴 까닭이 없거나 없어지면 None 이다. 한 번 답하고
/// 끝나는 실행(`claude -p`)은 이 훅이 끝나야 끝나므로 기다리지 않는다. 입력의 `stop_hook_active` 는 보지 않는다. 깨어난 턴의 끝에서도 다음 편지를
/// 기다려야 하고, 같은 편지로 다시 깨우지 않는 일은 `woke_to` 가 한다.
pub fn claude_stop(
    ctx: &Ctx,
    payload: &JValue,
    gone: &dyn Fn() -> Result<bool, EngineError>,
    interrupted: &dyn Fn() -> bool,
) -> Result<Option<String>, PmError> {
    if ctx.env.get(CLAUDE_ENTRY_ENV)? != Some(CLAUDE_ENTRY_SESSION) {
        return Ok(None);
    }
    let session = hook_session(payload);
    let records = read_records(&ctx.home).map_err(EngineError::from)?;
    let Some(row) = records.by_session(session) else { return Ok(None) };
    Ok(match wait_for_mail(&ctx.home, row.id, session, WaitFor::Wake, &WaitTiming::standard(), gone, interrupted)? {
        WaitEnd::Mail(mail) => Some(wake_line(&mail, &row.task)),
        WaitEnd::Replaced | WaitEnd::Gone | WaitEnd::TimedOut | WaitEnd::Interrupted => None,
    })
}

/// `_evaluate_ctx_levels` — 한도 기록 문제는 UserPromptSubmit 의 `systemMessage`, 그 밖 이벤트는 표준 오류 한 줄.
fn claude_ctx_levels(event: &str, decision: &CtxDecision, stderr: &mut Vec<String>) -> Option<JValue> {
    let notice = pm_core::hook_rules::ctx_budget_line;
    let status = &decision.status;
    if !status.available {
        let line = notice(status.notice.as_deref());
        if event == USER_PROMPT_SUBMIT {
            return Some(pm_core::hook_rules::with_system_message(None, &line));
        }
        stderr.push(line);
        return None;
    }
    let output = decision.guidance.as_deref().and_then(|guidance| claude_warn_output(Some(event), guidance));
    match status.notice.as_deref().filter(|text| !text.is_empty()) {
        Some(text) if event == USER_PROMPT_SUBMIT => Some(pm_core::hook_rules::with_system_message(output, &notice(Some(text)))),
        _ => output,
    }
}

/// 압축 기록 실패 사유 — 거절 글의 마지막 줄 또는 `<종류>: <내용>`(바깥 글의 줄바꿈·제어 문자는 바꾼다).
fn compaction_reason(error: &PmError) -> String {
    let reason = match error {
        PmError::Reject(text) => last_line(text),
        PmError::Engine(error) => format!("{}: {}", error.kind, error.detail),
    };
    model_text_field(&reason)
}

fn last_line(text: &str) -> String {
    py_splitlines(text, false).iter().map(|line| pm_pycompat::pyfmt::py_strip(line)).filter(|line| !line.is_empty()).last().unwrap_or(COMPACTION_NO_REASON).to_string()
}

/// `_compaction_output` — 엔진이 정한 경계로 checkpoint(빈 양식·breadcrumb)를 남기고 snapshot 을 넣는다(실패면 실패 신호).
fn claude_compaction_output(ctx: &Ctx, event: &str, session: &str, boundary: &str) -> Result<JValue, PmError> {
    let request = CheckpointRequest {
        task: None,
        session_id: Some(session),
        trigger: CheckpointTrigger::Compaction,
        boundary_id: Some(boundary),
        phase: None,
        breadcrumb: true,
    };
    let failure = |error: &PmError| claude_compaction_failure(Some(event), &compaction_reason(error));
    match append_checkpoint(ctx, &request, &|| new_implicit_boundary_id(ctx.clock)) {
        Ok(report) => {
            if let CheckpointOutcome::Refused(message) = report.outcome {
                return Ok(failure(&PmError::Reject(message)));
            }
        }
        Err(error) => return Ok(failure(&error)),
    }
    Ok(match snapshot(ctx, session) {
        Ok(text) => claude_warn_output(Some(event), &text).expect("이벤트는 PreToolUse·UserPromptSubmit 이다"),
        Err(error) => failure(&error),
    })
}

/// snapshot 글(미해소는 거절).
fn snapshot(ctx: &Ctx, session: &str) -> Result<String, PmError> {
    let started = std::time::Instant::now();
    match build_snapshot(ctx, Some(session), &|| started.elapsed().as_secs_f64())? {
        SnapshotOutcome::Text(text) => Ok(text),
        SnapshotOutcome::Unresolved(message) => Err(PmError::Reject(message)),
    }
}

/// `_principle_recall_text` — 맞는 원칙 글(없으면 빈 글). 판독·기록의 OS·UTF-8 실패는 보이는 경고 글이다(Q-08).
fn claude_recall_text(ctx: &Ctx, payload: &JValue) -> Result<String, PmError> {
    let Some((on, text)) = claude_recall_signal(payload) else { return Ok(String::new()) };
    match recall_principles(&ctx.home, hook_session(payload), on, &text, true) {
        Ok(result) => Ok(result.map(|result| result.text).unwrap_or_default()),
        Err(error) if is_os_or_unicode(&error) => {
            let (kind, detail) = failure_parts(&error);
            Ok(recall_failure_text(&kind, &detail))
        }
        Err(error) => Err(error),
    }
}

/// `pm hook claude statusline` — 상태줄 한 줄. 아무것도 쓰지 않는다.
pub fn claude_statusline(ctx: &Ctx, payload: &JValue) -> Result<String, PmError> {
    let model = payload.get("model").and_then(|model| model.get("id")).and_then(JValue::as_str);
    let tokens = match payload.get("context_window") {
        Some(window @ JValue::Obj(_)) => statusline_tokens(window)?,
        _ => 0,
    };
    let status = context_status(&ctx.home, CtxHarness::Claude, token_count(tokens)?, model)?;
    if !status.available {
        return Ok(statusline_unavailable(status.notice.as_deref().unwrap_or("None")));
    }
    let level = status.level.map_or("ok", |level| level.as_str());
    let line = statusline_line(status.used_pct.unwrap_or(0), level);
    Ok(match status.notice.as_deref().filter(|notice| !notice.is_empty()) {
        Some(notice) => statusline_with_notice(&line, notice),
        None => line,
    })
}

// ── Codex ────────────────────────────────────────────────────────────────

/// 기능 하나의 답. `Err` 는 부르는 쪽이 기능 id 를 주체로 한 실패 응답으로 바꾼다. 부작용 기능은 성공이면 `{}` 다.
pub fn codex_feature_answer(ctx: &Ctx, feature: &CodexFeature, payload: &JValue) -> Result<JValue, PmError> {
    let session = hook_session(payload);
    let empty = || JValue::Obj(Vec::new());
    match feature.kind {
        FeatureKind::DelegateChannel => Ok(codex_pretooluse(&ctx.home, payload, ctx.env, ctx.clock)?),
        FeatureKind::CtxWarn => codex_ctx_warn(ctx, payload),
        FeatureKind::PrincipleRecall => {
            let Some((on, text)) = codex_recall_signal(payload).filter(|_| !codex_is_subagent(payload)) else { return Ok(empty()) };
            Ok(match recall_principles(&ctx.home, session, on, &text, true)? {
                Some(result) => additional_context_envelope(USER_PROMPT_SUBMIT, &result.text),
                None => empty(),
            })
        }
        FeatureKind::PrincipleRecallReset => {
            reset_principles(&ctx.home, session)?;
            Ok(empty())
        }
        FeatureKind::SubagentObserve => Ok(codex_subagent_start(&ctx.home, payload, ctx.clock)),
        FeatureKind::CheckpointPre => codex_checkpoint(ctx, session, CompactionPhase::Pre),
        FeatureKind::CheckpointPost => codex_checkpoint(ctx, session, CompactionPhase::Post),
        FeatureKind::CompactionGuidance => Ok(system_message_envelope(&build_ctx_guard_guidance(GuidanceLevel::Precompact, None, None))),
        FeatureKind::CompactionSnapshot => Ok(system_message_envelope(&snapshot(ctx, session)?)),
        FeatureKind::GitCheck => codex_git_check(ctx, payload),
    }
}

/// `ctx_warn_envelope` — 주 스레드 UserPromptSubmit 의 rollout 점유로 판정한다.
fn codex_ctx_warn(ctx: &Ctx, payload: &JValue) -> Result<JValue, PmError> {
    if hook_event(payload) != Some(USER_PROMPT_SUBMIT) || codex_is_subagent(payload) {
        return Ok(JValue::Obj(Vec::new()));
    }
    let tokens = match payload.get("transcript_path").and_then(JValue::as_str) {
        Some(path) => codex_rollout_tokens(path)?,
        None => 0,
    };
    let model = payload.get("model").and_then(JValue::as_str);
    let decision = judge_context(&ctx.home, CtxHarness::Codex, hook_session(payload), token_count(tokens)?, model, true, None)?;
    let status = &decision.status;
    Ok(codex_ctx_warn_envelope(USER_PROMPT_SUBMIT, status.available, decision.guidance.as_deref(), status.notice.as_deref()))
}

/// 압축 checkpoint 부작용 — 거절도 실패다(경고 응답, K3).
fn codex_checkpoint(ctx: &Ctx, session: &str, phase: CompactionPhase) -> Result<JValue, PmError> {
    let request = CheckpointRequest {
        task: None,
        session_id: Some(session),
        trigger: CheckpointTrigger::Compaction,
        boundary_id: None,
        phase: Some(phase),
        breadcrumb: false,
    };
    match append_checkpoint(ctx, &request, &|| new_implicit_boundary_id(ctx.clock))?.outcome {
        CheckpointOutcome::Refused(message) => Err(PmError::Reject(message)),
        CheckpointOutcome::Appended(_) | CheckpointOutcome::DedupSkip(_) => Ok(JValue::Obj(Vec::new())),
    }
}

/// `os.path.abspath(os.path.expanduser(text))` 를 `base` 기준으로 — `~` 를 풀고, 상대면 `base` 에 잇고, 글자로 `.`·`..` 를 정리한다.
fn absolute_lexical(ctx: &Ctx, base: &Path, text: &str) -> Result<PathBuf, EngineError> {
    let expanded = if text.starts_with('~') {
        match expanduser_text(Os::CURRENT, ctx.env, &SystemPasswd, text)? {
            Expansion::Path(path) => path,
            Expansion::NoHome => text.to_string(),
        }
    } else {
        text.to_string()
    };
    let path = PathBuf::from(expanded);
    let joined = if path.is_absolute() { path } else { base.join(path) };
    let mut normal = PathBuf::new();
    for part in joined.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(normal.components().next_back(), Some(Component::Normal(_))) {
                    normal.pop();
                }
            }
            other => normal.push(other.as_os_str()),
        }
    }
    Ok(normal)
}

/// `git_target_repo_hook_evaluate` — Bash 는 git 판정(허용은 쓰지 않음), `apply_patch` 는 도구 입력 판정. 같은 세션의 같은 경고는 `{}`.
fn codex_git_check(ctx: &Ctx, payload: &JValue) -> Result<JValue, PmError> {
    let empty = || JValue::Obj(Vec::new());
    let event_ok = match payload.get("hook_event_name") {
        Some(value) if py_truthy(value) => value.as_str() == Some(PRE_TOOL_USE),
        _ => true,
    };
    let tool = payload.get("tool_name").and_then(JValue::as_str).unwrap_or_default();
    let tool_input = tool_input_object(payload);
    let (true, "Bash" | "apply_patch", Some(tool_input)) = (event_ok, tool, tool_input) else { return Ok(empty()) };
    let session = hook_session(payload);
    let root = &ctx.home.root;
    let session_cwd = payload.get("cwd").and_then(JValue::as_str).filter(|cwd| !cwd.is_empty()).map_or_else(|| display(root), str::to_string);
    let session_target = absolute_lexical(ctx, root, &session_cwd)?;
    let mut target = session_target.clone();
    for key in ["workdir", "cwd"] {
        if let Some(value) = tool_input.get(key).and_then(JValue::as_str).filter(|value| !value.is_empty()) {
            target = absolute_lexical(ctx, &session_target, value)?;
            break;
        }
    }
    let passwd = SystemPasswd;
    let site = site("codex", payload, session, &target, !codex_is_subagent(payload), &passwd);
    let judgment = if tool == "apply_patch" {
        judge_tool_input(ctx, &site, tool, &tool_input)?
    } else {
        let Some(command) = tool_input.get("command").and_then(JValue::as_str) else { return Ok(empty()) };
        // Codex 훅 입력에는 셸이 없다 — Windows 는 어느 셸이 돌릴지 몰라 unknown, 그 밖은 bash 문법 셸.
        let shell = if Os::CURRENT == Os::Windows { ShellName::Unknown } else { ShellName::Bash };
        judge_git_check_command(ctx, &site, command, shell, false)?
    };
    let envelope = codex_git_check_envelope(judgment.verdict.as_str(), &judgment.reason);
    if judgment.verdict.as_str() == "warn" && claim_notice(&ctx.home, session, &format!("[git-check/warn] {}", judgment.reason)) == NoticeClaim::Seen {
        return Ok(empty());
    }
    Ok(envelope)
}

// ── OpenCode 기계 입력(`board hook-tool`·`hook-context`) ─────────────────

/// 기계 입력 명령의 결과 — 응답 한 줄 또는 입력 형식 오류 글(종료 코드 2, 판정을 돌리지 않음).
#[derive(Debug, PartialEq, Eq)]
pub enum WireOutcome {
    Line(String),
    Malformed(String),
}

fn wire(error: WireError) -> String {
    error.message().to_string()
}

/// `_read_wire_object` — 표준 입력 바이트를 UTF-8 JSON 객체 하나로 읽고 키 집합·version 을 본다.
pub fn read_wire_object(raw: &[u8], keys: &[&str]) -> Result<JValue, String> {
    let text = std::str::from_utf8(raw).map_err(|error| format!("UTF-8 JSON 이 아님: {}", utf8_error_message(raw, &error)))?;
    let value = loads(text).map_err(|error| format!("UTF-8 JSON 이 아님: {}", error.message))?;
    check_wire_object(&value, keys).map_err(wire)?;
    Ok(value)
}

fn get<'a>(value: &'a JValue, key: &str) -> &'a JValue {
    value.get(key).expect("키 집합을 확인했다")
}

/// 확인한 `context` 칸.
struct ContextInput {
    session: String,
    tokens: u64,
    model: Option<String>,
    main_thread: bool,
    boundary: Option<String>,
}

fn context_input(value: &JValue) -> Result<ContextInput, WireError> {
    let tokens = check_context_input(get(value, "session"), get(value, "tokens"), get(value, "model"), get(value, "main_thread"), get(value, "boundary"))?;
    let text = |key: &str| get(value, key).as_str().map(str::to_string);
    Ok(ContextInput {
        session: text("session").unwrap_or_default(),
        tokens,
        model: text("model"),
        main_thread: get(value, "main_thread") == &JValue::Bool(true),
        boundary: text("boundary"),
    })
}

/// 확인한 `recall` 칸.
struct RecallInput {
    session: String,
    on: RecallOn,
    text: String,
    main_thread: bool,
}

/// 확인한 `hook-tool` 입력.
struct ToolRequest {
    cwd: String,
    tool_name: String,
    tool_input: JValue,
    shell_command: Option<String>,
    shell: ShellName,
    main_thread: bool,
    context: Option<ContextInput>,
    recall: Option<RecallInput>,
}

/// `_hook_tool_request` — 판정 전에 모든 칸을 확인한다(차례와 글은 Python 과 같다).
fn tool_request(value: &JValue) -> Result<ToolRequest, WireError> {
    check_wire_type("cwd", get(value, "cwd"), &[WireKind::Str])?;
    check_wire_type("tool_name", get(value, "tool_name"), &[WireKind::Str])?;
    check_wire_type("shell_command", get(value, "shell_command"), &[WireKind::Str, WireKind::None])?;
    check_wire_type("main_thread", get(value, "main_thread"), &[WireKind::Bool])?;
    let shell = wire_shell(get(value, "shell"))?;
    let shell_command = get(value, "shell_command").as_str().map(str::to_string);
    let tool_input = get(value, "tool_input");
    if let Some(command) = &shell_command {
        check_wire_type("tool_input", tool_input, &[WireKind::Dict])?;
        if tool_input.get("command").and_then(JValue::as_str) != Some(command.as_str()) {
            return Err(WireError::Value("shell_command 가 tool_input.command 와 다르다".into()));
        }
    }
    let context = match get(value, "context") {
        JValue::Null => None,
        context => {
            check_wire_type("context", context, &[WireKind::Dict])?;
            check_key_set(context, &HOOK_TOOL_CONTEXT_KEYS, "context ")?;
            Some(context_input(context)?)
        }
    };
    let recall = match get(value, "recall") {
        JValue::Null => None,
        recall => {
            check_wire_type("recall", recall, &[WireKind::Dict])?;
            check_key_set(recall, &HOOK_RECALL_KEYS, "recall ")?;
            let on = check_recall_input(get(recall, "session"), get(recall, "on"), get(recall, "text"), get(recall, "main_thread"))?;
            let text = |key: &str| get(recall, key).as_str().unwrap_or_default().to_string();
            Some(RecallInput { session: text("session"), on, text: text("text"), main_thread: get(recall, "main_thread") == &JValue::Bool(true) })
        }
    };
    Ok(ToolRequest {
        cwd: get(value, "cwd").as_str().unwrap_or_default().to_string(),
        tool_name: get(value, "tool_name").as_str().unwrap_or_default().to_string(),
        tool_input: tool_input.clone(),
        shell_command,
        shell,
        main_thread: get(value, "main_thread") == &JValue::Bool(true),
        context,
        recall,
    })
}

fn optional_text(value: Option<String>) -> JValue {
    value.map_or(JValue::Null, JValue::Str)
}

fn recall_value(result: &RecallResult) -> JValue {
    let mut pairs = vec![
        ("count".to_string(), JValue::Int(result.count as i128)),
        ("keys".to_string(), JValue::Arr(result.keys.iter().cloned().map(JValue::Str).collect())),
        ("text".to_string(), JValue::Str(result.text.clone())),
    ];
    if let Some(broken) = result.broken {
        pairs.push(("broken".to_string(), JValue::Int(broken as i128)));
    }
    JValue::Obj(pairs)
}

/// 실패를 `*_error` 칸 글로 싣는가(그 밖은 엔진 오류).
fn error_text(error: PmError) -> Result<String, PmError> {
    if !is_os_or_unicode(&error) {
        return Err(error);
    }
    let (kind, detail) = failure_parts(&error);
    Ok(format!("{kind}: {}", model_text_field(&detail)))
}

/// `pm board hook-tool --session S` — 도구 호출 한 번의 git 판정·ctx 판정·원칙 recall 을 6키 한 줄로. git 거부면 ctx·recall 을 돌리지 않는다.
pub fn opencode_hook_tool(ctx: &Ctx, session: &str, raw: &[u8]) -> Result<WireOutcome, PmError> {
    let request = match read_wire_object(raw, &HOOK_TOOL_KEYS).and_then(|value| tool_request(&value).map_err(wire)) {
        Ok(request) => request,
        Err(message) => return Ok(WireOutcome::Malformed(message)),
    };
    let passwd = SystemPasswd;
    let cwd = PathBuf::from(&request.cwd);
    let site = site("opencode", &JValue::Null, session, &cwd, request.main_thread, &passwd);
    let git = match &request.shell_command {
        Some(command) => judge_git_check_command(ctx, &site, command, request.shell, true)?,
        None => judge_tool_input(ctx, &site, &request.tool_name, &request.tool_input)?,
    };
    let (mut context, mut context_error, mut recall, mut recall_error) = (JValue::Null, None, JValue::Null, None);
    if git.verdict.as_str() != "deny" {
        if let Some(input) = &request.context {
            let judged = judge_context(&ctx.home, CtxHarness::Opencode, &input.session, input.tokens, input.model.as_deref(), input.main_thread, input.boundary.as_deref());
            match judged {
                Ok(decision) => context = decision.to_json(),
                Err(error) => context_error = Some(error_text(error)?),
            }
        }
        if let Some(input) = &request.recall {
            match recall_principles(&ctx.home, &input.session, input.on, &input.text, input.main_thread) {
                Ok(result) => recall = result.as_ref().map_or(JValue::Null, recall_value),
                Err(error) => recall_error = Some(error_text(error)?),
            }
        }
    }
    let line = JValue::Obj(vec![
        ("version".into(), JValue::Int(HOOK_WIRE_VERSION)),
        ("git".into(), git.to_json()),
        ("context".into(), context),
        ("context_error".into(), optional_text(context_error)),
        ("recall".into(), recall),
        ("recall_error".into(), optional_text(recall_error)),
    ]);
    Ok(WireOutcome::Line(dumps(&line, JsonLayout::OneLine)))
}

/// `pm board hook-context --harness H --session S` — ctx 관측 하나를 판정해 11키 한 줄로.
pub fn opencode_hook_context(ctx: &Ctx, harness: CtxHarness, session: &str, raw: &[u8]) -> Result<WireOutcome, PmError> {
    let checked = read_wire_object(raw, &HOOK_CONTEXT_KEYS).and_then(|value| {
        let session_value = JValue::Str(session.to_string());
        let tokens = check_context_input(&session_value, get(&value, "tokens"), get(&value, "model"), get(&value, "main_thread"), get(&value, "boundary")).map_err(wire)?;
        Ok((value, tokens))
    });
    let (value, tokens) = match checked {
        Ok(checked) => checked,
        Err(message) => return Ok(WireOutcome::Malformed(message)),
    };
    let model = get(&value, "model").as_str();
    let boundary = get(&value, "boundary").as_str();
    let main_thread = get(&value, "main_thread") == &JValue::Bool(true);
    let decision = judge_context(&ctx.home, harness, session, tokens, model, main_thread, boundary)?;
    Ok(WireOutcome::Line(dumps(&decision.to_json(), JsonLayout::OneLine)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_payload_reasons_follow_python_parse_hook_payload() {
        assert_eq!(parse_hook_payload(b" \n").unwrap_err(), "빈 stdin(payload 없음)");
        assert_eq!(parse_hook_payload(b"{").unwrap_err(), "JSON 오류: Expecting property name enclosed in double quotes: line 1 column 2 (char 1)");
        assert_eq!(parse_hook_payload(b"[]").unwrap_err(), "payload 가 JSON 객체가 아님(list)");
        assert_eq!(parse_hook_payload(b"\xff").unwrap_err(), "UTF-8 오류: 'utf-8' codec can't decode byte 0xff in position 0: invalid start byte");
        assert!(parse_hook_payload(b"{\"a\": 1}").is_ok());
    }

    #[test]
    fn wire_object_errors_follow_python_read_wire_object() {
        assert_eq!(read_wire_object(b"", &HOOK_CONTEXT_KEYS).unwrap_err(), "UTF-8 JSON 이 아님: Expecting value: line 1 column 1 (char 0)");
        assert_eq!(read_wire_object(b"[1]", &HOOK_CONTEXT_KEYS).unwrap_err(), "JSON 객체가 아님: list");
        assert_eq!(
            read_wire_object(b"{\"version\": 1}", &HOOK_CONTEXT_KEYS).unwrap_err(),
            "키 집합이 다름: ['version'] (기대 ['boundary', 'main_thread', 'model', 'tokens', 'version'])"
        );
        let with = |version: &str| format!("{{\"version\": {version}, \"tokens\": 0, \"model\": null, \"main_thread\": true, \"boundary\": null}}");
        assert_eq!(read_wire_object(with("true").as_bytes(), &HOOK_CONTEXT_KEYS).unwrap_err(), "지원하지 않는 version: True");
        assert_eq!(read_wire_object(with("2").as_bytes(), &HOOK_CONTEXT_KEYS).unwrap_err(), "지원하지 않는 version: 2");
        assert!(read_wire_object(with("1.0").as_bytes(), &HOOK_CONTEXT_KEYS).is_ok());
    }

    /// 만드는 쪽(파일 함수의 OS·UTF-8 실패)의 분류 이름이 보이는 경고 갈래로 간다. 다른 분류와 거절은 그 갈래가 아니다.
    #[test]
    fn os_and_utf8_kinds_take_the_visible_warning_branch() {
        let missing = std::env::temp_dir().join(format!("pm-hook-entry-missing-{}", std::process::id())).join("x");
        let os = PmError::Engine(crate::fs::read_text(&missing).unwrap_err().into());
        let utf8 = PmError::Engine(crate::fs::FsError::Decode("x".into()).into());
        assert!(matches!(&os, PmError::Engine(error) if error.kind == "OS 오류"), "{os:?}");
        assert!(matches!(&utf8, PmError::Engine(error) if error.kind == "UTF-8 오류"), "{utf8:?}");
        assert!(is_os_or_unicode(&os) && is_os_or_unicode(&utf8));
        assert!(!is_os_or_unicode(&PmError::Engine(EngineError::new("값 오류", "x"))));
        assert!(!is_os_or_unicode(&PmError::Reject("x".into())));
    }
}
