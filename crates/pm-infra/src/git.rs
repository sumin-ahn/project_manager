//! git 실행 (Python `infra/git.py` 의 실행 꼴 `_board_git`·`_git_run`·`_git_head_at`·`_cluster_current_branch`·
//! `_git_scope_run`, `infra/repo_files.real_git_runner`, `infra/worktree_git._real_git_runner` 대응).
//!
//! 실행기는 `GitRunner` 하나다. 실제 실행기(`RealGit`)는 시작 때 복사한 환경 변수 표와 호출이 덧붙인 값만으로 자식을
//! 띄우고, 종료 코드·표준 출력·표준 오류를 함께 돌려준다. `CachingGit` 은 한 프로세스 안에서 읽기 조회의 답을 다시 쓴다.

use crate::env::Env;
use crate::fs::{os_error_text, OS_ERROR_KIND};
use crate::paths::display;
use pm_core::exit::EngineError;
use pm_core::slot_git_rules::{timeout_setting, TimeoutSetting};
use pm_pycompat::pyfmt::{py_repr_str, py_repr_str_list, py_strip};
use pm_pycompat::pyyaml::py_float_repr;
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

pub const GIT_PROGRAM: &str = "git";
/// board git·`_git_run`·`_git_scope_run` 의 시간 제한(`_BOARD_GIT_TIMEOUT_SECONDS`).
pub const BOARD_GIT_TIMEOUT: Duration = Duration::from_secs(30);
/// worktree 계열 captured 실행의 기본 상한(`worktree_git._GIT_TIMEOUT_DEFAULT`).
pub const WORKTREE_GIT_TIMEOUT_DEFAULT: Duration = Duration::from_secs(1800);
/// `real_git_runner` 가 git 이 없을 때 돌려주는 글.
pub const GIT_MISSING_TEXT: &str = "git 바이너리를 찾을 수 없음 (PATH).";

/// 갇힌 git·대화형 worktree 계열 git 의 시간 제한 환경 변수(`worktree_git._resolve_git_timeout`).
pub const GIT_TIMEOUT_VAR: &str = "PM_GIT_TIMEOUT";
/// 자식이 끝나기를 기다리는 확인 간격(시간 제한이 있을 때).
const EXIT_POLL: Duration = Duration::from_millis(1);
/// `real_git_runner(force_c_locale=True)` 가 덧붙이는 환경 변수.
const C_LOCALE_ADDITIONS: [(&str, &str); 2] = [("LC_ALL", "C"), ("LANGUAGE", "")];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitOutput {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// git 호출 실패.
#[derive(Debug)]
pub enum GitError {
    /// 환경 표 PATH 에 git 이 없다.
    Missing,
    /// 찾은 git 을 띄우지 못했다.
    Spawn { program: PathBuf, error: std::io::Error },
    /// 시간 초과. 자식은 죽이고 거둔 뒤다.
    Timeout { argv: Vec<String>, after: Duration },
    /// 파이프 읽기·자식 거두기 실패.
    Io(std::io::Error),
}

impl GitError {
    /// 엔진 오류 줄의 분류 이름.
    pub fn type_name(&self) -> &'static str {
        match self {
            GitError::Missing | GitError::Spawn { .. } | GitError::Io(_) => OS_ERROR_KIND,
            GitError::Timeout { .. } => "시간 초과",
        }
    }
}

/// 초 표기 — 정수면 정수, 아니면 Python float 표기.
fn seconds_text(after: Duration) -> String {
    if after.subsec_nanos() == 0 {
        after.as_secs().to_string()
    } else {
        py_float_repr(after.as_secs_f64())
    }
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GitError::Missing => write!(f, "{} 실행 파일을 찾지 못했다", py_repr_str(GIT_PROGRAM)),
            GitError::Spawn { program, error } => match error.raw_os_error() {
                Some(_) => write!(f, "{}: {}", os_error_text(error), py_repr_str(&display(program))),
                None => f.write_str(&os_error_text(error)),
            },
            GitError::Timeout { argv, after } => {
                write!(f, "Command '{}' timed out after {} seconds", py_repr_str_list(argv), seconds_text(*after))
            }
            GitError::Io(error) => f.write_str(&os_error_text(error)),
        }
    }
}

impl From<GitError> for EngineError {
    fn from(error: GitError) -> Self {
        EngineError::new(error.type_name(), error.to_string())
    }
}

/// `git -C <cwd> <args>` 실행기. `env_add` 는 환경 표 위에 덧붙일 값, `timeout` 이 None 이면 끝까지 기다린다.
pub trait GitRunner {
    fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>)
        -> Result<GitOutput, GitError>;

    /// 대화형 `git -C <cwd> <args>`: 표준 입력은 물려주고 표준 출력·오류는 `streams` 대로 준다. 출력을 받지 않아 종료 코드만
    /// 돌려준다. 기본 구현은 `run` 의 종료 코드다(시험 실행기는 고치지 않아도 호출이 기록된다).
    fn run_interactive(&self, cwd: &Path, args: &[&str], _streams: ChildStreams, timeout: Option<Duration>)
        -> Result<i32, GitError> {
        self.run(cwd, args, &[], timeout).map(|output| output.code)
    }

    /// 기억한 읽기 답을 모두 버린다 — git 밖 자식 프로세스(검증 명령)가 끝난 뒤 부른다(자식이 HEAD·설정을 바꿨을 수 있다).
    /// 기억이 없는 실행기는 할 일이 없다.
    fn forget_remembered(&self) {}

    /// 기억한 답을 쓰지 않는 조회(판정과 쓰기 사이에 바뀌었는지 다시 읽는 자리). 기본 구현은 `run`.
    fn run_fresh(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>)
        -> Result<GitOutput, GitError> {
        self.run(cwd, args, env_add, timeout)
    }
}

// ── git 찾기 ─────────────────────────────────────────────────────────────

/// Windows 에서 `PATHEXT` 가 없거나 빈 값일 때의 실행 파일 확장자 (Python 3.12 `shutil._WIN_DEFAULT_PATHEXT`).
const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD;.VBS;.JS;.WS;.MSC";
const PATHEXT_SEPARATOR: char = ';';

/// `PATHEXT` 값을 확장자 목록으로 (`shutil.which`: 없거나 빈 값이면 기본값, 빈 항목은 버린다).
pub(crate) fn pathext_suffixes(value: Option<&str>) -> Vec<String> {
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

/// PATH 후보 하나가 실행 파일인가. 여러 후보에서 찾는 탐색이라 읽을 수 없는 후보는 그 자리에 없는 것으로 본다
/// (Python `shutil.which` 와 같다). "실패를 다른 값으로 바꾸지 않는다" 규칙의 명시 예외다(T-1100 PM 확인 6).
pub(crate) fn is_executable(p: &Path) -> bool {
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

// ── 실제 실행기 ──────────────────────────────────────────────────────────

/// Python `text=True, encoding="utf-8", errors="replace"` 와 같은 해석 — 깨진 바이트는 U+FFFD, 줄 끝은 `\n`.
fn decode_output(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n").replace('\r', "\n")
}

/// Python `returncode` — Unix 에서 신호로 끝나면 음수 신호 번호. 하네스 실행(`process`)도 쓴다.
pub(crate) fn exit_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return -signal;
        }
    }
    status.code().expect("신호로 끝나지 않은 프로세스는 종료 코드를 갖는다")
}

/// 실제 git 프로세스. git 위치는 만들 때 환경 표 PATH 로 한 번 찾는다.
pub struct RealGit<'a> {
    env: &'a Env,
    program: Option<PathBuf>,
}

impl<'a> RealGit<'a> {
    pub fn new(env: &'a Env) -> Result<RealGit<'a>, EngineError> {
        Ok(RealGit { env, program: which(GIT_PROGRAM, env)? })
    }

    /// 커밋 하나의 변경 내용의 값(`git patch-id --stable`). 재배치로 번호나 둘레의 줄이 바뀌어도 같다. 변경이 없는 커밋과 합친 커밋이면 빈 글이다.
    /// 다른 PC 의 `pm` 과 견주므로 사용자의 diff 설정을 따르지 않는다. diff 가 UTF-8 이 아닐 수 있어 두 git 을 파이프로 바로 잇는다.
    pub fn patch_id(&self, cwd: &Path, commit: &str) -> Result<String, EngineError> {
        let Some(program) = &self.program else { return Err(GitError::Missing.into()) };
        let git = |args: &[&str]| {
            let mut command = Command::new(program);
            command.arg("-C").arg(cwd).args(args).env_clear().envs(self.env.iter()).stderr(Stdio::null());
            command
        };
        let failed = |error| EngineError::from(GitError::Spawn { program: program.clone(), error });
        let mut show = git(&["show", "--format=", "-U0", "--no-color", "--no-renames", "--no-textconv", "--diff-algorithm=myers", "--src-prefix=a/", "--dst-prefix=b/", commit]).stdin(Stdio::null()).stdout(Stdio::piped()).spawn().map_err(failed)?;
        let diff = show.stdout.take().expect("piped 로 띄운 표준 출력");
        let read = git(&["patch-id", "--stable"]).stdin(diff).output().map_err(failed);
        let shown = show.wait().map_err(failed)?;
        let read = read?;
        if !shown.success() || !read.status.success() {
            return Err(EngineError::new("명령 실패", format!("커밋 {commit} 의 변경 내용의 값을 구하지 못했다 (git show {shown}, git patch-id {})", read.status)));
        }
        Ok(String::from_utf8_lossy(&read.stdout).split_whitespace().next().unwrap_or_default().to_string())
    }
}

/// Python 이 보이는 argv — `git -C <cwd> <args>`.
pub fn shown_argv(cwd: &Path, args: &[&str]) -> Vec<String> {
    let mut argv = vec![GIT_PROGRAM.to_string(), "-C".to_string(), display(cwd)];
    argv.extend(args.iter().map(|arg| arg.to_string()));
    argv
}

/// 뜻이 정해지지 않은 종료 코드 — Python `subprocess.CalledProcessError` 글 꼴의 엔진 오류. git 표준 오류의 마지막 빈 아닌
/// 줄이 있으면 원인 줄로 붙인다.
pub fn called_process_error(cwd: &Path, args: &[&str], output: &GitOutput) -> EngineError {
    let error = EngineError::new(
        "명령 실패",
        format!(
            "Command '{}' returned non-zero exit status {}.",
            py_repr_str_list(&shown_argv(cwd, args)),
            output.code
        ),
    );
    match output.stderr.lines().rev().map(py_strip).find(|line| !line.is_empty()) {
        Some(line) => error.caused_by(line),
        None => error,
    }
}

/// 시간 초과 — 자식(Windows 는 작업 개체 안의 자손까지)을 끝내고 거둔다.
fn time_out(child: &mut Child, job: &ChildJob, cwd: &Path, args: &[&str], after: Duration) -> GitError {
    if let Err(error) = job.terminate(child).and_then(|()| child.wait().map(|_| ())) {
        return GitError::Io(error);
    }
    GitError::Timeout { argv: shown_argv(cwd, args), after }
}

/// 띄운 git 과 그 자손의 묶음. Windows 는 작업 개체이고 그 밖의 OS 는 직접 자식 하나다(자손은 끝내지 않는다).
#[cfg(not(windows))]
struct ChildJob;

#[cfg(not(windows))]
impl ChildJob {
    fn create() -> std::io::Result<ChildJob> {
        Ok(ChildJob)
    }

