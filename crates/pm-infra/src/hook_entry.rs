//! 하네스 훅 진입의 몸통 (Python 어댑터 훅의 판정 연결).
//!
//! 판정은 R7-02(`guard`)·R7-03(`delegate_channel_hook`)·R7-04(`ctx_hooks`·`checkpoint`·`session_snapshot`)의 공개 함수에 맡긴다. 여기서는
//! 하네스 입력에서 판정 입력을 고르고, 판정 결과를 응답 값(`pm_core::hook_rules`)으로 옮긴다. 출력기에 쓰지 않는다 — 실패 경계와
//! 쓰기는 명령 층(`pm-cli` 의 `hook.rs`)이 진입마다 정한다. 판정을 얻지 못하면 `Err` 이고 다른 값으로 바꾸지 않는다. 보이는 경고로
//! 남기는 실패는 원칙 recall 의 판독 실패(Q-08)다. OpenCode 의 몸통은 `hook_opencode` 다.

use crate::checkpoint::{append_checkpoint, CheckpointOutcome, CheckpointRequest};
use crate::compaction_store::{new_implicit_boundary_id, CompactionPhase};
use crate::ctx::Ctx;
use crate::ctx_hooks::{claim_notice, context_status, judge_context, recall_principles, reset_principles, CtxDecision, NoticeClaim};
use crate::delegate_channel_hook::{claude_delegate_hook, codex_pretooluse, codex_subagent_start, read_hook_object};
use crate::fs::utf8_error_message;
use crate::guard::{hidden_round_refusal, judge_git_check_command, judge_tool_input, record_git_grants, GrantError, GuardSite, Judgment, ShellName};
use crate::hook_readers::{claude_transcript_reading, codex_rollout_tokens, statusline_tokens, TranscriptReading};
use crate::paths::display;
use crate::pool_store::read_records;
use crate::session_notes::{leave, take, Note};
use crate::session_snapshot::recovery_text;
use crate::session_store::write_seen;
use crate::session_wake::{wait_for_mail, WaitEnd, WaitFor, WaitTiming};
use crate::user_home::{expanduser_text, Expansion, SystemPasswd};
use pm_core::ctx_recovery::{build_ctx_guard_guidance, CheckpointTrigger, CtxHarness, GuidanceLevel};
use pm_core::exit::{EngineError, PmError};
use pm_core::hook_rules::{
    additional_context_envelope, claude_advisory_text, claude_combine_outputs, claude_compaction_failure, claude_grant_notice, claude_grant_refusal,
    claude_is_subagent, claude_merge_additional_context, claude_pre_tool_use_output, claude_recall_signal, claude_warn_output,
    codex_ctx_warn_envelope, codex_git_check_envelope, codex_is_subagent, codex_recall_signal, hook_event, hook_session, model_text_field,
    recall_failure_text, recovery_failure_text, role_grant_text, statusline_line, statusline_unavailable, statusline_with_notice, system_message_envelope,
    tool_input_object, CodexFeature, FeatureKind, DENY, PRE_TOOL_USE, USER_PROMPT_SUBMIT,
};
use pm_core::platform::Os;
use pm_core::principle_rules::RecallOn;
use pm_core::reviewer_budget::python_type_name;
use pm_core::session_rules::{unread_line, wake_line};
use pm_pycompat::pyfmt::py_splitlines;
use pm_pycompat::pyjson::{loads, py_truthy, JValue, JsonErrorKind};
use regex::Regex;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

/// 사용자 1회 허용 표시 — 사용자 프롬프트 훅이 허용 기록으로 갈지 고르는 데만 쓴다(Python `GIT_GRANT_MARKER`).
pub(crate) static GRANT_MARKER: LazyLock<Regex> = LazyLock::new(|| Regex::new("git[ \t]+허용[ \t]*:").expect("상수 정규식"));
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

