//! 검증 명령·라이브 시험 명령·플랫폼 칸 띄우기 (Python `verification.run` 과 `regression._run_regression_cmd` 의 `shell=True`).
//!
//! 셸은 Unix `/bin/sh -c <명령>`, Windows `ComSpec`(없으면 `<SystemRoot>\System32\cmd.exe`)의 `/c "<명령>"` 이다. 작업 폴더는 대상
//! 트리, 환경은 실행 맥락의 환경 전체에 `RUN_ENV_OVERRIDES` 를 얹는다. 시간 제한과 손자 프로세스 정리는 없다(Python 과 같다).
//! 출력을 물려주는 실행(`run_inherited`)은 띄우기 전에 모아 둔 표준 출력을 비운다(Python `print(..., flush=True)`).
//! 플랫폼 칸(`run_tee`)은 두 출력을 파이프로 받아 줄마다 되비추고 표준 출력 전체를 돌려준다. 줄 끝(`\r\n`, 홀로 `\r`)은 `\n` 으로
//! 바꾸고 줄마다 손실 디코드한다(Python `TextIOWrapper(encoding="utf-8", errors="replace", newline=None)`).

use crate::ctx::Ctx;
use crate::env::Env;
use crate::fs::FsError;
use crate::git::ChildStream;
use pm_core::exit::EngineError;
use std::io::Read;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;

/// 검증 명령이 받는 환경 — 파이썬 하위 프로세스의 입출력 인코딩을 UTF-8 로 맞춘다(Windows cp949 콘솔).
pub const RUN_ENV_OVERRIDES: [(&str, &str); 2] = [("PYTHONUTF8", "1"), ("PYTHONIOENCODING", "utf-8")];
/// 셸을 찾지 못했을 때의 오류(CPython `subprocess._execute_child` 의 `FileNotFoundError` 글).
const SHELL_NOT_FOUND: &str = "shell not found: neither %ComSpec% nor %SystemRoot% is set";
/// 출력 파이프를 한 번에 읽는 바이트 수.
const PIPE_CHUNK_BYTES: usize = 8 * 1024;

/// `<SystemRoot>\System32\cmd.exe` 를 잇는 꼬리.
const CMD_TAIL: &str = "System32\\cmd.exe";

/// Windows 셸 고르기(CPython 3.12 `subprocess.py` 1508~1529행) — 비지 않은 `ComSpec`, 없으면 `ntpath.join(SystemRoot, 'System32',
/// 'cmd.exe')` 이고 그 대체 경로가 절대 경로가 아니면 `FileNotFoundError`. 모든 OS 에서 시험하도록 경로 규칙을 글로 다룬다.
pub fn comspec_choice(comspec: Option<&str>, system_root: Option<&str>) -> Result<String, EngineError> {
    if let Some(comspec) = comspec.filter(|value| !value.is_empty()) {
        return Ok(comspec.to_string());
    }
    let root = system_root.unwrap_or("");
    let joined = if root.is_empty() {
        CMD_TAIL.to_string()
    } else if root.ends_with(['\\', '/']) {
        format!("{root}{CMD_TAIL}")
    } else {
        format!("{root}\\{CMD_TAIL}")
    };
    if !nt_is_absolute(&joined) {
        return Err(EngineError::new("FileNotFoundError", SHELL_NOT_FOUND));
    }
    Ok(joined)
}

/// Python 3.12 `ntpath.isabs` — 드라이브 뒤(또는 맨 앞)가 구분자로 시작한다.
fn nt_is_absolute(path: &str) -> bool {
    let rest = match path.as_bytes() {
        [letter, b':', ..] if letter.is_ascii_alphabetic() => &path[2..],
        _ => path,
    };
    rest.starts_with(['\\', '/'])
}

/// 셸 명령 하나. Unix 는 `/bin/sh -c <명령>`, Windows 는 고른 셸에 `/c "<명령>"`(인자를 따로 따옴표로 감싸지 않는다).
pub fn shell_command(env: &Env, command: &str) -> Result<Command, EngineError> {
    #[cfg(unix)]
    {
        let _unused_on_this_platform = env;
        let mut shell = Command::new("/bin/sh");
        shell.arg("-c").arg(command);
        Ok(shell)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let comspec = comspec_choice(env.get("ComSpec")?, env.get("SystemRoot")?)?;
        let mut shell = Command::new(comspec);
        shell.raw_arg(format!("/c \"{command}\""));
        Ok(shell)
    }
}

/// Python `returncode` — Unix 는 신호로 끝나면 `-신호`, 아니면 종료 코드. Windows 는 부호 없는 32비트 값이다.
pub fn exit_value(status: ExitStatus) -> Result<i64, EngineError> {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(code) = status.code() {
            return Ok(i64::from(code));
        }
        if let Some(signal) = status.signal() {
            return Ok(-i64::from(signal));
        }
        Err(EngineError::new("종료 상태", format!("종료 코드도 신호도 없는 끝남이다: {status}")))
    }
    #[cfg(windows)]
    {
        match status.code() {
            Some(code) => Ok(i64::from(code as u32)),
            None => Err(EngineError::new("종료 상태", format!("종료 코드가 없는 끝남이다: {status}"))),
        }
    }
}

