//! 합친 뒤의 CI. 저장소에 적어 둔 명령을 떼어 낸 프로세스가 돌려 결과를 기다린다. CI 의 종류는 그 명령이 가린다.

use crate::areas_store::repo_ci;
use crate::ctx::Ctx;
use crate::detached::spawn_detached;
use crate::fs::{is_dir, FsError};
use crate::paths::{bare_repo_path, ci_log_file, display};
use crate::shell_run::{run_env, run_logged_until};
use pm_core::exit::{EngineError, PmError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// CI 를 기다리는 한도.
pub const CI_LIMIT: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CiEnd {
    Passed,
    Failed(i64),
    TimedOut,
    Stopped,
}

/// 적은 명령이 있으면 떼어 낸 `pm session watch-ci` 를 띄우고 참. 없으면 거짓이다. 부르는 쪽이 "CI 없음" 을 적는다. `release` 는 릴리즈 커밋이나
/// 태그인가다. 참이면 성공도 PM 을 깨운다. `program` 은 이 `pm` 이다.
pub fn start_ci(ctx: &Ctx, task: &str, repo: &str, commit: &str, branch: &str, release: bool, program: &Path) -> Result<bool, PmError> {
    if repo_ci(&ctx.home, repo)?.is_none() {
        return Ok(false);
    }
    let root = display(&ctx.home.root);
    let mut args: Vec<String> = ["--home", &root, "session", "watch-ci", task, repo, commit, branch].map(str::to_string).to_vec();
    args.extend(release.then(|| "--release".to_string()));
    spawn_detached(program, &args, &run_env(ctx), &std::env::temp_dir())?;
    Ok(true)
}

/// 적은 명령을 돌려 끝까지 기다리고 (결과, 출력 파일)을 준다. 성공하면 출력 파일은 지운다. 슬롯은 지울 수 있는 폴더라 공용 저장소에서, 없으면
/// PM 홈에서 돌린다. `limit` 이 지나거나 `stop` 이 참이면 자손까지 끊는다.
pub fn run_ci(ctx: &Ctx, repo: &str, commit: &str, branch: &str, limit: Duration, stop: &dyn Fn() -> bool) -> Result<(CiEnd, PathBuf), PmError> {
    let command = repo_ci(&ctx.home, repo)?.ok_or_else(|| PmError::Reject(format!("멈춤: 저장소 {repo} 에 CI 명령이 없다")))?;
    let log = ci_log_file(&ctx.home, repo, commit);
    let at_log = |error| EngineError::from(FsError::io(error, &log));
    std::fs::create_dir_all(log.parent().expect("`.local` 안의 파일이다")).map_err(at_log)?;
    std::fs::write(&log, "").map_err(at_log)?;
    let shared = bare_repo_path(&ctx.home, repo);
    let folder = if is_dir(&shared).map_err(EngineError::from)? { shared } else { ctx.home.root.clone() };
    let started = Instant::now();
    let env = [("PM_CI_COMMIT", commit), ("PM_CI_BRANCH", branch)];
    let end = match run_logged_until(ctx, &folder, &command, &env, &log, &|| stop() || started.elapsed() >= limit)? {
        _ if stop() => CiEnd::Stopped,
        None => CiEnd::TimedOut,
        Some(0) => {
            std::fs::remove_file(&log).map_err(at_log)?;
            CiEnd::Passed
        }
        Some(rc) => CiEnd::Failed(rc),
    };
    Ok((end, log))
}
