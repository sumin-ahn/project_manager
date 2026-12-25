//! 도구 호출 가드 판정 (Python `cli/hooks.py` 의 `judge_git_check_command`·`judge_tool_input`·`record_git_grants`·`cmd_git_grant`
//! 와 그 아래 `app/hooks.py`·`app/engine_guard.py`·`infra/git.py`·`infra/worktree_paths.py` 의 판정 몫, R7-02).
//!
//! 판정은 쓰기 전에 끝난다. 판정 함수가 쓰는 파일은 허용 기록 폴더(소비)와 부트스트랩 세션 기록뿐이고, git 은 읽기 조회만
//! 부른다. 판정에 필요한 기록을 읽지 못하거나 git 을 띄우지 못해 판정을 얻지 못하면 `Err` 이고(훅이 막는다, PM 판단 1) ok·warn
//! 으로 바꾸지 않는다. 판정 대상이 아니라고 앞 거르기가 본 명령은 기록과 무관하게 통과한다.
//!
//! 엔진 사본 판정(Python `judge_engine_invocation`, 후보 K1)은 옮기지 않았다(사용자 결정 U6 권고안 가정, 엔진 사본이 없다).

mod bootstrap_claim;
mod git_check;
mod grant;
mod identity;
pub(crate) mod removal;
mod role;
mod shell_reading;
mod slot_owner;

pub use grant::{grant_text, record_git_grants, take_grant, GrantError, GrantUse};
pub use role::{command_refusal, edit_target, editing_refusal, hidden_round_refusal, is_home_doc, mark_editing, may_edit_doc, place_in, reviewer_notes, write_refusal, EditTarget, Place};
pub use pm_core::git_policy::{Identity, Judgment, Verdict};
pub use pm_core::platform::Os;
pub use pm_core::shell_read::ShellName;
pub use slot_owner::write_tool_path_key;

use crate::ctx::Ctx;
use crate::paths::{display, resolve_lenient};
use crate::user_home::{expanduser_text, Expansion, PasswdLookup};
use git_check::judgment;
use crate::pool_store::{read_records, Records};
use crate::worktree_pool::SlotOpError;
use pm_core::exit::{EngineError, PmError};
use pm_core::session_rules::tool_call_refusal;
use pm_core::worktree_records::SessionRow;
use pm_core::git_policy::{
    grant_forgery_in_command, grant_forgery_judgment, guard_stop_reason, has_grant_line, strongest_judgment, tool_input_strings, GuardCase,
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

/// 경로가 링크인가(따라가지 않는다). 없음·중간이 폴더 아님만 거짓이고 그 밖의 OS 오류는 엔진 오류다.
pub(crate) fn is_symlink(path: &Path) -> Result<bool, EngineError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => Ok(metadata.file_type().is_symlink()),
        Err(error) if crate::fs::is_absent(&error) => Ok(false),
        Err(error) => Err(crate::fs::FsError::io(error, path).into()),
    }
}

const PERSISTENT_CD_REASON: &str =
    "cd는 셸 cwd를 호출 뒤에도 잔존시킬 수 있음 — 대상을 절대경로로 지정하라; cd가 꼭 필요하면 이 호출 안에서만 사용하고, 다음 호출은 cwd를 가정하지 마라";
const UNPROVEN_PREFIX: &str = "조건/cwd를 정적으로 단일 증명할 수 없음 — 차단하지 않음; ";
const NOTHING_TO_JUDGE: &str = "git mutation/엔진 호출 없음";
const TOOL_INPUT_CLEAN: &str = "허용 위조 표시·남의 슬롯 쓰기 없음";

