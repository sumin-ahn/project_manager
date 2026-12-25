//! 하네스 실행 바탕의 실제 프로세스 시험 — 가짜 하네스 스크립트(Unix `sh`, Windows `.cmd`)를 띄워 진행 신호, 첫 이벤트, 표준 입력,
//! 프로세스 트리 끊기, 손자 정리, PWD, 실행 파일 찾기, 모델 목록 조회를 본다.
//!
//! 긴 시간은 기다리지 않는다: 감시 산수는 빠른 시계(`ScaledClock`, 실제 1초 = N 시계 초)로 재고, 끊은 뒤 대기는 `SpawnSpec.grace`
//! 를 줄인다. 짧은 한도가 가짜의 일(출력, pid 파일, 손자 띄우기)과 겨루는 시험은 가짜가 그 일 뒤에 준비 표지를 만든 때부터 흐르는
//! 시계(`ready_gate`)를 쓰고, 가짜는 느리게 떠서 결과가 기동 시간과 무관함을 본다. 진행 간격이 무진행 한도와 겨루는 시험은 가짜의
//! 출력을 받은 만큼만 한 걸음씩 가는 시계(`Pacer`)를 쓴다. 시험이 띄운 손자는 pid 파일(Unix)이나 이 시험만 쓰는 실행 파일 이름(Windows)으로 찾아 살아 있지 않은지 보고, 시험이
//! 실패해도 `Leftovers` 가 끝낼 때 그 pid 만 끊는다. 프로세스 전체 상태(신호 처리기·환경 변수)를 바꾸지 않는다.

use crate::fake_exec;
use crate::ready_gate::{self, ReadyClock, READY_WAIT, SLOW_START_UNIX, SLOW_START_WINDOWS};

use pm_infra::env::Env;
use pm_infra::harness::contract::{self, ListingError, ModelListings};
use pm_infra::harness::watchdog::{run_with_first_event_watchdog, Completed, TimeoutAxis, WatchdogError, WatchdogFailure, WatchdogRun};
use pm_infra::process::{
    child_env_of, ChildEnv, DrainError, ExecSearch, LaunchError, Launcher, MonotonicClock, ProcessTree, RealLauncher, SpawnSpec,
    WatchedProcess,
};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

static COUNTER: AtomicUsize = AtomicUsize::new(0);
/// 정상 정리를 기대하는 시험의 끊은 뒤 대기(실제 시간).
const GRACE: Duration = Duration::from_secs(3);
/// 빠른 시계의 배수(실제 1초 = 10 시계 초).
const FAST: f64 = 10.0;
/// 진행 신호를 기다리는 실제 시간 상한.
const PID_WAIT: Duration = Duration::from_secs(10);
/// 표지 파일 이름(시험 폴더 안).
const READY: &str = "ready";
/// 걸음 시계의 한 걸음(시계 초)과 걸음 수 — 무진행 한도 1 시계 초보다 짧은 걸음으로 한도의 두 배를 간다.
const STEP: f64 = 0.25;
const STEPS: usize = 8;

/// 실제 시간 × 배수의 단조 시계. 잠자기는 시계 초를 배수로 나눈 실제 시간이다.
struct ScaledClock {
    origin: Instant,
    factor: f64,
}

impl ScaledClock {
    fn new(factor: f64) -> Arc<ScaledClock> {
        Arc::new(ScaledClock { origin: Instant::now(), factor })
    }
}

impl MonotonicClock for ScaledClock {
    fn now(&self) -> f64 {
        self.origin.elapsed().as_secs_f64() * self.factor
    }
    fn sleep(&self, seconds: f64) {
        std::thread::sleep(Duration::from_secs_f64((seconds / self.factor).max(0.0)));
    }
}

/// 진행 시험의 걸음 시계 — 시간은 걸음 수 × `STEP` 이다. 감시가 부모 상태를 볼 때마다(`PacedProcess::finished`) 가짜가 낸 단위
/// (`unit`)를 걸음 수보다 많이 받아 두었으면 한 걸음 가고 `go-<걸음>` 파일을 만든다. 가짜는 단위 하나를 내고 다음 `go` 파일을
/// 기다린다. 그래서 걸음은 직전 단위의 도착 시각을 찍은 뒤에만 가고, 침묵은 부하와 무관하게 한 걸음을 넘지 않는다. 걸음이
/// `READY_WAIT` 동안 없으면(가짜가 멈춤) 시계가 흘러 시험이 끝나지 않는 대신 무진행으로 실패한다.
struct Pacer {
    dir: PathBuf,
    unit: &'static str,
    on_stderr: bool,
    taken: Mutex<(usize, Instant)>,
}

impl Pacer {
    fn new(dir: &Path, unit: &'static str, on_stderr: bool) -> Arc<Pacer> {
        Arc::new(Pacer { dir: dir.to_path_buf(), unit, on_stderr, taken: Mutex::new((0, Instant::now())) })
    }

    fn advance(&self, proc: &dyn WatchedProcess) {
        let (stdout, stderr) = proc.partial_output();
        let seen = if self.on_stderr { stderr } else { stdout }.matches(self.unit).count();
        let mut taken = self.taken.lock().unwrap();
        if taken.0 < STEPS && seen > taken.0 {
            *taken = (taken.0 + 1, Instant::now());
            std::fs::write(self.dir.join(format!("go-{}", taken.0)), "").unwrap();
        }
    }

    /// 모든 걸음을 갔다(한도의 두 배 시간을 진행만으로 넘겼다).
    fn assert_walked(&self) {
        assert_eq!(self.taken.lock().unwrap().0, STEPS, "걸음을 다 가지 않았다");
    }
}

impl MonotonicClock for Pacer {
    fn now(&self) -> f64 {
        let taken = self.taken.lock().unwrap();
        taken.0 as f64 * STEP + taken.1.elapsed().saturating_sub(READY_WAIT).as_secs_f64() * FAST
    }
    fn sleep(&self, seconds: f64) {
        std::thread::sleep(Duration::from_secs_f64((seconds / FAST).max(0.0)));
    }
}

/// 부모 상태를 볼 때마다 걸음 시계를 움직이는 띄운 자식(나머지는 그대로 넘긴다).
struct PacedProcess {
    inner: Box<dyn WatchedProcess>,
    pacer: Arc<Pacer>,
}

impl WatchedProcess for PacedProcess {
    fn first_event_ready(&self) -> bool {
        self.inner.first_event_ready()
    }
    fn last_event_at(&self) -> Option<f64> {
        self.inner.last_event_at()
    }
    fn exited(&mut self) -> Result<bool, String> {
        self.inner.exited()
    }
    fn finished(&mut self) -> Result<bool, String> {
        self.pacer.advance(self.inner.as_ref());
        self.inner.finished()
    }
    fn kill_tree(&mut self) -> Result<(), String> {
        self.inner.kill_tree()
    }
    fn drain(&mut self, timeout: f64) -> Result<(String, String), DrainError> {
        self.inner.drain(timeout)
    }
    fn partial_output(&self) -> (String, String) {
        self.inner.partial_output()
    }
    fn returncode(&self) -> Option<i32> {
        self.inner.returncode()
    }
}

struct PacedLauncher<'a> {
    inner: RealLauncher<'a>,
    pacer: Arc<Pacer>,
}

