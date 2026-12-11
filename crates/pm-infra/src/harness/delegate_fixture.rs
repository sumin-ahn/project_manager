//! 위임 시도 단위 시험의 바탕 — 임시 PM 홈, 격리한 git 환경, stderr 를 받는 출력기, 가짜 단조 시계, 대본 실행기 공장.
//!
//! 대본 실행기(`FakeLaunchers`)는 받은 띄우기 값(argv·작업 폴더·환경·표준 입력)을 적고 대본대로 끝나거나 멈추거나 기동에 실패하는
//! 가짜 프로세스를 돌려준다(Python 시험의 `run_fn` 바꿔 끼우기 자리). 실제 프로세스는 띄우지 않는다.

use crate::board_git::testhome::{captured, hermetic_env, Memory};
use crate::ctx::Ctx;
use crate::env::Env;
use crate::git::GitRunner;
use crate::harness::delegate_run::{LauncherFactory, Runtime};
use crate::out::Out;
use crate::process::{DrainError, LaunchError, Launcher, MonotonicClock, SpawnSpec, WatchedProcess};
use crate::tempdir::TempDir;
use crate::worktree_git::slot_fixture::FIXED_CLOCK;
use pm_core::home::Home;
use std::cell::RefCell;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// 시험 폴더. Windows `TempDir` 은 `\\?\` 꼴 경로라 git 이 그 꼴의 설정·작업 트리 경로를 다루지 못한다. 시험은 보통 꼴 경로를 쓴다.
pub struct PlainDir {
    _owned: TempDir,
    plain: std::path::PathBuf,
}

impl PlainDir {
    pub fn path(&self) -> &Path {
        &self.plain
    }
}

/// 임시 PM 홈 하나.
pub struct Fixture {
    pub dir: PlainDir,
    pub home: Home,
    pub env: Env,
    pub out: Out,
    pub err: Memory,
}

impl Fixture {
    pub fn new() -> Fixture {
        let owned = TempDir::new();
        let dir = PlainDir { plain: plain_path(owned.path()), _owned: owned };
        let root = dir.path().join("home");
        std::fs::create_dir_all(root.join(".project_manager/.local")).unwrap();
        let home = crate::paths::home_at(&root, None, None).unwrap();
        let env = hermetic_env(dir.path());
        let (out, err) = captured();
        Fixture { dir, home, env, out, err }
    }

    pub fn root(&self) -> &Path {
        &self.home.root
    }

    pub fn ctx<'a>(&'a self, git: &'a dyn GitRunner) -> Ctx<'a> {
        Ctx { home: self.home.clone(), cwd: &self.home.root, env: &self.env, git, out: &self.out, clock: &FIXED_CLOCK }
    }

    pub fn stderr(&self) -> String {
        self.out.flush();
        self.err.text()
    }

    pub fn write_conf(&self, text: &str) {
        std::fs::write(&self.home.local_conf, text).unwrap();
    }

    /// 격리 폴더 뿌리 아래 남은 항목 이름.
    pub fn temp_leftovers(&self) -> Vec<String> {
        let root = self.home.local_dir.join("tmp");
        let mut names = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&root) {
            for entry in entries {
                names.push(entry.unwrap().file_name().to_string_lossy().into_owned());
            }
        }
        names.sort();
        names
    }
}

/// 가짜 단조 시계 — `sleep` 이 시계를 민다.
#[derive(Default)]
pub struct FakeClock(Mutex<f64>);

impl MonotonicClock for FakeClock {
    fn now(&self) -> f64 {
        *self.0.lock().unwrap()
    }
    fn sleep(&self, seconds: f64) {
        *self.0.lock().unwrap() += seconds;
    }
}

/// 가짜 프로세스 대본.
#[derive(Clone, Debug)]
pub enum Script {
    /// `exit_at` 초에 끝난다. 출력 사건은 `events_at` 초에 온다.
    Exit { rc: i32, stdout: String, stderr: String, events_at: Vec<f64>, exit_at: f64 },
    /// 끝나지 않는다(사건은 `events_at` 초에).
    Hang { stdout: String, stderr: String, events_at: Vec<f64> },
    /// 상태 읽기가 실패한다(실행 중 I/O 실패).
    StateError(String),
    /// 끊기가 실패한다(정리 실패, 끝나지 않는 자식).
    KillFails(String),
    /// 기동 실패.
    Launch(fn() -> LaunchError),
}

