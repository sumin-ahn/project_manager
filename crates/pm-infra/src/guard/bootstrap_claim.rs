//! 등록 명령의 세션 기록과 위임 거부 (Python `app/engine_guard.py` 의 `_bootstrap_task_calls`·`_delegated_bootstrap_denials`·
//! `_record_bootstrap_session_claims`, 역할 세션까지 넓힘).
//!
//! 셸 명령 속 `pm [--home <경로>] bootstrap --task <task>` 와 `pm … session join <이름> --task <task>` 를 알아본다(R7-01 판독). 두
//! 명령의 프로세스는 이 훅이 남긴 등록 기록을 가져가고, 기록이 없으면 훅이 돌지 않는 세션이라 등록하지 않는다.

use super::{expand_user, Guard};
use crate::home_lookup::locate_root;
use crate::paths::display;
use crate::session_store::{record_claim, session_home, SessionClaim};
use pm_core::exit::{EngineError, PmError};
use pm_core::git_policy::{GuardCase, Identity, Judgment, Verdict};
use pm_core::identity_args::validate_task_name;
use pm_core::platform::Os;
use pm_core::session_rules::{parse_session_name, PM_NAME};
use pm_core::shell_command::{session_call, unexpanded_parameters, SessionCall};
use pm_core::shell_read::{ShellGitInvocation, ShellParseResult};
use std::path::PathBuf;

/// 확실한(실행 위치·조건을 증명한) 등록 호출과 그 값.
fn session_calls(parsed: &ShellParseResult) -> Vec<(&ShellGitInvocation, SessionCall)> {
    parsed
        .engine_invocations
        .iter()
        .filter(|call| call.certain)
        .filter_map(|call| session_call(call.argv.get(1..).unwrap_or(&[])).map(|found| (call, found)))
        .collect()
}

fn pm_error(error: PmError) -> EngineError {
    match error {
        PmError::Engine(error) => error,
        PmError::Reject(text) => EngineError::new("실행 오류", text),
    }
}

impl Guard<'_> {
    /// `_delegated_bootstrap_denials` — 위임받은 에이전트의 등록 호출마다 거부 하나(그 세션 ID 는 주 세션과 같아 등록하면 주 세션의
    /// 기록이 바뀐다). 실행 파일 낱말·`--task` 값에 미확장 변수가 있어도 거부한다.
    pub(crate) fn delegated_bootstrap_denials(&self, parsed: &ShellParseResult) -> Vec<Judgment> {
        session_calls(parsed)
            .into_iter()
            .map(|(_, found)| {
                let shown = if found.name == PM_NAME { format!("bootstrap --task {}", found.task) } else { format!("session join {} --task {}", found.name, found.task) };
                Judgment {
                    verdict: Verdict::Deny,
                    cwd_identity: Identity::NonRepo,
                    destructive: true,
                    case: Some(GuardCase::DelegatedTask),
                    reason: format!("위임받은 에이전트의 task 열기(pm {shown})"),
                }
            })
            .collect()
    }

    /// `_record_bootstrap_session_claims` — 등록 호출마다 이 세션의 기록을 그 호출이 쓸 홈에 남긴다. 세션이 없거나, 실행 파일 낱말·
    /// `--home`·`--task`·이름을 정적으로 정하지 못했거나 이름 규칙에 맞지 않거나, 홈을 찾지 못하는(그 명령이 같은 글로 멈추는) 호출은
    /// 남기지 않는다. 기록 실패는 엔진 오류다.
    pub(crate) fn record_bootstrap_session_claims(&self, parsed: &ShellParseResult) -> Result<(), EngineError> {
        let session = self.site.session;
        if session.is_empty() {
            return Ok(());
        }
        for (call, found) in session_calls(parsed) {
            let static_value = |value: &str| unexpanded_parameters(value).is_empty();
            if !static_value(&call.argv[0]) || !static_value(&found.task) || !static_value(&found.name) || !found.home.as_deref().is_none_or(static_value) {
                continue;
            }
            if validate_task_name(&found.task, &[], Os::CURRENT).is_err() || parse_session_name(&found.name).is_err() {
                continue;
            }
            let home_arg = match &found.home {
                Some(value) => Some(PathBuf::from(expand_user(self.ctx, self.site, value)?)),
                None => None,
            };
            let root = match locate_root(&call.cwd, home_arg.as_deref()) {
                Ok(root) => root,
                Err(PmError::Reject(_)) => continue,
                Err(PmError::Engine(error)) => return Err(error),
            };
            let claim = SessionClaim {
                task: found.task,
                name: found.name,
                harness: self.site.harness.to_string(),
                session: session.to_string(),
                permission: self.site.permission.map(str::to_string),
                hook_home: display(&self.ctx.home.root),
            };
            record_claim(&session_home(&root).map_err(pm_error)?, &claim).map_err(pm_error)?;
        }
        Ok(())
    }
}
