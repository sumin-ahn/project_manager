//! 하네스 프로세스 도우미 (Python `infra/harness/watchdog._WatchedPopen`·`_kill_process_group`·`_preflight_spawn_inputs`,
//! `contract.resolve_executable` 대응).
//!
//! 자식은 프로세스 트리로 띄운다: Unix 는 새 세션(그룹 번호 = 자식 pid), Windows 는 멈춘 채 띄워 작업 개체에 넣은 뒤 깨운다.
//! 끊을 때는 트리 전체를 끊는다(Unix `killpg(SIGKILL)`, Windows `TerminateJobObject`). 표준 출력·오류는 읽기 스레드 둘이
//! 도착 바이트와 시각을 쌓고(진행 신호), 표준 입력 글은 쓰기 스레드가 다 쓰고 닫는다. 읽기·쓰기 스레드는 자식보다 먼저
//! 만든다 — 그래서 기동 실패(`LaunchError`)면 그 시도에 살아 있는 자식이 없다. 시각은 바꿔 끼울 수 있는 단조 시계로 잰다.

use crate::env::Env;
use crate::fs::{os_error_text, OS_ERROR_KIND};
use crate::paths::display;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// 끊은 뒤 부모 대기, 그 뒤 파이프 닫힘 대기 각각의 상한(Python `_KILL_GRACE_SEC`).
pub const KILL_GRACE: Duration = Duration::from_secs(5);
/// 읽기 한 번의 상한 바이트(Python `read1(4096)`).
const READ_CHUNK: usize = 4096;
/// 부모·파이프 대기의 확인 간격(실제 시간).
const WAIT_POLL: Duration = Duration::from_millis(1);
/// `run_captured` 의 확인 간격(시계 초).
const CAPTURE_POLL_SEC: f64 = 0.01;
const NEWLINE: u8 = b'\n';

/// 자식 환경(이름, 값). 값이 UTF-8 이 아닐 수 있다. 자식은 이 표만 받는다(이 프로세스 환경을 물려받지 않는다).
pub type ChildEnv = Vec<(OsString, OsString)>;

/// 자식 환경의 `PATH`(Windows 는 이름의 대소문자를 가리지 않는다).
pub fn child_path(env: &ChildEnv) -> Option<&OsStr> {
    env.iter().find(|(name, _)| if cfg!(windows) { name.eq_ignore_ascii_case("PATH") } else { name == "PATH" }).map(|(_, value)| value.as_os_str())
}

/// Ctx 환경에서 `ChildEnv` 복사본.
pub fn child_env_of(env: &Env) -> ChildEnv {
    env.iter().map(|(name, value)| (name.to_os_string(), value.to_os_string())).collect()
}

// ── 단조 시계 ────────────────────────────────────────────────────────────

/// 감시 산수의 단조 시계(초 단위 f64, Python `time.monotonic` 과 같은 산수)와 잠자기. 시험은 바꿔 끼운다.
pub trait MonotonicClock: Send + Sync {
    fn now(&self) -> f64;
    fn sleep(&self, seconds: f64);
}

/// `Instant` 기준 시계. 0 은 이 프로세스에서 처음 읽은 순간이다.
pub struct SystemClock;

fn clock_origin() -> Instant {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    *ORIGIN.get_or_init(Instant::now)
}

impl MonotonicClock for SystemClock {
    fn now(&self) -> f64 {
        clock_origin().elapsed().as_secs_f64()
    }
    fn sleep(&self, seconds: f64) {
        std::thread::sleep(seconds_to_duration(seconds));
    }
}

/// 초 → `Duration`. 음수·NaN 은 0, 넘침은 `Duration::MAX`(panic 하지 않는다).
fn seconds_to_duration(seconds: f64) -> Duration {
    if seconds.is_nan() || seconds <= 0.0 {
        return Duration::ZERO;
    }
    Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX)
}

// ── 기동 실패 ────────────────────────────────────────────────────────────

/// 자식을 띄우지 못했다. 이 값이면 그 시도에 살아 있는 자식이 없다.
#[derive(Debug)]
pub enum LaunchError {
    /// argv 가 비었다(설계 E1).
    Empty,
    /// argv·작업 폴더·환경 변수에 NUL 이 있다. `place` 는 `argv[2]`, `cwd`, `env key 'K'`, `env['K']`.
    Nul { place: String },
    /// 실행 파일을 찾지 못했다.
    NotFound { name: String },
    /// 작업 폴더가 없거나 폴더가 아니다.
    Cwd { cwd: PathBuf, error: io::Error },
    /// OS 가 띄우기를 거절했다(std `spawn` 의 오류 — 실행 권한·형식 등).
    Exec { program: PathBuf, error: io::Error },
    /// 읽기·쓰기 스레드를 만들지 못했다(자식을 띄우기 전, 설계 E6).
    Thread(io::Error),
    /// Windows 작업 개체 준비·스레드 깨우기 실패(멈춘 자식은 끊었다, 설계 E2·E3).
    Tree { step: &'static str, error: io::Error },
}

impl LaunchError {
    /// 엔진 오류 줄의 분류 이름.
    pub fn type_name(&self) -> &'static str {
        match self {
            LaunchError::Empty | LaunchError::Nul { .. } => "값 오류",
            LaunchError::NotFound { .. }
            | LaunchError::Cwd { .. }
            | LaunchError::Exec { .. }
            | LaunchError::Thread(_)
            | LaunchError::Tree { .. } => OS_ERROR_KIND,
        }
    }
}

/// OS 오류 글 뒤에 띄우려던 파일(또는 작업 폴더) 이름을 싣는다. Windows 도 같다(Python 판의 Windows `CreateProcess` 실패 글에는
/// 이름이 없어 무엇을 띄우지 못했는지 알 수 없었다, T-1161).
fn os_error_with_name(error: &io::Error, name: &Path) -> String {
    match error.raw_os_error() {
        Some(_) => format!("{}: {}", os_error_text(error), py_repr_str(&display(name))),
        None => os_error_text(error),
    }
}

impl fmt::Display for LaunchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LaunchError::Empty => f.write_str("실행할 명령이 비었다 — argv 첫 토큰이 없다"),
            LaunchError::Nul { place } => write!(f, "NUL 바이트가 들어 있다: {place}"),
            LaunchError::NotFound { name } => write!(
                f,
                "{name} 실행 파일 PATH 부재 — 이 프로세스의 PATH 에서 찾지 못했다. {name} 를 설치하거나 PATH 에 넣은 뒤 다시 실행한다: {}",
                py_repr_str(name)
            ),
            LaunchError::Cwd { cwd, error } => f.write_str(&os_error_with_name(error, cwd)),
            LaunchError::Exec { program, error } => f.write_str(&os_error_with_name(error, program)),
            LaunchError::Thread(error) => write!(f, "입출력 스레드를 만들지 못했다: {}", os_error_text(error)),
            LaunchError::Tree { step, error } => write!(f, "프로세스 트리 준비 실패({step}): {}", os_error_text(error)),
        }
    }
}

impl std::error::Error for LaunchError {}

// ── 실행 파일 찾기 ───────────────────────────────────────────────────────

/// 실행 파일 찾기의 입력.
pub struct ExecSearch<'a> {
    /// 자식 환경의 PATH(없으면 찾지 않는다, D4).
    pub path: Option<&'a OsStr>,
    /// 이 프로세스의 PATHEXT(Python `os.getenv`). Unix 는 보지 않는다.
    pub pathext: Option<&'a str>,
    /// 상대 경로를 붙일 폴더(Ctx.cwd).
    pub base: &'a Path,
}

/// Windows 에서 PATHEXT 가 없거나 빈 값일 때(Python 3.12 `shutil._WIN_DEFAULT_PATHEXT`).
const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD;.VBS;.JS;.WS;.MSC";
const PATHEXT_SEPARATOR: char = ';';

/// 이름 하나의 후보 파일 이름(Python 3.12.10 `shutil.which`). Unix 는 이름 그대로다. Windows 는 PATHEXT 의 빈 항목을 버리고
/// 끝 `.` 를 뗀 확장자들을 붙이고, 이름이 이미 그 확장자로 끝나면(대소문자 무시) 이름 자체를 맨 앞에 둔다. 현재 폴더는 보지
/// 않는다(D3).
pub fn exec_candidates(name: &str, pathext: Option<&str>, os: pm_core::platform::Os) -> Vec<String> {
    if os != pm_core::platform::Os::Windows {
        return vec![name.to_string()];
    }
    let source = pathext.filter(|value| !value.is_empty()).unwrap_or(DEFAULT_PATHEXT);
    let extensions: Vec<&str> =
        source.split(PATHEXT_SEPARATOR).filter(|ext| !ext.is_empty()).map(|ext| ext.trim_end_matches('.')).filter(|ext| !ext.is_empty()).collect();
    let lowered = name.to_lowercase();
    let mut candidates = Vec::new();
    if extensions.iter().any(|ext| lowered.ends_with(&ext.to_lowercase())) {
        candidates.push(name.to_string());
    }
    candidates.extend(extensions.iter().map(|ext| format!("{name}{ext}")));
    candidates
}

/// 이름에 폴더 마디가 있는가(Python `os.path.split` 의 머리). Windows 는 `\`·`/`·드라이브.
fn has_folder_part(name: &str) -> bool {
    if cfg!(windows) {
        name.contains(['\\', '/']) || name.as_bytes().get(1) == Some(&b':')
    } else {
        name.contains('/')
    }
}

/// 후보 하나가 실행 파일인가. 읽을 수 없는 후보는 없는 것으로 본다(여러 후보를 찾는 탐색, roadmap 공통 규칙의 `which` 예외).
fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// 실행할 이름 → 실행 파일 절대 경로(Python `contract.resolve_executable`). 폴더 마디가 있으면 그 자리만, 없으면 PATH 항목마다
/// 본다. 상대 경로·빈 PATH 항목은 `base` 에 붙인다(D5). PATH 가 없거나 빈 글이면 찾지 않는다(D4).
pub fn resolve_executable(name: &str, search: &ExecSearch) -> Result<PathBuf, LaunchError> {
    if name.is_empty() {
        return Err(LaunchError::Empty);
    }
    let candidates = exec_candidates(name, search.pathext, pm_core::platform::Os::CURRENT);
    let folders: Vec<PathBuf> = if has_folder_part(name) {
        vec![PathBuf::new()]
    } else {
        match search.path.filter(|path| !path.is_empty()) {
            None => Vec::new(),
            Some(path) => std::env::split_paths(path).collect(),
        }
    };
    for folder in folders {
        let folder = search.base.join(folder);
        for candidate in &candidates {
            let path = folder.join(candidate);
            if is_executable_file(&path) {
                return Ok(path);
            }
        }
    }
    Err(LaunchError::NotFound { name: name.to_string() })
}

// ── 띄우기 ───────────────────────────────────────────────────────────────

