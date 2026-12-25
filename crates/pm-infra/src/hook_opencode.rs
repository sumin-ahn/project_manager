//! OpenCode 훅의 몸통 — 도구 호출 전, 모델 호출 전, 사용자 글을 넣기 전, 단계 끝과 압축 끝 (ADR-0116).
//!
//! 플러그인(`.opencode/lib/pm-hook.cjs`)은 훅의 값을 그대로 넘기고 돌려준 글을 던지거나 넣기만 한다. 입력의 `session_id` 는 부른 세션,
//! `root_id` 는 부모를 끝까지 따라 올라간 세션, `cwd` 는 세션 폴더다. 둘이 같으면 최상위 대화다. 도구 판정에는 `root_id` 를, 담아 둔 글과
//! 마지막 움직임에는 `session_id` 를 쓴다. 판정을 얻지 못하면 `Err` 이고 플러그인이 도구 호출과 입력을 막는다.

use crate::compaction_store::reset_ctx_cycle;
use crate::ctx::Ctx;
use crate::ctx_hooks::{claim_notice, context_status, judge_context, reset_principles, NoticeClaim};
use crate::guard::{judge_git_check_command, judge_tool_input, record_git_grants, GrantError, ShellName};
use crate::hook_entry::{absolute_lexical, failure_parts, recall_text, recovery_or_reason, refused_reading, site, GRANT_MARKER};
use crate::pool_store::read_records;
use crate::session_notes::{leave, take, Note};
use crate::session_store::{read_seen, write_seen, Seen};
use crate::user_home::SystemPasswd;
use pm_core::ctx_recovery::CtxHarness;
use pm_core::exit::{EngineError, PmError};
use pm_core::hook_rules::{
    ctx_budget_line, grant_notice_text, grant_refusal_text, model_text_field, opencode_recall_signal, opencode_step_tokens,
    role_grant_text, tool_input_object, OPENCODE_CONTEXT, OPENCODE_EVENT, OPENCODE_HOOK_NAMES, OPENCODE_PROMPT, OPENCODE_TOOL,
};
use pm_core::platform::Os;
use pm_core::principle_rules::RecallOn;
use pm_core::worktree_records::SessionRow;
use pm_pycompat::pyjson::JValue;
use std::path::{Path, PathBuf};

const HARNESS: &str = "opencode";
const STEP_ENDED: &str = "session.step.ended";
const COMPACTION_ENDED: &str = "session.compaction.ended";

/// 훅 하나의 자리.
struct Call<'c> {
    ctx: &'c Ctx<'c>,
    payload: &'c JValue,
    session: &'c str,
    root: &'c str,
    cwd: PathBuf,
}

fn bad_input(reason: impl std::fmt::Display) -> PmError {
    EngineError::new("훅 입력", reason.to_string()).into()
}

/// 비지 않은 글 칸.
fn required<'p>(payload: &'p JValue, key: &str) -> Result<&'p str, PmError> {
    payload.get(key).and_then(JValue::as_str).filter(|text| !text.is_empty()).ok_or_else(|| bad_input(format!("{key} 칸이 비지 않은 글이 아니다")))
}

/// `pm hook opencode <이름>`. 돌려준 글은 `tool` 과 `prompt` 에서는 거절, `context` 에서는 시스템 글, `event` 에서는 대화에 남길 글이다. None 이면
/// 낼 것이 없다. `pin_warning` 은 `tool` 이 담아 둘 판 어긋남 경고다.
pub fn opencode_hook(ctx: &Ctx, name: &str, payload: &JValue, pin_warning: Option<String>) -> Result<Option<String>, PmError> {
    let cwd = PathBuf::from(required(payload, "cwd")?);
    if !cwd.is_absolute() {
        return Err(bad_input(format!("cwd 가 절대 경로가 아니다: {}", cwd.display())));
    }
    let call = Call { ctx, payload, session: required(payload, "session_id")?, root: required(payload, "root_id")?, cwd };
    match name {
        OPENCODE_TOOL => call.tool(pin_warning),
        OPENCODE_CONTEXT => call.context(),
        OPENCODE_PROMPT => call.prompt(),
        OPENCODE_EVENT => call.event(),
        other => Err(PmError::Reject(format!("[중단] 모르는 OpenCode 훅 이름: {other:?} ({})", OPENCODE_HOOK_NAMES.join("·")))),
    }
}

