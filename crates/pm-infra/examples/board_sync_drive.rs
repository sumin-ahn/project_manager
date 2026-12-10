//! Rust 판 board git 동기 드라이버 (Python 쪽은 `tools/twoway/board_sync_drive.py`, 출력이 같다).
//!
//! 사용: board_sync_drive <홈 뿌리> claim <ID> <claimed_by> <claimed_at>
//!       board_sync_drive <홈 뿌리> sync <메시지> <옛 경로> <새 경로>
//!       board_sync_drive <홈 뿌리> freshness
//!
//! claim 은 "동작 규칙" 1 의 조립(board git 잠금 → board 잠금 → 미리 받기 → 티켓 이동·머리말 쓰기 → 확인)이고 `claim` 명령과
//! 같은 출력·종료 코드를 낸다. sync 는 티켓 하나를 옛 경로에서 새 경로로 옮긴 뒤 best-effort 동기를 돌린다. freshness 는 받기
//! 줄을 표준 오류에 찍는다. 엔진 오류는 `[엔진 오류] …` 줄과 종료 코드 1 이다. 두 프로세스 시험이 이 조립을 함께 쓴다.
//!
//! 환경 변수 `PM_DRIVE_TIMEOUT_AT="<인자 앞부분>@<몇 번째>"`(예: `commit@1`, `rev-parse HEAD@2`)가 있으면 board git 호출 가운데
//! 인자가 그 앞부분으로 시작하는 그 번째 호출을 띄우지 않고 30초 시간 초과로 답한다(Python 드라이버와 같은 규칙, 시간 초과
//! 갈래 대조용).

use pm_core::board_git_rules::{claim_block_message, mutation_state_suffix};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_infra::board_claim::{claim_confirm, claim_prefetch, ClaimFiles, Prefetch};
use pm_infra::board_git::{board_git_lock, freshness};
use pm_infra::board_sync::sync_best_effort;
use pm_infra::env::Env;
use pm_infra::fs::{board_lock, read_bytes};
use pm_infra::git::{shown_argv, GitError, GitOutput, GitRunner, RealGit, BOARD_GIT_TIMEOUT};
use pm_infra::out::Out;
use pm_infra::paths::home_at;
use pm_infra::ticket_store::{dump_ticket, find_ticket_for_mutation, load_ticket, move_ticket, FindTicketError};
use pm_pycompat::pyyaml::Value;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 시간 초과를 꾸밀 호출을 정하는 환경 변수.
const TIMEOUT_AT_VARIABLE: &str = "PM_DRIVE_TIMEOUT_AT";

/// 정한 번째 호출 하나를 시간 초과로 답하는 실행기.
struct TimeoutAt<'a> {
    inner: &'a dyn GitRunner,
    prefix: Vec<String>,
    nth: usize,
    seen: Cell<usize>,
}

impl<'a> TimeoutAt<'a> {
    fn parse(inner: &'a dyn GitRunner, spec: &str) -> TimeoutAt<'a> {
        let (prefix, nth) = spec.rsplit_once('@').expect("<인자 앞부분>@<몇 번째>");
        let prefix = prefix.split(' ').map(str::to_string).collect();
        TimeoutAt { inner, prefix, nth: nth.parse().expect("몇 번째"), seen: Cell::new(0) }
    }
}

impl GitRunner for TimeoutAt<'_> {
    fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
        if args.len() >= self.prefix.len() && self.prefix.iter().zip(args).all(|(want, arg)| want == arg) {
            self.seen.set(self.seen.get() + 1);
            if self.seen.get() == self.nth {
                return Err(GitError::Timeout { argv: shown_argv(cwd, args), after: timeout.unwrap_or(BOARD_GIT_TIMEOUT) });
            }
        }
        self.inner.run(cwd, args, env_add, timeout)
    }
}

/// 머리말 매핑의 키 하나를 바꾸거나 더한다(Python `fm[key] = value`).
fn set_key(fm: &mut Value, key: &str, value: &str) {
    let Value::Map(items) = fm else { panic!("머리말은 매핑") };
    match items.iter_mut().find(|(name, _)| *name == Value::Str(key.into())) {
        Some((_, slot)) => *slot = Value::Str(value.into()),
        None => items.push((Value::Str(key.into()), Value::Str(value.into()))),
    }
}

