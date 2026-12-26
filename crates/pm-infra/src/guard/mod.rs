//! 도구 호출 가드 판정. 손 git 과 확인이 필요한 명령, 슬롯과 공용 저장소를 지우는 명령, 역할 세션의 명령과 파일 쓰기, 허용을 지어낸 글을 막는다.
//!
//! 판정은 쓰기 전에 끝난다. 판정 함수가 쓰는 파일은 허용 기록 폴더(소비), 부트스트랩 세션 기록, 고치는 중인 파일의 표시다. 셸 명령의 판정은 git 을
//! 부르지 않는다. 판정에 필요한 기록을 읽지 못하면 `Err` 이고(훅이 막는다) ok·warn 으로 바꾸지 않는다. 읽기만 하는 명령은 기록과 무관하게 통과한다.

mod bootstrap_claim;
mod grant;
mod hand_git;
pub(crate) mod removal;
mod role;
mod shell_reading;
mod slot_owner;

pub use grant::{grant_text, record_git_grants, take_grant, GrantError, GrantUse, NOT_FOUND, NOT_TYPED, TYPE_IN_TERMINAL};
pub use role::{command_refusal, edit_target, editing_refusal, hidden_round_refusal, is_home_doc, is_local, mark_editing, may_edit_doc, place_in, reviewer_notes, write_refusal, EditTarget, Place};
pub(crate) use role::pm_write_refusal;
pub use pm_core::git_policy::{Judgment, Verdict};
pub use pm_core::platform::Os;
pub use pm_core::shell_read::ShellName;
pub use slot_owner::write_tool_path_key;

use crate::ctx::Ctx;
use crate::paths::{display, resolve_lenient};
use crate::user_home::{expanduser_text, Expansion, PasswdLookup};
use crate::pool_store::{read_records, Records};
use crate::worktree_pool::SlotOpError;
use pm_core::exit::{EngineError, PmError};
use pm_core::session_rules::tool_call_refusal;
use pm_core::shell_command::{command_name, ENGINE_COMMAND_NAME};
use pm_core::worktree_records::SessionRow;
use pm_core::git_policy::{
    grant_forgery_in_command, grant_forgery_judgment, guard_stop_reason, has_grant_line, tool_input_strings, GuardCase,
    GRANT_DIR_NAME,
};
use pm_pycompat::pyjson::JValue;
use std::path::{Component, Path, PathBuf};

/// 도구 호출 하나의 자리 — 하네스가 넘긴 값.
pub struct GuardSite<'a> {
    /// 하네스 세션 ID(빈 글이면 세션 없음).
    pub session: &'a str,
    /// 도구 호출의 실행 폴더. 상대 경로면 `ctx.cwd` 기준이고 `~` 는 풀어 읽는다.
    pub cwd: &'a Path,
    /// 주 세션 호출인가(거짓이면 위임받은 에이전트).
    pub main_thread: bool,
    /// 하네스 이름(`claude`, `codex`, `opencode`).
    pub harness: &'a str,
    /// 훅 입력의 권한 방식. 주지 않는 하네스면 None.
    pub permission: Option<&'a str>,
    /// 셸 낱말을 읽는 OS 꼴 — Git Bash 드라이브 꼴(`/c/…`), 명령 이름의 경로 구분자(Python `_probe_os_name`).
    pub os: Os,
    /// `~user` 풀이(passwd).
    pub passwd: &'a dyn PasswdLookup,
}

/// 판정 한 번의 바탕 — 실행 맥락, 자리, 실행 폴더(풀어 쓴 절대 경로와 그 실경로).
pub(crate) struct Guard<'g> {
    pub(crate) ctx: &'g Ctx<'g>,
    pub(crate) site: &'g GuardSite<'g>,
    /// `Path(cwd).expanduser()` 를 절대 경로로(링크는 풀지 않는다). 쓰기 도구 대상의 바탕.
    pub(crate) expanded_cwd: PathBuf,
    /// `Path(cwd).expanduser().resolve()`. 셸 판독의 첫 실행 위치와 허용 기록의 폴더.
    pub(crate) directory: PathBuf,
}