/// 자식 하나의 띄우기 값.
#[derive(Clone, Debug)]
pub struct SpawnSpec {
    /// 첫 토큰은 `resolve_executable` 로 찾는다.
    pub argv: Vec<String>,
    /// 절대 경로. 주면 자식 `PWD` 를 그 글자 정리 값으로 덮는다.
    pub cwd: Option<PathBuf>,
    /// 자식 환경 전체.
    pub env: ChildEnv,
    /// 주면 다 쓰고 닫는다. 없으면 빈 입력(Python `DEVNULL`).
    pub stdin: Option<String>,
    /// 끊은 뒤 부모 대기·파이프 대기의 실제 시간 상한(실행은 `KILL_GRACE`, 시험은 줄인다).
    pub grace: Duration,
}

fn nul_in(value: &OsStr) -> bool {
    value.as_encoded_bytes().contains(&0)
}

/// 띄우기 전 확정 판정(Python `_preflight_spawn_inputs`) — argv·작업 폴더·환경 변수 키와 값의 NUL.
fn preflight(spec: &SpawnSpec) -> Result<(), LaunchError> {
    let nul = |place: String| Err(LaunchError::Nul { place });
    if let Some(index) = spec.argv.iter().position(|item| item.contains('\0')) {
        return nul(format!("argv[{index}]"));
    }
    if spec.cwd.as_ref().is_some_and(|cwd| nul_in(cwd.as_os_str())) {
        return nul("cwd".to_string());
    }
    for (name, value) in &spec.env {
        let shown = py_repr_str(&name.to_string_lossy());
        if nul_in(name) {
            return nul(format!("env key {shown}"));
        }
        if nul_in(value) {
            return nul(format!("env[{shown}]"));
        }
    }
    Ok(())
}

/// 작업 폴더가 폴더인가 — 아니면 그 OS 오류(없음, 폴더 아님).
fn check_cwd(cwd: &Path) -> Result<(), LaunchError> {
    let failure = |error: io::Error| LaunchError::Cwd { cwd: cwd.to_path_buf(), error };
    let metadata = std::fs::metadata(cwd).map_err(failure)?;
    if !metadata.is_dir() {
        return Err(failure(not_a_directory()));
    }
    Ok(())
}

fn not_a_directory() -> io::Error {
    #[cfg(unix)]
    {
        io::Error::from_raw_os_error(crate::unix_sys::ENOTDIR)
    }
    #[cfg(windows)]
    {
        /// Win32 `ERROR_DIRECTORY`(폴더 이름이 올바르지 않다) — `CreateProcess` 가 파일인 작업 폴더에 내는 번호.
        const ERROR_DIRECTORY: i32 = 267;
        io::Error::from_raw_os_error(ERROR_DIRECTORY)
    }
}

/// 읽기·쓰기 스레드와 감시가 함께 쓰는 상태.
#[derive(Default)]
struct Stream {
    bytes: Vec<u8>,
    eof: bool,
}

#[derive(Default)]
struct Shared {
    stdout: Stream,
    stderr: Stream,
    /// stdout 의 마지막 줄바꿈 뒤 바이트(첫 이벤트 판정).
    pending_line: Vec<u8>,
    first_event: bool,
    last_event_at: Option<f64>,
    /// 읽기·쓰기 오류(E7). 처음 것만 둔다.
    io_error: Option<String>,
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    // 읽기 스레드는 바깥 바이트로 panic 하지 않는다. 독 걸린 잠금도 안의 값을 쓴다(설계 7.3절).
    shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// 아직 EOF 가 아닌 흐름 끝의 미완 UTF-8 바이트 수(Python 증분 해석기가 붙잡아 두는 바이트).
fn incomplete_tail(bytes: &[u8]) -> usize {
    let start = bytes.len().saturating_sub(3);
    for index in start..bytes.len() {
        if bytes[index] >= 0xC0 {
            if let Err(error) = std::str::from_utf8(&bytes[index..]) {
                if error.valid_up_to() == 0 && error.error_len().is_none() {
                    return bytes.len() - index;
                }
            }
        }
    }
    0
}

/// 흐름 글(UTF-8 손실 허용, Python `errors="replace"`). EOF 전이면 끝의 미완 바이트를 뺀다. 줄 끝은 그대로다.
fn decode_stream(stream: &Stream) -> String {
    let end = if stream.eof { stream.bytes.len() } else { stream.bytes.len() - incomplete_tail(&stream.bytes) };
    String::from_utf8_lossy(&stream.bytes[..end]).into_owned()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pipe {
    Stdout,
    Stderr,
}

impl Pipe {
    fn name(self) -> &'static str {
        match self {
            Pipe::Stdout => "stdout",
            Pipe::Stderr => "stderr",
        }
    }
}

/// 도착 바이트 하나 묶음을 쌓는다 — 시각은 다중 바이트 글자 조각만 와도 찍는다(Python `_note_arrival`).
fn note_arrival(shared: &Mutex<Shared>, pipe: Pipe, chunk: &[u8], now: f64) {
    let mut state = lock(shared);
    state.last_event_at = Some(now);
    match pipe {
        Pipe::Stderr => state.stderr.bytes.extend_from_slice(chunk),
        Pipe::Stdout => {
            state.stdout.bytes.extend_from_slice(chunk);
            for byte in chunk {
                if *byte == NEWLINE {
                    let line = std::mem::take(&mut state.pending_line);
                    if !py_strip(&String::from_utf8_lossy(&line)).is_empty() {
                        state.first_event = true;
                    }
                } else {
                    state.pending_line.push(*byte);
                }
            }
        }
    }
}

/// 읽기 끝(EOF·오류). stdout 이 끝나면 첫 이벤트로 본다(빈 출력 포함, Python `finally`).
fn note_end(shared: &Mutex<Shared>, pipe: Pipe, error: Option<String>) {
    let mut state = lock(shared);
    match pipe {
        Pipe::Stdout => {
            state.stdout.eof = true;
            state.first_event = true;
        }
        Pipe::Stderr => state.stderr.eof = true,
    }
    if let Some(error) = error {
        state.io_error.get_or_insert(error);
    }
}

fn pump_reader(mut pipe: Box<dyn Read + Send>, which: Pipe, shared: &Mutex<Shared>, clock: &dyn MonotonicClock) {
    let mut buffer = vec![0u8; READ_CHUNK];
    loop {
        match pipe.read(&mut buffer) {
            Ok(0) => return note_end(shared, which, None),
            Ok(count) => note_arrival(shared, which, &buffer[..count], clock.now()),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => {
                let text = format!("하네스 출력 읽기 실패({}): {}", which.name(), os_error_text(&error));
                return note_end(shared, which, Some(text));
            }
        }
    }
}

fn pump_writer(mut pipe: Box<dyn Write + Send>, text: &str, shared: &Mutex<Shared>) {
    let written = pipe.write_all(text.as_bytes()).and_then(|()| pipe.flush());
    drop(pipe); // 닫아 EOF 를 보낸다. 닫기 오류는 std 가 버린다(표 7-1 F7).
    match written {
        // 자식이 다 읽지 않고 끝난 정상 갈래(실측 4 W14).
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => {
            lock(shared).io_error.get_or_insert(format!("하네스 입력 쓰기 실패: {}", os_error_text(&error)));
        }
        _ => {}
    }
}

/// 자식보다 먼저 만든 입출력 스레드. 자식이 뜨면 파이프를 받고, 못 뜨면 빈 손으로 끝난다.
struct IoThreads {
    stdout: (mpsc::Sender<Option<Box<dyn Read + Send>>>, JoinHandle<()>),
    stderr: (mpsc::Sender<Option<Box<dyn Read + Send>>>, JoinHandle<()>),
    stdin: Option<(mpsc::Sender<Option<Box<dyn Write + Send>>>, JoinHandle<()>)>,
}

fn reader_thread(which: Pipe, shared: &Arc<Mutex<Shared>>, clock: &Arc<dyn MonotonicClock>)
    -> io::Result<(mpsc::Sender<Option<Box<dyn Read + Send>>>, JoinHandle<()>)> {
    let (sender, receiver) = mpsc::channel::<Option<Box<dyn Read + Send>>>();
    let (shared, clock) = (Arc::clone(shared), Arc::clone(clock));
    let handle = std::thread::Builder::new().name(format!("harness-{}", which.name())).spawn(move || {
        if let Ok(Some(pipe)) = receiver.recv() {
            pump_reader(pipe, which, &shared, clock.as_ref());
        }
    })?;
    Ok((sender, handle))
}

impl IoThreads {
    fn start(stdin: Option<&str>, shared: &Arc<Mutex<Shared>>, clock: &Arc<dyn MonotonicClock>) -> io::Result<IoThreads> {
        let stdout = reader_thread(Pipe::Stdout, shared, clock)?;
        let stderr = match reader_thread(Pipe::Stderr, shared, clock) {
            Ok(stderr) => stderr,
            Err(error) => {
                IoThreads::release(stdout);
                return Err(error);
            }
        };
        let stdin = match stdin {
            None => None,
            Some(text) => {
                let (sender, receiver) = mpsc::channel::<Option<Box<dyn Write + Send>>>();
                let (shared, text) = (Arc::clone(shared), text.to_string());
                let spawned = std::thread::Builder::new().name("harness-stdin".into()).spawn(move || {
                    if let Ok(Some(pipe)) = receiver.recv() {
                        pump_writer(pipe, &text, &shared);
                    }
                });
                match spawned {
                    Ok(handle) => Some((sender, handle)),
                    Err(error) => {
                        IoThreads::release(stdout);
                        IoThreads::release(stderr);
                        return Err(error);
                    }
                }
            }
        };
        Ok(IoThreads { stdout, stderr, stdin })
    }

    /// 자식 없이 끝낸다(빈 손을 보내고 거둔다).
    fn release<T>((sender, handle): (mpsc::Sender<Option<T>>, JoinHandle<()>)) {
        // 받는 스레드는 recv 하나만 하므로 보내기는 실패하지 않는다. 실패해도 스레드는 recv 오류로 끝난다.
        let _ = sender.send(None);
        // 빈 손을 받은 스레드는 바로 끝난다. panic 할 코드가 없다.
        let _ = handle.join();
    }