fn child_stdio(stream: ChildStream) -> Stdio {
    match stream {
        ChildStream::Inherit => Stdio::inherit(),
        ChildStream::Null => Stdio::null(),
    }
}

/// 띄우기 실패(없는 작업 폴더 등) — Python 은 `subprocess` 가 던진 OS 오류의 traceback 이다.
fn spawn_error(error: std::io::Error, tree: &Path) -> EngineError {
    FsError::io(error, tree).into()
}

/// `verification.run(home, tree, command)` — 출력을 모으지 않고 물려준 표준 출력·오류로 흘린다. 표준 입력도 물려준다. 자식이
/// 끝나면 git 읽기 기억을 버린다(뒤의 HEAD·설정 읽기가 자식이 지난 뒤의 값을 본다).
pub fn run_inherited(ctx: &Ctx, tree: &Path, command: &str) -> Result<i64, EngineError> {
    ctx.out.flush();
    let streams = ctx.out.child_streams()?;
    let mut shell = shell_command(ctx.env, command)?;
    shell
        .current_dir(tree)
        .env_clear()
        .envs(ctx.env.iter())
        .envs(RUN_ENV_OVERRIDES)
        .stdin(Stdio::inherit())
        .stdout(child_stdio(streams.stdout))
        .stderr(child_stdio(streams.stderr));
    let status = shell.status().map_err(|error| spawn_error(error, tree))?;
    ctx.git.forget_remembered();
    exit_value(status)
}

/// 되비추며 받은 실행 결과 — 종료 값과 표준 출력 전체(줄 끝을 바꾼 글).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeeOutput {
    pub rc: i64,
    pub stdout: String,
}

/// 줄 끝을 바꾸며 줄을 잘라 내는 한 스트림의 상태.
#[derive(Default)]
struct LineSplitter {
    pending: Vec<u8>,
}

impl LineSplitter {
    /// 받은 바이트를 더하고 끝난 줄(줄 끝을 `\n` 하나로 바꾼 글)을 돌려준다. 끝(`eof`)이면 남은 조각도 내보낸다. 끝이 아닌데
    /// 마지막 바이트가 `\r` 이면 다음 바이트(`\n` 인지)를 기다린다.
    fn feed(&mut self, bytes: &[u8], eof: bool) -> Vec<String> {
        self.pending.extend_from_slice(bytes);
        let mut lines = Vec::new();
        let mut start = 0;
        let mut index = 0;
        while index < self.pending.len() {
            match self.pending[index] {
                b'\n' => {
                    lines.push(decoded_line(&self.pending[start..index]));
                    index += 1;
                    start = index;
                }
                b'\r' => {
                    if index + 1 == self.pending.len() && !eof {
                        break;
                    }
                    lines.push(decoded_line(&self.pending[start..index]));
                    index += if self.pending.get(index + 1) == Some(&b'\n') { 2 } else { 1 };
                    start = index;
                }
                _ => index += 1,
            }
        }
        self.pending.drain(..start);
        if eof && !self.pending.is_empty() {
            lines.push(String::from_utf8_lossy(&self.pending).into_owned());
            self.pending.clear();
        }
        lines
    }
}

fn decoded_line(bytes: &[u8]) -> String {
    format!("{}\n", String::from_utf8_lossy(bytes))
}