    fn assign(&self, _child: &Child) -> std::io::Result<()> {
        Ok(())
    }

    fn terminate(&self, child: &mut Child) -> std::io::Result<()> {
        child.kill()
    }

    fn close(self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(windows)]
use crate::process::win::ChildJob;

impl GitRunner for RealGit<'_> {
    fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>)
        -> Result<GitOutput, GitError> {
        let Some(program) = &self.program else { return Err(GitError::Missing) };
        let job = ChildJob::create().map_err(GitError::Io)?;
        let mut child = Command::new(program)
            .arg("-C")
            .arg(cwd)
            .args(args)
            .env_clear()
            .envs(self.env.iter())
            .envs(env_add.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| GitError::Spawn { program: program.clone(), error })?;
        if let Err(error) = job.assign(&child) {
            // 넣지 못한 자식은 직접 끝내고 거둔 뒤 넣기 실패를 올린다.
            return Err(GitError::Io(child.kill().and_then(|()| child.wait().map(|_| ())).err().unwrap_or(error)));
        }
        // 파이프가 차서 멈추지 않게 두 파이프를 스레드 둘이 끝까지 읽는다.
        let (sender, receiver) = mpsc::channel::<(usize, std::io::Result<Vec<u8>>)>();
        let stdout: Box<dyn Read + Send> = Box::new(child.stdout.take().expect("표준 출력 파이프"));
        let stderr: Box<dyn Read + Send> = Box::new(child.stderr.take().expect("표준 오류 파이프"));
        for (index, mut pipe) in [stdout, stderr].into_iter().enumerate() {
            let sender = sender.clone();
            std::thread::spawn(move || {
                let mut buffer = Vec::new();
                let result = pipe.read_to_end(&mut buffer).map(|_| buffer);
                // 받는 쪽이 시간 초과로 떠났으면 보낼 곳이 없다 — 버리는 유일한 실패다.
                let _ = sender.send((index, result));
            });
        }
        drop(sender);
        // 시계 범위를 넘는 시간 제한(`PM_GIT_TIMEOUT` 의 아주 큰 값)은 끝까지 기다린다(덧셈 넘침으로 panic 하지 않는다).
        let deadline = timeout.and_then(|after| Instant::now().checked_add(after));
        let mut outputs: [Option<Vec<u8>>; 2] = [None, None];
        for _ in 0..outputs.len() {
            let received = match deadline {
                None => receiver.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(deadline) => receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())),
            };
            let (index, result) = match received {
                Ok(received) => received,
                Err(RecvTimeoutError::Timeout) => {
                    let after = timeout.expect("시간 제한이 있을 때만 시간 초과다");
                    let error = time_out(&mut child, &job, cwd, args, after);
                    return Err(job.close().err().map_or(error, GitError::Io));
                }
                Err(RecvTimeoutError::Disconnected) => unreachable!("읽기 스레드는 끝나기 전에 결과를 보낸다"),
            };
            outputs[index] = Some(result.map_err(GitError::Io)?);
        }
        let status = match deadline {
            None => child.wait().map_err(GitError::Io)?,
            Some(deadline) => loop {
                match child.try_wait().map_err(GitError::Io)? {
                    Some(status) => break status,
                    None if Instant::now() >= deadline => {
                        let error = time_out(&mut child, &job, cwd, args, timeout.expect("시간 제한"));
                        return Err(job.close().err().map_or(error, GitError::Io));
                    }
                    None => std::thread::sleep(EXIT_POLL),
                }
            },
        };
        job.close().map_err(GitError::Io)?;
        let [stdout, stderr] = outputs.map(|output| decode_output(&output.expect("두 파이프를 다 읽었다")));
        Ok(GitOutput { code: exit_code(status), stdout, stderr })
    }

    fn run_interactive(&self, cwd: &Path, args: &[&str], streams: ChildStreams, timeout: Option<Duration>)
        -> Result<i32, GitError> {
        real_run_interactive(self, cwd, args, streams, timeout)
    }
}

// ── 조회 결과 재사용 ─────────────────────────────────────────────────────

/// `symbolic-ref` 읽기 꼴이 받는 옵션.
const SYMBOLIC_REF_READ_OPTIONS: [&str; 3] = ["-q", "--quiet", "--short"];
/// `config` 읽기 꼴의 첫 인자.
const CONFIG_READ_OPTIONS: [&str; 3] = ["--get", "--get-all", "--get-regexp"];
/// `config` 읽기 꼴에서 출력 꼴만 바꾸는 옵션(읽는 대상은 그대로다).
const CONFIG_OUTPUT_OPTIONS: [&str; 2] = ["-z", "--null"];

/// 다시 써도 되는 조회인가 — ref·객체·설정만 읽고 작업 트리·index 를 읽지 않는 허용 목록의 꼴.
fn is_cacheable(args: &[&str]) -> bool {
    let Some((subcommand, rest)) = args.split_first() else { return false };
    let positional = rest.iter().filter(|arg| !arg.starts_with('-')).count();
    match *subcommand {
        "rev-parse" | "rev-list" | "ls-tree" | "show-ref" | "merge-base" => true,
        "symbolic-ref" => {
            rest.iter().all(|arg| !arg.starts_with('-') || SYMBOLIC_REF_READ_OPTIONS.contains(arg)) && positional == 1
        }
        "config" => match rest.first() {
            // 읽기 옵션 뒤는 위치 인자뿐이어야 한다(`--file`·`--blob`·`--global` 등은 읽는 대상을 바꾼다).
            Some(first) if CONFIG_READ_OPTIONS.contains(first) => {
                rest[1..].iter().all(|arg| !arg.starts_with('-') || CONFIG_OUTPUT_OPTIONS.contains(arg))
            }
            _ => rest.len() == 1 && positional == 1,
        },
        _ => false,
    }
}

#[derive(Hash, PartialEq, Eq)]
struct CacheKey {
    cwd: PathBuf,
    args: Vec<String>,
    env_add: Vec<(String, String)>,
}

/// 감싼 실행기의 읽기 조회 답을 한 프로세스 안에서 다시 쓴다. 허용 목록 밖 호출은 실행 전에 기억을 모두 버린다.
/// 실패(`Err`)는 기억하지 않는다. 키는 (작업 폴더 표기 그대로, argv, 덧붙임) 이고 시간 제한은 키가 아니다.
pub struct CachingGit<'a> {
    inner: &'a dyn GitRunner,
    memory: RefCell<HashMap<CacheKey, GitOutput>>,
}

impl<'a> CachingGit<'a> {
    pub fn new(inner: &'a dyn GitRunner) -> CachingGit<'a> {
        CachingGit { inner, memory: RefCell::new(HashMap::new()) }
    }
}

impl GitRunner for CachingGit<'_> {
    fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>)
        -> Result<GitOutput, GitError> {
        if !is_cacheable(args) {
            self.memory.borrow_mut().clear();
            return self.inner.run(cwd, args, env_add, timeout);
        }
        let key = cache_key(cwd, args, env_add);
        if let Some(remembered) = self.memory.borrow().get(&key) {
            return Ok(remembered.clone());
        }
        let output = self.inner.run(cwd, args, env_add, timeout)?;
        self.memory.borrow_mut().insert(key, output.clone());
        Ok(output)
    }

    fn run_interactive(&self, cwd: &Path, args: &[&str], streams: ChildStreams, timeout: Option<Duration>)
        -> Result<i32, GitError> {
        caching_run_interactive(self, cwd, args, streams, timeout)
    }

    fn run_fresh(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>)
        -> Result<GitOutput, GitError> {
        caching_run_fresh(self, cwd, args, env_add, timeout)
    }

    fn forget_remembered(&self) {
        self.memory.borrow_mut().clear();
    }
}

// ── Python 실행 꼴 ───────────────────────────────────────────────────────

/// `_git_run(argv, repo=)` — `(종료 코드, 표준 출력)`, git 이 없으면 None. 시간 제한 30초.
pub fn git_run(runner: &dyn GitRunner, repo: &Path, argv: &[&str]) -> Result<Option<(i32, String)>, GitError> {
    match runner.run(repo, argv, &[], Some(BOARD_GIT_TIMEOUT)) {
        Ok(output) => Ok(Some((output.code, output.stdout))),
        Err(GitError::Missing) => Ok(None),
        Err(error) => Err(error),
    }
}

/// `_git_head_at(cwd)` — HEAD sha, 실패·저장소 밖이면 빈 글. 시간 제한 없음(Python 과 같다). git 이 없으면 오류.
pub fn git_head_at(runner: &dyn GitRunner, cwd: &Path) -> Result<String, GitError> {
    let output = runner.run(cwd, &["rev-parse", "HEAD"], &[], None)?;
    Ok(if output.code == 0 { py_strip(&output.stdout).to_string() } else { String::new() })
}

/// `_cluster_current_branch(tree)` — 현재 브랜치. 분리된 HEAD·저장소 밖·git 없음은 None.
pub fn cluster_current_branch(runner: &dyn GitRunner, tree: &Path) -> Result<Option<String>, GitError> {
    let Some((code, stdout)) = git_run(runner, tree, &["symbolic-ref", "--quiet", "--short", "HEAD"])? else {
        return Ok(None);
    };
    let name = py_strip(&stdout);
    Ok((code == 0 && !name.is_empty()).then(|| name.to_string()))
}

/// `_git_scope_run(repo, args)` — `(종료 코드, 표준 출력)`. 시간 제한 30초, git 이 없으면 오류.
pub fn git_scope_run(runner: &dyn GitRunner, repo: &Path, args: &[&str]) -> Result<(i32, String), GitError> {
    let output = runner.run(repo, args, &[], Some(BOARD_GIT_TIMEOUT))?;
    Ok((output.code, output.stdout))
}

/// `git config --get` 의 "키 없음" 종료 코드.
const CONFIG_KEY_ABSENT: i32 = 1;

/// `_git_config_get(cwd, key)` — `git -C <cwd> config --get <key>` 의 값(여러 값이면 마지막, 앞뒤 공백을 뗀 값). 키 없음(1)과 빈
/// 값은 None 이다. 그 밖의 종료 코드(폴더 없음·설정 파일 깨짐 128 등)와 git 없음은 엔진 오류다(Python 은 None, D6). 시간 제한 없음.
pub fn git_config_get(runner: &dyn GitRunner, cwd: &Path, key: &str) -> Result<Option<String>, EngineError> {
    let args = ["config", "--get", key];
    let output = runner.run(cwd, &args, &[], None)?;
    match output.code {
        0 => Ok(Some(py_strip(&output.stdout).to_string()).filter(|value| !value.is_empty())),
        CONFIG_KEY_ABSENT => Ok(None),
        _ => Err(called_process_error(cwd, &args, &output)),
    }
}