impl Script {
    pub fn ok(stdout: &str) -> Script {
        Script::Exit { rc: 0, stdout: stdout.to_string(), stderr: String::new(), events_at: vec![0.0], exit_at: 0.0 }
    }
}

struct FakeProc {
    clock: Arc<FakeClock>,
    start: f64,
    script: Script,
    killed: bool,
}

impl FakeProc {
    fn elapsed(&self) -> f64 {
        self.clock.now() - self.start
    }
    fn events(&self) -> &[f64] {
        match &self.script {
            Script::Exit { events_at, .. } | Script::Hang { events_at, .. } => events_at,
            _ => &[],
        }
    }
    fn poll(&self) -> Option<i32> {
        if self.killed {
            return Some(-9);
        }
        match &self.script {
            Script::Exit { rc, exit_at, .. } if self.elapsed() >= *exit_at => Some(*rc),
            _ => None,
        }
    }
}

impl WatchedProcess for FakeProc {
    fn first_event_ready(&self) -> bool {
        self.events().iter().any(|at| *at <= self.elapsed()) || self.poll().is_some()
    }
    fn last_event_at(&self) -> Option<f64> {
        self.events().iter().filter(|at| **at <= self.elapsed()).next_back().map(|at| self.start + at)
    }
    fn exited(&mut self) -> Result<bool, String> {
        if let Script::StateError(message) = &self.script {
            return Err(message.clone());
        }
        Ok(self.poll().is_some())
    }
    fn finished(&mut self) -> Result<bool, String> {
        self.exited()
    }
    fn kill_tree(&mut self) -> Result<(), String> {
        if let Script::KillFails(message) = &self.script {
            return Err(message.clone());
        }
        self.killed = true;
        Ok(())
    }
    fn drain(&mut self, _timeout: f64) -> Result<(String, String), DrainError> {
        Ok(self.partial_output())
    }
    fn partial_output(&self) -> (String, String) {
        match &self.script {
            Script::Exit { stdout, stderr, .. } | Script::Hang { stdout, stderr, .. } => (stdout.clone(), stderr.clone()),
            _ => (String::new(), String::new()),
        }
    }
    fn returncode(&self) -> Option<i32> {
        self.poll()
    }
}

/// 대본 실행기 공장. 띄울 때마다 다음 대본을 쓰고(마지막 대본은 되풀이), 띄우기 직전에 `on_launch` 를 부른다.
pub struct FakeLaunchers {
    pub clock: Arc<FakeClock>,
    scripts: RefCell<Vec<Script>>,
    pub spawned: Arc<Mutex<Vec<SpawnSpec>>>,
    pub on_launch: RefCell<Option<Box<dyn FnMut(&SpawnSpec)>>>,
}

impl FakeLaunchers {
    pub fn new(scripts: Vec<Script>) -> FakeLaunchers {
        FakeLaunchers {
            clock: Arc::new(FakeClock::default()),
            scripts: RefCell::new(scripts),
            spawned: Arc::new(Mutex::new(Vec::new())),
            on_launch: RefCell::new(None),
        }
    }

    pub fn specs(&self) -> Vec<SpawnSpec> {
        self.spawned.lock().unwrap().clone()
    }

    fn next_script(&self) -> Script {
        let mut scripts = self.scripts.borrow_mut();
        if scripts.len() > 1 { scripts.remove(0) } else { scripts[0].clone() }
    }
}

struct FakeLauncher<'a> {
    factory: &'a FakeLaunchers,
    spec: SpawnSpec,
}

impl Launcher for FakeLauncher<'_> {
    fn launch(&mut self, argv: &[String]) -> Result<Box<dyn WatchedProcess>, LaunchError> {
        let mut spec = self.spec.clone();
        spec.argv = argv.to_vec();
        if let Some(action) = self.factory.on_launch.borrow_mut().as_mut() {
            action(&spec);
        }
        self.factory.spawned.lock().unwrap().push(spec);
        let script = self.factory.next_script();
        if let Script::Launch(make) = script {
            return Err(make());
        }
        Ok(Box::new(FakeProc { clock: Arc::clone(&self.factory.clock), start: self.factory.clock.now(), script, killed: false }))
    }
}