    fn abandon(self) {
        IoThreads::release(self.stdout);
        IoThreads::release(self.stderr);
        if let Some(stdin) = self.stdin {
            IoThreads::release(stdin);
        }
    }
}

/// 띄운 자식과 그 자손(프로세스 트리).
pub struct ProcessTree {
    child: Child,
    pid: u32,
    #[cfg(windows)]
    job: win::ChildJob,
    threads: Vec<JoinHandle<()>>,
    shared: Arc<Mutex<Shared>>,
    argv: Vec<String>,
    grace: Duration,
    returncode: Option<i32>,
    #[cfg(unix)]
    guardian: Option<Guardian>,
}

/// 띄우기 직전의 `Command`(작업 폴더·환경·입출력·트리 묶기).
fn command_for(program: &Path, spec: &SpawnSpec) -> Command {
    let mut command = tree_command(program, spec);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    command.stdin(if spec.stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    command
}

/// 이 프로세스가 띄우는 자식에 콘솔 창을 만들지 않는다(Windows). 콘솔이 없는 창 하위 시스템 실행 파일(관리자 `pm-desktop`)이 시작할
/// 때 한 번 부른다. 부르지 않으면(엔진) 자식은 부모의 콘솔을 그대로 쓴다.
#[cfg(windows)]
pub fn hide_child_console_windows() {
    win::HIDE_CHILD_CONSOLE.store(true, Ordering::SeqCst);
}

/// 입출력을 정하기 전의 `Command` — 인자, 비운 뒤 채운 환경(작업 폴더면 `PWD`), 트리 묶기(Unix 새 세션, Windows 멈춘 채 새 그룹).
fn tree_command(program: &Path, spec: &SpawnSpec) -> Command {
    let mut command = Command::new(program);
    command.args(&spec.argv[1..]).env_clear();
    let mut env = spec.env.clone();
    if let Some(cwd) = &spec.cwd {
        command.current_dir(cwd);
        // opencode 2.x 는 `PWD` 를 작업 폴더로 먼저 쓴다(Python `_WatchedPopen`).
        let pwd = crate::paths::normalize_absolute(cwd).into_os_string();
        match env.iter_mut().find(|(name, _)| name == "PWD") {
            Some((_, value)) => *value = pwd,
            None => env.push((OsString::from("PWD"), pwd)),
        }
    }
    command.envs(env);
    bind_tree(&mut command);
    command
}

/// 자식과 그 자손을 한 번에 끊을 수 있게 묶는다(Unix 새 세션, Windows 멈춘 채 새 그룹).
fn bind_tree(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: 닫힘은 fork 뒤 exec 전에 비동기 신호 안전 함수(setsid) 하나만 부른다.
        unsafe {
            command.pre_exec(crate::unix_sys::setsid_in_child);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(win::creation_flags(win::HIDE_CHILD_CONSOLE.load(Ordering::SeqCst)));
    }
}

/// 묶음을 끊는 셸.
#[cfg(unix)]
const GUARDIAN_SHELL: &str = "/bin/sh";

/// 이 프로세스가 밖에서 강제로 죽으면 자식 묶음을 끊는 작은 셸. 자식보다 먼저 띄우고, 자식은 프로그램이 되기 전에 자기 번호를 셸에 적는다. 셸의 표준
/// 입력을 쓰는 쪽은 이 프로세스만 쥐므로, 어떻게 죽든 커널이 닫아 입력이 끝난다. 표준 출력과 오류는 물려주지 않고, 이 프로세스가 연 파일과 잠금은
/// 실행할 때 닫힌다. 버리면 묶음을 건드리지 않고 끝난다. 묶음의 번호가 다른 프로세스에 다시 쓰이지 않게, 자식을 거두기 전에 버린다.
#[cfg(unix)]
struct Guardian(Child);

#[cfg(unix)]
impl Guardian {
    fn start(shell: &str) -> Result<Guardian, LaunchError> {
        use std::os::unix::process::CommandExt;
        let mut command = Command::new(shell);
        command.args(["-c", "read -r group || exit 0; read -r end; kill -9 \"-$group\""]).env_clear().current_dir("/");
        command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
        // SAFETY: 닫힘은 fork 뒤 exec 전에 비동기 신호 안전 함수(setsid) 하나만 부른다.
        unsafe {
            command.pre_exec(crate::unix_sys::setsid_in_child);
        }
        command.spawn().map(Guardian).map_err(|error| LaunchError::Tree { step: "묶음을 지킬 셸 띄우기", error })
    }

    /// `bind_tree` 로 묶은 `command` 의 자식을 지킨다.
    fn watch(&self, command: &mut Command) {
        use std::os::{fd::AsRawFd, unix::process::CommandExt};
        let input = self.0.stdin.as_ref().expect("piped 로 띄운 표준 입력").as_raw_fd();
        // SAFETY: 닫힘은 비동기 신호 안전 함수(getpid, write)만 부른다. 기술자는 이 값이 띄우기가 끝날 때까지 열어 둔다.
        unsafe {
            command.pre_exec(move || crate::unix_sys::write_own_pid(input));
        }
    }
}

#[cfg(unix)]
impl Drop for Guardian {
    fn drop(&mut self) {
        // 셸이 끝난 뒤에 입력을 닫는다. 먼저 닫으면 셸이 묶음을 끊는다. 돌려줄 자리가 없고, 내 자식을 끊고 거두는 일은 실패하지 않는다.
        let input = self.0.stdin.take();
        let _ = self.0.kill();
        let _ = self.0.wait();
        drop(input);
    }
}

/// 지키는 자식이 끝났으면 상태를 거둔다. 지키던 셸을 먼저 끝낸다.
#[cfg(unix)]
fn reap(child: &mut Child, guardian: &mut Option<Guardian>) -> io::Result<Option<std::process::ExitStatus>> {
    if guardian.is_some() && !crate::unix_sys::has_exited(child.id())? {
        return Ok(None);
    }
    *guardian = None;
    child.try_wait()
}

/// 끝났는지와 끊을지를 보는 간격.
const TREE_POLL: Duration = Duration::from_millis(100);
const TREE_STOP_POLL: Duration = Duration::from_secs(1);

/// 입출력을 정해 둔 명령을 돌리고 끝나기를 기다린다. `stop` 이 참이면 자손까지 끊고 None 이다. 스스로 끝났어도 남긴 자손은 끊는다.
/// 이 프로세스가 강제로 죽어도 자손은 남지 않는다.
pub fn run_tree(mut command: Command, stop: &dyn Fn() -> bool) -> Result<Option<std::process::ExitStatus>, LaunchError> {
    bind_tree(&mut command);
    #[cfg(unix)]
    let mut guardian = {
        let guardian = Guardian::start(GUARDIAN_SHELL)?;
        guardian.watch(&mut command);
        Some(guardian)
    };
    let program = PathBuf::from(command.get_program());
    let mut child = command.spawn().map_err(|error| LaunchError::Exec { program, error })?;
    #[cfg(windows)]
    let job = win::ChildJob::adopt_suspended(&mut child, true)?;
    #[cfg(unix)]
    let pid = child.id();
    let kill = || -> io::Result<()> {
        #[cfg(unix)]
        {
            match crate::unix_sys::killpg_sigkill(pid) {
                // 묶음이 이미 없다.
                Err(error) if error.raw_os_error() == Some(crate::unix_sys::ESRCH) => Ok(()),
                killed => killed,
            }
        }
        #[cfg(windows)]
        {
            job.terminate_all()
        }
    };
    let broken = |step| move |error| LaunchError::Tree { step, error };
    let (mut asked, mut cut) = (Instant::now(), false);
    loop {
        #[cfg(unix)]
        let ended = reap(&mut child, &mut guardian);
        #[cfg(windows)]
        let ended = child.try_wait();
        if let Some(status) = ended.map_err(broken("상태 읽기"))? {
            kill().map_err(broken("남은 자손 끊기"))?;
            return Ok((!cut).then_some(status));
        }
        if !cut && asked.elapsed() >= TREE_STOP_POLL {
            asked = Instant::now();
            if stop() {
                kill().map_err(broken("끊기"))?;
                cut = true;
            }
        }
        std::thread::sleep(TREE_POLL);
    }
}

impl ProcessTree {
    /// 자식을 프로세스 트리로 띄운다. NUL 검사 → 실행 파일 찾기 → 작업 폴더 → 입출력 스레드 → 띄우기 → (Windows) 작업 개체·깨우기 → 파이프 넘김.
    pub fn spawn(spec: &SpawnSpec, search: &ExecSearch, clock: Arc<dyn MonotonicClock>) -> Result<ProcessTree, LaunchError> {
        ProcessTree::spawn_tree(spec, search, clock, false)
    }

    /// `spawn` 과 같되, 이 프로세스가 강제로 죽으면 트리도 함께 끝난다. 자식이 스스로 끝난 뒤에 남은 자손은 두고, 값을 버려도 끊지 않는다.
    pub fn spawn_bound(spec: &SpawnSpec, search: &ExecSearch, clock: Arc<dyn MonotonicClock>) -> Result<ProcessTree, LaunchError> {
        ProcessTree::spawn_tree(spec, search, clock, true)
    }

    fn spawn_tree(spec: &SpawnSpec, search: &ExecSearch, clock: Arc<dyn MonotonicClock>, bound: bool) -> Result<ProcessTree, LaunchError> {
        let first = spec.argv.first().ok_or(LaunchError::Empty)?;
        preflight(spec)?;
        // Python 과 같은 차례: NUL 검사 → 실행 파일 찾기 → 작업 폴더(`Popen` 의 chdir).
        let program = resolve_executable(first, search)?;
        if let Some(cwd) = &spec.cwd {
            check_cwd(cwd)?;
        }
        let mut command = command_for(&program, spec);
        #[cfg(unix)]
        let guardian = bound.then(|| Guardian::start(GUARDIAN_SHELL)).transpose()?;
        #[cfg(unix)]
        if let Some(guardian) = &guardian {
            guardian.watch(&mut command);
        }
        let shared = Arc::new(Mutex::new(Shared::default()));
        let threads = IoThreads::start(spec.stdin.as_deref(), &shared, &clock).map_err(LaunchError::Thread)?;
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                threads.abandon();
                return Err(LaunchError::Exec { program, error });
            }
        };
        #[cfg(windows)]
        let job = match win::ChildJob::adopt_suspended(&mut child, bound) {
            Ok(job) => job,
            Err(error) => {
                threads.abandon();
                return Err(error);
            }
        };
        let pid = child.id();
        let stdout: Box<dyn Read + Send> = Box::new(child.stdout.take().expect("piped 로 띄운 표준 출력"));
        let stderr: Box<dyn Read + Send> = Box::new(child.stderr.take().expect("piped 로 띄운 표준 오류"));
        // 받는 스레드는 살아서 recv 를 기다린다. 보내기가 실패하면 그 스레드가 이미 끝난 것이라 읽기 끝으로 남는다.
        let _ = threads.stdout.0.send(Some(stdout));
        let _ = threads.stderr.0.send(Some(stderr));
        let mut handles = vec![threads.stdout.1, threads.stderr.1];
        if let Some((sender, handle)) = threads.stdin {
            let stdin: Box<dyn Write + Send> = Box::new(child.stdin.take().expect("piped 로 띄운 표준 입력"));
            let _ = sender.send(Some(stdin));
            handles.push(handle);
        }
        Ok(ProcessTree {
            child,
            pid,
            #[cfg(windows)]
            job,
            threads: handles,
            shared,
            argv: spec.argv.clone(),
            grace: spec.grace,
            returncode: None,
            #[cfg(unix)]
            guardian,
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn argv(&self) -> &[String] {
        &self.argv
    }

    /// 두 출력이 끝나기를 `limit` 까지 기다린다. 자손이 파이프를 쥐고 있으면 끝나지 않은 채 돌아온다.
    pub fn settle(&mut self, limit: Duration) -> Result<(), String> {
        self.wait_until(limit, |tree| Ok(tree.threads_done())).map(drop)
    }

    fn io_error(&self) -> Option<String> {
        lock(&self.shared).io_error.clone()
    }

    fn poll_exit(&mut self) -> Result<bool, String> {
        if self.returncode.is_some() {
            return Ok(true);
        }
        #[cfg(unix)]
        let ended = reap(&mut self.child, &mut self.guardian);
        #[cfg(windows)]
        let ended = self.child.try_wait().and_then(|status| match status {
            Some(status) => self.job.end_on_close(false).map(|()| Some(status)),
            None => Ok(None),
        });
        match ended {
            Ok(Some(status)) => {
                self.returncode = Some(crate::git::exit_code(status));
                Ok(true)
            }
            Ok(None) => Ok(false),
            Err(error) => Err(format!("하네스 상태 읽기 실패: {}", os_error_text(&error))),
        }
    }

    fn threads_done(&self) -> bool {
        self.threads.iter().all(JoinHandle::is_finished)
    }

    /// 트리 전체를 끊는다(부모를 기다리지 않는다).
    fn terminate(&mut self) -> Result<(), String> {
        #[cfg(unix)]
        {
            match crate::unix_sys::killpg_sigkill(self.pid) {
                Ok(()) => Ok(()),
                // 그룹이 이미 없다 = 끊을 것 없음(표 7-1 F6).
                Err(error) if error.raw_os_error() == Some(crate::unix_sys::ESRCH) => Ok(()),
                Err(error) => Err(format!("프로세스 그룹 kill 실패(pgid={}): {}", self.pid, os_error_text(&error))),
            }
        }
        #[cfg(windows)]
        {
            self.job.terminate_all().map_err(|error| format!("프로세스 트리 kill 실패(pid={}): {}", self.pid, os_error_text(&error)))
        }
    }

    /// 실제 시간 `limit` 안에 `done` 이 참이 되기를 기다린다.
    fn wait_until(&mut self, limit: Duration, mut done: impl FnMut(&mut ProcessTree) -> Result<bool, String>) -> Result<bool, String> {
        let deadline = Instant::now().checked_add(limit);
        loop {
            if done(self)? {
                return Ok(true);
            }
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                return Ok(false);
            }
            std::thread::sleep(WAIT_POLL);
        }
    }

    /// 읽기·쓰기 스레드와 부모가 끝나기를 실제 시간 `limit`(grace 이하) 안에 기다려 두 흐름의 바이트를 돌려준다. 기다리는 중
    /// 부모 상태 읽기가 실패하면 그 글을 `Status` 로 싣는다.
    fn drain_bytes(&mut self, limit: Duration) -> Result<(Vec<u8>, Vec<u8>), DrainError> {
        let limit = limit.min(self.grace);
        let done = self.wait_until(limit, |tree| Ok(tree.poll_exit()? && tree.threads_done())).map_err(DrainError::Status)?;
        if !done {
            return Err(DrainError::TimedOut);
        }
        for handle in self.threads.drain(..) {
            // 끝난 스레드다. 읽기 스레드는 panic 할 코드가 없다.
            let _ = handle.join();
        }
        let mut state = lock(&self.shared);
        Ok((std::mem::take(&mut state.stdout.bytes), std::mem::take(&mut state.stderr.bytes)))
    }
}

/// 거두기 실패.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrainError {
    /// 기한 안에 부모·읽기·쓰기가 끝나지 않았다.
    TimedOut,
    /// 기다리는 중 부모 상태 읽기 실패(그 글, 예 `하네스 상태 읽기 실패: No child processes (os error 10)`).
    Status(String),
}

/// 감시가 보는 띄운 자식(Python `_WatchedPopen` 의 메서드와 1:1). 시험은 대본 가짜를 끼운다.
pub trait WatchedProcess {
    fn first_event_ready(&self) -> bool;
    fn last_event_at(&self) -> Option<f64>;
    /// 부모가 끝났는가(Python `poll() is not None`). 읽기·쓰기 오류(E7)와 상태 읽기 오류는 Err.
    fn exited(&mut self) -> Result<bool, String>;
    /// 부모 종료 + 쓰기 끝 + 두 출력 EOF(Python `drain_complete`). 오류는 `exited` 와 같다.
    fn finished(&mut self) -> Result<bool, String>;
    /// 트리 끊기 + 부모 대기(grace). Err 글은 정리 실패 글이다.
    fn kill_tree(&mut self) -> Result<(), String>;
    /// 읽기 끝까지 기다려 (stdout, stderr). `timeout` 은 초.
    fn drain(&mut self, timeout: f64) -> Result<(String, String), DrainError>;
    fn partial_output(&self) -> (String, String);
    fn returncode(&self) -> Option<i32>;
}

impl WatchedProcess for ProcessTree {
    fn first_event_ready(&self) -> bool {
        lock(&self.shared).first_event
    }

