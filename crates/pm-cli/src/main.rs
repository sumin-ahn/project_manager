//! 실행 파일 `pm` — 프로세스에서 인자·현재 폴더·환경 변수·출력을 얻어 `pm_cli::main_with` 를 부른다.

use pm_core::exit::EngineError;
use pm_infra::clock::SystemClock;
use pm_infra::env::Env;
use pm_infra::exit_report::run_guarded;
use pm_infra::git::{GitRunner, RealGit};
use pm_infra::out::{Encoding, Out, Sink};
use std::ffi::OsString;
use std::io::{BufReader, IsTerminal};
use std::process::ExitCode;

fn main() -> ExitCode {
    let env = Env::capture();
    let argv: Vec<OsString> = std::env::args_os().collect();
    // 하네스 훅·기계 입력 진입은 콘솔 판정(Windows 프로세스 목록)과 안내 줄이 없는 UTF-8 출력기를 쓴다.
    let out = if pm_cli::cli::machine_entry(&argv) {
        Out::plain()
    } else {
        match Out::console(&env) {
            Ok(out) => out,
            Err(error) => return fail_early(error),
        }
    };
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(error) => {
            let error = EngineError::new("현재 폴더", error.to_string());
            // 하네스 훅은 이 실패도 진입의 경계로 끝낸다(Claude 가드 2, Codex 0 과 실패 응답).
            if let Some(code) = pm_cli::hook::early_failure(&argv, &out, &error) {
                return ExitCode::from(code);
            }
            return ExitCode::from(run_guarded(&out, || Err(error.into())));
        }
    };
    // 표준 입력은 잠그지 않고 감싼다(`board git-grant` 가 따로 끝까지 읽는다). 콘솔만 읽는다.
    let input = pm_cli::Input::new(Box::new(BufReader::new(std::io::stdin())), std::io::stdin().is_terminal());
    pm_cli::main_with(argv, &cwd, &env, &out, input, &SystemClock, &as_is)
}

/// 실제 git 실행기를 그대로 쓴다.
fn as_is(real: RealGit<'_>) -> Box<dyn GitRunner + '_> {
    Box::new(real)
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
