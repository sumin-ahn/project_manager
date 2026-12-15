//! 명령 드라이버 (Python 쪽은 `tools/twoway/board_cmd_drive.py`) — 실제 명령 코드(`pm_cli::main_with`)를 바꿔 끼운 시계와
//! board git 시간 초과로 부른다.
//!
//! 사용: pm_drive -- <pm 인자…>   (예: `pm_drive -- board claim T-0001 --task t1`, 홈은 현재 폴더에서 위로 찾는다)
//!
//! - `PM_DRIVE_NOW` — 고정 시각(`YYYY-MM-DDTHH:MM:SS+00:00`, 현지 오프셋 0). 없으면 종료 코드 2(기본 시각 없음).
//! - `PM_DRIVE_TIMEOUT_AT="<인자 앞부분>@<몇 번째>"` — board git 호출(작업 폴더가 `.project_manager/board` 나
//!   `.project_manager/wiki`) 가운데 인자가 그 앞부분으로 시작하는 그 번째 호출을 띄우지 않고 시간 초과로 답한다(Python
//!   드라이버가 `git._board_git` 만 바꾸는 것과 같은 범위).

use pm_core::exit::EngineError;
use pm_infra::clock::{Clock, UtcInstant};
use pm_infra::env::Env;
use pm_infra::git::{shown_argv, GitError, GitOutput, GitRunner, RealGit, BOARD_GIT_TIMEOUT};
use pm_infra::out::Out;
use std::cell::Cell;
use std::ffi::OsString;
use std::path::{Component, Path};
use std::process::ExitCode;
use std::time::Duration;

const NOW_VARIABLE: &str = "PM_DRIVE_NOW";
const TIMEOUT_AT_VARIABLE: &str = "PM_DRIVE_TIMEOUT_AT";
/// 고정 시각 글의 꼴(UTC).
const UTC_SUFFIX: &str = "+00:00";
const SECONDS_PER_DAY: i64 = 86_400;
/// 드라이버 사용 오류의 종료 코드.
const USAGE_EXIT: u8 = 2;

/// 고정 순간과 오프셋 0 의 시계.
struct FixedClock(UtcInstant);

impl Clock for FixedClock {
    fn now(&self) -> UtcInstant {
        self.0
    }
    fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
        Ok(0)
    }
}

/// 1970-01-01 부터의 날 수.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// `YYYY-MM-DDTHH:MM:SS+00:00` → 1970 부터의 초.
fn parse_now(text: &str) -> Option<i64> {
    let stamp = text.strip_suffix(UTC_SUFFIX)?;
    let (date, time) = stamp.split_once('T')?;
    let numbers = |part: &str, sep: char| -> Option<Vec<i64>> { part.split(sep).map(|n| n.parse().ok()).collect() };
    let (date, time) = (numbers(date, '-')?, numbers(time, ':')?);
    let [year, month, day] = <[i64; 3]>::try_from(date).ok()?;
    let [hour, minute, second] = <[i64; 3]>::try_from(time).ok()?;
    Some(days_from_civil(year, month, day) * SECONDS_PER_DAY + hour * 3_600 + minute * 60 + second)
}

/// board git 호출인가 — 작업 폴더의 마지막 두 마디가 `.project_manager/board` 나 `.project_manager/wiki`.
fn is_board_git(cwd: &Path) -> bool {
    let tail: Vec<String> =
        cwd.components().rev().take(2).filter_map(|c| match c {
            Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        }).collect();
    tail.len() == 2 && tail[1] == ".project_manager" && (tail[0] == "board" || tail[0] == "wiki")
}

/// 정한 번째 board git 호출 하나를 시간 초과로 답하는 실행기.
struct TimeoutAt<'a> {
    inner: RealGit<'a>,
    prefix: Vec<String>,
    nth: usize,
    seen: Cell<usize>,
}

impl GitRunner for TimeoutAt<'_> {
    fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
        let matched = args.len() >= self.prefix.len() && self.prefix.iter().zip(args).all(|(want, arg)| want == arg);
        if matched && is_board_git(cwd) {
            self.seen.set(self.seen.get() + 1);
            if self.seen.get() == self.nth {
                return Err(GitError::Timeout { argv: shown_argv(cwd, args), after: timeout.unwrap_or(BOARD_GIT_TIMEOUT) });
            }
        }
        self.inner.run(cwd, args, env_add, timeout)
    }
}

type TimeoutSpec = Option<(Vec<String>, usize)>;

/// 실제 git 실행기를 시간 초과 꾸밈으로 감싼다(꾸밈이 없으면 그대로).
fn wrap_with<'a>(spec: &TimeoutSpec, real: RealGit<'a>) -> Box<dyn GitRunner + 'a> {
    match spec {
        None => Box::new(real),
        Some((prefix, nth)) => Box::new(TimeoutAt { inner: real, prefix: prefix.clone(), nth: *nth, seen: Cell::new(0) }),
    }
}

/// 닫힘이 모든 수명의 `RealGit` 을 받게 묶는다.
fn higher_ranked<F: for<'a> Fn(RealGit<'a>) -> Box<dyn GitRunner + 'a>>(wrap: F) -> F {
    wrap
}

fn usage(text: &str) -> ExitCode {
    eprintln!("pm_drive: {text}");
    ExitCode::from(USAGE_EXIT)
}

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--")) {
        return usage("사용: pm_drive -- <pm 인자…>");
    }
    let env = Env::capture();
    let Some(now) = std::env::var(NOW_VARIABLE).ok().as_deref().and_then(parse_now) else {
        return usage(&format!("{NOW_VARIABLE} 에 고정 시각(YYYY-MM-DDTHH:MM:SS+00:00)이 없다"));
    };
    let timeout_at: TimeoutSpec = match std::env::var(TIMEOUT_AT_VARIABLE).ok().filter(|v| !v.is_empty()) {
        None => None,
        Some(spec) => {
            let Some((prefix, nth)) = spec.rsplit_once('@') else { return usage("PM_DRIVE_TIMEOUT_AT 은 <인자 앞부분>@<몇 번째>") };
            let Ok(nth) = nth.parse::<usize>() else { return usage("PM_DRIVE_TIMEOUT_AT 의 몇 번째가 수가 아니다") };
            Some((prefix.split(' ').map(str::to_string).collect::<Vec<_>>(), nth))
        }
    };
    let cwd = std::env::current_dir().expect("현재 폴더");
    let argv: Vec<OsString> = std::iter::once(OsString::from("pm")).chain(args).collect();
    // 기계 입력 진입은 실행 파일과 같은 출력기(콘솔 판정·안내 줄 없음)를 쓴다.
    let out = if pm_cli::cli::machine_entry(&argv) {
        Out::plain()
    } else {
        match Out::console(&env) {
            Ok(out) => out,
            Err(error) => return usage(&error.lines().join("\n")),
        }
    };
    let clock = FixedClock(UtcInstant { secs: now, micros: 0 });
    let wrap = higher_ranked(move |real| wrap_with(&timeout_at, real));
    pm_cli::main_with(argv, &cwd, &env, &out, pm_cli::Input::closed(), &clock, &wrap)
}
