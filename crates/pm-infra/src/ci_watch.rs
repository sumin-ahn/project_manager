//! 합친 뒤의 CI. 저장소에 적어 둔 명령을 떼어 낸 프로세스가 돌려 결과를 기다린다. CI 의 종류는 그 명령이 가린다.

use crate::areas_store::repo_ci;
use crate::ctx::Ctx;
use crate::detached::spawn_detached;
use crate::fs::{is_dir, lock_is_held, try_hold, FsError};
use crate::paths::{bare_repo_path, ci_lock_file, ci_lock_repo, ci_log_file, display, rel_to_repo};
use crate::shell_run::{run_env, run_logged_until};
use crate::ticket_store::sorted_glob;
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::release_flow_rules::CiState;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// CI 를 기다리는 한도.
pub const CI_LIMIT: Duration = Duration::from_secs(6 * 60 * 60);
/// 끝난 CI 의 결과를 물을 때의 한도. 넘으면 도는 중이다.
const CI_ASK_LIMIT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CiEnd {
    Passed,
    Failed(i64),
    TimedOut,
    Stopped,
    /// 다른 프로세스가 같은 것을 지켜보고 있어 돌리지 않았다.
    Watched,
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
/// PM 홈에서 돌린다. `limit` 이 지나거나 `stop` 이 참이면 자손까지 끊는다. 도는 동안 그 커밋과 브랜치의 잠금을 쥔다.
pub fn run_ci(ctx: &Ctx, repo: &str, commit: &str, branch: &str, limit: Duration, stop: &dyn Fn() -> bool) -> Result<(CiEnd, PathBuf), PmError> {
    let command = repo_ci(&ctx.home, repo)?.ok_or_else(|| PmError::Reject(format!("멈춤: 저장소 {repo} 에 CI 명령이 없다")))?;
    let log = ci_log_file(&ctx.home, repo, commit, branch);
    let Some(_held) = try_hold(&ci_lock_file(&ctx.home, repo, commit, branch)).map_err(EngineError::from)? else { return Ok((CiEnd::Watched, log)) };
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

/// 지금 CI 를 지켜보는 프로세스가 있는 저장소들.
pub fn watched_repos(home: &Home) -> Result<Vec<String>, EngineError> {
    let mut found = Vec::new();
    for lock in sorted_glob(&home.local_dir.join("ci"), "*.lock")? {
        if lock_is_held(&lock)? {
            found.extend(ci_lock_repo(&lock).map(str::to_string));
        }
    }
    Ok(found)
}

/// 그 커밋의 CI. 지켜보는 프로세스가 있으면 도는 중이다. 없으면 적은 명령에게 잠깐 물어본다. 실패는 적어 두지 않으므로 부를 때마다 다시 묻는다. 도는 중이면
/// 부르는 쪽이 `start_ci` 로 지켜보게 한다.
pub fn ci_state(ctx: &Ctx, repo: &str, commit: &str, branch: &str, stop: &dyn Fn() -> bool) -> Result<CiState, PmError> {
    if repo_ci(&ctx.home, repo)?.is_none() {
        return Ok(CiState::NoCommand);
    }
    if lock_is_held(&ci_lock_file(&ctx.home, repo, commit, branch)).map_err(EngineError::from)? {
        return Ok(CiState::Running);
    }
    let (end, log) = run_ci(ctx, repo, commit, branch, CI_ASK_LIMIT, stop)?;
    Ok(match end {
        CiEnd::Passed => CiState::Passed,
        CiEnd::Failed(_) => CiState::Failed(rel_to_repo(&ctx.home, &log).replace('\\', "/")),
        CiEnd::TimedOut | CiEnd::Stopped | CiEnd::Watched => CiState::Running,
    })
}
