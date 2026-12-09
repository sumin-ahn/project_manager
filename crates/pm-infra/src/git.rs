//! git 실행 (Python `infra/git.py` 의 `_board_git` 와 `subprocess.run(..., timeout=)` 대응).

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

/// `shutil.which(name)`.
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into()).split(';').map(str::to_string).collect()
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&path) {
        for ext in &exts {
            let candidate = dir.join(format!("{name}{ext}"));
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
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