/// 파이프 하나를 끝까지 읽어 조각을 보낸다(끝은 빈 조각). 읽기 실패는 그 오류를 보낸다.
fn pump(index: usize, mut source: impl Read, sender: mpsc::Sender<(usize, std::io::Result<Vec<u8>>)>) {
    let mut buffer = vec![0u8; PIPE_CHUNK_BYTES];
    loop {
        match source.read(&mut buffer) {
            Ok(read) => {
                let finished = read == 0;
                if sender.send((index, Ok(buffer[..read].to_vec()))).is_err() || finished {
                    return;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => {
                let _receiver_gone = sender.send((index, Err(error)));
                return;
            }
        }
    }
}

/// `_run_regression_cmd(cmd, cwd, env)` — 표준 출력·오류를 줄마다 되비추고(표준 출력은 `Out::text`, 오류는 `Out::err_text`) 표준
/// 출력 전체를 돌려준다. 환경은 실행 맥락 환경에 `RUN_ENV_OVERRIDES` 와 `env_add` 를 얹는다. 표준 입력은 물려준다. 자식이 끝나고
/// 두 파이프가 닫힐 때까지 기다리고 git 읽기 기억을 버린다.
pub fn run_tee(ctx: &Ctx, tree: &Path, command: &str, env_add: &[(&str, &str)]) -> Result<TeeOutput, EngineError> {
    let mut shell = shell_command(ctx.env, command)?;
    shell
        .current_dir(tree)
        .env_clear()
        .envs(ctx.env.iter())
        .envs(RUN_ENV_OVERRIDES)
        .envs(env_add.iter().copied())
        .stdin(Stdio::inherit())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = shell.spawn().map_err(|error| spawn_error(error, tree))?;
    let (sender, receiver) = mpsc::channel();
    let stdout = child.stdout.take().expect("piped 로 띄운 표준 출력");
    let stderr = child.stderr.take().expect("piped 로 띄운 표준 오류");
    let stdout_sender = sender.clone();
    let readers = [
        std::thread::spawn(move || pump(0, stdout, stdout_sender)),
        std::thread::spawn(move || pump(1, stderr, sender)),
    ];
    let mut splitters = [LineSplitter::default(), LineSplitter::default()];
    let mut collected = String::new();
    let mut failure: Option<std::io::Error> = None;
    for (index, chunk) in receiver {
        let bytes = match chunk {
            Ok(bytes) => bytes,
            Err(error) => {
                failure.get_or_insert(error);
                continue;
            }
        };
        let eof = bytes.is_empty();
        for line in splitters[index].feed(&bytes, eof) {
            if index == 0 {
                ctx.out.text(&line);
                collected.push_str(&line);
            } else {
                ctx.out.err_text(&line);
            }
        }
    }
    for reader in readers {
        reader.join().map_err(|_| EngineError::new("RuntimeError", "출력 읽기 스레드가 끝나지 못했다"))?;
    }
    let status = child.wait().map_err(|error| spawn_error(error, tree))?;
    ctx.git.forget_remembered();
    if let Some(error) = failure {
        return Err(EngineError::new("OSError", format!("하위 프로세스 출력을 읽지 못했다: {error}")));
    }
    Ok(TeeOutput { rc: exit_value(status)?, stdout: collected })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ComSpec` 있음, 없음(SystemRoot 대체), 둘 다 없음(엔진 오류), 대체 경로가 절대 경로 아님.
    #[test]
    fn comspec_choice_follows_cpython() {
        assert_eq!(comspec_choice(Some("C:\\Windows\\system32\\cmd.exe"), None).unwrap(), "C:\\Windows\\system32\\cmd.exe");
        assert_eq!(comspec_choice(Some("cmd.exe"), Some("C:\\Windows")).unwrap(), "cmd.exe");
        assert_eq!(comspec_choice(Some(""), Some("C:\\Windows")).unwrap(), "C:\\Windows\\System32\\cmd.exe");
        assert_eq!(comspec_choice(None, Some("C:\\Windows\\")).unwrap(), "C:\\Windows\\System32\\cmd.exe");
        for root in [None, Some(""), Some("Windows"), Some("C:Windows")] {
            let error = comspec_choice(None, root).unwrap_err();
            assert_eq!((error.kind.as_str(), error.detail.as_str()), ("FileNotFoundError", SHELL_NOT_FOUND), "{root:?}");
        }
        assert_eq!(comspec_choice(None, Some("\\\\server\\share")).unwrap(), "\\\\server\\share\\System32\\cmd.exe");
    }

    #[test]
    fn overrides_are_the_two_python_encoding_keys() {
        assert_eq!(RUN_ENV_OVERRIDES, [("PYTHONUTF8", "1"), ("PYTHONIOENCODING", "utf-8")]);
    }

    /// 줄 끝 셋(`\n`, `\r\n`, 홀로 `\r`)을 `\n` 으로, 조각 경계의 `\r`·`\n` 은 다음 조각을 기다린다. 끝의 줄바꿈 없는 줄과 UTF-8 이 아닌
    /// 바이트(대체 글자).
    #[test]
    fn splitter_translates_newlines_across_chunks() {
        let mut splitter = LineSplitter::default();
        assert_eq!(splitter.feed(b"a\r", false), Vec::<String>::new());
        assert_eq!(splitter.feed(b"\nb\rc", false), ["a\n", "b\n"]);
        assert_eq!(splitter.feed(b"\n\xffd", false), ["c\n"]);
        assert_eq!(splitter.feed(b"", true), ["\u{fffd}d"]);
        let mut lone = LineSplitter::default();
        assert_eq!(lone.feed(b"x\r", true), ["x\n"]);
        let mut split_char = LineSplitter::default();
        assert_eq!(split_char.feed("한".as_bytes().split_at(1).0, false), Vec::<String>::new());
        assert_eq!(split_char.feed(&"한\n".as_bytes()[1..], false), ["한\n"]);
    }

    /// Unix 의 신호 끝남은 `-신호`, 종료 코드는 그대로다.
    #[cfg(unix)]
    #[test]
    fn exit_value_reports_codes_and_signals() {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(exit_value(ExitStatus::from_raw(3 << 8)).unwrap(), 3);
        assert_eq!(exit_value(ExitStatus::from_raw(9)).unwrap(), -9);
        assert_eq!(exit_value(ExitStatus::from_raw(0)).unwrap(), 0);
    }

    /// Windows 의 종료 코드는 부호 없는 32비트 값이다(2^31 이상도 양수).
    #[cfg(windows)]
    #[test]
    fn exit_value_is_unsigned_on_windows() {
        use std::os::windows::process::ExitStatusExt;
        assert_eq!(exit_value(ExitStatus::from_raw(0xC000_0005)).unwrap(), 0xC000_0005);
        assert_eq!(exit_value(ExitStatus::from_raw(3)).unwrap(), 3);
    }
}
