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
mod shell_reading;
mod slot_owner;

pub use grant::{git_grant_command, record_git_grants, GrantError};
pub use pm_core::git_policy::{Identity, Judgment, Verdict};
pub use pm_core::platform::Os;
pub use pm_core::shell_read::ShellName;

use crate::ctx::Ctx;
use crate::paths::{display, resolve_lenient};
use crate::user_home::{expanduser_text, Expansion, PasswdLookup};
use git_check::judgment;
use pm_core::exit::EngineError;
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
    match std::fs::metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if crate::fs::is_absent(&error) => Ok(false),
        Err(error) => Err(crate::fs::FsError::io(error, path).into()),
    }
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
/// 표시가 있으면 허용 위조 거부, 쓰기 도구 대상이 훅 홈 슬롯 안이면 이 세션 task 가 잡은 슬롯일 때만 통과, 거부가 없고 이
/// 세션 task 에 열린 할 일이 없으면 경고.
pub fn judge_tool_input(ctx: &Ctx, site: &GuardSite, tool_name: &str, tool_input: &JValue) -> Result<Judgment, EngineError> {
    for text in tool_input_strings(tool_input) {
        if text.replace('\\', "/").contains(GRANT_DIR_NAME) || has_grant_line(&text) {
            let found = grant_forgery_judgment(format!(
                "도구 입력에 허용 기록 폴더(`{GRANT_DIR_NAME}`) 또는 줄 머리 허용 표시(`git 허용:`)가 있음"
            ));
            let reason = guard_stop_reason(&[GuardCase::GrantForgery], &found.reason, false, &[]);
            return Ok(Judgment { reason, ..found });
        }
    }
    let guard = Guard::new(ctx, site)?;
    let targets = if matches!(tool_input, JValue::Obj(_)) { guard.write_tool_targets(tool_name, tool_input)? } else { Vec::new() };
    // 파일을 바꾸는 호출에만 본다 — 읽기 도구는 대상이 없다.
    let todo_warning = if targets.is_empty() { None } else { guard.no_open_todo_judgment()? };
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
    if let Some(warning) = todo_warning {
        return Ok(warning);
    }
    Ok(judgment(Verdict::Ok, Identity::NonRepo, TOOL_INPUT_CLEAN.into()))
}