    fn last_event_at(&self) -> Option<f64> {
        lock(&self.shared).last_event_at
    }

    fn exited(&mut self) -> Result<bool, String> {
        if let Some(error) = self.io_error() {
            return Err(error);
        }
        self.poll_exit()
    }

    fn finished(&mut self) -> Result<bool, String> {
        Ok(self.exited()? && self.threads_done())
    }

    fn kill_tree(&mut self) -> Result<(), String> {
        self.terminate()?;
        let grace = self.grace;
        if !self.wait_until(grace, ProcessTree::poll_exit)? {
            return Err(format!("프로세스 그룹 kill 후 부모가 {}s 안에 종료하지 않음", KILL_GRACE.as_secs()));
        }
        Ok(())
    }

    fn drain(&mut self, timeout: f64) -> Result<(String, String), DrainError> {
        let (stdout, stderr) = self.drain_bytes(seconds_to_duration(timeout))?;
        Ok((decode_stream(&Stream { bytes: stdout, eof: true }), decode_stream(&Stream { bytes: stderr, eof: true })))
    }

    fn partial_output(&self) -> (String, String) {
        let state = lock(&self.shared);
        (decode_stream(&state.stdout), decode_stream(&state.stderr))
    }

    fn returncode(&self) -> Option<i32> {
        self.returncode
    }
}

/// 감시 함수가 시도마다 자식을 띄우는 자리(Python `popen(argv)` 교체 지점).
pub trait Launcher {
    fn launch(&mut self, argv: &[String]) -> Result<Box<dyn WatchedProcess>, LaunchError>;
}

/// 실제 실행기 — 시도마다 `spec.argv` 를 받은 argv 로 바꿔 `ProcessTree::spawn`.
pub struct RealLauncher<'a> {
    pub spec: SpawnSpec,
    pub search: ExecSearch<'a>,
    pub clock: Arc<dyn MonotonicClock>,
}

impl Launcher for RealLauncher<'_> {
    fn launch(&mut self, argv: &[String]) -> Result<Box<dyn WatchedProcess>, LaunchError> {
        self.spec.argv = argv.to_vec();
        Ok(Box::new(ProcessTree::spawn(&self.spec, &self.search, Arc::clone(&self.clock))?))
    }
}

// ── 출력을 받는 실행(모델 목록 조회) ────────────────────────────────────

/// 끝난 자식의 종료 코드와 두 흐름 바이트.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Captured {
    pub returncode: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Debug)]
pub enum CaptureError {
    Launch(LaunchError),
    /// 시간을 넘겨 트리째 끊었다(D2).
    TimedOut,
    /// 정리 실패(끊기·부모 대기·파이프 대기).
    Cleanup(String),
    /// 읽기·쓰기·상태 읽기 오류(트리는 끊었다).
    Io(String),
    /// Ctrl+C 깃발이 서서 트리를 끊었다(감시 고리의 `Interrupted` 와 같은 끊김, 종류 이름 `INTERRUPTED_TYPE_NAME`).
    Interrupted,
}

/// Ctrl+C 로 끊긴 실행의 종류 이름(Python `KeyboardInterrupt`).
pub const INTERRUPTED_TYPE_NAME: &str = "중단";

/// 띄워서 끝까지 기다려 출력을 받는다. `timeout`(시계 초)을 넘기면 트리째 끊고 `TimedOut`. `interrupt` 는 호출부가 명령마다
/// 건 Ctrl+C 처리기다(여기서 따로 걸지 않는다). 확인 간격마다 잠자기 앞에서 깃발을 보고, 서 있으면 트리째 끊고 `Interrupted`.
pub fn run_captured(
    spec: &SpawnSpec,
    search: &ExecSearch,
    timeout: Duration,
    clock: Arc<dyn MonotonicClock>,
    interrupt: Option<&InterruptGuard>,
) -> Result<Captured, CaptureError> {
    let mut tree = ProcessTree::spawn(spec, search, Arc::clone(&clock)).map_err(CaptureError::Launch)?;
    wait_or_kill(&mut tree, timeout, clock.as_ref(), interrupt, ProcessTree::finished)?;
    let (stdout, stderr) = tree.drain_bytes(KILL_GRACE).map_err(|error| match error {
        DrainError::TimedOut => CaptureError::Io("끝난 자식의 파이프를 거두지 못했다".into()),
        DrainError::Status(message) => CaptureError::Io(message),
    })?;
    let returncode = tree.returncode.expect("끝난 자식은 종료 코드가 있다");
    Ok(Captured { returncode, stdout, stderr })
}

/// `run_captured` 와 같되 부모가 끝나면 돌아온다. 뒤에서 도는 서비스가 파이프를 물려받아 쥐고 있어도 `drain` 까지만 출력을 더 받고,
/// 그 서비스는 그대로 둔다. 시간을 넘기거나 끊기면 트리째 끊는다.
pub fn run_until_exit(
    spec: &SpawnSpec,
    search: &ExecSearch,
    timeout: Duration,
    clock: Arc<dyn MonotonicClock>,
    interrupt: Option<&InterruptGuard>,
    drain: Duration,
) -> Result<Captured, CaptureError> {
    let mut tree = ProcessTree::spawn(spec, search, Arc::clone(&clock)).map_err(CaptureError::Launch)?;
    wait_or_kill(&mut tree, timeout, clock.as_ref(), interrupt, ProcessTree::exited)?;
    tree.wait_until(drain, |tree| Ok(tree.threads_done())).map_err(CaptureError::Io)?;
    let returncode = tree.returncode.expect("끝난 자식은 종료 코드가 있다");
    let state = lock(&tree.shared);
    Ok(Captured { returncode, stdout: state.stdout.bytes.clone(), stderr: state.stderr.bytes.clone() })
}

/// `done` 이 참이 될 때까지 기다린다. 시간을 넘기거나 끊기거나 읽지 못하면 트리째 끊고 그 까닭이다.
fn wait_or_kill(
    tree: &mut ProcessTree,
    timeout: Duration,
    clock: &dyn MonotonicClock,
    interrupt: Option<&InterruptGuard>,
    done: impl Fn(&mut ProcessTree) -> Result<bool, String>,
) -> Result<(), CaptureError> {
    let started = clock.now();
    let failure = loop {
        match done(tree) {
            Ok(true) => break None,
            Ok(false) => {}
            Err(error) => break Some(CaptureError::Io(error)),
        }
        if clock.now() - started >= timeout.as_secs_f64() {
            break Some(CaptureError::TimedOut);
        }
        if interrupt.is_some_and(InterruptGuard::interrupted) {
            break Some(CaptureError::Interrupted);
        }
        clock.sleep(CAPTURE_POLL_SEC);
    };
    if let Some(failure) = failure {
        tree.kill_tree().map_err(CaptureError::Cleanup)?;
        tree.drain_bytes(KILL_GRACE).map_err(|error| match error {
            DrainError::TimedOut => CaptureError::Cleanup(format!(
                "프로세스 그룹 kill 후 파이프가 {}s 안에 닫히지 않음: {}",
                KILL_GRACE.as_secs(),
                pm_pycompat::pyfmt::py_repr_str_list(&tree.argv)
            )),
            DrainError::Status(message) => CaptureError::Cleanup(message),
        })?;
        return Err(failure);
    }
    Ok(())
}