pub(crate) fn is_os_or_unicode(error: &PmError) -> bool {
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
pub(crate) fn cwd_or_root(ctx: &Ctx, payload: &JValue) -> String {
    payload.get("cwd").and_then(JValue::as_str).filter(|cwd| !cwd.is_empty()).map_or_else(|| display(&ctx.home.root), str::to_string)
}

pub(crate) fn site<'a>(harness: &'a str, payload: &'a JValue, session: &'a str, cwd: &'a Path, main_thread: bool, passwd: &'a SystemPasswd) -> GuardSite<'a> {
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
        return Ok(Some(pm_core::hook_rules::with_system_message(None, &role_grant_text(&role.task, &role.name))));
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

/// 판정을 내지 않은 리뷰 세션이 구현 라운드를 열려는 호출의 거절 글.
pub(crate) fn refused_reading(ctx: &Ctx, session: &str, payload: &JValue) -> Result<Option<String>, PmError> {
    let records = read_records(&ctx.home).map_err(EngineError::from)?;
    match (records.by_session(session), tool_input_object(payload)) {
        (Some(row), Some(tool_input)) => hidden_round_refusal(ctx, row, &tool_input),
        _ => Ok(None),
    }
}

/// `pm hook claude ctx` — 주 스레드의 PreToolUse·UserPromptSubmit 만 판정한다. 압축 경계 처리, 구간 안내, 원칙 recall 을 합친다(모두
/// 막지 않음). 막는 것은 하나다. 판정을 내지 않은 리뷰가 구현 라운드를 여는 호출은 서브에이전트의 것도 막는다. 읽기 도구까지 받는 훅이 이것뿐이다.
pub fn claude_ctx(ctx: &Ctx, payload: &JValue) -> Result<ClaudeCtxOutcome, PmError> {
    if hook_event(payload) == Some(PRE_TOOL_USE) {
        if let Some(refused) = refused_reading(ctx, hook_session(payload), payload)? {
            return Ok(ClaudeCtxOutcome { output: claude_pre_tool_use_output(DENY, &refused), stderr: Vec::new() });
        }
    }
    let event = match hook_event(payload) {
        Some(event @ (PRE_TOOL_USE | USER_PROMPT_SUBMIT)) if !claude_is_subagent(payload) => event,
        _ => return Ok(ClaudeCtxOutcome::default()),
    };
    let session = hook_session(payload);
    let reading = match payload.get("transcript_path").and_then(JValue::as_str).filter(|path| !path.is_empty()) {
        Some(path) => claude_transcript_reading(Path::new(path))?,
        None => TranscriptReading { tokens: 0, model: None, boundary: None },
    };
    let decision = judge_context(&ctx.home, CtxHarness::Claude, session, token_count(reading.tokens)?, reading.model.as_deref(), reading.boundary.as_deref())?;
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
    } else if decision.compaction_new {
        output = Some(claude_merge_additional_context(output, event, &recovery_or_reason(ctx, session)));
    }
    let recall = recall_text(ctx, session, claude_recall_signal(payload))?;
    if !recall.is_empty() {
        output = Some(claude_merge_additional_context(output, event, &recall));
    }
    if let Some(row) = row {
        let permission = payload.get("permission_mode").and_then(JValue::as_str).filter(|mode| !mode.is_empty());
        write_seen(&ctx.home, session, decision.status.used_pct, reading.model.as_deref(), permission)?;
        if let Some(line) = unread_line(row) {
            output = Some(claude_merge_additional_context(output, event, line));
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
    Ok(match recovery_text(ctx, session) {
        Ok(text) => claude_warn_output(Some(event), &text).expect("이벤트는 PreToolUse·UserPromptSubmit 이다"),
        Err(error) => failure(&error),
    })
}

/// 맞는 원칙 글(없으면 빈 글). 판독·기록의 OS·UTF-8 실패는 보이는 경고 글이다(Q-08).
pub(crate) fn recall_text(ctx: &Ctx, session: &str, signal: Option<(RecallOn, String)>) -> Result<String, PmError> {
    let Some((on, text)) = signal else { return Ok(String::new()) };
    match recall_principles(&ctx.home, session, on, &text) {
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
    // 찬 정도의 안내와 압축 기록은 PM 의 것이다. 역할 세션은 그 기록을 이어받지 않는다.
    let for_pm = matches!(feature.kind, FeatureKind::CtxWarn | FeatureKind::CheckpointPre | FeatureKind::CheckpointPost | FeatureKind::CompactionGuidance);
    if for_pm && read_records(&ctx.home).map_err(EngineError::from)?.by_session(session).is_some_and(|row| !row.is_pm()) {
        return Ok(empty());
    }
    match feature.kind {
        FeatureKind::DelegateChannel => Ok(codex_pretooluse(&ctx.home, payload, ctx.env, ctx.clock)?),
        FeatureKind::CtxWarn => codex_ctx_warn(ctx, payload),
        FeatureKind::PrincipleRecall => {
            let Some((on, text)) = codex_recall_signal(payload).filter(|_| !codex_is_subagent(payload)) else { return Ok(empty()) };
            Ok(match recall_principles(&ctx.home, session, on, &text)? {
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
        // 이 이벤트의 글은 모델에 닿지 않는다. 다음 도구 호출 전의 `session-note` 가 넣는다.
        FeatureKind::CompactionSnapshot => {
            leave(&ctx.home, session, &Note::Compacted)?;
            Ok(empty())
        }
        FeatureKind::SessionNote => codex_session_note(ctx, payload),
        FeatureKind::SessionSeen => codex_session_seen(ctx, payload),
        FeatureKind::GitCheck => codex_git_check(ctx, payload),
    }
}

/// 다음 요청에 넣을 글 — 압축했으면 그 안내, 담아 둔 글, 읽지 않은 메시지의 줄. 서브에이전트의 호출은 꺼내지도 지우지도 않는다.
fn codex_session_note(ctx: &Ctx, payload: &JValue) -> Result<JValue, PmError> {
    if codex_is_subagent(payload) {
        return Ok(JValue::Obj(Vec::new()));
    }
    let session = hook_session(payload);
    let taken = take(&ctx.home, session)?;
    let mut texts = Vec::new();
    if taken.compacted {
        texts.push(recovery_or_reason(ctx, session));
    }
    texts.extend(taken.texts);
    let records = read_records(&ctx.home).map_err(EngineError::from)?;
    texts.extend(records.by_session(session).and_then(unread_line).map(str::to_string));
    Ok(if texts.is_empty() { JValue::Obj(Vec::new()) } else { additional_context_envelope(PRE_TOOL_USE, &texts.join("\n")) })
}

/// 등록한 세션의 마지막 움직임 — 대화가 찬 정도, 모델, 권한 방식.
fn codex_session_seen(ctx: &Ctx, payload: &JValue) -> Result<JValue, PmError> {
    let empty = JValue::Obj(Vec::new());
    let session = hook_session(payload);
    if codex_is_subagent(payload) || read_records(&ctx.home).map_err(EngineError::from)?.by_session(session).is_none() {
        return Ok(empty);
    }
    let text = |key: &str| payload.get(key).and_then(JValue::as_str).filter(|text| !text.is_empty());
    let tokens = text("transcript_path").map(codex_rollout_tokens).transpose()?.unwrap_or(0);
    let status = context_status(&ctx.home, CtxHarness::Codex, token_count(tokens)?, text("model"))?;
    write_seen(&ctx.home, session, status.used_pct, text("model"), text("permission_mode"))?;
    Ok(empty)
}

/// 압축 뒤의 안내. 만들지 못하면 까닭과 다시 볼 명령이다. 모든 하네스가 함께 쓰고, 도구 호출을 막지 않는다.
pub(crate) fn recovery_or_reason(ctx: &Ctx, session: &str) -> String {
    recovery_text(ctx, session).unwrap_or_else(|error| recovery_failure_text(&failure_parts(&error).1))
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
    let decision = judge_context(&ctx.home, CtxHarness::Codex, hook_session(payload), token_count(tokens)?, model, None)?;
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
pub(crate) fn absolute_lexical(ctx: &Ctx, base: &Path, text: &str) -> Result<PathBuf, EngineError> {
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
        if let Some(refused) = refused_reading(ctx, session, payload)? {
            return Ok(codex_git_check_envelope(DENY, &refused));
        }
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