impl Launcher for PacedLauncher<'_> {
    fn launch(&mut self, argv: &[String]) -> Result<Box<dyn WatchedProcess>, LaunchError> {
        Ok(Box::new(PacedProcess { inner: self.inner.launch(argv)?, pacer: Arc::clone(&self.pacer) }))
    }
}

/// 감시 시계 — 바로 흐르는 시계, 표지 뒤에 흐르는 시계(띄울 때마다 센다), 걸음 시계.
enum Timing {
    Plain(Arc<ScaledClock>),
    Ready(Arc<ReadyClock>),
    Paced(Arc<Pacer>),
}

/// 시험 작업 폴더. 시험이 끝까지 쥐고 끝날 때(실패 길 포함) 지운다. 정상 끝의 지우기 실패는 시험 실패이고 panic 중에는 결과를
/// 보지 않는다. 시험이 띄운 프로세스 정리(`Leftovers`, Windows 이름 사본 확인)는 이 값보다 뒤에 선언해 먼저 끝나게 한다.
struct Scratch(PathBuf);

/// Windows 에서 막 끝난 프로세스가 실행 파일 사본을 놓기까지의 짧은 틈을 기다리는 상한.
const REMOVE_RETRY: Duration = Duration::from_secs(5);

impl Drop for Scratch {
    fn drop(&mut self) {
        let started = Instant::now();
        let removed = loop {
            match std::fs::remove_dir_all(&self.0) {
                Err(_) if cfg!(windows) && started.elapsed() < REMOVE_RETRY => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                other => break other,
            }
        };
        if !std::thread::panicking() {
            removed.unwrap();
        }
    }
}

impl std::ops::Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

fn work(tag: &str) -> Scratch {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("harness-process-{tag}-{}-{n}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    // Windows 의 canonicalize 는 `\\?\` 붙은 경로를 주고 cmd.exe 는 그것을 작업 폴더로 받지 않는다.
    Scratch(if cfg!(windows) { dir } else { dir.canonicalize().unwrap() })
}

/// 가짜 하네스 스크립트를 `dir/name`(Windows 는 `.cmd`)로 쓰고 그 절대 경로를 돌려준다.
fn script(dir: &Path, name: &str, unix: &str, windows: &str) -> String {
    let path = if cfg!(windows) { dir.join(format!("{name}.cmd")) } else { dir.join(name) };
    if cfg!(windows) {
        std::fs::write(&path, format!("@echo off\r\n{}\r\n", windows.replace('\n', "\r\n"))).unwrap();
    } else {
        fake_exec::write_executable(&path, &format!("#!/bin/sh\n{unix}\n"));
    }
    path.to_string_lossy().into_owned()
}

/// 자식 환경 — Unix 는 PATH 만(가짜 폴더 + 시스템 폴더), Windows 는 이 프로세스 환경에 가짜 폴더를 PATH 앞에 둔다(cmd.exe 가
/// SystemRoot 등을 요구한다).
fn child_env(dir: &Path) -> ChildEnv {
    if cfg!(windows) {
        let mut env = child_env_of(&Env::capture());
        let joined = std::env::join_paths(
            std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())),
        )
        .unwrap();
        env.retain(|(name, _)| !name.eq_ignore_ascii_case("PATH"));
        env.push((OsString::from("PATH"), joined));
        env
    } else {
        vec![(OsString::from("PATH"), OsString::from(format!("{}:/usr/bin:/bin", dir.display())))]
    }
}

fn spec(argv: &[&str], dir: &Path, grace: Duration) -> SpawnSpec {
    SpawnSpec { argv: argv.iter().map(|s| s.to_string()).collect(), cwd: Some(dir.to_path_buf()), env: child_env(dir), stdin: None, grace }
}

fn pathext() -> Option<String> {
    std::env::var("PATHEXT").ok()
}

struct Watched {
    result: Result<Completed, WatchdogError>,
    logs: Vec<String>,
}

/// 실제 실행기로 감시 함수를 돈다.
fn watch(spec: SpawnSpec, first: Option<f64>, overall: f64, retries: u32, idle: Option<f64>, clock: Arc<ScaledClock>) -> Watched {
    watch_timed(spec, first, overall, retries, idle, Timing::Plain(clock))
}

/// `watch` 를 고른 감시 시계로 돈다. 표지 시계면 띄운 수만큼 표지가 생겼는지, 걸음 시계면 걸음을 다 갔는지 끝에 본다.
fn watch_timed(spec: SpawnSpec, first: Option<f64>, overall: f64, retries: u32, idle: Option<f64>, timing: Timing) -> Watched {
    let watched = watch_unchecked(spec, first, overall, retries, idle, &timing);
    match &timing {
        Timing::Plain(_) => {}
        Timing::Ready(ready) => ready.assert_marked(),
        Timing::Paced(pacer) => pacer.assert_walked(),
    }
    watched
}

/// 고른 감시 시계로 돌기만 한다(끝의 표지·걸음 확인은 부르는 쪽 몫). 세션 밖 손자를 띄우는 시험은 손자 pid 를 `Leftovers` 에 넣은
/// 뒤 표지를 본다 — 표지 확인이 먼저 실패하면 그 손자가 남는다.
fn watch_unchecked(spec: SpawnSpec, first: Option<f64>, overall: f64, retries: u32, idle: Option<f64>, timing: &Timing) -> Watched {
    let base = spec.cwd.clone().unwrap();
    let pathext = pathext();
    let path = pm_infra::process::child_path(&spec.env).map(|path| path.to_os_string());
    let argv = spec.argv.clone();
    let clock: Arc<dyn MonotonicClock> = match timing {
        Timing::Plain(clock) => clock.clone(),
        Timing::Ready(clock) => clock.clone(),
        Timing::Paced(clock) => clock.clone(),
    };
    let real = RealLauncher { spec, search: ExecSearch { path: path.as_deref(), pathext: pathext.as_deref(), base: &base }, clock: clock.clone() };
    let mut launcher: Box<dyn Launcher + '_> = match timing {
        Timing::Plain(_) => Box::new(real),
        Timing::Ready(ready) => ready_gate::counting(ready, Box::new(real)),
        Timing::Paced(pacer) => Box::new(PacedLauncher { inner: real, pacer: Arc::clone(pacer) }),
    };
    let run = WatchdogRun { argv: &argv, first_event_timeout: first, overall_timeout: overall, retries, idle_timeout: idle, poll_interval: 0.1 };
    let mut logs = Vec::new();
    let result =
        run_with_first_event_watchdog(&run, launcher.as_mut(), clock.as_ref(), &mut |line| logs.push(line.to_string()), &mut || {}, None);
    Watched { result, logs }
}

/// 표지 뒤에 흐르는 빠른 시계(`dir/ready`).
fn ready_clock(dir: &Path) -> Arc<ReadyClock> {
    ReadyClock::counted(&dir.join(READY), FAST)
}

fn timeout_axis(error: &WatchdogError) -> TimeoutAxis {
    match error.failure {
        WatchdogFailure::Timeout { axis, .. } => axis,
        ref other => panic!("시간 초과가 아니다: {other:?} {error}"),
    }
}

// ── 남은 프로세스 확인(Unix pid 파일) ──