// ── 도구 호출 가드의 저장소 조회 (R7-02, Python `infra/git.py` 의 `_git_rev_parse`·`_git_repo_root` 등) ─────────────
//
// git 이 0 이 아닌 코드로 끝나거나 출력이 비면 "답 없음" 이다(Python 과 같다). git 을 띄우지 못하면 엔진 오류다(Python 은
// "답 없음" 으로 바꿔 보호가 꺼졌다, D1).

/// 공용 저장소 git 폴더의 확장자와 그 부모 폴더 이름(`<PM 홈>/.repos/<이름>.git`).
const SHARED_REPOSITORY_SUFFIX: &str = "git";
const SHARED_REPOSITORIES_DIRNAME: &str = ".repos";
const PM_DIRNAME: &str = ".project_manager";
/// `git rev-parse --is-bare-repository --absolute-git-dir` 의 줄 수와 bare 표시.
const BARE_ANSWER_LINES: usize = 2;
const BARE_TRUE: &str = "true";

/// `_git_rev_parse(dir, *args)` — 앞뒤 공백을 뗀 표준 출력. 0 이 아닌 코드와 빈 출력은 None, git 을 띄우지 못하면 엔진 오류.
fn guard_rev_parse(git: &dyn GitRunner, dir: &Path, args: &[&str]) -> Result<Option<String>, EngineError> {
    let mut argv = vec!["rev-parse"];
    argv.extend_from_slice(args);
    let output = git.run(dir, &argv, &[], None)?;
    if output.code != 0 {
        return Ok(None);
    }
    Ok(Some(py_strip(&output.stdout).to_string()).filter(|text| !text.is_empty()))
}

/// `_git_repo_root(dir)` — 작업 트리 뿌리(실경로). `dir` 은 절대 경로다.
pub fn repo_root(git: &dyn GitRunner, dir: &Path) -> Result<Option<PathBuf>, EngineError> {
    match guard_rev_parse(git, dir, &["--show-toplevel"])? {
        Some(root) => Ok(Some(crate::paths::resolve_lenient(&dir.join(root))?)),
        None => Ok(None),
    }
}

/// `_shared_repository_root(dir)` — `dir` 이 PM 홈 공용 저장소(bare `<PM 홈>/.repos/<이름>.git`) 안이면 그 저장소 경로.
pub fn shared_repository_root(git: &dyn GitRunner, dir: &Path) -> Result<Option<PathBuf>, EngineError> {
    let Some(answer) = guard_rev_parse(git, dir, &["--is-bare-repository", "--absolute-git-dir"])? else { return Ok(None) };
    let lines: Vec<&str> = answer.lines().collect();
    if lines.len() != BARE_ANSWER_LINES || lines[0] != BARE_TRUE {
        return Ok(None);
    }
    let git_dir = crate::paths::resolve_lenient(&dir.join(lines[1]))?;
    let parent = git_dir.parent();
    if git_dir.extension().is_none_or(|suffix| suffix != SHARED_REPOSITORY_SUFFIX)
        || parent.and_then(Path::file_name).is_none_or(|name| name != SHARED_REPOSITORIES_DIRNAME)
    {
        return Ok(None);
    }
    let Some(pm_home) = parent.and_then(Path::parent) else { return Ok(None) };
    Ok(crate::fs::is_dir(&pm_home.join(PM_DIRNAME))?.then_some(git_dir))
}

/// `_git_commit_exists(dir, name)` — 이름이 커밋으로 풀리는가.
pub fn commit_exists(git: &dyn GitRunner, dir: &Path, name: &str) -> Result<bool, EngineError> {
    Ok(guard_rev_parse(git, dir, &["--verify", "--quiet", &format!("{name}^{{commit}}")])?.is_some())
}

/// `_git_local_branch_exists(dir, name)` — 로컬 브랜치가 있는가.
pub fn local_branch_exists(git: &dyn GitRunner, dir: &Path, name: &str) -> Result<bool, EngineError> {
    Ok(guard_rev_parse(git, dir, &["--verify", "--quiet", &format!("refs/heads/{name}")])?.is_some())
}

/// `_git_alias_value(invocation)` — `[-c <키=값> …] config --get alias.<이름>` 의 값. 키 없음(1)·빈 값은 None, 0·1 밖의
/// 종료 코드는 엔진 오류(Python `RuntimeError` 글).
pub fn alias_value(git: &dyn GitRunner, dir: &Path, config: &[String], name: &str) -> Result<Option<String>, EngineError> {
    let key = format!("alias.{name}");
    let mut argv: Vec<&str> = Vec::new();
    for value in config {
        argv.push("-c");
        argv.push(value);
    }
    argv.extend_from_slice(&["config", "--get", &key]);
    let output = git.run(dir, &argv, &[], None)?;
    match output.code {
        0 => Ok(Some(py_strip(&output.stdout).to_string()).filter(|value| !value.is_empty())),
        CONFIG_KEY_ABSENT => Ok(None),
        code => Err(EngineError::new("실행 오류", format!("git alias 조회 실패(rc={code}): {}", py_strip(&output.stderr)))),
    }
}

/// `_git_command_names(dir)` — git 명령 이름(내장과 PATH 의 `git-*`). 0 이 아니면 엔진 오류(Python `check=True`).
pub fn command_names(git: &dyn GitRunner, dir: &Path) -> Result<std::collections::BTreeSet<String>, EngineError> {
    let args = ["--list-cmds=main,others"];
    let output = git.run(dir, &args, &[], None)?;
    if output.code != 0 {
        return Err(called_process_error(dir, &args, &output));
    }
    Ok(output.stdout.split_whitespace().map(str::to_string).collect())
}

/// `_is_linked_worktree(dir)` — `--git-dir` 과 `--git-common-dir` 이 다른가(상대 값은 `dir` 기준으로 푼다). 둘 가운데 하나라도
/// 답이 없으면 거짓.
pub fn is_linked_worktree(git: &dyn GitRunner, dir: &Path) -> Result<bool, EngineError> {
    let git_dir = guard_rev_parse(git, dir, &["--git-dir"])?;
    let common_dir = guard_rev_parse(git, dir, &["--git-common-dir"])?;
    let (Some(git_dir), Some(common_dir)) = (git_dir, common_dir) else { return Ok(false) };
    let absolute = |value: &str| -> Result<PathBuf, EngineError> {
        let path = PathBuf::from(value);
        if path.is_absolute() { Ok(path) } else { crate::paths::resolve_lenient(&dir.join(path)) }
    };
    Ok(absolute(&git_dir)? != absolute(&common_dir)?)
}

/// `real_git_runner` 의 출력 방식(`GitOutputMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputMode {
    /// 표준 출력.
    Stdout,
    /// 표준 출력 뒤에 표준 오류.
    StdoutStderr,
    /// 성공이면 표준 출력, 실패면 표준 오류(비었으면 표준 출력).
    StdoutOrError,
}

/// `real_git_runner` 의 정책 묶음.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Captured {
    /// git 이 없을 때의 종료 코드.
    pub missing_rc: i32,
    pub timeout: Duration,
    pub output: OutputMode,
    /// `LC_ALL=C`, `LANGUAGE=` 를 덧붙인다.
    pub c_locale: bool,
}

impl Captured {
    /// `worktree_git._real_git_runner` — git 없음 1, `PM_GIT_TIMEOUT`(제한 없음이면 1800초), 표준 출력과 오류.
    pub fn worktree(env: &Env) -> Result<Captured, EngineError> {
        Ok(Captured {
            missing_rc: 1,
            timeout: env_git_timeout(env, GIT_TIMEOUT_VAR, WORKTREE_GIT_TIMEOUT_DEFAULT)?.unwrap_or(WORKTREE_GIT_TIMEOUT_DEFAULT),
            output: OutputMode::StdoutStderr,
            c_locale: false,
        })
    }
}

/// `real_git_runner(cwd, ...)(argv)` — `(종료 코드, 출력)`. git 이 없거나 찾은 git 이 사라졌으면 `missing_rc` 와 그 글이고,
/// 그 밖의 실행 실패(시간 초과 등)는 오류다.
pub fn run_captured(runner: &dyn GitRunner, cwd: &Path, argv: &[&str], how: &Captured) -> Result<(i32, String), GitError> {
    let additions: &[(&str, &str)] = if how.c_locale { &C_LOCALE_ADDITIONS } else { &[] };
    let output = match runner.run(cwd, argv, additions, Some(how.timeout)) {
        Ok(output) => output,
        Err(GitError::Missing) => return Ok((how.missing_rc, GIT_MISSING_TEXT.to_string())),
        Err(GitError::Spawn { program, error }) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((how.missing_rc, GitError::Spawn { program, error }.to_string()));
        }
        Err(error) => return Err(error),
    };
    let text = match how.output {
        OutputMode::Stdout => output.stdout,
        OutputMode::StdoutStderr => output.stdout + &output.stderr,
        OutputMode::StdoutOrError if output.code == 0 || output.stderr.is_empty() => output.stdout,
        OutputMode::StdoutOrError => output.stderr,
    };
    Ok((output.code, text))
}

/// `_resolve_git_timeout`·`_resolve_submodule_timeout` — 변수가 없으면 `default`, 제한 없음 낱말·0 이하면 None, 양의 정수(Python
/// `int` 규칙: 유니코드 10진 숫자, `_`, 앞뒤 공백)면 그 초, 읽지 못하면 `default`(규칙은 `slot_git_rules::timeout_setting`, 비교
/// 자료 묶음 `submodule_timeout`). u64 초를 넘는 값은 `Duration::MAX`(끝까지 기다림)다. 값이 UTF-8 이 아니면 엔진 오류.
pub fn env_git_timeout(env: &Env, name: &str, default: Duration) -> Result<Option<Duration>, EngineError> {
    Ok(match timeout_setting(env.get(name)?, default.as_secs()) {
        TimeoutSetting::Unlimited => None,
        TimeoutSetting::Seconds(digits) => Some(digits.parse().map_or(Duration::MAX, Duration::from_secs)),
    })
}

// ── 대화형 실행·clone 실행·submodule 시간 제한 (R3-03) ─────────────────────

/// clone 실행의 시간 제한(`git.GIT_TIMEOUT_SECONDS`).
pub const CLONE_GIT_TIMEOUT: Duration = Duration::from_secs(600);
/// submodule 받기의 시간 제한 환경 변수와 기본값(`worktree_git._resolve_submodule_timeout`).
pub const SUBMODULE_TIMEOUT_VAR: &str = "PM_SUBMODULE_TIMEOUT";
pub const SUBMODULE_GIT_TIMEOUT_DEFAULT: Duration = Duration::from_secs(3600);