impl<'g> Guard<'g> {
    pub(crate) fn new(ctx: &'g Ctx<'g>, site: &'g GuardSite<'g>) -> Result<Guard<'g>, EngineError> {
        let expanded_cwd = absolute_text(ctx, site, &display_text(site.cwd))?;
        let directory = resolve_lenient(&expanded_cwd)?;
        Ok(Guard { ctx, site, expanded_cwd, directory })
    }
}

/// 경로 글.
pub(crate) fn display_text(path: &Path) -> String {
    display(path)
}

/// `Path(text).expanduser()` 의 글 — 첫 마디의 `~`·`~user` 를 이 OS 의 규칙으로 푼다. 홈을 정하지 못하면(없는 사용자) 글
/// 그대로 둔다(bash 와 같은 뜻, Python 판은 RuntimeError 로 막았다, D4). passwd 조회 실패는 엔진 오류다.
pub(crate) fn expand_user(ctx: &Ctx, site: &GuardSite, text: &str) -> Result<String, EngineError> {
    if !text.starts_with('~') {
        return Ok(text.to_string());
    }
    Ok(match expanduser_text(Os::CURRENT, ctx.env, site.passwd, text)? {
        Expansion::Path(path) => path,
        Expansion::NoHome => text.to_string(),
    })
}

/// `~` 를 푼 절대 경로(상대 경로는 `ctx.cwd` 기준, 링크는 풀지 않는다).
pub(crate) fn absolute_text(ctx: &Ctx, site: &GuardSite, text: &str) -> Result<PathBuf, EngineError> {
    let path = PathBuf::from(expand_user(ctx, site, text)?);
    Ok(if path.is_absolute() { path } else { ctx.cwd.join(path) })
}

/// Python `PurePath` 의 글 정리(겹친 구분자·가운데 `.` 마디·끝 구분자를 뗀다). 링크와 `..` 는 그대로 둔다.
pub(crate) fn pure_path(path: &Path) -> PathBuf {
    path.components().filter(|part| !matches!(part, Component::CurDir)).collect()
}

/// 경로가 있는가(링크를 따라간다). 없음·중간이 폴더 아님만 거짓이고 그 밖의 OS 오류는 엔진 오류다(Python `exists` 는 거짓, D3).
pub(crate) fn exists(path: &Path) -> Result<bool, EngineError> {
    Ok(crate::fs::exists(path)?)
}

/// 막을 것이 없는 판정.
pub(crate) fn passes() -> Judgment {
    Judgment { verdict: Verdict::Ok, case: None, reason: String::new() }
}

/// 막지 않고 알리는 판정.
pub(crate) fn warns(reason: String) -> Judgment {
    Judgment { verdict: Verdict::Warn, case: None, reason }
}

/// 셸 명령의 판정. 거절은 모두 모아 한 글로 내고, 거절이 있으면 알림은 내지 않는다. 사용자가 1회 허용한 손 git 은 허용 기록을 쓰고 지나간다. 거절이
/// 없으면 부트스트랩 호출의 세션 기록을 남긴다.
pub fn judge_git_check_command(ctx: &Ctx, site: &GuardSite, command: &str, shell: ShellName) -> Result<Judgment, EngineError> {
    let guard = Guard::new(ctx, site)?;
    let parsed = guard.git_invocations_from_shell(command, shell)?;
    // 역할과 등록을 가리지 않고, 1회 허용으로도 풀리지 않는다.
    let pm = parsed.runs.iter().filter(|run| command_name(&run[0], site.os) == ENGINE_COMMAND_NAME);
    if let Some(reason) = pm.clone().find_map(|run| tool_call_refusal(&run[1..])) {
        return Ok(role::role_denial(reason));
    }
    let calls_pm = parsed.engine_invocations.iter().any(|call| call.target_repo_certain);
    let caller = match guard.caller_row() {
        // `pm` 을 부르지 않는 명령까지 막으면 깨진 기록을 볼 길이 없다. 기록이 필요한 판정은 아래에서 저마다 엔진 오류를 낸다.
        Err(_) if !calls_pm => None,
        read => read?,
    };
    let row = caller.as_ref();
    if let Some(row) = row.filter(|row| !row.is_pm()) {
        if let Some(refused) = guard.role_command_denial(row, &parsed, command)? {
            return Ok(refused);
        }
    }
    let mut found: Vec<Judgment> = Vec::new();
    for call in &parsed.invocations {
        found.extend(guard.judge_hand_git(call, row)?);
    }
    found.extend(guard.judge_asks(&parsed.runs, row)?);
    for call in &parsed.removal_invocations {
        found.extend(guard.judge_file_removal(&call.cwd, &call.argv, call.target_repo_certain)?);
    }
    found.extend(grant_forgery_in_command(command));
    if !site.main_thread {
        found.extend(guard.delegated_bootstrap_denials(&parsed));
    }
    let (denies, notices): (Vec<Judgment>, Vec<Judgment>) = found.into_iter().partition(|item| item.verdict == Verdict::Deny);
    let result = match notices.into_iter().next() {
        _ if !denies.is_empty() => guard.finish_judgment(denies, command, row),
        Some(notice) => notice,
        None => passes(),
    };
    if result.verdict != Verdict::Deny {
        guard.record_bootstrap_session_claims(&parsed)?;
    }
    Ok(result)
}

