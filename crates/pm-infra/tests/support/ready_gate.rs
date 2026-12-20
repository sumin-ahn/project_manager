//! 시간 한도 시험의 준비 표지 시계(T-1171) — 짧은 한도(무진행·벽시계·첫 이벤트·조회)를 가짜 하네스의 기동 시간과 겨루지 않게 한다.
//!
//! 가짜 하네스는 단언이 기대는 일(출력, pid 파일, 손자 띄우기)을 마친 뒤 표지 파일에 한 줄(`ready`)을 더한다. 시계는 띄운 수만큼
//! 표지 줄이 생길 때까지 멈춰 있다가 그때부터 흐른다. 띄울 때마다 다시 멈추므로 재시도로 여러 번 띄우는 시험도 시도마다 표지 뒤에
//! 한도가 시작된다. 가짜는 맨 앞의 느린 기동 줄로 늘 늦게 뜬다 — 표지를 기다리지 않는 시계로 되돌리면 그 시험이 매번 실패한다.
//! 표지가 `READY_WAIT` 안에 생기지 않으면 시계가 흘러 시험이 끝나지 않는 대신 실패한다(`assert_marked`).

use pm_infra::harness::delegate_run::LauncherFactory;
use pm_infra::process::{LaunchError, Launcher, MonotonicClock, SpawnSpec, WatchedProcess};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 가짜 하네스 맨 앞의 쉼(느리게 뜨는 하네스). 한도는 표지 뒤에 시작하므로 결과가 바뀌지 않아야 한다.
pub const SLOW_START_UNIX: &str = "sleep 0.3";
pub const SLOW_START_WINDOWS: &str = "ping -n 2 127.0.0.1 >nul";
/// 표지를 기다리는 실제 시간 상한 — 가짜가 표지 전에 멈추는 고장에서 시험이 끝나지 않는 대신 실패하게 한다(정상 기동과 겨루지 않는다).
pub const READY_WAIT: Duration = Duration::from_secs(60);
/// 표지 한 줄의 바이트 수(`ready` + 줄 끝). cmd.exe 의 `echo` 는 CRLF 다.
const MARK_LEN: u64 = if cfg!(windows) { 7 } else { 6 };

/// 멈춤·흐름 상태. `banked` 는 지난 흐름 구간의 실제 초 합이다.
struct Phase {
    banked: f64,
    open_since: Option<Instant>,
    closed_since: Instant,
}

/// 실제 시간 × 배수의 단조 시계. 표지 줄 수가 띄운 수보다 적은 동안 멈춘다.
pub struct ReadyClock {
    factor: f64,
    marks: PathBuf,
    launches: Arc<AtomicUsize>,
    phase: Mutex<Phase>,
}

impl ReadyClock {
    fn new(marks: &Path, factor: f64, launches: usize) -> Arc<ReadyClock> {
        let phase = Phase { banked: 0.0, open_since: None, closed_since: Instant::now() };
        Arc::new(ReadyClock { factor, marks: marks.to_path_buf(), launches: Arc::new(AtomicUsize::new(launches)), phase: Mutex::new(phase) })
    }

    /// 제품 함수가 안에서 한 번 띄우는 실행(감쌀 실행기가 없다) — 표지 한 줄을 기다린다.
    pub fn single(marks: &Path, factor: f64) -> Arc<ReadyClock> {
        ReadyClock::new(marks, factor, 1)
    }

    /// 시험이 실행기를 `counting`·`CountingFactory` 로 감싸 띄울 때마다 센다.
    pub fn counted(marks: &Path, factor: f64) -> Arc<ReadyClock> {
        ReadyClock::new(marks, factor, 0)
    }

    /// 표지 줄을 더하는 가짜 본문 줄(Unix `sh`, Windows `.cmd`).
    pub fn mark_unix(&self) -> String {
        format!("echo ready >> '{}'", self.marks.display())
    }

    pub fn mark_windows(&self) -> String {
        format!("echo ready>> \"{}\"", self.marks.display())
    }

    /// 띄운 수만큼 표지가 생겼다(표지 없이 `READY_WAIT` 로 흐른 실행은 실패다).
    pub fn assert_marked(&self) {
        let launches = self.launches.load(Ordering::SeqCst);
        assert!(launches > 0 && self.marked() == launches, "가짜가 표지를 만들지 않았다(표지 {}, 띄움 {launches})", self.marked());
    }

    /// 표지 줄 수. 크기로 센다 — 가짜가 쓰는 중인 파일을 열어 읽지 않고, 다 쓰이지 않은 줄은 세지 않는다.
    fn marked(&self) -> usize {
        match std::fs::metadata(&self.marks) {
            Ok(meta) => (meta.len() / MARK_LEN) as usize,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
            Err(error) => panic!("표지 파일을 보지 못했다: {}: {error}", self.marks.display()),
        }
    }
}

impl MonotonicClock for ReadyClock {
    fn now(&self) -> f64 {
        let ready = self.marked() >= self.launches.load(Ordering::SeqCst);
        let mut phase = self.phase.lock().unwrap();
        let open = ready || phase.closed_since.elapsed() >= READY_WAIT;
        match (open, phase.open_since) {
            (true, None) => phase.open_since = Some(Instant::now()),
            (false, Some(since)) => {
                phase.banked += since.elapsed().as_secs_f64();
                phase.open_since = None;
                phase.closed_since = Instant::now();
            }
            _ => {}
        }
        (phase.banked + phase.open_since.map_or(0.0, |since| since.elapsed().as_secs_f64())) * self.factor
    }

    fn sleep(&self, seconds: f64) {
        std::thread::sleep(Duration::from_secs_f64((seconds / self.factor).max(0.0)));
    }
}

/// 띄울 때마다 시계의 띄운 수를 늘리는 실행기.
struct CountingLauncher<'a> {
    inner: Box<dyn Launcher + 'a>,
    launches: Arc<AtomicUsize>,
}

impl Launcher for CountingLauncher<'_> {
    fn launch(&mut self, argv: &[String]) -> Result<Box<dyn WatchedProcess>, LaunchError> {
        let launched = self.inner.launch(argv)?;
        self.launches.fetch_add(1, Ordering::SeqCst);
        Ok(launched)
    }
}

/// `inner` 를 띄울 때마다 `clock` 의 띄운 수를 늘리게 감싼다.
pub fn counting<'a>(clock: &ReadyClock, inner: Box<dyn Launcher + 'a>) -> Box<dyn Launcher + 'a> {
    Box::new(CountingLauncher { inner, launches: Arc::clone(&clock.launches) })
}

/// 제품 실행기 공장을 감싸 띄울 때마다 센다(위임·리뷰 실행).
pub struct CountingFactory<'a> {
    inner: &'a dyn LauncherFactory,
    launches: Arc<AtomicUsize>,
}

impl<'a> CountingFactory<'a> {
    pub fn new(clock: &ReadyClock, inner: &'a dyn LauncherFactory) -> CountingFactory<'a> {
        CountingFactory { inner, launches: Arc::clone(&clock.launches) }
    }
}

impl LauncherFactory for CountingFactory<'_> {
    fn launcher(&self, spec: SpawnSpec) -> Box<dyn Launcher + '_> {
        Box::new(CountingLauncher { inner: self.inner.launcher(spec), launches: Arc::clone(&self.launches) })
    }
}