/// 시험이 띄운 손자 pid. 끝날 때 살아 있으면 끊는다(시험이 실패해도 남기지 않는다). Windows 는 이름으로 본다(`unique_sleeper`).
#[cfg(unix)]
#[derive(Default)]
struct Leftovers(Vec<u32>);

#[cfg(unix)]
impl Leftovers {
    /// 가짜는 pid 를 표지 전에 쓴다(시계가 표지 뒤에 흐르므로 끊기 전에 있다).
    fn read(&mut self, file: &Path) -> u32 {
        let text = std::fs::read_to_string(file).unwrap_or_else(|error| panic!("pid 파일이 없다: {}: {error}", file.display()));
        let pid = text.trim().parse().unwrap_or_else(|error| panic!("pid 파일 글이 숫자가 아니다: {text:?}: {error}"));
        self.0.push(pid);
        pid
    }
}

#[cfg(unix)]
impl Drop for Leftovers {
    fn drop(&mut self) {
        for pid in &self.0 {
            if alive(*pid) {
                kill(*pid);
            }
        }
    }
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    // 거둔 뒤의 좀비가 아니고 그 pid 가 있으면 산 것이다. kill -0 은 좀비도 참이라 ps 상태로 본다.
    let output = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().unwrap();
    let stat = String::from_utf8_lossy(&output.stdout);
    !stat.trim().is_empty() && !stat.trim().starts_with('Z')
}

#[cfg(unix)]
fn kill(pid: u32) {
    let _ = std::process::Command::new("kill").args(["-9", &pid.to_string()]).status();
}

