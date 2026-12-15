//! 부트스트랩 호출의 세션 기록과 위임 거부 (Python `app/engine_guard.py` 의 `_bootstrap_task_calls`·
//! `_delegated_bootstrap_denials`·`_record_bootstrap_session_claims`, 모양 바뀜).
//!
//! 셸 명령 속 `pm [--home <경로>] bootstrap --task <task>` 를 알아본다(R7-01 판독). 부트스트랩 프로세스는 자기 하네스 세션
//! ID 를 알 수 없어 이 훅이 남긴 세션 기록을 가져간다(R5-04). 기록은 같은 프로세스에서 R5-04 함수가 대여 기록 잠금 안에 쓴다
//! (Python 판은 그 사본 홈의 엔진을 하위 Python 으로 띄웠다, C2). 기록 홈은 그 호출의 `pm` 이 찾을 홈이다.

use super::{expand_user, Guard};
use crate::home_lookup::locate_root;
use crate::paths::home_at;
use crate::task_store::record_task_session_claim;
use pm_core::exit::{EngineError, PmError};
use pm_core::git_policy::{GuardCase, Identity, Judgment, Verdict};
use pm_core::shell_command::{bootstrap_call, unexpanded_parameters, BootstrapCall};
use pm_core::shell_read::{ShellGitInvocation, ShellParseResult};
use std::path::PathBuf;

/// 확실한(실행 위치·조건을 증명한) `pm … bootstrap --task <task>` 호출과 그 값.
fn bootstrap_calls(parsed: &ShellParseResult) -> Vec<(&ShellGitInvocation, BootstrapCall)> {
    parsed
        .engine_invocations
        .iter()
        .filter(|call| call.certain)
        .filter_map(|call| bootstrap_call(call.argv.get(1..).unwrap_or(&[])).map(|found| (call, found)))
        .collect()
}

fn pm_error(error: PmError) -> EngineError {
    match error {
        PmError::Engine(error) => error,
        PmError::Reject(text) => EngineError::new("RuntimeError", text),
    }
}

impl Guard<'_> {
    /// `_delegated_bootstrap_denials` — 위임받은 에이전트의 부트스트랩 호출마다 거부 하나(그 세션 ID 는 주 세션과 같아 task 를
    /// 열면 주 세션의 task 가 바뀐다). 실행 파일 낱말·`--task` 값에 미확장 변수가 있어도 거부한다.
    pub(crate) fn delegated_bootstrap_denials(&self, parsed: &ShellParseResult) -> Vec<Judgment> {
        bootstrap_calls(parsed)
            .into_iter()
            .map(|(_, found)| Judgment {
                verdict: Verdict::Deny,
                cwd_identity: Identity::NonRepo,
                destructive: true,
                case: Some(GuardCase::DelegatedTask),
                reason: format!("위임받은 에이전트의 task 열기(pm bootstrap --task {})", found.task),
            })
            .collect()
    }

    /// `_record_bootstrap_session_claims` — 부트스트랩 호출마다 이 세션 ID 기록을 그 호출이 찾을 홈에 남긴다. 세션이 없거나,
    /// 실행 파일 낱말·`--home`·`--task` 값을 정적으로 정하지 못했거나, 홈을 찾지 못하는(그 `pm bootstrap` 이 같은 글로 멈추는)
    /// 호출은 남기지 않는다. 기록 실패는 엔진 오류다.
    pub(crate) fn record_bootstrap_session_claims(&self, parsed: &ShellParseResult) -> Result<(), EngineError> {
        let session = self.site.session;
        if session.is_empty() {
            return Ok(());
        }
        for (call, found) in bootstrap_calls(parsed) {
            let static_value = |value: &str| unexpanded_parameters(value).is_empty();
            if !static_value(&call.argv[0]) || !static_value(&found.task) || !found.home.as_deref().is_none_or(static_value) {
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
            record_task_session_claim(&home_at(&root, None, None)?, &found.task, session).map_err(pm_error)?;
        }
        Ok(())
    }
}