// ── 줄을 주고받는 자식(하네스 설정 반영의 조회) ─────────────────────────

/// 표준 입력을 닫은 뒤 자식이 스스로 끝나기를 기다리는 상한(Python `proc.wait(timeout=2)`).
pub const LINE_SESSION_CLOSE_WAIT: Duration = Duration::from_secs(2);

/// 읽기 스레드가 낸 다음 것.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LineRead {
    /// 완성된 줄 하나(줄 끝 `\n`·`\r\n`·`\r` 은 뺐다. EOF 앞의 줄바꿈 없는 끝 조각도 한 줄이다).
    Line(Vec<u8>),
    /// 기다린 시간 안에 줄이 없다.
    Pending,
    /// 출력이 끝났다(EOF 또는 읽기 오류).
    Ended,
}

/// 줄 나누기(Python 글 모드의 줄바꿈 셋 `\n`·`\r\n`·`\r`). 청크 경계의 `\r\n` 도 한 줄바꿈이다.
#[derive(Default)]
struct LineSplitter {
    line: Vec<u8>,
    after_cr: bool,
}

impl LineSplitter {
    fn feed(&mut self, chunk: &[u8], emit: &mut dyn FnMut(Vec<u8>)) {
        for byte in chunk {
            match *byte {
                b'\n' if self.after_cr => self.after_cr = false,
                b'\n' | b'\r' => {
                    self.after_cr = *byte == b'\r';
                    emit(std::mem::take(&mut self.line));
                }
                other => {
                    self.after_cr = false;
                    self.line.push(other);
                }
            }
        }
    }

    fn finish(&mut self, emit: &mut dyn FnMut(Vec<u8>)) {
        if !self.line.is_empty() {
            emit(std::mem::take(&mut self.line));
        }
    }
}

/// 표준 입력을 열어 둔 채 줄을 주고받는 자식(Python `subprocess.Popen(stdin=PIPE, stdout=PIPE, stderr=DEVNULL, text=True)` 과 읽기 스레드).
/// 프로세스 트리는 `ProcessTree` 와 같다(Unix 새 세션, Windows 작업 개체). 표준 오류는 버린다. 읽기 스레드는 자식보다 먼저 만든다.
pub struct LineSession {
    child: Child,
    pid: u32,
    #[cfg(windows)]
    job: win::ChildJob,
    stdin: Option<std::process::ChildStdin>,
    lines: mpsc::Receiver<Vec<u8>>,
    reader: Option<JoinHandle<()>>,
    ended: bool,
    grace: Duration,
}

impl LineSession {
    /// 띄운다 — NUL 검사 → 실행 파일 찾기(없으면 R4-05 PATH 부재 글) → 작업 폴더 → 읽기 스레드 → 띄우기 → (Windows) 작업 개체·깨우기.
    /// `spec.stdin` 은 보지 않는다(표준 입력은 열어 둔 관이다).
    pub fn start(spec: &SpawnSpec, search: &ExecSearch) -> Result<LineSession, LaunchError> {
        let first = spec.argv.first().ok_or(LaunchError::Empty)?;
        preflight(spec)?;
        let program = resolve_executable(first, search)?;
        if let Some(cwd) = &spec.cwd {
            check_cwd(cwd)?;
        }
        let (pipe_sender, pipe_receiver) = mpsc::channel::<Option<Box<dyn Read + Send>>>();
        let (line_sender, lines) = mpsc::channel::<Vec<u8>>();
        let reader = std::thread::Builder::new()
            .name("harness-lines".into())
            .spawn(move || {
                let Ok(Some(mut pipe)) = pipe_receiver.recv() else { return };
                let mut splitter = LineSplitter::default();
                let mut emit = |line: Vec<u8>| {
                    // 받는 쪽이 먼저 끝났으면 줄을 버린다(세션은 닫혔다).
                    let _ = line_sender.send(line);
                };
                let mut buffer = vec![0u8; READ_CHUNK];
                loop {
                    match pipe.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(count) => splitter.feed(&buffer[..count], &mut emit),
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
                splitter.finish(&mut emit);
            })
            .map_err(LaunchError::Thread)?;
        let mut command = tree_command(&program, spec);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                let _ = pipe_sender.send(None);
                let _ = reader.join();
                return Err(LaunchError::Exec { program, error });
            }
        };
        #[cfg(windows)]
        let job = match win::ChildJob::adopt_suspended(&mut child, false) {
            Ok(job) => job,
            Err(error) => {
                let _ = pipe_sender.send(None);
                let _ = reader.join();
                return Err(error);
            }
        };
        let stdout: Box<dyn Read + Send> = Box::new(child.stdout.take().expect("piped 로 띄운 표준 출력"));
        let _ = pipe_sender.send(Some(stdout));
        Ok(LineSession {
            pid: child.id(),
            stdin: child.stdin.take(),
            child,
            #[cfg(windows)]
            job,
            lines,
            reader: Some(reader),
            ended: false,
            grace: spec.grace,
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// 글 한 줄을 보내고 비운다(줄 끝은 OS 와 상관없이 `\n`, 설계 D4). 닫힌 관이면 그 OS 오류다.
    pub fn send(&mut self, line: &str) -> io::Result<()> {
        let stdin = self.stdin.as_mut().ok_or_else(|| io::Error::from(io::ErrorKind::BrokenPipe))?;
        stdin.write_all(line.as_bytes()).and_then(|()| stdin.write_all(b"\n")).and_then(|()| stdin.flush())
    }

    /// 다음 줄을 실제 시간 `wait` 까지 기다린다. 출력이 끝났으면 `wait` 만큼 쉰 뒤 `Ended`(부르는 쪽 고리가 바쁘게 돌지 않게).
    pub fn next(&mut self, wait: Duration) -> LineRead {
        if self.ended {
            std::thread::sleep(wait);
            return LineRead::Ended;
        }
        match self.lines.recv_timeout(wait) {
            Ok(line) => LineRead::Line(line),
            Err(mpsc::RecvTimeoutError::Timeout) => LineRead::Pending,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.ended = true;
                LineRead::Ended
            }
        }
    }

    /// 자식(부모)이 끝났는가. 상태 읽기 실패는 그 글.
    pub fn exited(&mut self) -> Result<bool, String> {
        self.child.try_wait().map(|status| status.is_some()).map_err(|error| format!("하네스 상태 읽기 실패: {}", os_error_text(&error)))
    }

    /// 트리 전체를 끊는다(그룹·작업 개체가 이미 없으면 끊을 것 없음).
    fn terminate(&mut self) -> Result<(), String> {
        #[cfg(unix)]
        {
            match crate::unix_sys::killpg_sigkill(self.pid) {
                Ok(()) => Ok(()),
                Err(error) if error.raw_os_error() == Some(crate::unix_sys::ESRCH) => Ok(()),
                Err(error) => Err(format!("프로세스 그룹 kill 실패(pgid={}): {}", self.pid, os_error_text(&error))),
            }
        }
        #[cfg(windows)]
        {
            self.job.terminate_all().map_err(|error| format!("프로세스 트리 kill 실패(pid={}): {}", self.pid, os_error_text(&error)))
        }
    }

    fn wait_exit(&mut self, limit: Duration) -> Result<bool, String> {
        let deadline = Instant::now().checked_add(limit);
        loop {
            if self.exited()? {
                return Ok(true);
            }
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                return Ok(false);
            }
            std::thread::sleep(WAIT_POLL);
        }
    }

    /// 닫는다 — 표준 입력을 닫고 `wait`(실제 시간)까지 스스로 끝나기를 기다린 뒤 트리째 끊고(남은 자손까지, 설계 D5), 부모와 읽기 스레드가
    /// grace 안에 끝나기를 기다린다. 끊기·대기 실패는 정리 실패 글이다.
    pub fn close(mut self, wait: Duration) -> Result<(), String> {
        drop(self.stdin.take());
        self.wait_exit(wait)?;
        self.terminate()?;
        let grace = self.grace;
        if !self.wait_exit(grace)? {
            return Err(format!("프로세스 그룹 kill 후 부모가 {}s 안에 종료하지 않음", grace.as_secs()));
        }
        let reader = self.reader.take().expect("닫기 전의 읽기 스레드");
        let deadline = Instant::now() + grace;
        while !reader.is_finished() {
            if Instant::now() >= deadline {
                return Err(format!("프로세스 그룹 kill 후 파이프가 {}s 안에 닫히지 않음", grace.as_secs()));
            }
            std::thread::sleep(WAIT_POLL);
        }
        // 끝난 스레드다. 읽기 고리는 panic 할 코드가 없다.
        let _ = reader.join();
        Ok(())
    }
}

// ── Ctrl+C ───────────────────────────────────────────────────────────────

/// 걸린 처리기 수와 앞 처리기(처음 건 것이 저장하고 마지막이 되돌린다).
struct InterruptInstall {
    count: usize,
    #[cfg(unix)]
    saved: Option<crate::unix_sys::SavedSigint>,
}

fn interrupt_install() -> &'static Mutex<InterruptInstall> {
    static INSTALL: OnceLock<Mutex<InterruptInstall>> = OnceLock::new();
    INSTALL.get_or_init(|| {
        Mutex::new(InterruptInstall {
            count: 0,
            #[cfg(unix)]
            saved: None,
        })
    })
}

/// 감시 함수가 도는 동안 건 Ctrl+C 처리기(Unix SIGINT, Windows 콘솔 Ctrl+C·Ctrl+Break). 처리기는 깃발만 세운다. drop 에서
/// 앞 처리기를 되돌린다(겹쳐 걸면 처음 것이 걸고 마지막 것이 되돌린다).
pub struct InterruptGuard {
    /// 시험용 깃발(실제 처리기가 아니다). None 이면 OS 처리기 깃발을 본다.
    test_flag: Option<Arc<AtomicBool>>,
}

impl InterruptGuard {
    /// 처리기를 건다. 실패는 설계 표 3-3 E5 글(`Ctrl+C 처리기를 걸지 못했다: <OS 오류 글>`, OSError)이고 띄우기 전이다.
    pub fn install() -> io::Result<InterruptGuard> {
        let mut install = interrupt_install().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if install.count == 0 {
            #[cfg(unix)]
            {
                install.saved = Some(crate::unix_sys::install_sigint_flag().map_err(handler_install_failed)?);
            }
            #[cfg(windows)]
            {
                win::install_ctrl_handler().map_err(handler_install_failed)?;
            }
        }
        install.count += 1;
        Ok(InterruptGuard { test_flag: None })
    }

    /// crate 안 시험용 — OS 처리기 없이 이 깃발을 본다.
    #[cfg(test)]
    pub(crate) fn with_flag(flag: Arc<AtomicBool>) -> InterruptGuard {
        InterruptGuard { test_flag: Some(flag) }
    }

    pub fn interrupted(&self) -> bool {
        match &self.test_flag {
            Some(flag) => flag.load(Ordering::SeqCst),
            None => os_interrupt_raised(),
        }
    }
}

