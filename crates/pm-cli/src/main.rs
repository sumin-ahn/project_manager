//! 실행 파일 `pm` — `pm [--home <경로>] board list`·`pm [--home <경로>] board show` (Python `board.py`·
//! `cli/board_cmd.py`·`cli/board_list.py`·`cli/board_dispatch.py` 대응).
//!
//! 흐름: 환경 변수 표와 현재 폴더를 한 번 읽고, 출력기를 세운 뒤, 인자 해석 → 홈 찾기 → 실행 맥락 → 명령 함수.
//! 인자 해석이 홈 찾기보다 먼저다. 종료 코드는 0·1·2·3 이고 패닉은 1 이다.

mod board;
mod cli;

use cli::{BoardCommand, Invocation};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_infra::clock::SystemClock;
use pm_infra::ctx::Ctx;
use pm_infra::env::Env;
use pm_infra::exit_report::run_guarded;
use pm_infra::git::{CachingGit, RealGit};
use pm_infra::home_lookup::locate_root;
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::home_at;
use std::ffi::OsString;
use std::io::IsTerminal;
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let env = Env::capture();
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(error) => return fail_early(EngineError::new("현재 폴더", error.to_string())),
    };
    let out = match Out::console(&env) {
        Ok(out) => out,
        Err(error) => return fail_early(error),
    };
    let argv: Vec<OsString> = std::env::args_os().collect();
    ExitCode::from(run_guarded(&out, || run(argv, &cwd, &env, &out)))
}

fn run(argv: Vec<OsString>, cwd: &Path, env: &Env, out: &Out) -> Result<Exit, PmError> {
    let Invocation { home, command } = match cli::parse(argv) {
        Ok(invocation) => invocation,
        Err(error) => return Ok(report_parse_error(&error, out)),
    };
    let root = locate_root(cwd, home.as_deref())?;
    // git 은 홈을 찾은 뒤 한 번 찾는다. 읽기 조회의 답은 이 프로세스 안에서 다시 쓴다.
    let real = RealGit::new(env)?;
    let git = CachingGit::new(&real);
    let ctx = Ctx { home: home_at(&root, None, None)?, cwd, env, git: &git, out, clock: &SystemClock };
    match &command {
        BoardCommand::List(args) => board::cmd_list(&ctx, args),
        BoardCommand::Show(args) => board::cmd_show(&ctx, args),
    }
}

/// clap 의 해석 오류는 표준 오류에, 도움말은 표준 출력에 줄 단위로 쓴다.
fn report_parse_error(error: &clap::Error, out: &Out) -> Exit {
    let rendered = error.render().to_string();
    for line in rendered.lines() {
        if error.use_stderr() {
            out.err_line(line);
        } else {
            out.line(line);
        }
    }
    match error.exit_code() {
        0 => Exit::Success,
        _ => Exit::UsageError,
    }
}

/// 출력기를 세우기 전의 실패 — 변환 없는 UTF-8 출력기로 엔진 오류를 쓰고 1 로 끝난다.
fn fail_early(error: EngineError) -> ExitCode {
    let plain = |writer: Box<dyn std::io::Write>, terminal: bool| Sink { writer, terminal, encoding: Encoding::Utf8 };
    let out = Out::new(
        plain(Box::new(std::io::stdout()), std::io::stdout().is_terminal()),
        plain(Box::new(std::io::stderr()), std::io::stderr().is_terminal()),
    );
    ExitCode::from(run_guarded(&out, || Err(error.into())))
}