/// 끝날 때까지 기다린다(손자가 죽는 데 걸리는 아주 짧은 틈).
#[cfg(unix)]
fn wait_dead(pid: u32) -> bool {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        if !alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// 이 프로세스에 묶은 트리도, 자식이 스스로 끝났거나 값을 버린 때에는 남은 자손을 끊지 않는다.
#[test]
fn a_bound_tree_keeps_its_descendants_when_it_is_let_go() {
    for finishes in [true, false] {
        let dir = work("let-go");
        let (beat, stop, done) = (dir.join("beat.txt"), dir.join("stop"), dir.join("done"));
        // 자손은 `stop` 이 생길 때까지(길어도 1분) 한 줄씩 적는다. 시험이 실패해도 스스로 끝난다.
        let ping = r#""%SystemRoot%\System32\ping.exe" -n 2 127.0.0.1 >nul"#;
        let body = format!("@echo off\r\nfor /l %%i in (1,1,60) do (\r\nif exist \"{0}\" goto end\r\necho x>>\"{1}\"\r\n{ping}\r\n)\r\n:end\r\necho x>\"{2}\"\r\n", stop.display(), beat.display(), done.display());
        std::fs::write(dir.join("loop.cmd"), body).unwrap();
        // 자식도 자손이 끝나면 곧 끝나야 작업 폴더를 지울 수 있다.
        let windows_wait = if finishes { "exit /b 0".to_string() } else { format!(":wait\nif exist \"{}\" exit /b 0\n{ping}\ngoto wait", done.display()) };
        let unix_wait = if finishes { "exit 0" } else { "wait" };
        let unix = format!("(n=0; while [ ! -e '{}' ] && [ $n -lt 1200 ]; do echo x >> '{}'; n=$((n+1)); sleep 0.05; done; echo x > '{}') > /dev/null 2>&1 &\n{unix_wait}", stop.display(), beat.display(), done.display());
        let windows = format!("start \"\" /b \"%SystemRoot%\\System32\\cmd.exe\" /c \"{}\" >nul 2>&1\n{windows_wait}", dir.join("loop.cmd").display());
        let program = script(&dir, "leaves", &unix, &windows);
        let search_path = pm_infra::process::child_path(&child_env(&dir)).map(|p| p.to_os_string());
        let pathext = pathext();
        let search = ExecSearch { path: search_path.as_deref(), pathext: pathext.as_deref(), base: &dir };
        let size = || std::fs::metadata(&beat).map_or(0, |file| file.len());
        let until = |what: &str, met: &mut dyn FnMut() -> bool| {
            let started = Instant::now();
            while !met() {
                assert!(started.elapsed() < Duration::from_secs(50), "{what}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let mut tree = ProcessTree::spawn_bound(&spec(&[&program], &dir, GRACE), &search, ScaledClock::new(1.0)).unwrap();
        until("자손이 시작하지 않았다", &mut || size() > 0);
        if finishes {
            until("자식이 끝나지 않았다", &mut || tree.exited().unwrap());
        }
        drop(tree);
        let before = size();
        until("남은 자손이 끊겼다", &mut || size() > before);
        std::fs::write(&stop, "").unwrap();
        until("자손이 끝나지 않았다", &mut || done.exists());
    }
}

// ── 진행 신호·첫 이벤트·입력 ──

/// stdout·stderr 조각 도착이 진행 시각을 찍고, stderr 만으로는 첫 이벤트가 아니다(Python `test_watched_popen_tracks_last_event_*`,
/// `test_watched_popen_first_event_stays_stdout_only`).
#[test]
fn watched_process_tracks_progress_and_first_event() {
    let dir = work("progress");
    let clock = ScaledClock::new(1.0);
    let noise = script(&dir, "noise", "printf 'boot\\n' >&2\nexec sleep 30", ">&2 echo boot\nping -n 30 127.0.0.1 >nul");
    let search_path = pm_infra::process::child_path(&child_env(&dir)).map(|p| p.to_os_string());
    let pathext = pathext();
    let search = ExecSearch { path: search_path.as_deref(), pathext: pathext.as_deref(), base: &dir };
    let mut tree = ProcessTree::spawn(&spec(&[&noise], &dir, GRACE), &search, clock.clone()).unwrap();
    let started = Instant::now();
    while tree.last_event_at().is_none() {
        assert!(started.elapsed() < PID_WAIT, "stderr 조각이 진행으로 잡히지 않았다");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!tree.first_event_ready(), "stderr 줄이 첫 이벤트로 잡혔다(S1)");
    assert_eq!(tree.partial_output().1.replace("\r\n", "\n"), "boot\n");
    tree.kill_tree().unwrap();
    assert_eq!(tree.drain(1.0).unwrap().0, "");
    let talk = script(&dir, "talk", "printf 'A\\n'\nexec sleep 30", "echo A\nping -n 30 127.0.0.1 >nul");
    let mut tree = ProcessTree::spawn(&spec(&[&talk], &dir, GRACE), &search, clock).unwrap();
    let started = Instant::now();
    while !tree.first_event_ready() {
        assert!(started.elapsed() < PID_WAIT, "stdout 줄이 첫 이벤트로 잡히지 않았다");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(tree.last_event_at().is_some());
    tree.kill_tree().unwrap();
    let (stdout, _) = tree.drain(1.0).unwrap();
    assert_eq!(stdout.replace("\r\n", "\n"), "A\n");
}

/// 표준 입력 글을 다 쓰고 닫는다(EOF). 입력이 없으면 빈 입력이라 `cat` 이 바로 끝난다(Python `test_watched_popen_writes_stdin_and_closes`,
/// `test_watched_popen_defaults_stdin_to_devnull`).
#[test]
fn stdin_is_written_and_closed_or_empty() {
    let dir = work("stdin");
    let echo = script(&dir, "echo", "exec cat", "findstr \"^\"\nexit /b 0");
    let mut with_input = spec(&[&echo], &dir, GRACE);
    with_input.stdin = Some("hello\n세계\n".into());
    let done = watch(with_input, None, 30.0, 0, None, ScaledClock::new(1.0)).result.unwrap();
    assert_eq!(done.stdout.replace("\r\n", "\n"), "hello\n세계\n");
    let done = watch(spec(&[&echo], &dir, GRACE), None, 30.0, 0, None, ScaledClock::new(1.0)).result.unwrap();
    assert_eq!((done.returncode, done.stdout.as_str()), (0, ""));
}

/// 읽지 않고 끝난 자식에게 큰 입력을 쓰다 난 BrokenPipe 는 실패가 아니다(Python `test_stdin_broken_pipe_on_close_is_not_a_cleanup_failure`,
/// 실측 4 W14).
#[test]
fn unread_large_stdin_is_not_a_failure() {
    let dir = work("brokenpipe");
    let quit = script(&dir, "quit", "exit 0", "exit /b 0");
    let mut big = spec(&[&quit], &dir, GRACE);
    big.stdin = Some("x".repeat(4 << 20));
    let done = watch(big, None, 30.0, 0, Some(30.0), ScaledClock::new(1.0)).result.unwrap();
    assert_eq!(done.returncode, 0);
}

/// 부모만 rc 0 으로 끝나고 손자가 읽지 않는 표준 입력을 쥐어 입력 쓰기가 막힌 실행은 성공이 아니다 — 무진행으로 트리를 끊고 손자도
/// 끝난다(Python `test_large_stdin_writer_keeps_run_open_and_live_child_is_killed`).
#[test]
fn blocked_stdin_writer_is_killed_with_the_tree() {
    let dir = work("stdinblock");
    let ready = ready_clock(&dir);
    let stuck = script(
        &dir,
        "stuck",
        &format!("{SLOW_START_UNIX}\nexec 3<&0\nsleep 30 <&3 >/dev/null 2>&1 &\necho $! > pid\n{}\nexit 0", ready.mark_unix()),
        &format!("{SLOW_START_WINDOWS}\n{}\nping -n 30 127.0.0.1 >nul", ready.mark_windows()),
    );
    let mut big = spec(&[&stuck], &dir, GRACE);
    big.stdin = Some("x".repeat(4 << 20));
    let watched = watch_timed(big, None, 300.0, 0, Some(1.0), Timing::Ready(ready));
    let error = watched.result.unwrap_err();
    assert_eq!(timeout_axis(&error), TimeoutAxis::Idle);
    #[cfg(unix)]
    {
        let mut leftovers = Leftovers::default();
        let pid = leftovers.read(&dir.join("pid"));
        assert!(wait_dead(pid));
    }
}

/// stderr 로만 진행이 이어지면 무진행 상한을 넘겨도 산다(S2, Python `test_real_process_progressing_on_stderr_survives_idle_threshold`).
/// 걸음 시계로 한도(1 시계 초)의 두 배를 가는 동안 한 걸음(0.25 시계 초)마다 stderr 줄 하나가 온다.
#[test]
fn stderr_progress_survives_idle_threshold() {
    let dir = work("stderrprogress");
    let ticks = script(
        &dir,
        "ticks",
        "for i in 1 2 3 4 5 6 7 8; do printf 'tick\\n' >&2; while [ ! -e go-$i ]; do sleep 0.01; done; done\nprintf 'DONE\\n'",
        "for /L %%i in (1,1,8) do call :tick %%i\necho DONE\nexit /b 0\n:tick\n>&2 echo tick\n:wait\nif exist go-%1 exit /b 0\nping -n 1 127.0.0.1 >nul\ngoto wait",
    );
    let watched = watch_timed(spec(&[&ticks], &dir, GRACE), None, 600.0, 0, Some(1.0), Timing::Paced(Pacer::new(&dir, "tick", true)));
    let done = watched.result.unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(done.stdout.replace("\r\n", "\n"), "DONE\n");
    assert!(watched.logs.is_empty());
}

/// 줄바꿈 없는 stdout 조각도 진행이다(Python `test_real_process_unterminated_stdout_chunks_survive_idle_threshold`). 걸음 시계로 한도의
/// 두 배를 가는 동안 한 걸음마다 조각 하나가 온다.
#[cfg(unix)]
#[test]
fn unterminated_stdout_chunks_survive_idle_threshold() {
    let dir = work("chunks");
    let chunks = script(&dir, "chunks", "for i in 1 2 3 4 5 6 7 8; do printf 'x'; while [ ! -e go-$i ]; do sleep 0.01; done; done", "");
    let paced = Timing::Paced(Pacer::new(&dir, "x", false));
    let done = watch_timed(spec(&[&chunks], &dir, GRACE), None, 600.0, 0, Some(1.0), paced).result.unwrap();
    assert_eq!(done.stdout, "xxxxxxxx");
}

/// 첫 이벤트가 오면 그대로 끝까지 받는다(Python `test_real_popen_first_event_passthrough`).
#[test]
fn first_event_passthrough() {
    let dir = work("passthrough");
    let ok = script(&dir, "ok", "printf '{\"type\":\"text\"}\\n'\nprintf 'tail\\n'", "echo {\"type\":\"text\"}\necho tail");
    let watched = watch(spec(&[&ok], &dir, GRACE), Some(30.0), 300.0, 2, None, ScaledClock::new(1.0));
    let done = watched.result.unwrap();
    assert_eq!(done.stdout.replace("\r\n", "\n"), "{\"type\":\"text\"}\ntail\n");
    assert!(watched.logs.is_empty());
}

/// 첫 이벤트가 없으면 시도마다 트리를 끊고 재시도를 다 쓴 뒤 실패한다(Python `test_real_popen_stall_kills_and_fails_loud`). stderr 잡음은
/// 첫 이벤트가 아니다(S1). 표지 시계는 띄울 때마다 다시 멈춰 두 시도 모두 pid 와 잡음을 낸 뒤에 첫 이벤트 창이 시작된다.
#[test]
fn stall_kills_each_attempt_and_fails_loud() {
    let dir = work("stall");
    let ready = ready_clock(&dir);
    let silent = script(
        &dir,
        "silent",
        &format!("{SLOW_START_UNIX}\necho $$ >> pids\nprintf 'noise\\n' >&2\n{}\nexec sleep 30", ready.mark_unix()),
        &format!("{SLOW_START_WINDOWS}\n>&2 echo noise\n{}\nping -n 30 127.0.0.1 >nul", ready.mark_windows()),
    );
    let watched = watch_timed(spec(&[&silent], &dir, GRACE), Some(2.0), 300.0, 1, None, Timing::Ready(ready));
    let error = watched.result.unwrap_err();
    assert_eq!(error.type_name(), "StallWatchdogError", "{error}");
    assert!(error.child_existed);
    assert!(error.stderr.contains("noise"), "{:?}", error.stderr);
    assert_eq!(watched.logs.len(), 2);
    #[cfg(unix)]
    {
        let text = std::fs::read_to_string(dir.join("pids")).unwrap();
        let mut leftovers = Leftovers::default();
        for line in text.lines() {
            let pid: u32 = line.trim().parse().unwrap();
            leftovers.0.push(pid);
            assert!(wait_dead(pid), "시도 자식이 남았다: {pid}");
        }
        assert_eq!(text.lines().count(), 2);
    }
}

/// stderr 만 많이 내고 끝나는 자식은 파이프가 막히지 않고 끝난다(Python `test_real_popen_stderr_only_drains_nonblocking`).
#[test]
fn stderr_only_output_drains_without_blocking() {
    let dir = work("stderronly");
    let loud = script(
        &dir,
        "loud",
        "i=0; while [ $i -lt 2000 ]; do printf '0123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789\\n' >&2; i=$((i+1)); done",
        "for /L %%i in (1,1,2000) do >&2 echo 0123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789",
    );
    let done = watch(spec(&[&loud], &dir, GRACE), Some(30.0), 300.0, 0, None, ScaledClock::new(1.0)).result.unwrap();
    assert_eq!(done.stderr.lines().count(), 2000);
    assert_eq!(done.stdout, "");
}

// ── 트리 끊기·손자 ──

/// 무진행이면 트리째 끊고 부분 출력을 남기며 자식이 남지 않는다(Python `test_real_process_idle_kill_preserves_partial_and_leaves_no_orphan`,
/// `test_real_idle_kill_leaves_no_open_pipe_handle`: 읽기 스레드가 끝나 파이프를 놓는다).
#[test]
fn idle_kill_preserves_partial_and_leaves_no_orphan() {
    let dir = work("idle");
    let ready = ready_clock(&dir);
    let first = script(
        &dir,
        "first",
        &format!("{SLOW_START_UNIX}\necho $$ > pid\nprintf 'FIRST\\n'\n{}\nexec sleep 30", ready.mark_unix()),
        &format!("{SLOW_START_WINDOWS}\necho FIRST\n{}\nping -n 30 127.0.0.1 >nul", ready.mark_windows()),
    );
    let started = Instant::now();
    let watched = watch_timed(spec(&[&first], &dir, GRACE), None, 300.0, 0, Some(1.0), Timing::Ready(ready));
    let error = watched.result.unwrap_err();
    assert_eq!(timeout_axis(&error), TimeoutAxis::Idle);
    assert_eq!(error.stdout.replace("\r\n", "\n"), "FIRST\n");
    assert_eq!(watched.logs.len(), 1);
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    #[cfg(unix)]
    {
        let mut leftovers = Leftovers::default();
        let pid = leftovers.read(&dir.join("pid"));
        assert!(wait_dead(pid));
    }
}

/// 부모가 회신 뒤 끝나도 손자가 출력 파이프를 쥐고 있으면 성공이 아니고, 그룹째 끊어 손자도 끝난다(S7, Python
/// `test_parent_exit_with_live_child_is_not_success_and_child_group_is_killed`, 실측 4 W05).
#[cfg(unix)]
#[test]
fn parent_exit_with_live_grandchild_is_killed() {
    let dir = work("grandchild");
    let ready = ready_clock(&dir);
    let parent = script(&dir, "parent", &format!("{SLOW_START_UNIX}\nsleep 30 &\necho $! > pid\nprintf 'REPLY\\n'\n{}\nexit 0", ready.mark_unix()), "");
    let mut leftovers = Leftovers::default();
    let watched = watch_timed(spec(&[&parent], &dir, GRACE), None, 300.0, 0, Some(1.0), Timing::Ready(ready));
    let pid = leftovers.read(&dir.join("pid"));
    let error = watched.result.unwrap_err();
    assert_eq!(timeout_axis(&error), TimeoutAxis::Idle, "{error}");
    assert_eq!(error.stdout, "REPLY\n");
    assert!(wait_dead(pid), "손자가 남았다");
}

/// 세션을 빠져나간 손자는 그룹 끊기로 끝나지 않아 파이프가 닫히지 않는다 — 시간 초과가 아니라 정리 실패로 올린다(S17, 실측 4 W07).
/// 끊은 뒤 대기는 다른 시험과 같은 `GRACE` 다(끊긴 부모를 거두는 상한이 짧으면 부하 때 부모 거두기 실패로 갈린다). 표지와 pid 는
/// 세션을 빠져나간 손자가 쓴다 — 무진행 끊기가 손자의 빠져나가기 뒤에만 온다. 손자는 느리게 빠져나가므로 표지를 부모 쪽(배경
/// 띄우기 직후)에 두면 손자가 그룹째 끊겨 매번 실패한다.
#[cfg(unix)]
#[test]
fn escaped_grandchild_is_a_cleanup_failure() {
    let dir = work("escaped");
    let ready = ready_clock(&dir);
    let escape = format!("{SLOW_START_UNIX}; exec setsid sh -c \"echo \\$\\$ > pid; {}; exec sleep 30\"", ready.mark_unix());
    let parent = script(&dir, "escaper", &format!("{SLOW_START_UNIX}\nprintf 'FIRST\\n'\n({escape}) &\nexec sleep 30"), "");
    let mut leftovers = Leftovers::default();
    let watched = watch_unchecked(spec(&[&parent], &dir, GRACE), None, 300.0, 0, Some(1.0), &Timing::Ready(ready.clone()));
    let pid = leftovers.read(&dir.join("pid"));
    ready.assert_marked();
    let error = watched.result.unwrap_err();
    assert_eq!(error.type_name(), "ProcessCleanupError", "{error}");
    assert_eq!(error.to_string(), format!("프로세스 그룹 kill 후 파이프가 5s 안에 닫히지 않음: ['{parent}']"));
    assert_eq!(error.stdout, "FIRST\n");
    assert!(alive(pid), "세션을 빠져나간 손자는 그룹 끊기로 끝나지 않는다");
    kill(pid);
    assert!(wait_dead(pid));
}

/// 스스로 SIGKILL 한 자식의 종료 코드는 음수 신호 번호다(실측 4 W16). 깨진 UTF-8 은 U+FFFD, CRLF 는 그대로, 빈 출력도 정상이다.
#[cfg(unix)]
#[test]
fn exit_code_and_output_decoding_follow_python() {
    let dir = work("decode");
    let killer = script(&dir, "killer", "kill -9 $$", "");
    assert_eq!(watch(spec(&[&killer], &dir, GRACE), None, 30.0, 0, None, ScaledClock::new(1.0)).result.unwrap().returncode, -9);
    let bytes = script(&dir, "bytes", "printf 'a\\377b\\r\\n\\352\\260'", "");
    let done = watch(spec(&[&bytes], &dir, GRACE), None, 30.0, 0, None, ScaledClock::new(1.0)).result.unwrap();
    assert_eq!(done.stdout, "a\u{fffd}b\r\n\u{fffd}");
    let empty = script(&dir, "empty", "exit 4", "");
    let done = watch(spec(&[&empty], &dir, GRACE), Some(5.0), 30.0, 0, None, ScaledClock::new(1.0)).result.unwrap();
    assert_eq!((done.returncode, done.stdout.as_str(), done.stderr.as_str()), (4, "", ""));
}

/// D17: 실행 권한은 있고 shebang 이 없는 글 파일은 `/bin/sh` 가 실행한다(`pre_exec` 가 fork 경로를 쓴다, 실측 15). Python 은 Exec format error.
#[cfg(target_os = "linux")]
#[test]
fn shebangless_executable_runs_through_bin_sh() {
    let dir = work("noshebang");
    let path = dir.join("plain");
    fake_exec::write_executable(&path, "printf 'ran\\n'\n");
    let done = watch(spec(&[path.to_str().unwrap()], &dir, GRACE), None, 30.0, 0, None, ScaledClock::new(1.0)).result.unwrap();
    assert_eq!((done.returncode, done.stdout.as_str()), (0, "ran\n"));
}

// ── 띄우기 ──

/// 자식 `PWD` 는 작업 폴더의 글자 정리 값이다(부모 PWD 를 덮는다, S18, Python `test_watched_popen_sets_child_pwd_to_its_cwd`). 작업
/// 폴더를 심볼릭 링크로 주어 글자 값(`link`)과 실경로(`a`)를 가른다 — 덮지 않으면 셸이 실경로를 다시 구한다.
#[cfg(unix)]
#[test]
fn child_pwd_is_its_cwd() {
    let dir = work("pwd");
    std::fs::create_dir(dir.join("a")).unwrap();
    std::os::unix::fs::symlink(dir.join("a"), dir.join("link")).unwrap();
    let pwd = script(&dir, "pwd", "printf '%s' \"$PWD\"", "");
    let mut with_cwd = spec(&[&pwd], &dir, GRACE);
    with_cwd.cwd = Some(dir.join("link").join("..").join("link"));
    with_cwd.env.push((OsString::from("PWD"), OsString::from("/parent-pwd")));
    let done = watch(with_cwd, None, 30.0, 0, None, ScaledClock::new(1.0)).result.unwrap();
    assert_eq!(done.stdout, dir.join("link").to_str().unwrap());
}

/// 이름만 준 하네스는 자식 환경 PATH 에서 찾은 절대 경로로 띄운다. 폴더 마디가 있는 이름은 그 자리만 본다(Python
/// `test_harness_cli_spawns_resolve_executable_to_the_found_path`·`…_posix_unchanged`).
#[cfg(unix)]
#[test]
fn harness_name_resolves_to_the_found_path() {
    let dir = work("resolve");
    std::fs::create_dir(dir.join("bin")).unwrap();
    script(&dir.join("bin"), "harness", "printf '%s' \"$0\"", "");
    let mut named = spec(&["harness"], &dir, GRACE);
    named.env = vec![(OsString::from("PATH"), OsString::from(format!("{}:/usr/bin:/bin", dir.join("bin").display())))];
    let done = watch(named, None, 30.0, 0, None, ScaledClock::new(1.0)).result.unwrap();
    assert_eq!(done.stdout, dir.join("bin").join("harness").to_str().unwrap());
    let done = watch(spec(&["./bin/harness"], &dir, GRACE), None, 30.0, 0, None, ScaledClock::new(1.0)).result.unwrap();
    assert!(done.stdout.ends_with("/bin/harness") && done.stdout.starts_with('/'), "{}", done.stdout);
}

/// 실행 파일이 PATH 에 없으면 Python 글 그대로의 기동 실패이고 자식은 없다(Python `test_missing_binary_through_the_real_popen_is_marked_no_child`,
/// `…_resolve_executable_failure_keeps_the_path_message`). NUL argv 도 띄우기 전 거절이다(`test_nul_argv_through_the_real_watchdog…`).
#[test]
fn launch_failures_through_the_real_launcher_have_no_child() {
    let dir = work("launchfail");
    let error = watch(spec(&["pm-no-such-harness-t1127"], &dir, GRACE), Some(5.0), 30.0, 2, None, ScaledClock::new(1.0)).result.unwrap_err();
    assert!(matches!(error.failure, WatchdogFailure::Launch(LaunchError::NotFound { .. })));
    assert_eq!((error.type_name(), error.child_existed), ("OS 오류", false));
    assert!(error.to_string().contains("pm-no-such-harness-t1127 실행 파일 PATH 부재"), "{error}");
    let echo = script(&dir, "echo", "exec cat", "findstr \"^\"");
    let error = watch(spec(&[&echo, "a\0b"], &dir, GRACE), None, 30.0, 0, None, ScaledClock::new(1.0)).result.unwrap_err();
    assert_eq!((error.to_string().as_str(), error.child_existed), ("NUL 바이트가 들어 있다: argv[1]", false));
}

// ── 모델 목록 조회 ──

fn listing_for(models: &[(&str, &[&str])]) -> String {
    let data: Vec<String> = models
        .iter()
        .map(|(name, variants)| {
            let (provider, id) = name.split_once('/').unwrap();
            let variants: Vec<String> = variants.iter().map(|v| format!("{{\"id\": \"{v}\"}}")).collect();
            format!(
                "{{\"id\": \"{id}\", \"providerID\": \"{provider}\", \"variants\": [{}], \"limit\": {{\"context\": 200000, \"output\": 32000}}}}",
                variants.join(", ")
            )
        })
        .collect();
    format!("{{\"location\": {{\"directory\": \".\"}}, \"data\": [{}]}}\n", data.join(", "))
}

/// 가짜 `opencode`/`codex` 를 `bin` 에 둔다 — 호출마다 작업 폴더와 인자를 `calls` 에 적고, `rc` 가 0 이 아니면 stderr 를 쓰고 끝난다.
fn fake_lister(dir: &Path, name: &str, output: &str, rc: i32, stderr: &str) -> PathBuf {
    let bin = dir.join(format!("bin-{name}-{rc}"));
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("output.txt"), output).unwrap();
    let calls = bin.join("calls");
    script(
        &bin,
        name,
        &format!(
            "printf '%s\\t%s\\t%s\\n' \"$(pwd -P)\" \"$*\" \"$A\" >> '{}'\nif [ {rc} -ne 0 ]; then printf '%s' '{stderr}' >&2; exit {rc}; fi\ncat '{}'",
            calls.display(),
            bin.join("output.txt").display()
        ),
        &format!(
            ">> \"{}\" echo %CD%\t%*\t%A%\nif not \"{rc}\"==\"0\" (>&2 echo {stderr}& exit /b {rc})\ntype \"{}\"",
            calls.display(),
            bin.join("output.txt").display()
        ),
    );
    bin
}

fn lister_env(bin: &Path) -> ChildEnv {
    let mut env = child_env(bin);
    env.push((OsString::from("A"), OsString::from("1")));
    env
}

fn get_listing(harness: &str, bin: &Path, cwd: &Path, ctx_env: &Env, listings: &mut ModelListings) -> Result<contract::ModelListing, ListingError> {
    let source = contract::model_source(harness).unwrap();
    listings.get(source, cwd, &lister_env(bin), ctx_env, cwd, ScaledClock::new(1.0), None)
}

fn contract_message(error: ListingError) -> String {
    match error {
        ListingError::Contract(error) => error.message().to_string(),
        ListingError::Engine(error) => panic!("계약 실패가 아니다: {}: {}", error.kind, error.detail),
    }
}

/// 응답 순서로 모델·variants·limit 을 읽고 같은 조건은 한 번만 조회한다. 조회는 작업 폴더·자식 환경에서 돈다(Python
/// `test_model_listing_reads_models_variants_and_limits`·`…_uses_the_resolved_timeout`). Windows 는 `.cmd` 셈을 PATHEXT 기본값으로 찾는다.
#[test]
fn model_listing_reads_models_variants_and_limits() {
    let dir = work("listing");
    let bin = fake_lister(&dir, "opencode", &listing_for(&[("ollama/glm-5.2:cloud", &[]), ("ollama/ornith1.5:35b-a3b", &["low", "medium", "high"])]), 0, "");
    let env = Env::from_pairs([("PM_OPENCODE_MODELS_TIMEOUT", "200")]);
    let mut listings = ModelListings::new();
    let listing = get_listing("opencode", &bin, &dir, &env, &mut listings).unwrap();
    let again = get_listing("opencode", &bin, &dir, &env, &mut listings).unwrap();
    assert_eq!(listing.models, ["ollama/glm-5.2:cloud", "ollama/ornith1.5:35b-a3b"]);
    assert_eq!(listing.variants.as_ref().unwrap()[1], ("ollama/ornith1.5:35b-a3b".to_string(), vec!["low".into(), "medium".into(), "high".into()]));
    assert_eq!(again, listing);
    let calls = std::fs::read_to_string(bin.join("calls")).unwrap().replace("\r\n", "\n");
    assert_eq!(calls, format!("{}\tapi GET /api/model --standalone\t1\n", dir.display()));
    let alias = listings.get(contract::model_source("claude").unwrap(), &dir, &Vec::new(), &env, &dir, ScaledClock::new(1.0), None).unwrap();
    assert_eq!((alias.models.len(), alias.variants), (3, None));
}

/// 조회 실패(rc·PATH 부재·판독 실패·모델 0개)는 빈 값이 아니라 계약 실패다. rc≠0 의 stderr 는 앞 200글자만 싣는다(Python
/// `test_model_listing_stops_on_lookup_failure`·`…_rc_failure_truncates_stderr_to_200`·`…_zero_models_is_a_failure`).
#[test]
fn model_listing_stops_on_lookup_failure() {
    let dir = work("listingfail");
    let env = Env::from_pairs(Vec::<(String, String)>::new());
    let mut listings = ModelListings::new();
    let failing = fake_lister(&dir, "opencode", "", 7, "boom");
    assert_eq!(
        contract_message(get_listing("opencode", &failing, &dir, &env, &mut listings).unwrap_err()),
        "opencode api GET /api/model --standalone 실패 rc=7 (opencode 2.x 가 있어야 합니다): boom"
    );
    let long = fake_lister(&dir, "codex", "", 1, &"x".repeat(500));
    let message = contract_message(get_listing("codex", &long, &dir, &env, &mut listings).unwrap_err());
    assert!(message.starts_with("codex debug models 실패 rc=1: ") && message.ends_with(&"x".repeat(200)) && !message.contains(&"x".repeat(201)));
    let empty = dir.join("empty-bin");
    std::fs::create_dir(&empty).unwrap();
    let missing = listings.get(contract::model_source("codex").unwrap(), &dir, &vec![(OsString::from("PATH"), empty.into_os_string())], &env, &dir, ScaledClock::new(1.0), None);
    assert_eq!(
        contract_message(missing.unwrap_err()),
        "codex 실행 파일 PATH 부재 — 이 프로세스의 PATH 에서 찾지 못해 모델 목록과 variant 를 확인할 수 없다. codex 를 설치하거나 PATH 에 넣은 뒤 다시 실행한다"
    );
    let zero = fake_lister(&dir, "codex", "{\"models\": []}", 0, "");
    let zero_dir = dir.join("zero");
    std::fs::create_dir(&zero_dir).unwrap();
    assert_eq!(
        contract_message(get_listing("codex", &zero, &zero_dir, &env, &mut listings).unwrap_err()),
        "codex debug models 출력에서 모델 0개 — 형식을 확인한다"
    );
    let broken_env = Env::from_pairs([("PM_OPENCODE_MODELS_TIMEOUT", "soon")]);
    assert!(contract_message(get_listing("codex", &zero, &dir, &broken_env, &mut listings).unwrap_err()).starts_with("PM_OPENCODE_MODELS_TIMEOUT 값 'soon'"));
    // 작업 폴더 문제는 계약 실패가 아니라 그 오류 그대로다.
    let gone = get_listing("codex", &zero, &dir.join("absent"), &env, &mut listings).unwrap_err();
    assert!(matches!(gone, ListingError::Engine(ref error) if error.kind == "OS 오류"), "{gone}");
}

/// D2: 조회가 시간을 넘기면 트리째 끊는다(Python `subprocess.run(timeout)` 은 직속 자식만 끊어 손자가 남는다, 실측 12).
#[cfg(unix)]
#[test]
fn model_listing_timeout_kills_the_tree() {
    let dir = work("listingtimeout");
    let bin = dir.join("bin");
    std::fs::create_dir(&bin).unwrap();
    // 조회는 제품 함수 안에서 한 번 띄운다(감쌀 실행기가 없다) — 표지 한 줄을 기다리는 시계.
    let ready = ReadyClock::single(&dir.join(READY), FAST);
    script(&bin, "codex", &format!("{SLOW_START_UNIX}\nsleep 30 &\necho $! > '{}'\n{}\nexec sleep 30", dir.join("pid").display(), ready.mark_unix()), "");
    let env = Env::from_pairs([("PM_OPENCODE_MODELS_TIMEOUT", "1")]);
    let started = Instant::now();
    let mut leftovers = Leftovers::default();
    let source = contract::model_source("codex").unwrap();
    let error = ModelListings::new().get(source, &dir, &child_env(&bin), &env, &dir, ready.clone(), None).unwrap_err();
    ready.assert_marked();
    let pid = leftovers.read(&dir.join("pid"));
    assert_eq!(contract_message(error), "codex debug models 1s timeout 초과 — PM_OPENCODE_MODELS_TIMEOUT 로 늘린다");
    assert!(wait_dead(pid), "조회 손자가 남았다");
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
}

// ── Windows ──

/// D2 의 Windows 판: 조회 셈이 띄운 손자까지 작업 개체로 끊는다.
#[cfg(windows)]
#[test]
fn model_listing_timeout_kills_the_tree_on_windows() {
    let dir = work("listingtimeoutwin");
    let bin = dir.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let (sleeper, name) = unique_sleeper(&dir, "listing");
    script(&bin, "codex", "", &format!("start \"\" /b \"{0}\" -n 30 127.0.0.1\n\"{0}\" -n 30 127.0.0.1 >nul", sleeper.display()));
    let env = Env::from_pairs([("PM_OPENCODE_MODELS_TIMEOUT", "1")]);
    let started = Instant::now();
    let source = contract::model_source("codex").unwrap();
    let error = ModelListings::new().get(source, &dir, &child_env(&bin), &env, &dir, ScaledClock::new(10.0), None).unwrap_err();
    let gone = wait_image_gone(&name);
    if !gone {
        kill_image(&name);
    }
    assert_eq!(contract_message(error), "codex debug models 1s timeout 초과 — PM_OPENCODE_MODELS_TIMEOUT 로 늘린다");
    assert!(gone, "조회 손자가 남았다");
    assert!(started.elapsed() < Duration::from_secs(8), "{:?}", started.elapsed());
}

/// 이 시험만 쓰는 이름의 잠자는 실행 파일(ping 사본). 남았는지 이름으로 본다(다른 작업의 프로세스를 보지 않는다).
#[cfg(windows)]
fn unique_sleeper(dir: &Path, tag: &str) -> (PathBuf, String) {
    let name = format!("pm-t1127-{tag}-{}.exe", std::process::id());
    let system = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap().join("System32").join("PING.EXE");
    let path = dir.join(&name);
    std::fs::copy(system, &path).unwrap();
    (path, name)
}

#[cfg(windows)]
fn image_running(name: &str) -> bool {
    let output = std::process::Command::new(pm_infra::windows_system::system_dir().unwrap().join("tasklist.exe")).args(["/FI", &format!("IMAGENAME eq {name}"), "/NH", "/FO", "CSV"]).output().unwrap();
    String::from_utf8_lossy(&output.stdout).to_lowercase().contains(&name.to_lowercase())
}

#[cfg(windows)]
fn wait_image_gone(name: &str) -> bool {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        if !image_running(name) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[cfg(windows)]
fn kill_image(name: &str) {
    let _ = std::process::Command::new(pm_infra::windows_system::system_dir().unwrap().join("taskkill.exe")).args(["/F", "/IM", name]).output();
}

/// D1: 셈(cmd.exe)이 손자를 남기고 먼저 끝나도 작업 개체가 손자까지 끝내고 원래 판정(무진행)으로 끝난다. Python 은 손자를 남기고
/// 5초 뒤 정리 실패였다(실측 10 WP2).
#[cfg(windows)]
#[test]
fn job_kills_grandchild_after_parent_exit() {
    let dir = work("jobparent");
    let (sleeper, name) = unique_sleeper(&dir, "detach");
    let shim = script(&dir, "detach", &String::new(), &format!("start \"\" /b \"{}\" -n 30 127.0.0.1\necho REPLY\nexit /b 0", sleeper.display()));
    // 실제 시간으로 잰다 — 손자가 뜰 틈을 준다(손자가 뜨기 전에 끊겨도 판정은 같다).
    let watched = watch(spec(&[&shim], &dir, GRACE), None, 300.0, 0, Some(1.0), ScaledClock::new(1.0));
    let result = watched.result;
    let gone = wait_image_gone(&name);
    if !gone {
        kill_image(&name);
    }
    let error = result.unwrap_err();
    assert_eq!(timeout_axis(&error), TimeoutAxis::Idle, "{error}");
    assert!(gone, "손자가 남았다");
}

/// 부모가 살아 있는 동안에도 트리 전체를 끊는다.
#[cfg(windows)]
#[test]
fn job_kills_tree_while_parent_runs() {
    let dir = work("jobtree");
    let (sleeper, name) = unique_sleeper(&dir, "tree");
    let ready = ready_clock(&dir);
    // 표지 전에 손자 하나를 띄워 두고(끊을 때 반드시 있다) 부모는 같은 이름의 손자를 기다린다.
    let shim = script(
        &dir,
        "tree",
        "",
        &format!(
            "{SLOW_START_WINDOWS}\necho FIRST\nstart \"\" /b \"{0}\" -n 30 127.0.0.1 >nul\n{1}\n\"{0}\" -n 30 127.0.0.1 >nul",
            sleeper.display(),
            ready.mark_windows()
        ),
    );
    let watched = watch_timed(spec(&[&shim], &dir, GRACE), None, 300.0, 0, Some(1.0), Timing::Ready(ready));
    let gone = wait_image_gone(&name);
    if !gone {
        kill_image(&name);
    }
    let error = watched.result.unwrap_err();
    assert_eq!(timeout_axis(&error), TimeoutAxis::Idle);
    assert_eq!(error.stdout.replace("\r\n", "\n"), "FIRST\n");
    assert!(gone, "자식이 남았다");
}

/// 멈춘 채 띄운 자식이 작업 개체에 넣은 뒤 깨어나 출력을 낸다. `.cmd` 셈은 PATHEXT 로 찾는다(Python
/// `test_harness_cli_spawns_resolve_executable_finds_npm_cmd_shim_on_windows`).
#[cfg(windows)]
#[test]
fn suspended_spawn_resumes_and_cmd_shim_is_found_by_pathext() {
    let dir = work("resume");
    std::fs::create_dir(dir.join("bin")).unwrap();
    script(&dir.join("bin"), "opencode", "", "echo woke");
    let mut named = spec(&["opencode"], &dir, GRACE);
    named.env.retain(|(name, _)| !name.eq_ignore_ascii_case("PATH"));
    let system = std::env::split_paths(&std::env::var_os("PATH").unwrap()).collect::<Vec<_>>();
    named.env.push((OsString::from("PATH"), std::env::join_paths(std::iter::once(dir.join("bin")).chain(system)).unwrap()));
    let done = watch(named, None, 30.0, 0, None, ScaledClock::new(1.0)).result.unwrap();
    assert_eq!((done.returncode, done.stdout.as_str()), (0, "woke\r\n"));
}

const DUMP_FLAG: &str = "PM_HARNESS_DUMP_ARGS";
const DUMP_MARK: &str = "PM_ARG ";

/// 도우미: 셈이 넘긴 인자를 그대로 찍는다(시험 실행 파일의 거름 인자 뒤에 셈의 `%*` 가 붙는다).
#[test]
#[ignore]
fn child_dump_args() {
    if std::env::var_os(DUMP_FLAG).is_none() {
        return;
    }
    for arg in std::env::args().skip_while(|arg| arg != "harness_process::child_dump_args").skip(1) {
        println!("{DUMP_MARK}{arg:?}");
    }
}

/// D14: `.cmd` 셈 인자는 std 가 인용해 셈 뒤 실행 파일에 그대로 닿는다(`%PATH%`·빈칸·끝 `\`·`&`·한글, 실측 11). npm 셈처럼
/// `%*` 를 실제 실행 파일(이 시험 실행 파일의 도우미)에 넘긴다.
#[cfg(windows)]
#[test]
fn cmd_shim_receives_arguments_verbatim() {
    let dir = work("cmdargs");
    let exe = std::env::current_exe().unwrap();
    let shim = script(&dir, "shim", "", &format!("\"{}\" --ignored --exact --nocapture --test-threads=1 harness_process::child_dump_args %*", exe.display()));
    let args = ["%PATH%", "a b", "trailing\\", "x&y", "가", "q\"uote"];
    let mut argv = vec![shim.as_str()];
    argv.extend(args);
    let mut with_flag = spec(&argv, &dir, GRACE);
    with_flag.env.push((OsString::from(DUMP_FLAG), OsString::from("1")));
    let done = watch(with_flag, None, 60.0, 0, None, ScaledClock::new(1.0)).result.unwrap();
    let got: Vec<String> = done.stdout.lines().filter_map(|line| line.split_once(DUMP_MARK).map(|(_, rest)| rest.to_string())).collect();
    let expected: Vec<String> = args.iter().map(|arg| format!("{arg:?}")).collect();
    assert_eq!(got, expected, "{}", done.stdout);
}
