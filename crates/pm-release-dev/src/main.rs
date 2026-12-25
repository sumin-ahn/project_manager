//! 이 저장소의 릴리즈 명령 — `pm release` 가 저장소의 사본에서 부른다 (ADR-0117).
//!
//!   pm-release-dev prepare <판>           판 값 다섯 자리와 변경 기록을 고친다
//!   pm-release-dev publish <판> --check   공개할 글을 만들고, 공개했으면 0, 아니면 1
//!   pm-release-dev publish <판>           초안에 글을 넣고 공개한다
//!   pm-release-dev after <판>             PM 홈의 `pm` 을 공개한 판으로 올린다
//!
//! 저장소는 현재 폴더, PM 홈은 현재 폴더를 담은 홈이다. 종료 코드는 0, 1, 2 다. 2 는 인자 오류와, `--check` 의 "알 수 없음" 이다.

mod notes;
mod prepare;
mod publish;

use pm_core::exit::PmError;
use pm_infra::engine_pin_store::read_pin_bytes;
use pm_infra::env::Env;
use pm_infra::home_lookup::find_root;
use pm_infra::process::{resolve_executable, ExecSearch};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

const USAGE: &str = "쓰는 법: pm-release-dev prepare|after <vX.Y.Z> | publish <vX.Y.Z> [--check]";

/// 까닭들. 하나라도 있으면 아무것도 쓰지 않았거나, 쓴 뒤의 명령이 실패했다.
pub type Reasons = Vec<String>;

/// 저장소와 PM 홈.
pub struct Place {
    pub repo: PathBuf,
    pub home: PathBuf,
    /// PM 홈이 2.x 인가. 1.x 홈에는 맞춘 판 기록이 없고 `pm` 이 그 홈에 쓰지 못한다.
    pub is_2x: bool,
    pub env: Env,
}

/// 끝난 명령의 (종료 코드, 표준 출력). 신호로 끝났으면 -1 이다.
pub type Ended = (i32, String);

impl Place {
    /// PATH 의 프로그램 하나를 `cwd` 에서 돌린다. `shown` 이면 출력을 화면에 내고, 아니면 표준 출력을 받는다.
    pub fn run(&self, cwd: &Path, argv: &[&str], shown: bool) -> Result<Ended, String> {
        let pathext = self.env.get("PATHEXT").map_err(|error| error.detail)?;
        let search = ExecSearch { path: self.env.get_os("PATH"), pathext, base: cwd };
        let program = resolve_executable(argv[0], &search).map_err(|error| error.to_string())?;
        let mut command = Command::new(program);
        command.args(&argv[1..]).current_dir(cwd).stdin(Stdio::null());
        command.stdout(if shown { Stdio::inherit() } else { Stdio::piped() });
        let output = command.spawn().and_then(|child| child.wait_with_output()).map_err(|error| format!("{}: {error}", argv[0]))?;
        Ok((output.status.code().unwrap_or(-1), String::from_utf8_lossy(&output.stdout).into_owned()))
    }

    /// 0 으로 끝나야 하는 명령. 표준 출력을 준다.
    pub fn ok(&self, cwd: &Path, argv: &[&str], shown: bool) -> Result<String, String> {
        match self.run(cwd, argv, shown)? {
            (0, out) => Ok(out),
            (code, _) => Err(format!("`{}` 이 종료 {code} 로 끝났다", argv.join(" "))),
        }
    }

    /// 지금 저장소의 커밋.
    pub fn head(&self) -> Result<String, String> {
        Ok(self.ok(&self.repo, &["git", "rev-parse", "HEAD"], false)?.trim().to_string())
    }

    /// 이 PC 의 `pm` 의 정체 줄.
    pub fn engine(&self) -> Result<String, String> {
        Ok(self.ok(&self.home, &["pm", "--version"], false)?.trim().to_string())
    }
}

fn place() -> Result<Place, String> {
    let text = |error: PmError| match error {
        PmError::Reject(text) => text,
        PmError::Engine(error) => error.detail,
    };
    let repo = std::env::current_dir().map_err(|error| format!("현재 폴더를 읽지 못했다: {error}"))?;
    let home = find_root(&repo, None).map_err(text)?.ok_or_else(|| format!("{} 를 담은 PM 홈이 없다", repo.display()))?;
    let is_2x = read_pin_bytes(&home).map_err(text)?.is_some();
    Ok(Place { repo, home, is_2x, env: Env::capture() })
}

/// `vX.Y.Z` 인가.
fn is_version(text: &str) -> bool {
    let number = |part: &str| !part.is_empty() && part.len() <= 9 && part.chars().all(|character| character.is_ascii_digit());
    text.strip_prefix('v').is_some_and(|rest| rest.split('.').count() == 3 && rest.split('.').all(number))
}

fn stopped(reasons: &[String]) {
    reasons.iter().for_each(|reason| eprintln!("멈춤: {reason}"));
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os().skip(1).map(|arg| arg.to_string_lossy().into_owned()).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (action, version, check) = match args[..] {
        [action @ ("prepare" | "publish" | "after"), version] if is_version(version) => (action, version, false),
        ["publish", version, "--check"] if is_version(version) => ("publish", version, true),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let place = match place() {
        Ok(place) => place,
        Err(reason) => {
            stopped(&[reason]);
            return ExitCode::from(if check { 2 } else { 1 });
        }
    };
    if check {
        return ExitCode::from(match publish::check(&place, version) {
            Ok(true) => 0,
            Ok(false) => 1,
            Err(reason) => {
                stopped(&[reason]);
                2
            }
        });
    }
    let done = match action {
        "prepare" => prepare::prepare(&place, version),
        "publish" => publish::publish(&place, version).map_err(|reason| vec![reason]),
        _ => publish::after(&place, version).map_err(|reason| vec![reason]),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(reasons) => {
            stopped(&reasons);
            ExitCode::from(1)
        }
    }
}
