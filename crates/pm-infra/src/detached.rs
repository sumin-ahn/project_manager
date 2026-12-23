//! 부른 명령과 하네스가 끝난 뒤에도 사는 프로세스 띄우기.
//!
//! 표준 입출력은 모두 없음이고 띄운 쪽은 기다리지 않는다. Unix 는 새 세션, Windows 는 부른 쪽의 작업 개체 밖이다. 작업 폴더를 붙잡으므로 지울
//! 일이 없는 폴더를 준다.

use crate::process::ChildEnv;
use pm_core::exit::{EngineError, PmError};
use std::path::Path;

fn failed(program: &Path, reason: impl std::fmt::Display) -> PmError {
    EngineError::new("실행 오류", format!("{} 를 띄우지 못했다: {reason}", crate::paths::display(program))).into()
}

/// `program` 을 떼어 띄운다. 환경은 `env` 만 준다.
#[cfg(unix)]
pub fn spawn_detached(program: &Path, args: &[String], env: &ChildEnv, cwd: &Path) -> Result<(), PmError> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let mut command = Command::new(program);
    command.args(args).env_clear().envs(env.iter().map(|(name, value)| (name, value))).current_dir(cwd);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // SAFETY: 닫힘은 fork 뒤 exec 전에 비동기 신호 안전 함수(setsid) 하나만 부른다.
    unsafe {
        command.pre_exec(crate::unix_sys::setsid_in_child);
    }
    command.spawn().map(drop).map_err(|error| failed(program, error))
}

/// `program` 을 떼어 띄운다. WMI 가 만드는 프로세스는 부른 쪽의 환경을 받지 않으므로 `env` 를 함께 적는다.
#[cfg(windows)]
pub fn spawn_detached(program: &Path, args: &[String], env: &ChildEnv, cwd: &Path) -> Result<(), PmError> {
    use crate::env::Env;
    use crate::manager_launch::{outside_job_pid, powershell_path, OutsideJobError};
    use crate::paths::display;
    let shown = display(program);
    let argv: Vec<&str> = std::iter::once(shown.as_str()).chain(args.iter().map(String::as_str)).collect();
    let pairs: Vec<(String, String)> = env.iter().map(|(name, value)| (name.to_string_lossy().into_owned(), value.to_string_lossy().into_owned())).collect();
    let program_kind = pm_core::manager_launch_rules::OutsideProgram::HiddenConsole(&pairs);
    let script = pm_core::manager_launch_rules::windows_start_script(&pm_core::shell_render::list2cmdline(&argv), &display(cwd), program_kind);
    let env = Env::from_pairs(env.iter().cloned());
    let powershell = powershell_path(&env)?.ok_or_else(|| failed(program, "SystemRoot 환경 변수가 없다"))?;
    let limit = pm_core::manager_launch_rules::WINDOWS_START_LIMIT;
    let pid = outside_job_pid(&powershell, &script, &env, cwd, limit, None).map_err(|error| match error {
        OutsideJobError::Reason(reason) => failed(program, reason),
        OutsideJobError::Interrupted => failed(program, "Ctrl+C 로 멈췄다"),
        OutsideJobError::Engine(error) => error.into(),
    })?;
    crate::manager_launch_win::OutsideProcess::open_and_resume(pid).map(drop).map_err(|reason| failed(program, reason))
}