impl Call<'_> {
    fn top_level(&self) -> bool {
        self.session == self.root
    }

    fn leave_text(&self, text: String) -> Result<(), PmError> {
        if text.is_empty() {
            return Ok(());
        }
        Ok(leave(&self.ctx.home, self.session, &Note::Text(text))?)
    }

    /// 마지막 움직임의 값을 바꿔 다시 쓴다. 모델을 아는 훅과 토큰을 아는 훅이 달라 나머지 칸은 그대로 둔다.
    fn touch(&self, change: impl FnOnce(&mut Seen)) -> Result<(), PmError> {
        let home = &self.ctx.home;
        let mut seen = read_seen(home, self.session)?.unwrap_or(Seen { pct: None, model: None, permission: None, at: std::time::SystemTime::now() });
        change(&mut seen);
        Ok(write_seen(home, self.session, seen.pct, seen.model.as_deref(), seen.permission.as_deref())?)
    }

    /// 이 세션이 역할로 등록됐으면 그 행.
    fn role_row(&self) -> Result<Option<SessionRow>, PmError> {
        let records = read_records(&self.ctx.home).map_err(EngineError::from)?;
        Ok(records.by_session(self.session).filter(|row| !row.is_pm()).cloned())
    }

    /// 도구 호출의 판정. 거부면 그 글이고, 경고와 원칙 글은 담아 둔다.
    fn tool(&self, pin_warning: Option<String>) -> Result<Option<String>, PmError> {
        // 막힌 호출에서도 남긴다. 한 세션에 한 번만 온다.
        self.leave_text(pin_warning.unwrap_or_default())?;
        let tool = required(self.payload, "tool_name")?.to_lowercase();
        let input = tool_input_object(self.payload).ok_or_else(|| bad_input("tool_input 칸이 객체가 아니다"))?;
        let folder = match input.get("workdir").and_then(JValue::as_str).filter(|folder| !folder.is_empty()) {
            Some(folder) => absolute_lexical(self.ctx, &self.cwd, folder)?,
            None => self.cwd.clone(),
        };
        if let Some(refused) = refused_reading(self.ctx, self.root, self.payload)? {
            return Ok(Some(format!("[git-check/deny] {refused}")));
        }
        let passwd = SystemPasswd;
        let site = site(HARNESS, self.payload, self.root, &folder, self.top_level(), &passwd);
        let command = input.get("command").and_then(JValue::as_str).filter(|_| tool == "shell");
        let judgment = match command {
            // Windows 에서는 OpenCode 가 PowerShell, cmd, Git Bash 중 무엇을 고를지 훅이 알려 주지 않는다.
            Some(command) => {
                let shell = if Os::CURRENT == Os::Windows { ShellName::Unknown } else { ShellName::Bash };
                judge_git_check_command(self.ctx, &site, command, shell, true)?
            }
            None => judge_tool_input(self.ctx, &site, &tool, &input)?,
        };
        match judgment.verdict.as_str() {
            "deny" => return Ok(Some(format!("[git-check/deny] {}", judgment.reason))),
            "warn" => self.leave_text(format!("[git-check/warn] {}", judgment.reason))?,
            _ => {}
        }
        if self.top_level() {
            self.leave_text(recall_text(self.ctx, self.session, opencode_recall_signal(&tool, &input))?)?;
            self.touch(|_| {})?;
        }
        Ok(None)
    }

    /// 다음 모델 호출에 넣을 글. 하네스가 깨우는 글을 도구 사이에 읽으므로 읽지 않은 메시지의 알림은 넣지 않는다.
    fn context(&self) -> Result<Option<String>, PmError> {
        if self.top_level() {
            let part = |key: &str| self.payload.get("model").and_then(|model| model.get(key)).and_then(JValue::as_str);
            let model = part("providerID").zip(part("id")).map(|(provider, id)| format!("{provider}/{id}"));
            self.touch(|seen| seen.model = model)?;
        }
        let texts = take(&self.ctx.home, self.session)?.texts;
        Ok((!texts.is_empty()).then(|| texts.join("\n")))
    }

    /// 사용자 글의 허용 줄과 원칙. 형식이 틀린 허용 줄이면 그 입력을 막는 글이다.
    fn prompt(&self) -> Result<Option<String>, PmError> {
        let prompt = self.payload.get("prompt").and_then(JValue::as_str).ok_or_else(|| bad_input("prompt 칸이 글이 아니다"))?;
        if !self.top_level() || prompt.is_empty() {
            return Ok(None);
        }
        if GRANT_MARKER.is_match(prompt) {
            if let Some(role) = self.role_row()? {
                self.leave_text(role_grant_text(&role.task, &role.name))?;
            } else {
                let passwd = SystemPasswd;
                let site = site(HARNESS, self.payload, self.session, &self.cwd, true, &passwd);
                match record_git_grants(self.ctx, &site, prompt, None) {
                    Ok(granted) if granted.is_empty() => {}
                    Ok(granted) => self.leave_text(grant_notice_text(&crate::paths::display(Path::new(&self.cwd)), &granted))?,
                    Err(GrantError::Rejected(refusal)) => return Ok(Some(grant_refusal_text(&refusal))),
                    Err(GrantError::Engine(error)) => return Err(error.into()),
                }
            }
        }
        self.leave_text(recall_text(self.ctx, self.session, Some((RecallOn::Prompt, prompt.to_string())))?)?;
        Ok(None)
    }

    fn event(&self) -> Result<Option<String>, PmError> {
        let kind = required(self.payload, "type")?;
        if ![STEP_ENDED, COMPACTION_ENDED].contains(&kind) {
            return Err(bad_input(format!("모르는 이벤트 {kind:?}")));
        }
        if !self.top_level() {
            return Ok(None);
        }
        if kind == COMPACTION_ENDED {
            return self.compacted().map(Some);
        }
        if let Err(error) = self.step_ended() {
            let (kind, detail) = failure_parts(&error);
            self.leave_text(format!("[ctx-guard] 판정 실패({kind}: {})", model_text_field(&detail)))?;
        }
        Ok(None)
    }

    /// 단계 끝의 토큰으로 대화가 찬 정도를 정한다. 역할 세션은 값만 적고 안내를 받지 않는다.
    fn step_ended(&self) -> Result<(), PmError> {
        let home = &self.ctx.home;
        let tokens = opencode_step_tokens(self.payload.get("tokens").unwrap_or(&JValue::Null)).map_err(bad_input)?;
        let model = read_seen(home, self.session)?.and_then(|seen| seen.model);
        let status = if self.role_row()?.is_some() {
            context_status(home, CtxHarness::Opencode, tokens, model.as_deref())?
        } else {
            let decision = judge_context(home, CtxHarness::Opencode, self.session, tokens, model.as_deref(), None)?;
            if let Some(notice) = decision.status.notice.as_deref().map(|notice| ctx_budget_line(Some(notice))) {
                if claim_notice(home, self.session, &notice) != NoticeClaim::Seen {
                    self.leave_text(notice)?;
                }
            }
            if let Some(guidance) = decision.guidance {
                leave(home, self.session, &Note::Guidance(guidance))?;
            }
            decision.status
        };
        self.touch(|seen| seen.pct = status.used_pct)
    }

    /// 압축이 끝났다. 구간 안내와 원칙을 다시 켜고, 압축 앞의 구간 안내를 버리게 하고, 대화에 남길 글을 만든다. 기록(log)은 남기지 않는다.
    fn compacted(&self) -> Result<String, PmError> {
        let home = &self.ctx.home;
        reset_ctx_cycle(home, self.session)?;
        reset_principles(home, self.session)?;
        self.touch(|seen| seen.pct = None)?;
        leave(home, self.session, &Note::Compacted)?;
        Ok(recovery_or_reason(self.ctx, self.session))
    }
}