/// E5: 처리기 걸기 실패 글.
fn handler_install_failed(error: io::Error) -> io::Error {
    io::Error::other(format!("Ctrl+C 처리기를 걸지 못했다: {}", os_error_text(&error)))
}

/// 건 처리기가 Ctrl+C 를 받았는가. 처리기를 걸지 않은 명령에서는 거짓이다(신호가 프로세스를 끝낸다).
pub(crate) fn os_interrupt_raised() -> bool {
    #[cfg(unix)]
    {
        crate::unix_sys::sigint_raised()
    }
    #[cfg(windows)]
    {
        win::ctrl_raised()
    }
}

impl Drop for InterruptGuard {
    fn drop(&mut self) {
        if self.test_flag.is_some() {
            return;
        }
        let mut install = interrupt_install().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        install.count -= 1;
        if install.count == 0 {
            // 되돌리기는 올바른 신호 번호와 저장한 값으로만 부르므로 실패하지 않는다(sigaction 의 오류는 EINVAL 뿐).
            #[cfg(unix)]
            {
                if let Some(saved) = install.saved.take() {
                    let _ = crate::unix_sys::restore_sigint(&saved);
                }
            }
            #[cfg(windows)]
            {
                let _ = win::remove_ctrl_handler();
            }
        }
    }
}

// ── Windows ──────────────────────────────────────────────────────────────

#[cfg(windows)]
pub(crate) mod win {
    //! 손으로 적은 kernel32 선언(의존 없음) — 작업 개체, 멈춘 자식 깨우기, 콘솔 Ctrl 처리기. git 실행기와 하네스 실행이 함께 쓴다.
    #![allow(non_snake_case)]
    use super::LaunchError;
    use std::cell::Cell;
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use std::sync::atomic::{AtomicBool, Ordering};

    type Handle = *mut c_void;
    pub(crate) const CREATE_SUSPENDED: u32 = 0x0000_0004;
    pub(crate) const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    /// 콘솔 프로그램 자식에 콘솔 창을 만들지 않는다.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    /// `hide_child_console_windows` 가 켠다.
    pub(crate) static HIDE_CHILD_CONSOLE: AtomicBool = AtomicBool::new(false);

    /// 트리로 띄우는 자식의 생성 깃발 — 새 그룹, 멈춘 채, (켰으면) 콘솔 창 없음.
    pub(crate) fn creation_flags(hide_console: bool) -> u32 {
        let flags = CREATE_NEW_PROCESS_GROUP | CREATE_SUSPENDED;
        if hide_console {
            flags | CREATE_NO_WINDOW
        } else {
            flags
        }
    }
    /// 작업 개체를 끝낼 때 프로세스들이 받는 종료 코드.
    const TERMINATED_EXIT_CODE: u32 = 1;
    const TH32CS_SNAPTHREAD: u32 = 0x4;
    const THREAD_SUSPEND_RESUME: u32 = 0x2;
    const RESUME_FAILED: u32 = u32::MAX;
    const CTRL_C_EVENT: u32 = 0;
    const CTRL_BREAK_EVENT: u32 = 1;

    #[repr(C)]
    struct ThreadEntry32 {
        dwSize: u32,
        cntUsage: u32,
        th32ThreadID: u32,
        th32OwnerProcessID: u32,
        tpBasePri: i32,
        tpDeltaPri: i32,
        dwFlags: u32,
    }

    /// `SetInformationJobObject` 의 확장 한도(`JobObjectExtendedLimitInformation`).
    const EXTENDED_LIMITS: i32 = 9;
    /// 마지막 핸들이 닫히면 안의 프로세스를 모두 끝낸다(`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`).
    const KILL_ON_JOB_CLOSE: u32 = 0x2000;

    /// `JOBOBJECT_EXTENDED_LIMIT_INFORMATION`. 표지 말고는 모두 0 이다.
    #[repr(C)]
    struct ExtendedLimits {
        PerProcessUserTimeLimit: i64,
        PerJobUserTimeLimit: i64,
        LimitFlags: u32,
        MinimumWorkingSetSize: usize,
        MaximumWorkingSetSize: usize,
        ActiveProcessLimit: u32,
        Affinity: usize,
        PriorityClass: u32,
        SchedulingClass: u32,
        IoInfo: [u64; 6],
        ProcessMemoryLimit: usize,
        JobMemoryLimit: usize,
        PeakProcessMemoryUsed: usize,
        PeakJobMemoryUsed: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> Handle;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        fn SetInformationJobObject(job: Handle, class: i32, info: *const c_void, size: u32) -> i32;
        fn TerminateJobObject(job: Handle, exit_code: u32) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
        fn Thread32First(snapshot: Handle, entry: *mut ThreadEntry32) -> i32;
        fn Thread32Next(snapshot: Handle, entry: *mut ThreadEntry32) -> i32;
        fn OpenThread(access: u32, inherit: i32, thread_id: u32) -> Handle;
        fn ResumeThread(thread: Handle) -> u32;
        fn SetConsoleCtrlHandler(handler: Option<unsafe extern "system" fn(u32) -> i32>, add: i32) -> i32;
    }

    fn checked(ok: i32) -> io::Result<()> {
        if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }

    fn invalid(handle: Handle) -> bool {
        handle.is_null() || handle as isize == -1
    }

    /// 이름 없는 작업 개체. 정상 경로는 `close` 로 닫고 결과를 돌려준다. 그 밖은 `Drop` 이 닫는다.
    pub(crate) struct ChildJob {
        handle: Option<Handle>,
        /// 끝내기 표지를 달았는가.
        ends: Cell<bool>,
    }

    // SAFETY: 작업 개체 핸들은 어느 스레드에서 써도 되는 커널 핸들이다.
    unsafe impl Send for ChildJob {}

    impl ChildJob {
        pub(crate) fn create() -> io::Result<ChildJob> {
            // SAFETY: 보안 특성·이름 없음.
            let handle = unsafe { CreateJobObjectW(std::ptr::null_mut(), std::ptr::null()) };
            if handle.is_null() { Err(io::Error::last_os_error()) } else { Ok(ChildJob { handle: Some(handle), ends: Cell::new(false) }) }
        }

        fn handle(&self) -> Handle {
            self.handle.expect("닫기 전의 작업 개체")
        }

        /// 끝내기 표지를 달거나(참) 뗀다. 달아 두면 이 프로세스가 어떻게 죽든 커널이 마지막 핸들을 닫으며 안의 프로세스를 모두 끝낸다.
        pub(crate) fn end_on_close(&self, on: bool) -> io::Result<()> {
            if self.ends.get() == on {
                return Ok(());
            }
            // SAFETY: 정수만 든 C 구조체라 0 이 빈 값이다.
            let mut limits: ExtendedLimits = unsafe { std::mem::zeroed() };
            limits.LimitFlags = if on { KILL_ON_JOB_CLOSE } else { 0 };
            let size = std::mem::size_of::<ExtendedLimits>() as u32;
            // SAFETY: 살아 있는 핸들과, 종류에 맞는 구조체와 그 크기다.
            checked(unsafe { SetInformationJobObject(self.handle(), EXTENDED_LIMITS, std::ptr::from_ref(&limits).cast(), size) })?;
            self.ends.set(on);
            Ok(())
        }

        /// 띄운 자식을 넣는다(git 실행기는 띄운 직후 넣는다).
        pub(crate) fn assign(&self, child: &Child) -> io::Result<()> {
            // SAFETY: 두 핸들 모두 살아 있다.
            checked(unsafe { AssignProcessToJobObject(self.handle(), child.as_raw_handle()) })
        }

        /// 작업 개체 안의 모든 프로세스를 끝낸다.
        pub(crate) fn terminate(&self, _child: &mut Child) -> io::Result<()> {
            self.terminate_all()
        }

        pub(crate) fn terminate_all(&self) -> io::Result<()> {
            // SAFETY: 살아 있는 작업 개체 핸들이다.
            checked(unsafe { TerminateJobObject(self.handle(), TERMINATED_EXIT_CODE) })
        }

        /// 핸들만 닫는다(git 의 작업 개체에는 끝내기 표지를 달지 않아 남은 프로세스는 그대로다).
        pub(crate) fn close(mut self) -> io::Result<()> {
            let handle = self.handle.take().expect("한 번만 닫는다");
            // SAFETY: 이 값이 가진 핸들이고 한 번만 닫는다.
            checked(unsafe { CloseHandle(handle) })
        }

        /// 멈춘 채 띄운 자식을 새 작업 개체에 넣고 스레드를 깨운다. `ends` 가 참이면 깨우기 전에 끝내기 표지를 단다. 준비가 실패하면 멈춘 자식을
        /// 끊고 거둔 뒤 E2·E3 이다.
        pub(crate) fn adopt_suspended(child: &mut Child, ends: bool) -> Result<ChildJob, LaunchError> {
            let prepared = ChildJob::create()
                .map_err(|error| ("작업 개체 만들기", error))
                .and_then(|job| job.assign(child).map(|()| job).map_err(|error| ("작업 개체 넣기", error)))
                .and_then(|job| job.end_on_close(ends).map(|()| job).map_err(|error| ("작업 개체에 끝내기 표지 달기", error)))
                .and_then(|job| resume_threads(child.id()).map(|()| job).map_err(|error| ("스레드 깨우기", error)));
            prepared.map_err(|(step, error)| match child.kill().and_then(|()| child.wait().map(|_| ())) {
                Ok(()) => LaunchError::Tree { step, error },
                Err(kill_error) => LaunchError::Tree { step: "멈춘 자식 끊기", error: kill_error },
            })
        }
    }

    impl Drop for ChildJob {
        fn drop(&mut self) {
            if self.handle.is_some() {
                // 표지를 떼고 닫아야 남은 프로세스가 그대로다. 살아 있는 핸들이라 실패하지 않는다.
                let _ = self.end_on_close(false);
            }
            if let Some(handle) = self.handle.take() {
                // 끝나는 값의 핸들을 닫을 뿐이다(남은 프로세스는 그대로다). 돌려줄 자리가 없고 닫기는 살아 있는 핸들에서 실패하지 않는다.
                // SAFETY: 이 값이 가진 핸들이다.
                unsafe { CloseHandle(handle) };
            }
        }
    }

