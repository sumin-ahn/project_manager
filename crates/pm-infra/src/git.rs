//! git 실행 (Python `infra/git.py` 의 `_board_git` 와 `subprocess.run(..., timeout=)` 대응).

use crate::env::Env;
use pm_core::exit::EngineError;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const BOARD_GIT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq)]
pub struct GitOutput {
    pub code: i32,
    pub stdout: String,
}

/// git 호출 실패 — 바이너리 이상·시간 초과 (파이썬 OSError·SubprocessError).
#[derive(Debug)]
pub enum GitError {
    Spawn(std::io::Error),
    Timeout,
}

/// `git -C <cwd> <args>` 실행기. 시험이 가짜로 바꿔 끼우는 자리다.
pub trait GitRunner {
    fn run(&self, cwd: &Path, args: &[&str], timeout: Duration) -> Result<GitOutput, GitError>;
}

/// 실제 git 프로세스.
pub struct RealGit;

/// Windows 에서 `PATHEXT` 가 없거나 빈 값일 때의 실행 파일 확장자 (Python 3.12 `shutil._WIN_DEFAULT_PATHEXT`).
const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD;.VBS;.JS;.WS;.MSC";
const PATHEXT_SEPARATOR: char = ';';

/// `PATHEXT` 값을 확장자 목록으로 (`shutil.which`: 없거나 빈 값이면 기본값, 빈 항목은 버린다).
fn pathext_suffixes(value: Option<&str>) -> Vec<String> {
    let source = value.filter(|v| !v.is_empty()).unwrap_or(DEFAULT_PATHEXT);
    source.split(PATHEXT_SEPARATOR).filter(|ext| !ext.is_empty()).map(str::to_string).collect()
}

/// `shutil.which(name)` — `PATH`·`PATHEXT` 는 환경 변수 표에서 읽는다. `PATHEXT` 가 UTF-8 이 아니면 엔진 오류.
pub fn which(name: &str, env: &Env) -> Result<Option<PathBuf>, EngineError> {
    let Some(path) = env.get_os("PATH") else { return Ok(None) };
    let exts: Vec<String> = if cfg!(windows) {
        pathext_suffixes(env.get("PATHEXT")?)
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(path) {
        for ext in &exts {
            let candidate = dir.join(format!("{name}{ext}"));
            if is_executable(&candidate) {
                return Ok(Some(candidate));
            }
        }
    }
    Ok(None)
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.metadata().map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

impl GitRunner for RealGit {
    fn run(&self, cwd: &Path, args: &[&str], timeout: Duration) -> Result<GitOutput, GitError> {
        let mut child = Command::new("git")
            .arg("-C")
            .arg(cwd)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(GitError::Spawn)?;
        // 출력 파이프가 차서 멈추지 않게 읽기는 별도 스레드가 맡는다. stdout 이 닫히는(=대개 종료) 순간을
        // 채널로 받아 폴링 지연 없이 기다린다.
        let mut out_pipe = child.stdout.take().expect("stdout");
        let mut err_pipe = child.stderr.take().expect("stderr");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = out_pipe.read_to_end(&mut buf);
            let _ = tx.send(buf);
        });
        let err_reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = err_pipe.read_to_end(&mut buf);
        });
        let started = Instant::now();
        let stdout = match rx.recv_timeout(timeout) {
            Ok(buf) => buf,
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(GitError::Timeout);
            }
        };
        let status = loop {
            match child.try_wait().map_err(GitError::Spawn)? {
                Some(status) => break status,
                None if started.elapsed() >= timeout => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(GitError::Timeout);
                }
                None => std::thread::sleep(Duration::from_millis(1)),
            }
        };
        let _ = err_reader.join();
        Ok(GitOutput {
            code: status.code().unwrap_or(-1),
            // errors="replace"
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pathext_suffixes_follow_python_shutil_which() {
        let default = [".COM", ".EXE", ".BAT", ".CMD", ".VBS", ".JS", ".WS", ".MSC"];
        assert_eq!(pathext_suffixes(None), default);
        assert_eq!(pathext_suffixes(Some("")), default);
        assert_eq!(pathext_suffixes(Some(".EXE;;.CMD;")), [".EXE", ".CMD"]);
        assert_eq!(pathext_suffixes(Some(".py")), [".py"]);
    }
}