/// claim 조립 — 종료 코드(0 확정, 1 거절·race lost, 2 티켓 없음).
pub fn claim(
    runner: &dyn GitRunner,
    home: &Home,
    env: &Env,
    out: &Out,
    id: &str,
    claimed_by: &str,
    claimed_at: &str,
) -> Result<u8, PmError> {
    board_git_lock(home, env, || {
        board_lock(home, || {
            let ready = match claim_prefetch(runner, home, env, id)? {
                Prefetch::Blocked(blocked) => {
                    out.err_line(&claim_block_message(id, &blocked));
                    return Ok(1);
                }
                Prefetch::Disabled => None,
                Prefetch::Ready(ready) => Some(ready),
            };
            let (status, path) = match find_ticket_for_mutation(home, id) {
                Ok(found) => found,
                Err(FindTicketError::NotFound(message)) => {
                    out.err_line(&message);
                    return Ok(2);
                }
                Err(FindTicketError::Engine(error)) => return Err(error.into()),
            };
            if status != "open" {
                out.err_line(&format!("cannot claim {id}: currently in {status}/"));
                return Ok(1);
            }
            let (mut fm, body) = load_ticket(&path).map_err(|error| EngineError::new(error.type_name(), error.to_string()))?;
            let original = read_bytes(&path).map_err(EngineError::from)?;
            let new_path = move_ticket(home, &path, "claimed").map_err(EngineError::from)?;
            set_key(&mut fm, "status", "claimed");
            set_key(&mut fm, "claimed_by", claimed_by);
            set_key(&mut fm, "claimed_at", claimed_at);
            dump_ticket(&new_path, &fm, &body).map_err(EngineError::from)?;
            if let Some(ready) = ready {
                let files = ClaimFiles { old: path, new: new_path, original };
                if !claim_confirm(runner, home, out, &ready, &files)? {
                    out.err_line(&format!("claim race lost on {id} (board push 충돌·소유 미확정·롤백됨)"));
                    return Ok(1);
                }
            }
            out.line(&format!("claimed {id} as {claimed_by}"));
            Ok(0)
        })
    })
}

/// 티켓 하나를 옮기고 best-effort 동기.
fn sync(runner: &dyn GitRunner, home: &Home, env: &Env, out: &Out, message: &str, old: &Path, new: &Path) -> Result<u8, PmError> {
    // 옮기기는 사례 준비다(엔진 동작이 아니다) — 실패하면 드라이버가 멈춘다.
    std::fs::create_dir_all(new.parent().expect("새 경로의 폴더")).expect("새 상태 폴더 만들기");
    std::fs::rename(old, new).expect("티켓 옮기기");
    let ready = sync_best_effort(runner, home, env, out, message, &[old.to_path_buf(), new.to_path_buf()])?;
    out.line(&format!("synced{}", mutation_state_suffix(ready)));
    Ok(0)
}

fn run(args: &[String], out: &Out, env: &Env) -> Result<u8, PmError> {
    let home = home_at(Path::new(&args[0]), None, None)?;
    let real = RealGit::new(env)?;
    let injected = env.get(TIMEOUT_AT_VARIABLE)?.map(|spec| TimeoutAt::parse(&real, spec));
    let git: &dyn GitRunner = match &injected {
        Some(injected) => injected,
        None => &real,
    };
    match args[1].as_str() {
        "claim" => claim(git, &home, env, out, &args[2], &args[3], &args[4]),
        "sync" => sync(git, &home, env, out, &args[2], &PathBuf::from(&args[3]), &PathBuf::from(&args[4])),
        "freshness" => {
            if let (Some(line), _) = freshness(git, &home, env)? {
                out.err_line(&line);
            }
            Ok(0)
        }
        other => panic!("모르는 동작: {other}"),
    }
}

#[allow(dead_code)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let env = Env::capture();
    let out = Out::console(&env).expect("출력기");
    let code = match run(&args, &out, &env) {
        Ok(code) => code,
        Err(PmError::Engine(error)) => {
            for line in error.lines() {
                out.err_line(&line);
            }
            1
        }
        Err(PmError::Reject(message)) => {
            out.err_line(&message);
            1
        }
    };
    out.finish().expect("출력 마무리");
    std::process::exit(i32::from(code));
}