/// `judge_git_check_command` — 셸 명령의 모든 git·`pm bootstrap`·파일 삭제 호출을 읽어 가장 강한 판정 하나를 돌려준다. 멈춤
/// 거부는 멈춤 지시와 경우별 다음 행동을 붙이고, `grants` 면 ask-user 거부에서 이 세션의 같은 명령 허용 기록을 소비한다. 판정이
/// 거부가 아니면 부트스트랩 호출의 세션 기록을 남긴다.
pub fn judge_git_check_command(ctx: &Ctx, site: &GuardSite, command: &str, shell: ShellName, grants: bool) -> Result<Judgment, EngineError> {
    let guard = Guard::new(ctx, site)?;
    let parsed = guard.git_invocations_from_shell(command, shell)?;
    // 역할과 등록을 가리지 않고, 1회 허용으로도 풀리지 않는다.
    if let Some(reason) = parsed.pm_runs.iter().find_map(|args| tool_call_refusal(args)) {
        return Ok(role::role_denial(reason));
    }
    let calls_pm = parsed.engine_invocations.iter().any(|call| call.target_repo_certain);
    let caller = match guard.caller_row() {
        // `pm` 을 부르지 않는 명령까지 막으면 깨진 기록을 볼 길이 없다. 기록이 필요한 판정은 아래에서 저마다 엔진 오류를 낸다.
        Err(_) if !calls_pm => None,
        read => read?,
    };
    if let Some(row) = caller.filter(|row| !row.is_pm()) {
        if let Some(refused) = guard.role_command_denial(&row, &parsed, command)? {
            return Ok(refused);
        }
    }
    let mut judgments: Vec<Judgment> = Vec::new();
    for call in &parsed.invocations {
        let mut found = guard.judge_git_check(&call.cwd, &call.argv, call.target_repo_certain)?;
        if !call.certain && found.verdict != Verdict::Warn && !found.destructive {
            found = Judgment { verdict: Verdict::Warn, reason: format!("{UNPROVEN_PREFIX}{}", found.reason), ..found };
        }
        judgments.push(found);
    }
    for call in &parsed.removal_invocations {
        judgments.extend(guard.judge_file_removal(&call.cwd, &call.argv, call.target_repo_certain)?);
    }
    judgments.extend(grant_forgery_in_command(command));
    if parsed.persistent_cd {
        judgments.push(judgment(Verdict::Warn, Identity::NonRepo, PERSISTENT_CD_REASON.into()));
    }
    if parsed.uncertain {
        judgments.push(judgment(Verdict::Warn, Identity::NonRepo, format!("{} — 차단하지 않음; cwd를 직접 확인", parsed.reason)));
    }
    if !site.main_thread {
        judgments.extend(guard.delegated_bootstrap_denials(&parsed));
    }
    judgments.extend(guard.shell_slot_warnings(command)?);
    for item in &mut judgments {
        item.case = item.case.map(|case| case.for_thread(site.main_thread));
    }
    // 판정이 없어도 부트스트랩 기록은 남긴다 — Python 판은 엔진 호출 판정(K1)이 늘 판정 하나를 더해 이 자리에 닿았다.
    let result = match strongest_judgment(&judgments) {
        Some(strongest) => guard.finish_judgment(strongest, &judgments, command, grants),
        None => judgment(Verdict::Ok, Identity::NonRepo, NOTHING_TO_JUDGE.into()),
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
            let reason = guard_stop_reason(&[GuardCase::GrantForgery], &found.reason, false, &[]);
            return Some(Judgment { reason, ..found });
        }
    }
    None
}

fn judge_clean_tool_input(ctx: &Ctx, site: &GuardSite, tool_name: &str, tool_input: &JValue) -> Result<Judgment, EngineError> {
    let guard = Guard::new(ctx, site)?;
    let targets = if matches!(tool_input, JValue::Obj(_)) { guard.write_tool_targets(tool_name, tool_input)? } else { Vec::new() };
    if targets.is_empty() {
        return Ok(judgment(Verdict::Ok, Identity::NonRepo, TOOL_INPUT_CLEAN.into()));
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
            cwd_identity: Identity::Slot,
            destructive: true,
            case: None,
            reason: guard_stop_reason(&cases, &detail, false, &[]),
        });
    }
    if let Some(refused) = match row {
        Some(row) => guard.mark_or_refuse(&records, row, &targets)?,
        None => None,
    } {
        return Ok(refused);
    }
    Ok(guard.no_open_todo_judgment()?.unwrap_or_else(|| judgment(Verdict::Ok, Identity::NonRepo, TOOL_INPUT_CLEAN.into())))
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
        Ok(marked.unwrap_or_else(|| judgment(Verdict::Ok, Identity::NonRepo, TOOL_INPUT_CLEAN.into())))
    }

    /// 다른 세션이 고치는 중이면 거절, 아니면 슬롯 파일과 PM 홈 문서에 이 세션의 표시를 한 번에 적는다.
    fn mark_or_refuse(&self, records: &Records, row: &SessionRow, targets: &[PathBuf]) -> Result<Option<Judgment>, EngineError> {
        let (mut marks, mut refused) = (Vec::new(), Vec::new());
        for target in targets {
            let (slot, key) = match role::place_of(self, target)? {
                Place::Slot { slot, key } => (Some(slot), key),
                Place::Home(rel) if is_home_doc(&self.ctx.home, &rel) => (None, rel),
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