/// 대화형 git 에 줄 스트림 하나 — 물려주기, 또는 닫힌 스트림 대신 null 장치.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildStream {
    Inherit,
    Null,
}

/// 대화형 git 의 표준 출력·오류.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChildStreams {
    pub stdout: ChildStream,
    pub stderr: ChildStream,
}

impl ChildStream {
    fn stdio(self) -> Stdio {
        match self {
            ChildStream::Inherit => Stdio::inherit(),
            ChildStream::Null => Stdio::null(),
        }
    }
}

/// `RealGit::run_interactive` — `git -C cwd args`, 환경은 `run` 과 같은 표, 표준 입력은 물려준다. 시간 초과는 `run` 과 같은 길
/// (Windows 는 작업 개체로 자손까지, 그 밖은 직접 띄운 git 만 끝낸다). 시간 제한이 시계 범위를 넘으면 끝까지 기다린다
/// (Python 의 대화형 `subprocess.run(timeout=큰 수)` 도 끝까지 기다린다).
fn real_run_interactive(git: &RealGit<'_>, cwd: &Path, args: &[&str], streams: ChildStreams, timeout: Option<Duration>)
    -> Result<i32, GitError> {
    let Some(program) = &git.program else { return Err(GitError::Missing) };
    let job = ChildJob::create().map_err(GitError::Io)?;
    let mut child = Command::new(program)
        .arg("-C")
        .arg(cwd)
        .args(args)
        .env_clear()
        .envs(git.env.iter())
        .stdin(Stdio::inherit())
        .stdout(streams.stdout.stdio())
        .stderr(streams.stderr.stdio())
        .spawn()
        .map_err(|error| GitError::Spawn { program: program.clone(), error })?;
    if let Err(error) = job.assign(&child) {
        return Err(GitError::Io(child.kill().and_then(|()| child.wait().map(|_| ())).err().unwrap_or(error)));
    }
    let deadline = timeout.and_then(|after| Instant::now().checked_add(after).map(|deadline| (deadline, after)));
    let status = match deadline {
        None => child.wait().map_err(GitError::Io)?,
        Some((deadline, after)) => loop {
            match child.try_wait().map_err(GitError::Io)? {
                Some(status) => break status,
                None if Instant::now() >= deadline => {
                    let error = time_out(&mut child, &job, cwd, args, after);
                    return Err(job.close().err().map_or(error, GitError::Io));
                }
                None => std::thread::sleep(EXIT_POLL),
            }
        },
    };
    job.close().map_err(GitError::Io)?;
    Ok(exit_code(status))
}

fn cache_key(cwd: &Path, args: &[&str], env_add: &[(&str, &str)]) -> CacheKey {
    CacheKey {
        cwd: cwd.to_path_buf(),
        args: args.iter().map(|arg| arg.to_string()).collect(),
        env_add: env_add.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect(),
    }
}

/// `CachingGit::run_interactive` — 대화형 호출은 모두 쓰기다. 기억을 모두 버리고 감싼 실행기에 넘긴다.
fn caching_run_interactive(git: &CachingGit<'_>, cwd: &Path, args: &[&str], streams: ChildStreams, timeout: Option<Duration>)
    -> Result<i32, GitError> {
    git.memory.borrow_mut().clear();
    git.inner.run_interactive(cwd, args, streams, timeout)
}

/// `CachingGit::run_fresh` — 그 키의 기억만 버리고 감싼 실행기의 `run` 으로 돌린 뒤, 기억해도 되는 조회면 새 답을 기억한다.
fn caching_run_fresh(git: &CachingGit<'_>, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>)
    -> Result<GitOutput, GitError> {
    let key = cache_key(cwd, args, env_add);
    git.memory.borrow_mut().remove(&key);
    let output = git.inner.run(cwd, args, env_add, timeout)?;
    if is_cacheable(args) {
        git.memory.borrow_mut().insert(key, output.clone());
    } else {
        git.memory.borrow_mut().clear();
    }
    Ok(output)
}

impl Captured {
    /// `git._real_clone_runner` — git 없음 1, 600초, 표준 출력과 오류. 작업 폴더는 부르는 쪽이 `ctx.cwd` 로 준다.
    pub fn clone_runner() -> Captured {
        Captured { missing_rc: 1, timeout: CLONE_GIT_TIMEOUT, output: OutputMode::StdoutStderr, c_locale: false }
    }
}

#[cfg(test)]
pub(crate) mod scripted {
    //! 시험용 가짜 실행기 — argv 하나마다 정한 답, 표 밖 호출은 패닉, 호출을 기록한다.
    use super::*;

    pub type Call = (PathBuf, Vec<String>, Vec<(String, String)>, Option<Duration>);
    type Answer = Box<dyn Fn() -> Result<GitOutput, GitError>>;

    pub struct ScriptedGit {
        answers: Vec<(Vec<String>, Answer)>,
        pub calls: RefCell<Vec<Call>>,
    }

    impl ScriptedGit {
        pub fn new() -> ScriptedGit {
            ScriptedGit { answers: Vec::new(), calls: RefCell::new(Vec::new()) }
        }

        pub fn answer(mut self, argv: &[&str], answer: impl Fn() -> Result<GitOutput, GitError> + 'static) -> Self {
            self.answers.push((argv.iter().map(|arg| arg.to_string()).collect(), Box::new(answer)));
            self
        }

        pub fn count(&self, argv: &[&str]) -> usize {
            self.calls.borrow().iter().filter(|(_, args, _, _)| args == argv).count()
        }
    }

    pub fn ok(code: i32, stdout: &str, stderr: &str) -> Result<GitOutput, GitError> {
        Ok(GitOutput { code, stdout: stdout.to_string(), stderr: stderr.to_string() })
    }

    /// 실제 git 위의 시험용 감싸개 — `prefix` 로 시작하는 argv 만 `answer` 가 답하고(감싼 실행기를 받아 먼저 돌릴 수도
    /// 있다) 나머지는 감싼 실행기로 보낸다. 실제 git 으로 만들 수 없는 실패(시간 초과, 띄우기 실패)를 흉내낸다. 호출마다
    /// 인자와 부르는 쪽이 넘긴 추가 환경을 기록한다.
    pub struct Intercept<'a> {
        inner: &'a dyn GitRunner,
        rules: Vec<(Vec<String>, InterceptAnswer)>,
        pub calls: RefCell<Vec<InterceptCall>>,
    }

    /// `Intercept` 가 기록한 호출 하나(인자, 추가 환경).
    pub type InterceptCall = (Vec<String>, Vec<(String, String)>);

    type InterceptAnswer = Box<dyn Fn(&dyn GitRunner, &Path, &[&str]) -> Result<GitOutput, GitError>>;

    impl<'a> Intercept<'a> {
        pub fn new(inner: &'a dyn GitRunner) -> Intercept<'a> {
            Intercept { inner, rules: Vec::new(), calls: RefCell::new(Vec::new()) }
        }

        pub fn on(
            mut self,
            prefix: &[&str],
            answer: impl Fn(&dyn GitRunner, &Path, &[&str]) -> Result<GitOutput, GitError> + 'static,
        ) -> Self {
            self.rules.push((prefix.iter().map(|arg| arg.to_string()).collect(), Box::new(answer)));
            self
        }

        pub fn count_prefix(&self, prefix: &[&str]) -> usize {
            self.calls.borrow().iter().filter(|(args, _)| args.len() >= prefix.len() && args[..prefix.len()] == *prefix).count()
        }
    }

    impl GitRunner for Intercept<'_> {
        fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>)
            -> Result<GitOutput, GitError> {
            self.calls.borrow_mut().push((
                args.iter().map(|arg| arg.to_string()).collect(),
                env_add.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect(),
            ));
            let matched = self
                .rules
                .iter()
                .find(|(prefix, _)| args.len() >= prefix.len() && args[..prefix.len()].iter().zip(prefix).all(|(a, p)| a == p));
            match matched {
                Some((_, answer)) => answer(self.inner, cwd, args),
                None => self.inner.run(cwd, args, env_add, timeout),
            }
        }
    }

    /// 시간 초과 오류(시험용).
    pub fn timed_out(cwd: &Path, args: &[&str], after: Duration) -> Result<GitOutput, GitError> {
        Err(GitError::Timeout { argv: shown_argv(cwd, args), after })
    }

    impl GitRunner for ScriptedGit {
        fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>)
            -> Result<GitOutput, GitError> {
            self.calls.borrow_mut().push((
                cwd.to_path_buf(),
                args.iter().map(|arg| arg.to_string()).collect(),
                env_add.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect(),
                timeout,
            ));
            let (_, answer) = self
                .answers
                .iter()
                .find(|(argv, _)| argv == args)
                .unwrap_or_else(|| panic!("표에 없는 git 호출: {args:?}"));
            answer()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::scripted::{ok, ScriptedGit};
    use super::*;
    use crate::tempdir::TempDir;
    use std::ffi::OsString;

    // ── 도구 호출 가드의 저장소 조회 (R7-02) ────────────────────────────────

    fn missing() -> Result<GitOutput, GitError> {
        Err(GitError::Missing)
    }

    /// Python `test_is_linked_worktree_*`(가짜 실행기 넷): 다른 폴더면 참, 같은 폴더·git 실패면 거짓, git 을 띄우지 못하면
    /// 엔진 오류(D1, Python 은 거짓).
    #[test]
    fn guard_query_linked_worktree_compares_git_dirs() {
        // 이 OS 의 절대 경로 뿌리(Windows 는 드라이브가 있어야 절대 경로다).
        let root = Path::new(if cfg!(windows) { "C:\\r" } else { "/r" });
        let dir = &root.join("work").join("code_1");
        let answer = |path: PathBuf| format!("{}\n", display(&path));
        let (worktree_git_dir, common_dir) = (answer(root.join(".repos").join("code.git").join("worktrees").join("code_1")), answer(root.join(".repos").join("code.git")));
        let linked = ScriptedGit::new()
            .answer(&["rev-parse", "--git-dir"], move || ok(0, &worktree_git_dir, ""))
            .answer(&["rev-parse", "--git-common-dir"], move || ok(0, &common_dir, ""));
        assert!(is_linked_worktree(&linked, dir).unwrap());
        let (own_git_dir, own_common_dir) = (answer(root.join(".git")), answer(root.join(".git")));
        let same = ScriptedGit::new()
            .answer(&["rev-parse", "--git-dir"], move || ok(0, &own_git_dir, ""))
            .answer(&["rev-parse", "--git-common-dir"], move || ok(0, &own_common_dir, ""));
        assert!(!is_linked_worktree(&same, dir).unwrap());
        let failing = ScriptedGit::new()
            .answer(&["rev-parse", "--git-dir"], || ok(128, "", "fatal: not a git repository"))
            .answer(&["rev-parse", "--git-common-dir"], || ok(128, "", "fatal"));
        assert!(!is_linked_worktree(&failing, dir).unwrap());
        let absent = ScriptedGit::new().answer(&["rev-parse", "--git-dir"], missing);
        assert_eq!(is_linked_worktree(&absent, dir).unwrap_err().kind, "OS 오류");
    }

    /// 실제 git — linked worktree 는 참, 주 checkout 과 저장소 아닌 폴더는 거짓(Python `test_is_linked_worktree_real_*`,
    /// `test_non_git_tree_no_false_positive`). 상대 `--git-dir`(`.git`)은 대상 폴더 기준으로 푼다.
    #[test]
    fn guard_query_linked_worktree_on_real_repositories() {
        let dir = TempDir::new();
        // Windows 의 TempDir 은 `\\?\` 꼴이고 git 은 그 꼴의 경로 인자(`worktree add <경로>`)를 읽지 못한다. 앞붙임을 뗀다.
        let root = crate::harness::delegate_fixture::plain_path(&crate::paths::resolve_lenient(dir.path()).unwrap());
        let env = hermetic_env(&root, &[]);
        let git = RealGit::new(&env).unwrap();
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let run = |cwd: &Path, args: &[&str]| assert_eq!(git.run(cwd, args, &[], None).unwrap().code, 0, "{args:?}");
        run(&home, &["init", "-q"]);
        run(&home, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        run(&home, &["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "--allow-empty", "-m", "i"]);
        let linked = root.join("linked");
        run(&home, &["worktree", "add", "-q", "--detach", &display(&linked)]);
        assert!(is_linked_worktree(&git, &linked).unwrap());
        assert!(!is_linked_worktree(&git, &home).unwrap());
        let plain = root.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert!(!is_linked_worktree(&git, &plain).unwrap());
        assert_eq!(repo_root(&git, &linked).unwrap(), Some(linked.clone()));
        assert_eq!(repo_root(&git, &plain).unwrap(), None);
        assert_eq!(repo_root(&git, &root.join("missing")).unwrap(), None);
    }

    /// rev-parse 계열의 0 아닌 코드는 답 없음, 띄우지 못함은 엔진 오류. `config --get` 은 1 이 없음이고 0·1 밖은 Python 글의
    /// 엔진 오류. `--list-cmds` 는 0 이 아니면 엔진 오류. 공용 저장소는 `.repos/<이름>.git` 이고 그 위에 `.project_manager` 가
    /// 있어야 한다.
    #[test]
    fn guard_query_codes_follow_python() {
        let dir = Path::new("/r");
        let answers = ScriptedGit::new()
            .answer(&["rev-parse", "--verify", "--quiet", "main^{commit}"], || ok(0, "abc\n", ""))
            .answer(&["rev-parse", "--verify", "--quiet", "nosuch^{commit}"], || ok(1, "", ""))
            .answer(&["rev-parse", "--verify", "--quiet", "refs/heads/main"], || ok(0, "abc\n", ""))
            .answer(&["rev-parse", "--verify", "--quiet", "refs/heads/x"], || ok(1, "", ""))
            .answer(&["-c", "alias.k=v", "config", "--get", "alias.nuke"], || ok(0, " reset --hard \n", ""))
            .answer(&["config", "--get", "alias.none"], || ok(1, "", ""))
            .answer(&["config", "--get", "alias.empty"], || ok(0, "  \n", ""))
            .answer(&["config", "--get", "alias.broken"], || ok(3, "", "fatal: bad config line 2\n"))
            .answer(&["--list-cmds=main,others"], || ok(0, "add\nstatus\n  commit\n", ""));
        assert!(commit_exists(&answers, dir, "main").unwrap());
        assert!(!commit_exists(&answers, dir, "nosuch").unwrap());
        assert!(local_branch_exists(&answers, dir, "main").unwrap());
        assert!(!local_branch_exists(&answers, dir, "x").unwrap());
        assert_eq!(alias_value(&answers, dir, &["alias.k=v".to_string()], "nuke").unwrap().as_deref(), Some("reset --hard"));
        assert_eq!(alias_value(&answers, dir, &[], "none").unwrap(), None);
        assert_eq!(alias_value(&answers, dir, &[], "empty").unwrap(), None);
        let error = alias_value(&answers, dir, &[], "broken").unwrap_err();
        assert_eq!((error.kind.as_str(), error.detail.as_str()), ("실행 오류", "git alias 조회 실패(rc=3): fatal: bad config line 2"));
        assert_eq!(command_names(&answers, dir).unwrap().into_iter().collect::<Vec<_>>(), ["add", "commit", "status"]);
        let failing = ScriptedGit::new()
            .answer(&["--list-cmds=main,others"], || ok(129, "", "usage"))
            .answer(&["rev-parse", "--verify", "--quiet", "main^{commit}"], missing)
            .answer(&["config", "--get", "alias.x"], missing);
        assert_eq!(command_names(&failing, dir).unwrap_err().kind, "명령 실패");
        assert_eq!(commit_exists(&failing, dir, "main").unwrap_err().kind, "OS 오류");
        assert_eq!(alias_value(&failing, dir, &[], "x").unwrap_err().kind, "OS 오류");
    }

    #[test]
    fn guard_query_shared_repository_needs_the_pm_home_layout() {
        let dir = TempDir::new();
        let root = crate::paths::resolve_lenient(dir.path()).unwrap();
        let home = root.join("H");
        let bare = home.join(".repos").join("code.git");
        std::fs::create_dir_all(&bare).unwrap();
        let answer = format!("true\n{}\n", display(&bare));
        let bare_answer = answer.clone();
        let git = ScriptedGit::new().answer(&["rev-parse", "--is-bare-repository", "--absolute-git-dir"], move || ok(0, &bare_answer, ""));
        assert_eq!(shared_repository_root(&git, &bare).unwrap(), None, ".project_manager 가 없다");
        std::fs::create_dir_all(home.join(".project_manager")).unwrap();
        assert_eq!(shared_repository_root(&git, &bare).unwrap(), Some(bare.clone()));
        let not_bare = ScriptedGit::new().answer(&["rev-parse", "--is-bare-repository", "--absolute-git-dir"], || ok(0, "false\n/x/.git\n", ""));
        assert_eq!(shared_repository_root(&not_bare, &bare).unwrap(), None);
        let other = root.join("other.git");
        std::fs::create_dir_all(&other).unwrap();
        let other_answer = format!("true\n{}\n", display(&other));
        let elsewhere = ScriptedGit::new().answer(&["rev-parse", "--is-bare-repository", "--absolute-git-dir"], move || ok(0, &other_answer, ""));
        assert_eq!(shared_repository_root(&elsewhere, &other).unwrap(), None);
    }

    #[test]
    fn pathext_suffixes_follow_python_shutil_which() {
        let default = [".COM", ".EXE", ".BAT", ".CMD", ".VBS", ".JS", ".WS", ".MSC"];
        assert_eq!(pathext_suffixes(None), default);
        assert_eq!(pathext_suffixes(Some("")), default);
        assert_eq!(pathext_suffixes(Some(".EXE;;.CMD;")), [".EXE", ".CMD"]);
        assert_eq!(pathext_suffixes(Some(".py")), [".py"]);
    }

    // ── 실제 git 과 가짜 git 스크립트 ─────────────────────────────────────

    /// 프로세스 환경에만 있고 환경 표에는 넣지 않는 변수.
    const PROCESS_ONLY: &str = "CARGO_PKG_NAME";

    /// 시험 프로세스 환경에서 git 설정·탐색에 닿는 값을 끊은 환경 표. 덧붙인 값이 앞의 같은 이름을 덮는다.
    fn hermetic_env(dir: &Path, extra: &[(&str, OsString)]) -> Env {
        let mut pairs: Vec<(OsString, OsString)> = std::env::vars_os()
            .filter(|(name, _)| {
                let name = name.to_string_lossy().to_ascii_uppercase();
                !name.starts_with("GIT_") && name != PROCESS_ONLY && name != "XDG_CONFIG_HOME"
            })
            .collect();
        // 전역 설정 없음: `.gitconfig` 없는 폴더를 홈으로 둔다(git 2.25 는 전역 설정 파일을 가리키는 환경 변수(2.32 부터)를 읽지 않는다).
        let fixed: [(&str, OsString); 7] = [
            ("HOME", dir.join("no-gitconfig").into_os_string()),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
            ("GIT_CEILING_DIRECTORIES", dir.as_os_str().to_os_string()),
            ("LC_ALL", "C".into()),
            ("LANGUAGE", "".into()),
            ("GIT_AUTHOR_NAME", "t".into()),
            ("GIT_COMMITTER_NAME", "t".into()),
        ];
        for (name, value) in fixed.into_iter().chain(extra.iter().cloned()) {
            pairs.retain(|(key, _)| !key.to_string_lossy().eq_ignore_ascii_case(name));
            pairs.push((name.into(), value));
        }
        Env::from_pairs(pairs)
    }

    /// 시험이 저장소를 꾸미는 git — 같은 격리 환경으로 돌리고 실패하면 시험 실패.
    fn setup_git(env: &Env, cwd: &Path, args: &[&str]) -> String {
        let git = RealGit::new(env).unwrap();
        let mut full = vec!["-c", "user.email=t@t", "-c", "user.name=t", "-c", "core.autocrlf=false"];
        full.extend(args);
        let output = git.run(cwd, &full, &[], None).unwrap();
        assert_eq!(output.code, 0, "git {args:?}: {}", output.stderr);
        output.stdout
    }

    /// 파일 하나를 커밋한 임시 저장소(브랜치 main).
    fn repository(dir: &Path, env: &Env, files: &[(&str, &[u8])]) -> PathBuf {
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        setup_git(env, &repo, &["init", "-q"]);
        setup_git(env, &repo, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        for (name, bytes) in files {
            std::fs::write(repo.join(name), bytes).unwrap();
        }
        setup_git(env, &repo, &["add", "-A"]);
        setup_git(env, &repo, &["commit", "-q", "-m", "init"]);
        repo
    }

    /// 임시 폴더에 가짜 `git` 을 둔다(Unix `sh`, Windows `git.cmd`). 돌려주는 값은 그 폴더다.
    fn fake_git(dir: &Path, unix_body: &str, windows_body: &str) -> PathBuf {
        let bin = dir.join("fake-bin");
        std::fs::create_dir_all(&bin).unwrap();
        if cfg!(windows) {
            std::fs::write(bin.join("git.cmd"), format!("@echo off\r\n{windows_body}\r\n")).unwrap();
        } else {
            crate::fake_exec::write_executable(&bin.join("git"), &format!("#!/bin/sh\n{unix_body}\n"));
        }
        bin
    }

    /// PATH 를 `bin` 하나로 둔 환경 표(git 없음 시험).
    fn env_with_only_path(dir: &Path, bin: &Path) -> Env {
        hermetic_env(dir, &[("PATH", bin.as_os_str().to_os_string())])
    }

    /// PATH 맨 앞에 `bin` 을 둔 환경 표(가짜 git 시험. 스크립트가 쓰는 sleep·ping 은 원래 PATH 에서 찾는다).
    fn env_with_path(dir: &Path, bin: &Path, extra: &[(&str, OsString)]) -> Env {
        let mut paths = vec![bin.to_path_buf()];
        paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
        let mut all: Vec<(&str, OsString)> = vec![("PATH", std::env::join_paths(paths).unwrap())];
        all.extend(extra.iter().cloned());
        hermetic_env(dir, &all)
    }

    #[test]
    fn real_git_reports_code_stdout_stderr() {
        let d = TempDir::new();
        let env = hermetic_env(d.path(), &[]);
        let repo = repository(d.path(), &env, &[("a.txt", b"a\n")]);
        let git = RealGit::new(&env).unwrap();
        let missing = git.run(&repo, &["rev-parse", "--verify", "nope"], &[], Some(BOARD_GIT_TIMEOUT)).unwrap();
        assert_eq!((missing.code, missing.stdout.as_str()), (128, ""));
        assert_eq!(missing.stderr, "fatal: Needed a single revision\n");
        let quiet = git.run(&repo, &["rev-parse", "--verify", "--quiet", "nope"], &[], None).unwrap();
        assert_eq!(quiet, GitOutput { code: 1, stdout: String::new(), stderr: String::new() });
        let branch = git.run(&repo, &["rev-parse", "--abbrev-ref", "HEAD"], &[], None).unwrap();
        assert_eq!(branch, GitOutput { code: 0, stdout: "main\n".into(), stderr: String::new() });
    }

    #[test]
    fn real_git_turns_crlf_and_cr_into_lf() {
        let d = TempDir::new();
        let env = hermetic_env(d.path(), &[]);
        let repo = repository(
            d.path(),
            &env,
            &[("crlf.txt", b"a\r\nb\r\n"), ("cr.txt", b"a\rb\r"), ("bad.txt", b"ok \xff\xfe \xed\xa0\x80 \xc3 end\n")],
        );
        let git = RealGit::new(&env).unwrap();
        let show = |name: &str| git.run(&repo, &["show", &format!("HEAD:{name}")], &[], None).unwrap().stdout;
        assert_eq!(show("crlf.txt"), "a\nb\n");
        assert_eq!(show("cr.txt"), "a\nb\n");
        // CPython 3.12 `decode("utf-8", errors="replace")` 결과(설계 실측 6).
        assert_eq!(show("bad.txt"), "ok \u{fffd}\u{fffd} \u{fffd}\u{fffd}\u{fffd} \u{fffd} end\n");
    }

    #[test]
    fn real_git_passes_env_table_and_additions() {
        // cargo 는 시험 프로세스에 CARGO_PKG_NAME 을 준다. 환경 표에서는 뺀다 — 자식이 그 값을 받으면 프로세스 환경을 쓴 것이다.
        assert!(std::env::var_os(PROCESS_ONLY).is_some(), "시험 전제: {PROCESS_ONLY} 가 프로세스 환경에 있다");
        let d = TempDir::new();
        let bin = fake_git(
            d.path(),
            &format!("printf '%s|%s|%s' \"$PM_PROBE\" \"$LC_ALL\" \"${{{PROCESS_ONLY}-unset}}\""),
            &format!("echo %PM_PROBE%^|%LC_ALL%^|%{PROCESS_ONLY}%"),
        );
        let env = env_with_path(d.path(), &bin, &[("PM_PROBE", "from-table".into())]);
        let git = RealGit::new(&env).unwrap();
        let output = git.run(d.path(), &["x"], &[("LC_ALL", "C.UTF-8")], None).unwrap();
        let shown = output.stdout.trim_end();
        if cfg!(windows) {
            // 배치 파일 안에서 정의되지 않은 `%이름%` 은 빈 글로 펼쳐진다.
            assert_eq!(shown, "from-table|C.UTF-8|");
        } else {
            assert_eq!(shown, "from-table|C.UTF-8|unset");
        }
    }

    #[test]
    fn real_git_missing_from_path_is_missing() {
        let d = TempDir::new();
        let empty = d.path().join("empty-bin");
        std::fs::create_dir_all(&empty).unwrap();
        let env = env_with_only_path(d.path(), &empty);
        let git = RealGit::new(&env).unwrap();
        assert!(matches!(git.run(d.path(), &["--version"], &[], None), Err(GitError::Missing)));
    }

    #[test]
    fn real_git_times_out_and_reaps() {
        let d = TempDir::new();
        let bin = fake_git(d.path(), "exec sleep 5", "ping -n 6 127.0.0.1 >nul");
        let env = env_with_path(d.path(), &bin, &[]);
        let git = RealGit::new(&env).unwrap();
        let started = Instant::now();
        let result = git.run(d.path(), &["fetch", "origin"], &[], Some(Duration::from_millis(200)));
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
        match result {
            Err(GitError::Timeout { argv, after }) => {
                assert_eq!(argv, ["git".to_string(), "-C".into(), display(d.path()), "fetch".into(), "origin".into()]);
                assert_eq!(after, Duration::from_millis(200));
            }
            other => panic!("시간 초과가 아니다: {other:?}"),
        }
    }

    /// Windows 는 시간 초과 때 작업 개체로 git 과 그 자손(별칭이 띄운 sh·sleep)을 함께 끝낸다. 자손이 살아 있으면 3초 뒤
    /// 표지 파일을 쓴다.
    #[cfg(windows)]
    #[test]
    fn real_git_timeout_ends_descendants() {
        let d = TempDir::new();
        let env = hermetic_env(d.path(), &[]);
        let git = RealGit::new(&env).unwrap();
        let marker = d.path().join("marker");
        let alias = "alias.slow=!sh -c 'sleep 3; echo done > marker'";
        let started = Instant::now();
        let result = git.run(d.path(), &["-c", alias, "slow"], &[], Some(Duration::from_secs(1)));
        assert!(matches!(result, Err(GitError::Timeout { .. })), "{result:?}");
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
        std::thread::sleep(Duration::from_secs(5));
        assert!(!marker.exists(), "시간 초과 뒤에도 자손이 남아 표지 파일을 썼다");
        // 시간 안에 끝난 호출은 작업 개체와 상관없이 출력·종료 코드가 그대로다.
        let quick = git.run(d.path(), &["-c", "alias.quick=!sh -c 'echo ok; exit 3'", "quick"], &[], Some(BOARD_GIT_TIMEOUT));
        let quick = quick.unwrap();
        assert_eq!((quick.code, quick.stdout.as_str()), (3, "ok\n"));
    }

    #[cfg(unix)]
    #[test]
    fn real_git_signal_exit_is_negative() {
        let d = TempDir::new();
        let bin = fake_git(d.path(), "kill -9 $$", "");
        let env = env_with_path(d.path(), &bin, &[]);
        let output = RealGit::new(&env).unwrap().run(d.path(), &["x"], &[], Some(BOARD_GIT_TIMEOUT)).unwrap();
        assert_eq!(output.code, -9);
    }

    // ── 재사용 ───────────────────────────────────────────────────────────

    fn counting() -> ScriptedGit {
        ScriptedGit::new()
            .answer(&["rev-parse", "--abbrev-ref", "HEAD"], || ok(0, "main\n", ""))
            .answer(&["config", "--get", "branch.main.remote"], || ok(0, "origin\n", ""))
            .answer(&["config", "--get", "no.such"], || ok(1, "", ""))
            .answer(&["fetch", "origin"], || ok(0, "", ""))
            .answer(&["status", "--porcelain"], || ok(0, "", ""))
    }

    #[test]
    fn cache_reuses_read_queries() {
        let inner = counting();
        let git = CachingGit::new(&inner);
        let cwd = Path::new("/board");
        for _ in 0..3 {
            assert_eq!(git.run(cwd, &["rev-parse", "--abbrev-ref", "HEAD"], &[], None).unwrap().stdout, "main\n");
            assert_eq!(git.run(cwd, &["config", "--get", "no.such"], &[], Some(BOARD_GIT_TIMEOUT)).unwrap().code, 1);
        }
        assert_eq!(inner.count(&["rev-parse", "--abbrev-ref", "HEAD"]), 1);
        assert_eq!(inner.count(&["config", "--get", "no.such"]), 1, "0 이 아닌 종료 코드도 답이라 기억한다");
    }

    #[test]
    fn cache_clears_after_other_commands() {
        let inner = counting();
        let git = CachingGit::new(&inner);
        let cwd = Path::new("/board");
        let read = ["rev-parse", "--abbrev-ref", "HEAD"];
        git.run(cwd, &read, &[], None).unwrap();
        git.run(cwd, &["fetch", "origin"], &[], None).unwrap();
        git.run(cwd, &read, &[], None).unwrap();
        assert_eq!(inner.count(&read), 2, "fetch 뒤에는 다시 돈다");
        git.run(cwd, &["status", "--porcelain"], &[], None).unwrap();
        git.run(cwd, &["status", "--porcelain"], &[], None).unwrap();
        git.run(cwd, &read, &[], None).unwrap();
        assert_eq!(inner.count(&["status", "--porcelain"]), 2, "작업 트리를 읽는 꼴은 기억하지 않는다");
        assert_eq!(inner.count(&read), 3, "status 도 기억을 버린다");
    }

    #[test]
    fn cache_keys_include_cwd_and_env_additions() {
        let inner = counting();
        let git = CachingGit::new(&inner);
        let read = ["rev-parse", "--abbrev-ref", "HEAD"];
        git.run(Path::new("/a"), &read, &[], None).unwrap();
        git.run(Path::new("/b"), &read, &[], None).unwrap();
        git.run(Path::new("/a"), &read, &[("LC_ALL", "C")], None).unwrap();
        git.run(Path::new("/a"), &read, &[("LC_ALL", "C")], Some(BOARD_GIT_TIMEOUT)).unwrap();
        git.run(Path::new("/a"), &read, &[], Some(BOARD_GIT_TIMEOUT)).unwrap();
        assert_eq!(inner.count(&read), 3, "폴더·덧붙임이 다르면 따로, 시간 제한은 키가 아니다");
    }

    #[test]
    fn cache_does_not_keep_errors() {
        let first = std::rc::Rc::new(std::cell::Cell::new(true));
        let inner = ScriptedGit::new().answer(&["rev-list", "--count", "HEAD"], move || {
            if first.replace(false) { Err(GitError::Io(std::io::Error::other("읽기 실패"))) } else { ok(0, "3\n", "") }
        });
        let git = CachingGit::new(&inner);
        let read = ["rev-list", "--count", "HEAD"];
        assert!(git.run(Path::new("/b"), &read, &[], None).is_err());
        assert_eq!(git.run(Path::new("/b"), &read, &[], None).unwrap().stdout, "3\n");
        assert_eq!(git.run(Path::new("/b"), &read, &[], None).unwrap().stdout, "3\n");
        assert_eq!(inner.count(&read), 2);
    }

    #[test]
    fn cache_allow_list_is_read_only() {
        let cacheable: [&[&str]; 14] = [
            &["rev-parse", "--git-path", "FETCH_HEAD"],
            &["rev-list", "--left-right", "--count", "HEAD...@{u}"],
            &["ls-tree", "-r", "-z", "--name-only", "refs/remotes/origin/main", "--", "tickets/"],
            &["show-ref", "--verify", "refs/heads/main"],
            &["merge-base", "HEAD", "origin/main"],
            &["symbolic-ref", "-q", "HEAD"],
            &["symbolic-ref", "--quiet", "--short", "HEAD"],
            &["config", "--get", "branch.main.remote"],
            &["config", "--get-all", "remote.origin.url"],
            &["config", "--get-regexp", "^branch"],
            &["config", "--get-regexp", "-z", "^(branch|remote)\\."],
            &["config", "--get", "--null", "branch.main.remote"],
            &["config", "user.email"],
            &["rev-parse"],
        ];
        let not_cacheable: [&[&str]; 19] = [
            &["status", "--porcelain"],
            &["diff", "--quiet"],
            &["ls-files"],
            &["check-ignore", "x"],
            &["config", "--unset", "a.b"],
            &["config", "a.b", "c"],
            &["config", "--file", "f", "--get", "a.b"],
            &["config", "--get", "--file", "f", "a.b"],
            &["config", "--get", "--global", "a.b"],
            &["config", "--get", "--blob", "HEAD:x", "a.b"],
            &["config", "--get-regexp", "-z", "--file", "f", "^branch"],
            &["config", "-z", "--file", "f", "--get", "a.b"],
            &["config"],
            &["symbolic-ref", "HEAD", "refs/heads/x"],
            &["symbolic-ref", "-d", "HEAD"],
            &["symbolic-ref", "-q"],
            &["fetch", "origin"],
            &["commit", "-m", "x"],
            &[],
        ];
        for args in cacheable {
            assert!(is_cacheable(args), "{args:?}");
        }
        for args in not_cacheable {
            assert!(!is_cacheable(args), "{args:?}");
        }
    }

    // ── real_git_runner 꼴 ───────────────────────────────────────────────

    fn captured(output: OutputMode) -> Captured {
        Captured { missing_rc: 127, timeout: Duration::from_secs(120), output, c_locale: false }
    }

    #[test]
    fn captured_output_modes() {
        let inner = ScriptedGit::new()
            .answer(&["ok"], || ok(0, "out\n", "warn\n"))
            .answer(&["fail"], || ok(2, "partial\n", "fatal: x\n"))
            .answer(&["quiet-fail"], || ok(1, "only-out\n", ""));
        let cwd = Path::new("/repo");
        let run = |argv: &[&str], mode| run_captured(&inner, cwd, argv, &captured(mode)).unwrap();
        assert_eq!(run(&["ok"], OutputMode::Stdout), (0, "out\n".into()));
        assert_eq!(run(&["fail"], OutputMode::Stdout), (2, "partial\n".into()));
        assert_eq!(run(&["ok"], OutputMode::StdoutStderr), (0, "out\nwarn\n".into()));
        assert_eq!(run(&["fail"], OutputMode::StdoutStderr), (2, "partial\nfatal: x\n".into()));
        assert_eq!(run(&["ok"], OutputMode::StdoutOrError), (0, "out\n".into()));
        assert_eq!(run(&["fail"], OutputMode::StdoutOrError), (2, "fatal: x\n".into()));
        assert_eq!(run(&["quiet-fail"], OutputMode::StdoutOrError), (1, "only-out\n".into()));
        assert!(inner.calls.borrow().iter().all(|(_, _, _, timeout)| *timeout == Some(Duration::from_secs(120))));
        let timing_out = ScriptedGit::new()
            .answer(&["slow"], || Err(GitError::Timeout { argv: vec!["git".into()], after: Duration::from_secs(1) }));
        assert!(matches!(run_captured(&timing_out, cwd, &["slow"], &captured(OutputMode::Stdout)), Err(GitError::Timeout { .. })));
    }

    #[test]
    fn captured_missing_git_gives_missing_rc() {
        let d = TempDir::new();
        let empty = d.path().join("empty-bin");
        std::fs::create_dir_all(&empty).unwrap();
        let env = env_with_only_path(d.path(), &empty);
        let git = RealGit::new(&env).unwrap();
        assert_eq!(
            run_captured(&git, d.path(), &["status"], &captured(OutputMode::StdoutOrError)).unwrap(),
            (127, GIT_MISSING_TEXT.to_string())
        );
        assert_eq!(run_captured(&git, d.path(), &["status"], &Captured::worktree(&env).unwrap()).unwrap().0, 1);
        // 찾은 뒤 사라진 git: 띄우기의 NotFound 도 git 없음 종료 코드다.
        let vanished = ScriptedGit::new().answer(&["status"], || {
            Err(GitError::Spawn {
                program: PathBuf::from("/gone/git"),
                error: std::io::Error::from_raw_os_error(2),
            })
        });
        let (code, text) = run_captured(&vanished, d.path(), &["status"], &captured(OutputMode::Stdout)).unwrap();
        assert_eq!(code, 127);
        if cfg!(unix) {
            assert_eq!(text, "No such file or directory (os error 2): '/gone/git'");
        }
    }

    #[test]
    fn captured_c_locale_adds_lc_all() {
        let inner = ScriptedGit::new().answer(&["ls-files"], || ok(0, "", ""));
        let mut how = captured(OutputMode::StdoutOrError);
        run_captured(&inner, Path::new("/r"), &["ls-files"], &how).unwrap();
        how.c_locale = true;
        run_captured(&inner, Path::new("/r"), &["ls-files"], &how).unwrap();
        let calls = inner.calls.borrow();
        assert!(calls[0].2.is_empty());
        assert_eq!(calls[1].2, [("LC_ALL".to_string(), "C".to_string()), ("LANGUAGE".to_string(), String::new())]);
    }

    #[test]
    fn captured_worktree_timeout_follows_pm_git_timeout() {
        let with = |value: Option<&str>| {
            let env = match value {
                Some(value) => Env::from_pairs([("PM_GIT_TIMEOUT", value)]),
                None => Env::from_pairs(Vec::<(String, String)>::new()),
            };
            env_git_timeout(&env, GIT_TIMEOUT_VAR, WORKTREE_GIT_TIMEOUT_DEFAULT).unwrap()
        };
        let secs = |n| Some(Duration::from_secs(n));
        assert_eq!(with(None), secs(1800));
        for unlimited in ["0", "none", " UNLIMITED ", "", "  "] {
            assert_eq!(with(Some(unlimited)), None, "{unlimited:?}");
        }
        assert_eq!(with(Some("45")), secs(45));
        assert_eq!(with(Some("-3")), None);
        assert_eq!(with(Some("abc")), secs(1800));
        assert_eq!(with(Some("1_0")), secs(10));
        assert_eq!(with(Some("+5")), secs(5));
        assert_eq!(with(Some(" 7 ")), secs(7));
        let none = Env::from_pairs([("PM_GIT_TIMEOUT", "none")]);
        assert_eq!(Captured::worktree(&none).unwrap().timeout, WORKTREE_GIT_TIMEOUT_DEFAULT);
        let five = Env::from_pairs([("PM_GIT_TIMEOUT", "5")]);
        assert_eq!(
            Captured::worktree(&five).unwrap(),
            Captured { missing_rc: 1, timeout: Duration::from_secs(5), output: OutputMode::StdoutStderr, c_locale: false }
        );
    }

    // ── 실행 꼴 함수 ─────────────────────────────────────────────────────

    #[test]
    fn wrapper_git_run_none_without_git() {
        let d = TempDir::new();
        let empty = d.path().join("empty-bin");
        std::fs::create_dir_all(&empty).unwrap();
        let env = env_with_only_path(d.path(), &empty);
        let git = RealGit::new(&env).unwrap();
        assert_eq!(git_run(&git, d.path(), &["rev-parse", "HEAD"]).unwrap(), None);
        assert_eq!(cluster_current_branch(&git, d.path()).unwrap(), None);
        assert!(matches!(git_head_at(&git, d.path()), Err(GitError::Missing)));
        assert!(matches!(git_scope_run(&git, d.path(), &["status"]), Err(GitError::Missing)));
        let real_env = hermetic_env(d.path(), &[]);
        let repo = repository(d.path(), &real_env, &[("a", b"a")]);
        let real = RealGit::new(&real_env).unwrap();
        let (code, stdout) = git_run(&real, &repo, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap().unwrap();
        assert_eq!((code, stdout.as_str()), (0, "main\n"));
    }

    #[test]
    fn wrapper_git_head_at_reads_head_or_empty() {
        let d = TempDir::new();
        let env = hermetic_env(d.path(), &[]);
        let repo = repository(d.path(), &env, &[("a", b"a")]);
        let git = RealGit::new(&env).unwrap();
        let sha = setup_git(&env, &repo, &["rev-parse", "HEAD"]);
        assert_eq!(git_head_at(&git, &repo).unwrap(), sha.trim());
        assert_eq!(sha.trim().len(), 40);
        let outside = d.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        assert_eq!(git_head_at(&git, &outside).unwrap(), "");
    }

    #[test]
    fn wrapper_cluster_current_branch_none_when_detached() {
        let d = TempDir::new();
        let env = hermetic_env(d.path(), &[]);
        let repo = repository(d.path(), &env, &[("a", b"a")]);
        let git = RealGit::new(&env).unwrap();
        assert_eq!(cluster_current_branch(&git, &repo).unwrap().as_deref(), Some("main"));
        setup_git(&env, &repo, &["checkout", "-q", "--detach"]);
        assert_eq!(cluster_current_branch(&git, &repo).unwrap(), None);
        let outside = d.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        assert_eq!(cluster_current_branch(&git, &outside).unwrap(), None);
    }

    #[test]
    fn wrapper_git_scope_run_reports_code_and_stdout() {
        let d = TempDir::new();
        let env = hermetic_env(d.path(), &[]);
        let repo = repository(d.path(), &env, &[("a.txt", b"a")]);
        std::fs::write(repo.join("b.txt"), "b").unwrap();
        let git = RealGit::new(&env).unwrap();
        assert_eq!(git_scope_run(&git, &repo, &["status", "--porcelain"]).unwrap(), (0, "?? b.txt\n".to_string()));
        let (code, stdout) = git_scope_run(&git, &repo, &["rev-parse", "--verify", "nope"]).unwrap();
        assert_eq!((code, stdout.as_str()), (128, ""));
    }

    #[test]
    fn error_texts_follow_python() {
        let missing = GitError::Missing;
        assert_eq!((missing.type_name(), missing.to_string().as_str()), ("OS 오류", "'git' 실행 파일을 찾지 못했다"));
        let timeout = GitError::Timeout {
            argv: vec!["git".into(), "-C".into(), "/b".into(), "fetch".into(), "origin".into()],
            after: Duration::from_secs(5),
        };
        assert_eq!(timeout.type_name(), "시간 초과");
        assert_eq!(timeout.to_string(), "Command '['git', '-C', '/b', 'fetch', 'origin']' timed out after 5 seconds");
        let fractional = GitError::Timeout { argv: vec!["git".into()], after: Duration::from_millis(200) };
        assert_eq!(fractional.to_string(), "Command '['git']' timed out after 0.2 seconds");
        let denied = GitError::Spawn {
            program: PathBuf::from("/x/git"),
            error: std::io::Error::from(std::io::ErrorKind::PermissionDenied),
        };
        assert_eq!(denied.type_name(), "OS 오류");
        if cfg!(unix) {
            let spawn = GitError::Spawn { program: PathBuf::from("/x/git"), error: std::io::Error::from_raw_os_error(13) };
            assert_eq!(spawn.to_string(), "Permission denied (os error 13): '/x/git'");
            let io = GitError::Io(std::io::Error::from_raw_os_error(32));
            assert_eq!((io.type_name(), io.to_string().as_str()), ("OS 오류", "Broken pipe (os error 32)"));
        }
        let engine = EngineError::from(GitError::Missing);
        assert_eq!(engine.lines(), ["[엔진 오류] OS 오류: 'git' 실행 파일을 찾지 못했다"]);
    }

    // ── 대화형 실행·clone 실행·submodule 시간 제한 (R3-03) ───────────────────

    const NULL_STREAMS: ChildStreams = ChildStreams { stdout: ChildStream::Null, stderr: ChildStream::Null };

    #[test]
    fn interactive_runs_short_git_and_returns_its_code() {
        // Python `test_real_git_runner_interactive_runs_short_git`: 짧은 git 의 종료 코드(출력은 받지 않는다).
        let d = TempDir::new();
        let env = hermetic_env(d.path(), &[]);
        let git = RealGit::new(&env).unwrap();
        assert_eq!(git.run_interactive(d.path(), &["--version"], NULL_STREAMS, Some(BOARD_GIT_TIMEOUT)).unwrap(), 0);
        assert_eq!(git.run_interactive(d.path(), &["rev-parse", "--verify", "nope"], NULL_STREAMS, None).unwrap(), 128);
    }

    #[test]
    fn interactive_missing_git_is_missing() {
        // Python `test_real_git_runner_interactive_missing_git_failsoft`: Python 은 (1, 글), Rust 는 git 없음 오류(D2·F14).
        let d = TempDir::new();
        let empty = d.path().join("empty-bin");
        std::fs::create_dir_all(&empty).unwrap();
        let env = env_with_only_path(d.path(), &empty);
        let git = RealGit::new(&env).unwrap();
        assert!(matches!(git.run_interactive(d.path(), &["--version"], NULL_STREAMS, None), Err(GitError::Missing)));
    }

    #[test]
    fn interactive_forwards_explicit_timeout_and_none_waits() {
        // Python `..._forwards_explicit_timeout`·`..._none_timeout_forwards_none`: 준 시간 제한에서 끝내고(시간 초과 글의 argv 는
        // `git -C <폴더> …`, D16), None 이면 끝까지 기다린다. 시계 범위를 넘는 제한도 끝까지 기다린다(panic 없음).
        let d = TempDir::new();
        let bin = fake_git(d.path(), "exec sleep 5", "ping -n 6 127.0.0.1 >nul");
        let env = env_with_path(d.path(), &bin, &[]);
        let git = RealGit::new(&env).unwrap();
        let started = Instant::now();
        match git.run_interactive(d.path(), &["worktree", "add"], NULL_STREAMS, Some(Duration::from_millis(200))) {
            Err(GitError::Timeout { argv, after }) => {
                assert_eq!(argv, ["git".to_string(), "-C".into(), display(d.path()), "worktree".into(), "add".into()]);
                assert_eq!(after, Duration::from_millis(200));
            }
            other => panic!("시간 초과가 아니다: {other:?}"),
        }
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
        let quick = fake_git(&d.path().join("quick"), "exit 7", "exit /b 7");
        let env = env_with_path(d.path(), &quick, &[]);
        let git = RealGit::new(&env).unwrap();
        assert_eq!(git.run_interactive(d.path(), &["x"], NULL_STREAMS, None).unwrap(), 7);
        assert_eq!(git.run_interactive(d.path(), &["x"], NULL_STREAMS, Some(Duration::MAX)).unwrap(), 7);
        assert_eq!(git.run(d.path(), &["x"], &[], Some(Duration::MAX)).unwrap().code, 7);
    }

    #[test]
    fn submodule_timeout_follows_pm_submodule_timeout() {
        // Python `test_real_git_runner_interactive_uses_submodule_timeout`: 기본 3600초, 제한 없음 낱말·0 이하는 None, 양의 정수는
        // 그 초, 읽지 못하면 3600초. 값 하나하나의 Python 결과는 비교 자료 `submodule_timeout` 묶음이 맞댄다.
        let with = |value: Option<&str>| {
            let env = match value {
                Some(value) => Env::from_pairs([("PM_SUBMODULE_TIMEOUT", value)]),
                None => Env::from_pairs(Vec::<(String, String)>::new()),
            };
            env_git_timeout(&env, SUBMODULE_TIMEOUT_VAR, SUBMODULE_GIT_TIMEOUT_DEFAULT).unwrap()
        };
        assert_eq!(with(None), Some(SUBMODULE_GIT_TIMEOUT_DEFAULT));
        assert_eq!(with(Some("none")), None);
        assert_eq!(with(Some("-1")), None);
        assert_eq!(with(Some(" 90 ")), Some(Duration::from_secs(90)));
        assert_eq!(with(Some("abc")), Some(Duration::from_secs(3600)));
        assert_eq!(with(Some("99999999999999999999999")), Some(Duration::MAX));
        assert_eq!(Captured::clone_runner(), Captured { missing_rc: 1, timeout: CLONE_GIT_TIMEOUT, output: OutputMode::StdoutStderr, c_locale: false });
        assert_eq!(CLONE_GIT_TIMEOUT, Duration::from_secs(600));
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let env = Env::from_pairs([(OsString::from("PM_SUBMODULE_TIMEOUT"), OsString::from_vec(vec![0xff]))]);
            assert_eq!(env_git_timeout(&env, SUBMODULE_TIMEOUT_VAR, SUBMODULE_GIT_TIMEOUT_DEFAULT).unwrap_err().kind, "환경 변수");
        }
    }

    #[test]
    fn git_and_submodule_timeouts_share_python_int_rule() {
        // Python `_resolve_git_timeout`·`_resolve_submodule_timeout` 은 변수 이름과 기본값만 다르고 `int()` 규칙이 같다.
        for (name, default) in [(GIT_TIMEOUT_VAR, WORKTREE_GIT_TIMEOUT_DEFAULT), (SUBMODULE_TIMEOUT_VAR, SUBMODULE_GIT_TIMEOUT_DEFAULT)] {
            let with = |value: &str| env_git_timeout(&Env::from_pairs([(name, value)]), name, default).unwrap();
            assert_eq!(with("\u{665}"), Some(Duration::from_secs(5)), "{name} 유니코드 10진");
            assert_eq!(with("1_0"), Some(Duration::from_secs(10)), "{name}");
            assert_eq!(with(" 90 "), Some(Duration::from_secs(90)), "{name}");
            for unlimited in ["-1", "0", "unlimited"] {
                assert_eq!(with(unlimited), None, "{name} {unlimited:?}");
            }
            assert_eq!(with("abc"), Some(default), "{name}");
            assert_eq!(with("99999999999999999999"), Some(Duration::MAX), "{name}");
            assert_eq!(env_git_timeout(&Env::from_pairs(Vec::<(String, String)>::new()), name, default).unwrap(), Some(default));
        }
        assert_eq!(WORKTREE_GIT_TIMEOUT_DEFAULT, Duration::from_secs(1800));
        assert_eq!(SUBMODULE_GIT_TIMEOUT_DEFAULT, Duration::from_secs(3600));
    }

    #[test]
    fn caching_interactive_clears_and_fresh_bypasses_memory() {
        // 대화형 호출은 쓰기라 기억을 모두 버린다. `run_fresh` 는 그 키의 기억을 쓰지 않고 새 답을 기억한다(S5 의 바탕).
        let answers = std::rc::Rc::new(std::cell::Cell::new(0));
        let counter = answers.clone();
        let inner = ScriptedGit::new()
            .answer(&["rev-parse", "HEAD"], move || {
                counter.set(counter.get() + 1);
                ok(0, &format!("{}\n", counter.get()), "")
            })
            .answer(&["worktree", "add"], || ok(0, "", ""));
        let git = CachingGit::new(&inner);
        let cwd = Path::new("/s");
        let read = ["rev-parse", "HEAD"];
        assert_eq!(git.run(cwd, &read, &[], None).unwrap().stdout, "1\n");
        assert_eq!(git.run(cwd, &read, &[], None).unwrap().stdout, "1\n", "기억");
        assert_eq!(git.run_fresh(cwd, &read, &[], None).unwrap().stdout, "2\n", "기억을 쓰지 않는다");
        assert_eq!(git.run(cwd, &read, &[], None).unwrap().stdout, "2\n", "새 답을 기억한다");
        assert_eq!(git.run_interactive(cwd, &["worktree", "add"], NULL_STREAMS, None).unwrap(), 0);
        assert_eq!(git.run(cwd, &read, &[], None).unwrap().stdout, "3\n", "대화형 호출 뒤에는 다시 돈다");
        assert_eq!(inner.count(&read), 3);
        assert_eq!(answers.get(), 3);
    }

    /// Windows 는 대화형 git 의 시간 초과에도 작업 개체로 자손까지 끝낸다(S8).
    #[cfg(windows)]
    #[test]
    fn interactive_timeout_ends_descendants() {
        let d = TempDir::new();
        let env = hermetic_env(d.path(), &[]);
        let git = RealGit::new(&env).unwrap();
        let marker = d.path().join("marker");
        let alias = "alias.slow=!sh -c 'sleep 3; echo done > marker'";
        let started = Instant::now();
        let result = git.run_interactive(d.path(), &["-c", alias, "slow"], NULL_STREAMS, Some(Duration::from_secs(1)));
        assert!(matches!(result, Err(GitError::Timeout { .. })), "{result:?}");
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
        std::thread::sleep(Duration::from_secs(5));
        assert!(!marker.exists(), "시간 초과 뒤에도 자손이 남아 표지 파일을 썼다");
    }
}