/// `judge_tool_input` — 셸이 아닌 도구(파일 쓰기·편집·위임 등) 입력 판정. 어느 글에든 허용 기록 폴더 이름이나 줄 머리 허용
/// 표시가 있으면 허용 위조 거부다. 등록한 역할 세션이면 대상마다 역할 판정을, 그 밖은 슬롯 주인 판정을 한다. 등록한 세션의 슬롯 파일은
/// 다른 세션이 고치는 중이 아닐 때만 지나고, 모두 지나면 한 번에 표시한다. PM 과 등록하지 않은 세션은 열린 할 일이 없으면 경고다.
pub fn judge_tool_input(ctx: &Ctx, site: &GuardSite, tool_name: &str, tool_input: &JValue) -> Result<Judgment, EngineError> {
    if let Some(forged) = forged_tool_input(tool_input) {
        return Ok(forged);
    }
    judge_clean_tool_input(ctx, site, tool_name, tool_input)
}

/// 도구 입력의 글에서 찾은 허용 위조.
pub fn forged_tool_input(tool_input: &JValue) -> Option<Judgment> {
    for text in tool_input_strings(tool_input) {
        if text.replace('\\', "/").contains(GRANT_DIR_NAME) || has_grant_line(&text) {
            let found = grant_forgery_judgment(format!(
                "도구 입력에 허용 기록 폴더(`{GRANT_DIR_NAME}`) 또는 줄 머리 허용 표시(`git 허용:`)가 있음"
            ));
            let reason = guard_stop_reason(&[GuardCase::GrantForgery], &found.reason, &[]);
            return Some(Judgment { reason, ..found });
        }
    }
    None
}

fn judge_clean_tool_input(ctx: &Ctx, site: &GuardSite, tool_name: &str, tool_input: &JValue) -> Result<Judgment, EngineError> {
    let guard = Guard::new(ctx, site)?;
    let targets = if matches!(tool_input, JValue::Obj(_)) { guard.write_tool_targets(tool_name, tool_input)? } else { Vec::new() };
    if targets.is_empty() {
        return Ok(passes());
    }
    let records = read_records(&ctx.home)?;
    let row = records.by_session(site.session);
    if let Some(role) = row.filter(|row| !row.is_pm()) {
        return guard.role_write_judgment(&records, role, &targets);
    }
    let mut denies = Vec::new();
    for target in &targets {
        if let Some(found) = guard.slot_write_judgment(target)?.filter(|found| found.verdict == Verdict::Deny) {
            denies.push(found);
        }
    }
    if !denies.is_empty() {
        let cases: Vec<GuardCase> = denies.iter().filter_map(|item| item.case).map(|case| case.for_thread(site.main_thread)).collect();
        let detail = denies.iter().map(|item| item.reason.as_str()).collect::<Vec<_>>().join(" | ");
        return Ok(Judgment {
            verdict: Verdict::Deny,
            case: None,
            reason: guard_stop_reason(&cases, &detail, &[]),
        });
    }
    if let Some(row) = row {
        let mut refused = Vec::new();
        for target in &targets {
            refused.extend(role::pm_write_refusal(&ctx.home, &role::place_of(&guard, target)?, &row.task)?);
        }
        if !refused.is_empty() {
            refused.dedup();
            return Ok(role::role_denial(refused.join("\n")));
        }
    }
    if let Some(refused) = match row {
        Some(row) => guard.mark_or_refuse(&records, row, &targets)?,
        None => None,
    } {
        return Ok(refused);
    }
    Ok(guard.no_open_todo_judgment()?.unwrap_or_else(|| passes()))
}