    /// Toolhelp 스냅숏으로 그 프로세스의 스레드를 찾아 모두 깨운다. 하나도 못 깨우면 오류다.
    pub(crate) fn resume_threads(pid: u32) -> io::Result<()> {
        // SAFETY: 플래그와 0(모든 프로세스)을 넘긴다. 돌려받은 핸들은 아래에서 닫는다.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if invalid(snapshot) {
            return Err(io::Error::last_os_error());
        }
        let result = (|| {
            // SAFETY: 구조체는 정수만 든 C 구조체라 0 이 빈 값이다.
            let mut entry: ThreadEntry32 = unsafe { std::mem::zeroed() };
            entry.dwSize = std::mem::size_of::<ThreadEntry32>() as u32;
            let mut resumed = 0;
            // SAFETY: entry 는 dwSize 를 채운 지역 값이다.
            let mut more = unsafe { Thread32First(snapshot, &mut entry) } != 0;
            while more {
                if entry.th32OwnerProcessID == pid {
                    // SAFETY: 값 인자만 넘긴다.
                    let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
                    if invalid(thread) {
                        return Err(io::Error::last_os_error());
                    }
                    // SAFETY: 방금 연 스레드 핸들이다.
                    let previous = unsafe { ResumeThread(thread) };
                    let error = io::Error::last_os_error();
                    // SAFETY: 방금 연 핸들을 한 번 닫는다.
                    unsafe { CloseHandle(thread) };
                    if previous == RESUME_FAILED {
                        return Err(error);
                    }
                    resumed += 1;
                }
                // SAFETY: 같은 스냅숏과 지역 값이다.
                more = unsafe { Thread32Next(snapshot, &mut entry) } != 0;
            }
            if resumed == 0 {
                return Err(io::Error::new(io::ErrorKind::NotFound, "깨울 스레드를 찾지 못했다"));
            }
            Ok(())
        })();
        // SAFETY: 위에서 연 스냅숏 핸들이다.
        unsafe { CloseHandle(snapshot) };
        result
    }

    static CTRL_FLAG: AtomicBool = AtomicBool::new(false);

    unsafe extern "system" fn on_ctrl(kind: u32) -> i32 {
        if kind == CTRL_C_EVENT || kind == CTRL_BREAK_EVENT {
            CTRL_FLAG.store(true, Ordering::SeqCst);
            return 1;
        }
        0
    }

    pub(crate) fn install_ctrl_handler() -> io::Result<()> {
        CTRL_FLAG.store(false, Ordering::SeqCst);
        // SAFETY: 'static 처리기 함수를 더한다.
        checked(unsafe { SetConsoleCtrlHandler(Some(on_ctrl), 1) })
    }

    pub(crate) fn remove_ctrl_handler() -> io::Result<()> {
        // SAFETY: install_ctrl_handler 가 더한 처리기를 뺀다.
        checked(unsafe { SetConsoleCtrlHandler(Some(on_ctrl), 0) })
    }

    pub(crate) fn ctrl_raised() -> bool {
        CTRL_FLAG.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;
    use pm_core::platform::Os;

    /// 콘솔 창 없음 깃발은 켰을 때만 더해지고 새 그룹·멈춘 채 깃발은 그대로다(관리자가 켠다, 엔진은 켜지 않는다).
    #[cfg(windows)]
    #[test]
    fn the_no_console_window_flag_is_added_only_when_asked() {
        assert_eq!(win::creation_flags(false), 0x0000_0204);
        assert_eq!(win::creation_flags(true), 0x0800_0204);
    }

    /// 설계 5.1절(Python 3.12.10 `shutil.which`, 실측 17): 끝 `.` 를 떼고 빈 항목을 버린다. 이름이 PATHEXT 확장자로 끝날 때만 이름
    /// 자체가 맨 앞 후보다. 현재 폴더는 후보에 없다(D3). Unix 는 이름 하나다.
    #[test]
    fn windows_candidates_follow_python_3_12_10() {
        assert_eq!(exec_candidates("opencode", Some(".EXE;;.CMD."), Os::Windows), ["opencode.EXE", "opencode.CMD"]);
        assert_eq!(exec_candidates("shim.cmd", Some(".EXE;.CMD"), Os::Windows), ["shim.cmd", "shim.cmd.EXE", "shim.cmd.CMD"]);
        assert_eq!(exec_candidates("notexe.txt", Some(".EXE"), Os::Windows), ["notexe.txt.EXE"]);
        assert_eq!(exec_candidates("x", None, Os::Windows).len(), DEFAULT_PATHEXT.split(';').count());
        assert_eq!(exec_candidates("x", Some(""), Os::Windows)[0], "x.COM");
        assert_eq!(exec_candidates("x.Cmd", Some(".cmd"), Os::Other), ["x.Cmd"]);
    }

    fn write_exec(path: &Path) {
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn exec_name(stem: &str) -> String {
        if cfg!(windows) { format!("{stem}.cmd") } else { stem.to_string() }
    }

    /// D4: 자식 환경에 PATH 가 없으면(또는 빈 글이면) 찾지 않는다.
    #[test]
    fn missing_path_finds_nothing() {
        let d = TempDir::new();
        write_exec(&d.path().join(exec_name("tool")));
        for path in [None, Some(OsStr::new(""))] {
            let search = ExecSearch { path, pathext: None, base: d.path() };
            let error = resolve_executable("tool", &search).unwrap_err();
            assert!(matches!(error, LaunchError::NotFound { .. }), "{error:?}");
            assert_eq!(
                error.to_string(),
                "tool 실행 파일 PATH 부재 — 이 프로세스의 PATH 에서 찾지 못했다. tool 를 설치하거나 PATH 에 넣은 뒤 다시 실행한다: 'tool'"
            );
            assert_eq!(error.type_name(), "OS 오류");
        }
        assert!(matches!(resolve_executable("", &ExecSearch { path: None, pathext: None, base: d.path() }), Err(LaunchError::Empty)));
        // Python 은 PATH 가 없으면 `os.defpath`(`/bin:/usr/bin`)에서 `sh` 를 찾는다. Rust 는 찾지 않는다.
        #[cfg(unix)]
        assert!(matches!(
            resolve_executable("sh", &ExecSearch { path: None, pathext: None, base: d.path() }),
            Err(LaunchError::NotFound { .. })
        ));
    }

    /// D5: 상대 이름·상대 PATH 항목·빈 PATH 항목은 base 에 붙여 절대 경로를 돌려준다.
    #[test]
    fn relative_name_resolves_against_base() {
        let d = TempDir::new();
        std::fs::create_dir_all(d.path().join("bin")).unwrap();
        write_exec(&d.path().join("bin").join(exec_name("tool")));
        write_exec(&d.path().join(exec_name("here")));
        let rel = OsString::from("bin");
        let search = ExecSearch { path: Some(&rel), pathext: Some(".CMD"), base: d.path() };
        let found = resolve_executable("tool", &search).unwrap();
        assert!(found.is_absolute() && found.starts_with(d.path()), "{found:?}");
        let sep = if cfg!(windows) { ";" } else { ":" };
        let with_empty = OsString::from(format!("bin{sep}"));
        let search = ExecSearch { path: Some(&with_empty), pathext: Some(".CMD"), base: d.path() };
        // Windows 는 PATHEXT 항목 글자 그대로 붙인 후보를 돌려준다(Python `shutil.which`, 파일 이름 대소문자와 무관).
        let expected = if cfg!(windows) { "here.CMD" } else { "here" };
        assert_eq!(resolve_executable("here", &search).unwrap(), d.path().join(expected));
        let slashed = format!("./bin/{}", exec_name("tool"));
        let none = ExecSearch { path: None, pathext: Some(".CMD"), base: d.path() };
        let found = resolve_executable(&slashed, &none).unwrap();
        assert!(found.is_absolute() && found.starts_with(d.path()), "{found:?}");
    }

    /// 실행 비트가 없는 파일과 폴더는 후보가 아니다(Unix, 실측 4 W21~W23).
    #[cfg(unix)]
    #[test]
    fn non_executable_and_folders_are_not_found() {
        let d = TempDir::new();
        std::fs::write(d.path().join("plain"), "x").unwrap();
        std::fs::create_dir(d.path().join("folder")).unwrap();
        let path = d.path().as_os_str();
        let search = ExecSearch { path: Some(path), pathext: None, base: d.path() };
        for name in ["plain", "folder", "absent"] {
            assert!(matches!(resolve_executable(name, &search), Err(LaunchError::NotFound { .. })), "{name}");
        }
    }

    /// D3: Windows 도 현재 폴더(base)를 PATH 앞에 두지 않는다.
    #[cfg(windows)]
    #[test]
    fn resolve_executable_ignores_current_folder() {
        let d = TempDir::new();
        let elsewhere = TempDir::new();
        write_exec(&d.path().join("onlyhere.cmd"));
        let path = elsewhere.path().as_os_str();
        let search = ExecSearch { path: Some(path), pathext: Some(".CMD"), base: d.path() };
        assert!(matches!(resolve_executable("onlyhere", &search), Err(LaunchError::NotFound { .. })));
    }

    /// NUL 은 띄우기 전에 거절한다(Python 글).
    #[test]
    fn nul_inputs_are_rejected_before_spawning() {
        let d = TempDir::new();
        let base = SpawnSpec { argv: vec!["x".into(), "a".into()], cwd: None, env: Vec::new(), stdin: None, grace: KILL_GRACE };
        let cases: Vec<(SpawnSpec, &str)> = vec![
            (SpawnSpec { argv: vec!["x".into(), "a".into(), "b\0".into()], ..base.clone() }, "NUL 바이트가 들어 있다: argv[2]"),
            (SpawnSpec { cwd: Some(d.path().join("a\0b")), ..base.clone() }, "NUL 바이트가 들어 있다: cwd"),
            (SpawnSpec { env: vec![("K\0".into(), "v".into())], ..base.clone() }, "NUL 바이트가 들어 있다: env key 'K\\x00'"),
            (SpawnSpec { env: vec![("K".into(), "v\0".into())], ..base.clone() }, "NUL 바이트가 들어 있다: env['K']"),
        ];
        let search = ExecSearch { path: None, pathext: None, base: d.path() };
        for (spec, want) in cases {
            let error = ProcessTree::spawn(&spec, &search, Arc::new(SystemClock)).err().expect("거절");
            assert_eq!((error.to_string().as_str(), error.type_name()), (want, "값 오류"));
        }
        let empty = SpawnSpec { argv: Vec::new(), ..base };
        assert!(matches!(ProcessTree::spawn(&empty, &search, Arc::new(SystemClock)), Err(LaunchError::Empty)));
    }

    /// 없는 작업 폴더·파일인 작업 폴더는 띄우기 전 `Cwd` 오류다(Python FileNotFoundError·NotADirectoryError).
    #[test]
    fn missing_or_file_cwd_is_a_launch_error() {
        let d = TempDir::new();
        std::fs::write(d.path().join("file"), "x").unwrap();
        write_exec(&d.path().join(exec_name("x")));
        let search = ExecSearch { path: Some(d.path().as_os_str()), pathext: Some(".CMD"), base: d.path() };
        // 실행 파일 찾기가 먼저다(Python 차례): 없는 이름은 작업 폴더가 없어도 NotFound.
        let missing = SpawnSpec { argv: vec!["absent-tool".into()], cwd: Some(d.path().join("absent")), env: Vec::new(), stdin: None, grace: KILL_GRACE };
        assert!(matches!(ProcessTree::spawn(&missing, &search, Arc::new(SystemClock)), Err(LaunchError::NotFound { .. })));
        for (cwd, kind) in [("absent", "OS 오류"), ("file", "OS 오류")] {
            let spec = SpawnSpec { argv: vec!["x".into()], cwd: Some(d.path().join(cwd)), env: Vec::new(), stdin: None, grace: KILL_GRACE };
            let error = ProcessTree::spawn(&spec, &search, Arc::new(SystemClock)).err().expect("거절");
            assert!(matches!(error, LaunchError::Cwd { .. }), "{error:?}");
            assert_eq!(error.type_name(), kind);
            assert!(error.to_string().ends_with(&format!(": {}", py_repr_str(&display(&d.path().join(cwd))))), "{error}");
        }
    }

    /// OS 가 띄우기를 거절한 글에는 어느 OS 든 띄우려던 파일 이름이 붙는다(T-1161: Windows 의 글에 이름이 없었다).
    #[test]
    fn exec_failure_names_the_program() {
        let error = LaunchError::Exec { program: PathBuf::from("/w/codex"), error: io::Error::from_raw_os_error(8) };
        assert!(error.to_string().ends_with(": '/w/codex'"), "{error}");
    }

    /// 아직 EOF 가 아닌 흐름 끝의 미완 글자는 부분 출력에서 빼고, EOF 뒤에는 U+FFFD 하나로 낸다.
    #[test]
    fn incomplete_utf8_tail_waits_until_eof() {
        let mut stream = Stream { bytes: "가".as_bytes()[..2].to_vec(), eof: false };
        assert_eq!(decode_stream(&stream), "");
        stream.bytes = b"ok\xea\xb0".to_vec();
        assert_eq!(decode_stream(&stream), "ok");
        stream.eof = true;
        assert_eq!(decode_stream(&stream), "ok\u{fffd}");
        let broken = Stream { bytes: b"a\xffb\r\n".to_vec(), eof: false };
        assert_eq!(decode_stream(&broken), "a\u{fffd}b\r\n");
        assert_eq!(incomplete_tail(b"\xf0\x9f\x98"), 3);
        assert_eq!(incomplete_tail(b"\xe0\x80"), 0);
    }

    /// 끝났는지 보는 것은 자식을 거두지 않는다. 그래서 지키던 셸이 자식을 거두기 전에 끝날 수 있다.
    #[cfg(unix)]
    #[test]
    fn looking_at_the_exit_does_not_reap() {
        assert!(matches!(Guardian::start("/no-such-folder/sh"), Err(LaunchError::Tree { step: "묶음을 지킬 셸 띄우기", .. })));
        let mut child = Command::new("/bin/sleep").arg("300").spawn().unwrap();
        assert!(!crate::unix_sys::has_exited(child.id()).unwrap());
        child.kill().unwrap();
        while !crate::unix_sys::has_exited(child.id()).unwrap() {
            std::thread::sleep(WAIT_POLL);
        }
        assert!(child.try_wait().unwrap().is_some());
    }

    /// F-001: 거두기 중 상태 읽기 실패는 시간 초과가 아니라 그 글(`Status`)이다. 자식을 std 밖 경로로 먼저 거둬 `try_wait` 가
    /// ECHILD 를 내게 한다.
    #[cfg(unix)]
    #[test]
    fn drain_reports_status_read_failure() {
        let d = TempDir::new();
        let quick = d.path().join("quick");
        crate::fake_exec::write_executable(&quick, "#!/bin/sh\nexit 0\n");
        let spec = SpawnSpec { argv: vec![quick.to_string_lossy().into_owned()], cwd: None, env: Vec::new(), stdin: None, grace: KILL_GRACE };
        let search = ExecSearch { path: None, pathext: None, base: d.path() };
        let mut tree = ProcessTree::spawn(&spec, &search, Arc::new(SystemClock)).unwrap();
        crate::unix_sys::reap_for_test(tree.pid()).unwrap();
        let started = Instant::now();
        let error = tree.drain_bytes(Duration::from_secs(1)).unwrap_err();
        let DrainError::Status(message) = error else { panic!("상태 읽기 실패가 아니다: {error:?}") };
        assert!(message.starts_with("하네스 상태 읽기 실패: ") && message.ends_with(" (os error 10)"), "{message}");
        assert!(started.elapsed() < Duration::from_millis(900), "기다리지 않고 돌려준다: {:?}", started.elapsed());
    }

    /// E5: 처리기 걸기 실패는 설계 글이다(종류 `OS 오류` 는 부르는 쪽이 붙인다). OS 호출 실패는 꾸며 낼 수 없어 글 만들기만 본다.
    #[test]
    fn handler_install_failure_uses_the_design_message() {
        let error = handler_install_failed(io::Error::from_raw_os_error(22));
        assert!(error.to_string().starts_with("Ctrl+C 처리기를 걸지 못했다: "), "{error}");
        assert_eq!(error.to_string(), format!("Ctrl+C 처리기를 걸지 못했다: {}", os_error_text(&io::Error::from_raw_os_error(22))));
    }

    /// 줄 나누기 — `\n`·`\r\n`·`\r` 셋 다 줄바꿈이고 청크 경계에 걸친 `\r\n` 도 하나다. 끝의 줄바꿈 없는 조각은 끝낼 때 한 줄이다.
    #[test]
    fn line_splitter_follows_universal_newlines() {
        let mut splitter = LineSplitter::default();
        let mut lines: Vec<Vec<u8>> = Vec::new();
        let mut emit = |line: Vec<u8>| lines.push(line);
        for chunk in [&b"a\r"[..], b"\nb\rc\n\nd\xff", b"e"] {
            splitter.feed(chunk, &mut emit);
        }
        splitter.finish(&mut emit);
        let expected: Vec<&[u8]> = vec![b"a", b"b", b"c", b"", b"d\xffe"];
        assert_eq!(lines, expected);
    }

    fn line_spec(dir: &Path, program: &Path) -> SpawnSpec {
        let env = vec![(OsString::from("PATH"), std::env::var_os("PATH").unwrap_or_default())];
        SpawnSpec { argv: vec![program.to_string_lossy().into_owned()], cwd: Some(dir.to_path_buf()), env, stdin: None, grace: Duration::from_secs(3) }
    }

    fn line_search(dir: &Path) -> ExecSearch<'_> {
        ExecSearch { path: None, pathext: None, base: dir }
    }

    #[cfg(unix)]
    fn read_until(session: &mut LineSession, want: usize) -> Vec<LineRead> {
        let mut seen = Vec::new();
        let started = Instant::now();
        while seen.len() < want && started.elapsed() < Duration::from_secs(20) {
            match session.next(Duration::from_millis(250)) {
                LineRead::Pending => {}
                other => seen.push(other),
            }
        }
        seen
    }

    /// 보내고 받기: 자식이 줄마다 답하고, 줄바꿈 없는 끝 조각도 한 줄이며, 그 뒤는 출력 끝이다. 닫으면 남은 프로세스가 없다.
    #[cfg(unix)]
    #[test]
    fn line_session_round_trip_and_unterminated_tail() {
        let d = TempDir::new();
        let program = d.path().join("echoer");
        crate::fake_exec::write_executable(&program, "#!/bin/sh\nread -r a\nprintf 'got:%s\\n' \"$a\"\nread -r b\nprintf 'got:%s\\r\\n' \"$b\"\nprintf 'tail'\n");
        let mut session = LineSession::start(&line_spec(d.path(), &program), &line_search(d.path())).unwrap();
        session.send("a").unwrap();
        assert_eq!(read_until(&mut session, 1), [LineRead::Line(b"got:a".to_vec())]);
        session.send("{\"가\": 1}").unwrap();
        assert_eq!(read_until(&mut session, 3), [LineRead::Line("got:{\"가\": 1}".as_bytes().to_vec()), LineRead::Line(b"tail".to_vec()), LineRead::Ended]);
        let pid = session.pid();
        session.close(LINE_SESSION_CLOSE_WAIT).unwrap();
        assert!(crate::unix_sys::kill_probe(pid as libc::pid_t).is_err(), "자식이 남았다");
    }

    /// 표준 입력을 닫아도 끝나지 않는 자식과 그 손자는 기다린 뒤 트리째 끊는다(설계 D5). 부모가 먼저 끝나고 손자만 출력을 쥔 경우도 끊는다.
    #[cfg(unix)]
    #[test]
    fn line_session_close_kills_lingering_tree() {
        for (name, body) in [("linger", "sleep 30 &\necho $! > pid\nexec sleep 30\n"), ("orphan", "sleep 30 &\necho $! > pid\nexit 0\n")] {
            let d = TempDir::new();
            let program = d.path().join(name);
            crate::fake_exec::write_executable(&program, &format!("#!/bin/sh\n{body}"));
            let session = LineSession::start(&line_spec(d.path(), &program), &line_search(d.path())).unwrap();
            let started = Instant::now();
            let pid_file = d.path().join("pid");
            while !std::fs::read_to_string(&pid_file).is_ok_and(|text| text.ends_with('\n')) && started.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(10));
            }
            let grandchild: libc::pid_t = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
            let parent = session.pid();
            let closing = Instant::now();
            session.close(Duration::from_millis(200)).unwrap();
            assert!(closing.elapsed() < Duration::from_secs(5), "{name}: {:?}", closing.elapsed());
            let dead = |pid: libc::pid_t| {
                let since = Instant::now();
                while since.elapsed() < Duration::from_secs(5) {
                    if crate::unix_sys::kill_probe(pid).is_err() {
                        return true;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                false
            };
            assert!(dead(parent as libc::pid_t) && dead(grandchild), "{name}: 남은 프로세스");
        }
    }

    /// 없는 실행 파일은 R4-05 PATH 부재 글이고 자식이 없다. 닫힌 자식에게 보내기는 OS 오류다.
    #[test]
    fn line_session_launch_failure_and_closed_pipe() {
        let d = TempDir::new();
        let error = LineSession::start(&SpawnSpec { argv: vec!["absent-harness".into()], ..line_spec(d.path(), Path::new("x")) }, &line_search(d.path()))
            .err()
            .expect("거절");
        assert!(matches!(error, LaunchError::NotFound { .. }), "{error:?}");
        #[cfg(unix)]
        {
            let program = d.path().join("quit");
            crate::fake_exec::write_executable(&program, "#!/bin/sh\nexit 0\n");
            let mut session = LineSession::start(&line_spec(d.path(), &program), &line_search(d.path())).unwrap();
            let started = Instant::now();
            while !session.exited().unwrap() && started.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(10));
            }
            // 다른 시험 스레드가 fork 한 자식이 exec 전까지 관의 읽는 끝 사본을 쥘 수 있다 — 닫힘이 보일 때까지 시간 한도 안에서 다시 보낸다.
            let mut failed = None;
            let sending = Instant::now();
            while failed.is_none() && sending.elapsed() < Duration::from_secs(10) {
                match session.send("x") {
                    Err(error) => failed = Some(error),
                    Ok(()) => std::thread::sleep(Duration::from_millis(10)),
                }
            }
            assert_eq!(failed.expect("닫힌 관").kind(), io::ErrorKind::BrokenPipe);
            session.close(LINE_SESSION_CLOSE_WAIT).unwrap();
        }
    }

    #[test]
    fn seconds_to_duration_never_panics() {
        assert_eq!(seconds_to_duration(f64::NAN), Duration::ZERO);
        assert_eq!(seconds_to_duration(-1.0), Duration::ZERO);
        assert_eq!(seconds_to_duration(f64::INFINITY), Duration::MAX);
        assert_eq!(seconds_to_duration(1e300), Duration::MAX);
        assert_eq!(seconds_to_duration(0.5), Duration::from_millis(500));
    }
}