impl LauncherFactory for FakeLaunchers {
    fn launcher(&self, spec: SpawnSpec) -> Box<dyn Launcher + '_> {
        Box::new(FakeLauncher { factory: self, spec })
    }
}

/// 시도 한 번을 돌릴 실행 자원(감시 기록 줄은 버린다).
pub fn with_runtime<T>(launchers: &FakeLaunchers, body: impl FnOnce(&mut Runtime) -> T) -> T {
    let mut log = |_: &str| {};
    let mut runtime = Runtime { launchers, clock: launchers.clock.as_ref(), interrupt: None, log: &mut log };
    body(&mut runtime)
}

/// 자식 환경의 키 이름(정렬).
pub fn env_names(env: &crate::process::ChildEnv) -> Vec<String> {
    let mut names: Vec<String> = env.iter().map(|(name, _)| name.to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

/// 자식 환경의 값 하나.
pub fn env_value(env: &crate::process::ChildEnv, key: &str) -> Option<String> {
    env.iter().find(|(name, _)| name == key).map(|(_, value)| value.to_string_lossy().into_owned())
}

// ── 두 판 대조 자료(`tests/fixtures/dexec_cases.hex`)의 crate 안 묶음 ──

const DEXEC_FIXTURE: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/dexec_cases.hex"));

fn unhex(text: &str) -> String {
    String::from_utf8((0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex")).collect()).expect("UTF-8 자료")
}

/// `json.dumps(value, ensure_ascii=False, separators=(",", ":"))`(자료에 나오는 꼴만).
pub fn compact(value: &pm_pycompat::pyjson::JValue) -> String {
    use pm_pycompat::pyjson::{dumps_str, JValue};
    match value {
        JValue::Null => "null".into(),
        JValue::Bool(flag) => flag.to_string(),
        JValue::Int(number) => number.to_string(),
        JValue::Str(text) => dumps_str(text),
        JValue::Arr(items) => format!("[{}]", items.iter().map(compact).collect::<Vec<_>>().join(",")),
        JValue::Obj(pairs) => format!("{{{}}}", pairs.iter().map(|(k, v)| format!("{}:{}", dumps_str(k), compact(v))).collect::<Vec<_>>().join(",")),
        other => panic!("자료에 없는 값 꼴: {other:?}"),
    }
}

/// 묶음 줄마다 `run(이름, 인자)` 결과를 자료와 견주고, 다른 줄을 모아 한 번에 실패한다. 0줄이면 실패다.
pub fn check_dexec_bundle(bundle: &str, run: &dyn Fn(&str, &[pm_pycompat::pyjson::JValue]) -> pm_pycompat::pyjson::JValue) {
    use pm_pycompat::pyjson::{loads, JValue};
    let mut count = 0;
    let mut failures = Vec::new();
    for (index, line) in DEXEC_FIXTURE.lines().enumerate() {
        let cells: Vec<&str> = line.split('\t').collect();
        assert_eq!(cells.len(), 4, "자료 {}번째 줄 칸 수", index + 1);
        if cells[0] != bundle {
            continue;
        }
        count += 1;
        let JValue::Arr(args) = loads(&unhex(cells[2])).expect("입력 JSON") else { panic!("입력이 목록이 아님") };
        let actual = compact(&run(cells[1], &args));
        let expected = unhex(cells[3]);
        if actual != expected {
            failures.push(format!("{}번째 줄 {}\n  Python {expected}\n  Rust   {actual}", index + 1, cells[1]));
        }
    }
    assert!(count > 0, "{bundle} 묶음에 줄이 없다");
    assert!(failures.is_empty(), "{bundle} 묶음 {}/{count} 줄이 다르다:\n{}", failures.len(), failures.iter().take(20).cloned().collect::<Vec<_>>().join("\n"));
}

/// 자료의 실수 인자(`{"float": repr}`)와 null.
pub fn float_arg(value: &pm_pycompat::pyjson::JValue) -> Option<f64> {
    match value {
        pm_pycompat::pyjson::JValue::Null => None,
        other => Some(other.get("float").and_then(|text| text.as_str()).expect("실수 인자").parse().expect("실수")),
    }
}

/// `\\?\` 접두를 뗀 경로(Unix 는 그대로).
pub fn plain_path(path: &Path) -> std::path::PathBuf {
    let text = path.to_string_lossy();
    std::path::PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text).to_string())
}