/// 슬롯 작업 오류를 엔진 오류로(훅은 판정하지 못한 것으로 막는다).
pub(crate) fn slot_op_engine(error: SlotOpError) -> EngineError {
    match error {
        SlotOpError::Pm(PmError::Engine(error)) => error,
        SlotOpError::Pm(PmError::Reject(text)) => EngineError::new("실행 오류", text),
        SlotOpError::Refused(refusal) => EngineError::new(refusal.type_name(), refusal.to_string()),
    }
}

impl Guard<'_> {
    /// 이 도구를 부른 등록된 세션의 행. 세션 번호가 없으면 기록을 읽지 않는다.
    fn caller_row(&self) -> Result<Option<SessionRow>, EngineError> {
        if self.site.session.is_empty() {
            return Ok(None);
        }
        Ok(read_records(&self.ctx.home)?.by_session(self.site.session).cloned())
    }

    /// 역할 세션의 쓰기 — 대상마다 자리 판정과 슬롯 주인 판정. 막힌 것이 있으면 글을 모아 거절하고 아무것도 표시하지 않는다.
    fn role_write_judgment(&self, records: &Records, row: &SessionRow, targets: &[PathBuf]) -> Result<Judgment, EngineError> {
        let mut refused = Vec::new();
        for target in targets {
            match write_refusal(&self.ctx.home, records, row, &role::place_of(self, target)?)? {
                Some(text) if targets.len() > 1 => refused.push(format!("{}: {text}", display(target))),
                Some(text) => refused.push(text),
                None => refused.extend(self.slot_write_judgment(target)?.filter(|found| found.verdict == Verdict::Deny).map(|found| found.reason)),
            }
        }
        if !refused.is_empty() {
            return Ok(role::role_denial(refused.join("\n")));
        }
        let marked = self.mark_or_refuse(records, row, targets)?;
        Ok(marked.unwrap_or_else(|| passes()))
    }

    /// 다른 세션이 고치는 중이면 거절, 아니면 슬롯 파일과 PM 홈 문서에 이 세션의 표시를 한 번에 적는다. PM 이면 PM 홈의 파일 모두다.
    fn mark_or_refuse(&self, records: &Records, row: &SessionRow, targets: &[PathBuf]) -> Result<Option<Judgment>, EngineError> {
        let (mut marks, mut refused) = (Vec::new(), Vec::new());
        for target in targets {
            let (slot, key) = match role::place_of(self, target)? {
                Place::Slot { slot, key } => (Some(slot), key),
                Place::Home(rel) if is_home_doc(&self.ctx.home, &rel) || (row.is_pm() && !role::is_local(&self.ctx.home, &rel)) => (None, rel),
                _ => continue,
            };
            match edit_target(self.ctx, records, row, slot.as_deref(), &key)? {
                Ok(mark) => marks.push(mark),
                Err(text) => refused.push(text),
            }
        }
        if refused.is_empty() && !marks.is_empty() {
            match mark_editing(&self.ctx.home, row.id, &marks) {
                Ok(Ok(())) => {}
                Ok(Err((key, holder))) => refused.push(editing_refusal(&read_records(&self.ctx.home)?, row, &key, holder)),
                Err(PmError::Engine(error)) => return Err(error),
                Err(PmError::Reject(text)) => return Err(EngineError::new("실행 오류", text)),
            }
        }
        Ok((!refused.is_empty()).then(|| role::role_denial(refused.join("\n"))))
    }
}
