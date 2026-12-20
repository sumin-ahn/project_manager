//! 위임 시도 한 번의 실제 프로세스 시험 — 가짜 하네스 실행 파일(Unix `sh` 스크립트, Windows `.cmd`)을 PATH 앞에 두고 제품 실행기
//! (`RealLaunchers`)로 `run_attempt` 를 돌린다. 세 하네스의 쓰기·읽기 역할, 무진행·벽시계·첫 이벤트 멈춤·손자가 출력을 쥔 경우·실행 파일
//! 없음을 보고, 끝난 뒤 격리 폴더·전달 폴더가 남지 않았는지와 시험이 띄운 프로세스가 살아 있지 않은지 본다.
//!
//! 가짜 하네스는 받은 환경의 키 이름(값 아님)과 작업 폴더를 보고 파일에 적는다. 시간 값은 1~3초로 짧게 잡는다. 한도가 가짜의 일(pid,
//! 회신 줄)과 겨루는 시험은 빠른 시계(실제 1초 = 10 초)를 가짜가 준비 표지를 만든 때부터 흐르게 하고(띄울 때마다 다시 멈춘다,
//! `ready_gate`), 가짜는 느리게 떠서 결과가 기동 시간과 무관함을 본다. 시험이 띄운 손자는 가짜 하네스가 적은 pid 로만 찾고, 시험이
//! 실패해도 그 pid 만 끊는다. 실제 하네스(claude, codex, opencode)는 띄우지 않는다.

#[cfg(unix)]
use crate::ready_gate::{CountingFactory, ReadyClock, SLOW_START_UNIX};
use pm_core::exit::EngineError;
use pm_infra::clock::SystemClock as WallClock;
use pm_infra::ctx::Ctx;
use pm_infra::env::Env;
use pm_infra::git::RealGit;
use pm_infra::harness::delegate_run::{run_attempt, AttemptError, AttemptSpec, DelegateAttempt, RealLaunchers, Runtime};
use pm_infra::out::{Encoding, Out, Sink};
#[cfg(unix)]
use pm_infra::process::MonotonicClock;
use pm_infra::process::SystemClock;
use pm_infra::raw_output::raw_records;
use pm_pycompat::pyjson::JValue;
use std::cell::RefCell;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

static COUNTER: AtomicUsize = AtomicUsize::new(0);
/// 무진행 판정 시험의 상한(초).
const IDLE_SECONDS: &str = "2";
/// 표지 시계의 배수(실제 1초 = 10 초).
#[cfg(unix)]
const FAST: f64 = 10.0;
/// 시간 초과 시험이 넘지 않아야 할 실제 시간(느린 VM 여유 포함).
const TIMEOUT_CEILING: Duration = Duration::from_secs(40);
/// 가짜 하네스가 적어 두는 키 후보(값은 적지 않는다).
const OBSERVED_KEYS: [&str; 12] = [
    "HOME", "LANG", "PATH", "PWD", "TMPDIR", "TMP", "TEMP", "PYTHONDONTWRITEBYTECODE", "OPENCODE_CONFIG_CONTENT", "PM_DELEGATE_TASK",
    "FOO_API_KEY", "GIT_DIR",
];
const CODEX_WIRE: &str = r#"{"type":"thread.started","thread_id":"th1"}
{"type":"item.completed","item":{"type":"agent_message","text":"DONE"}}"#;
const CLAUDE_WIRE: &str = r#"{"type":"result","result":"DONE","session_id":"s1"}"#;
const OPENCODE_WIRE: &str = r#"{"type":"text","sessionID":"ses_1","part":{"type":"text","text":"DONE"}}"#;

/// 시험 작업 폴더. 끝날 때(실패 포함) 지운다.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let started = Instant::now();
        loop {
            match std::fs::remove_dir_all(&self.0) {
                Err(_) if cfg!(windows) && started.elapsed() < Duration::from_secs(5) => std::thread::sleep(Duration::from_millis(100)),
                other => {
                    if !std::thread::panicking() {
                        other.unwrap();
                    }
                    break;
                }
            }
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
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("delegate-attempt-{tag}-{}-{n}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    Scratch(if cfg!(windows) { dir } else { dir.canonicalize().unwrap() })
}

/// 시험이 띄운 손자 pid. 끝날 때 살아 있으면 끊는다.
#[cfg(unix)]
#[derive(Default)]
struct Leftovers(Vec<u32>);

#[cfg(unix)]
impl Leftovers {
    fn read_all(&mut self, file: &Path) -> Vec<u32> {
        let pids: Vec<u32> = std::fs::read_to_string(file).unwrap_or_default().lines().filter_map(|line| line.trim().parse().ok()).collect();
        self.0.extend(&pids);
        pids
    }
}

#[cfg(unix)]
impl Drop for Leftovers {
    fn drop(&mut self) {
        for pid in &self.0 {
            if alive(*pid) {
                let _ = std::process::Command::new("kill").args(["-9", &pid.to_string()]).status();
            }
        }
    }
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    let output = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().unwrap();
    let stat = String::from_utf8_lossy(&output.stdout);
    !stat.trim().is_empty() && !stat.trim().starts_with('Z')
}

#[cfg(unix)]
fn wait_dead(pid: u32) -> bool {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(10) {
        if !alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// 표준 오류를 받는 쓰기 대상.
#[derive(Clone, Default)]
struct Memory(Rc<RefCell<Vec<u8>>>);

impl std::io::Write for Memory {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// 임시 PM 홈과 가짜 하네스 폴더.
struct Home {
    dir: Scratch,
    root: PathBuf,
    bin: PathBuf,
    report: PathBuf,
    env: Env,
    out: Out,
    err: Memory,
}

impl Home {
    fn new(tag: &str, knobs: &[(&str, &str)]) -> Home {
        let dir = work(tag);
        let root = dir.join("home");
        let bin = dir.join("bin");
        let report = dir.join("report");
        for path in [root.join(".project_manager/.local"), bin.clone(), report.clone(), dir.join("user"), dir.join("tmp")] {
            std::fs::create_dir_all(&path).unwrap();
        }
        let env = child_parent_env(&dir, &bin, knobs);
        let err = Memory::default();
        let sink = |writer: Box<dyn std::io::Write>| Sink { writer, terminal: false, encoding: Encoding::Utf8 };
        let out = Out::new(sink(Box::new(std::io::sink())), sink(Box::new(err.clone())));
        Home { dir, root, bin, report, env, out, err }
    }

    fn home(&self) -> pm_core::home::Home {
        pm_infra::paths::home_at(&self.root, None, None).unwrap()
    }

    fn write_conf(&self, text: &str) {
        std::fs::write(self.root.join(".project_manager/local.conf"), text).unwrap();
    }

    /// 가짜 하네스 `name` — Unix 는 `sh`, Windows 는 `.cmd`.
    fn harness(&self, name: &str, unix: &str, windows: &str) {
        if cfg!(windows) {
            std::fs::write(self.bin.join(format!("{name}.cmd")), format!("@echo off\r\n{}\r\n", windows.replace('\n', "\r\n"))).unwrap();
        } else {
            let path = self.bin.join(name);
            crate::fake_exec::write_executable(&path, format!("#!/bin/sh\n{unix}\n"));
        }
    }

    /// 받은 환경의 키 이름과 작업 폴더를 적고, 표준 입력을 다 읽은 뒤 `wire` 를 내는 가짜 하네스.
    fn reporting_harness(&self, name: &str, wire: &str) {
        let report = self.report.display();
        let checks: String = OBSERVED_KEYS.iter().map(|key| format!("[ -n \"${{{key}+x}}\" ] && echo {key}\n")).collect();
        let unix = format!(
            "cat > '{report}/{name}.stdin'\n( {checks}true ) > '{report}/{name}.keys'\npwd > '{report}/{name}.cwd'\nprintf '%s\\n' \"{tmp}\" > '{report}/{name}.tmp'\ncat <<'WIRE'\n{wire}\nWIRE",
            tmp = "${TMP:-}"
        );
        let windows_wire: String = wire.lines().map(|line| format!("echo {line}\n")).collect();
        self.harness(name, &unix, &format!("cd > \"{report}\\{name}.cwd\"\n{windows_wire}"));
    }

    fn report(&self, name: &str, suffix: &str) -> String {
        std::fs::read_to_string(self.report.join(format!("{name}.{suffix}"))).unwrap_or_default()
    }

    fn temp_leftovers(&self) -> Vec<String> {
        let root = self.root.join(".project_manager/.local/tmp");
        let mut names: Vec<String> = std::fs::read_dir(&root)
            .map(|entries| entries.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect())
            .unwrap_or_default();
        names.sort();
        names
    }

    fn stderr(&self) -> String {
        String::from_utf8(self.err.0.borrow().clone()).unwrap()
    }

    fn attempt(&self, spec: &AttemptSpec) -> Result<DelegateAttempt, AttemptError> {
        let git = RealGit::new(&self.env).unwrap();
        let ctx = Ctx { home: self.home(), cwd: &self.root, env: &self.env, git: &git, out: &self.out, clock: &WallClock };
        let pathext = std::env::var("PATHEXT").ok();
        let launchers = RealLaunchers { pathext: pathext.as_deref(), base: &self.root, clock: Arc::new(SystemClock) };
        let mut log = |_: &str| {};
        let mut rt = Runtime { launchers: &launchers, clock: &SystemClock, interrupt: None, log: &mut log };
        run_attempt(&ctx, spec, &mut rt)
    }

    /// 표지 시계(`dir/ready`, 빠른 시계). 띄울 때마다 표지 한 줄을 기다린다.
    #[cfg(unix)]
    fn ready_clock(&self) -> Arc<ReadyClock> {
        ReadyClock::counted(&self.dir.join("ready"), FAST)
    }

    /// `attempt` 를 표지 시계로 돈다. 끝에 띄운 수만큼 표지가 생겼는지 본다.
    #[cfg(unix)]
    fn timed_attempt(&self, spec: &AttemptSpec, ready: &Arc<ReadyClock>) -> Result<DelegateAttempt, AttemptError> {
        let git = RealGit::new(&self.env).unwrap();
        let ctx = Ctx { home: self.home(), cwd: &self.root, env: &self.env, git: &git, out: &self.out, clock: &WallClock };
        let pathext = std::env::var("PATHEXT").ok();
        let launchers = RealLaunchers { pathext: pathext.as_deref(), base: &self.root, clock: Arc::clone(ready) as Arc<dyn MonotonicClock> };
        let counting = CountingFactory::new(ready, &launchers);
        let mut log = |_: &str| {};
        let mut rt = Runtime { launchers: &counting, clock: ready.as_ref(), interrupt: None, log: &mut log };
        let attempt = run_attempt(&ctx, spec, &mut rt);
        ready.assert_marked();
        attempt
    }

    fn rows(&self, output_dir: &Path) -> Vec<JValue> {
        raw_records(&output_dir.join("raw_outputs.json"), false, true).unwrap()
    }

    /// 격리한 git 설정의 커밋 하나짜리 저장소.
    fn repo(&self, name: &str) -> PathBuf {
        let path = self.dir.join(name);
        std::fs::create_dir_all(&path).unwrap();
        let git = RealGit::new(&self.env).unwrap();
        for args in [vec!["init", "-q"], vec!["commit", "-q", "--allow-empty", "-m", "seed"]] {
            let output = pm_infra::git::GitRunner::run(&git, &path, &args, &[], None).unwrap();
            assert_eq!(output.code, 0, "{args:?}: {}", output.stderr);
        }
        path
    }
}

/// 이 시험 부모 환경 — 가짜 하네스 폴더를 PATH 맨 앞에 두고, 허용 목록 밖 키(`FOO_API_KEY`, `GIT_DIR`)를 일부러 둔다. git 은 격리한
/// 설정 파일만 읽는다. Windows 는 cmd.exe 가 요구하는 키를 이 프로세스 환경에서 가져온다.
fn child_parent_env(dir: &Path, bin: &Path, knobs: &[(&str, &str)]) -> Env {
    // 시험 git 설정은 홈(`dir/user`)의 `.gitconfig` 다(git 2.25 는 전역 설정 파일을 가리키는 환경 변수(2.32 부터)를 읽지 않는다).
    let user_home = dir.join("user");
    std::fs::create_dir_all(&user_home).unwrap();
    std::fs::write(user_home.join(".gitconfig"), "[user]\n\tname = t\n\temail = t@t\n").unwrap();
    let mut pairs: Vec<(OsString, OsString)> = Vec::new();
    if cfg!(windows) {
        for (name, value) in std::env::vars_os() {
            let upper = name.to_string_lossy().to_ascii_uppercase();
            if !upper.starts_with("GIT_") && !upper.starts_with("PM_") && !["PATH", "HOME", "XDG_CONFIG_HOME"].contains(&upper.as_str()) {
                pairs.push((name, value));
            }
        }
        let joined = std::env::join_paths(std::iter::once(bin.to_path_buf()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()))).unwrap();
        pairs.push(("PATH".into(), joined));
    } else {
        pairs.push(("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()).into()));
        pairs.push(("LANG".into(), "C.UTF-8".into()));
        pairs.push(("TMPDIR".into(), dir.join("tmp").into_os_string()));
    }
    pairs.push(("FOO_API_KEY".into(), "not-for-children".into()));
    pairs.push(("HOME".into(), user_home.into_os_string()));
    pairs.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
    pairs.push(("GIT_CEILING_DIRECTORIES".into(), dir.as_os_str().to_os_string()));
    pairs.extend(knobs.iter().map(|(name, value)| (OsString::from(name), OsString::from(value))));
    Env::from_pairs(pairs)
}

fn spec<'a>(harness: &'a str, role: &'a str, cwd: &'a Path, output_dir: &'a Path, timeout: u64) -> AttemptSpec<'a> {
    AttemptSpec {
        harness,
        model: "m",
        reasoning: None,
        role,
        cwd,
        prompt: "합성 프롬프트",
        timeout,
        output_dir: Some(output_dir),
        attempt: "primary",
        primary_raw: None,
        local_conf_path: None,
        profile_source: "local-conf",
        resume_session_id: None,
        ticket: None,
        fresh_reason: None,
        base_rev: None,
        cluster_run_dir: None,
        run_id: None,
        round_copy_path: None,
    }
}

fn keys(home: &Home, name: &str) -> Vec<String> {
    home.report(name, "keys").lines().map(str::to_string).collect()
}

/// 쓰기 역할 세 하네스 — 회신을 읽고 기록을 마감하며, 자식 환경은 허용 목록 키와 엔진이 더한 키뿐이다(PATH 안 가짜 폴더 포함).
#[test]
fn write_role_attempts_run_the_three_harnesses() {
    let home = Home::new("write", &[]);
    let repo = home.repo("repo");
    let out = home.dir.join("raw");
    for (name, wire) in [("codex", CODEX_WIRE), ("claude", CLAUDE_WIRE), ("opencode", OPENCODE_WIRE)] {
        home.reporting_harness(name, wire);
        let attempt = home.attempt(&spec(name, "developer", &repo, &out, 60)).unwrap_or_else(|error| panic!("{name}: {error:?}"));
        assert_eq!(attempt.result.returncode, 0, "{name}: {}", attempt.result.stderr);
        if cfg!(unix) {
            let mut expected = vec!["HOME", "LANG", "PATH", "PWD", "TMPDIR"];
            if name == "opencode" {
                expected.insert(1, "OPENCODE_CONFIG_CONTENT");
            }
            let mut found = keys(&home, name);
            found.sort();
            expected.sort();
            assert_eq!(found, expected, "{name}");
            let stdin = home.report(name, "stdin");
            assert_eq!(stdin, if name == "opencode" { "" } else { "합성 프롬프트" }, "{name}");
        }
        let cwd = home.report(name, "cwd");
        assert!(cwd.trim_end().ends_with("repo"), "{name}: {cwd}");
    }
    let rows = home.rows(&out);
    assert_eq!(rows.len(), 3);
    for row in &rows {
        assert_eq!(row.get("rc").and_then(JValue::as_int), Some(0));
        assert_eq!(row.get("reply_extracted"), Some(&JValue::Bool(true)));
    }
    assert!(!repo.join(".project_manager").exists());
    assert_eq!(home.temp_leftovers(), Vec::<String>::new());
}

/// 읽기 역할 세 하네스 — codex 는 격리 폴더에서 실행하고, 세 하네스 모두 격리 임시 키를 받으며 끝난 뒤 격리 폴더가 남지 않는다.
#[test]
fn read_role_attempts_use_and_remove_the_isolated_folder() {
    let home = Home::new("read", &[]);
    let repo = home.repo("repo");
    let out = home.dir.join("raw");
    for (name, wire) in [("codex", CODEX_WIRE), ("claude", CLAUDE_WIRE), ("opencode", OPENCODE_WIRE)] {
        home.reporting_harness(name, wire);
        let attempt = home.attempt(&spec(name, "code-reviewer", &repo, &out, 60)).unwrap_or_else(|error| panic!("{name}: {error:?}"));
        assert_eq!(attempt.result.returncode, 0, "{name}: {}", attempt.result.stderr);
        let cwd = home.report(name, "cwd");
        if name == "codex" {
            assert!(cwd.contains("pm_delegate_read_"), "{cwd}");
        }
        if cfg!(unix) {
            let found = keys(&home, name);
            for key in ["TMPDIR", "TMP", "TEMP", "PYTHONDONTWRITEBYTECODE"] {
                assert!(found.contains(&key.to_string()), "{name} {key}");
            }
            assert!(home.report(name, "tmp").contains("pm_delegate_read_"), "{name}");
        }
    }
    assert_eq!(home.temp_leftovers(), Vec::<String>::new());
    assert!(!repo.join(".project_manager").exists());
}

/// 무진행 상한(설정 3초 아래)을 넘으면 트리를 끊고 무진행 결과다. 하네스 프로세스가 남지 않는다.
#[test]
fn idle_harness_is_killed_with_the_idle_result() {
    let home = Home::new("idle", &[]);
    home.write_conf(&format!("harness.claude.idle_timeout = {IDLE_SECONDS}\n"));
    let pids = home.dir.join("pids");
    home.harness(
        "claude",
        &format!("echo $$ >> '{}'\nprintf '%s\\n' '{{\"type\":\"system\"}}'\nexec sleep 30", pids.display()),
        "echo {\"type\":\"system\"}\nping -n 30 127.0.0.1 >nul",
    );
    let cwd = home.dir.join("cwd");
    std::fs::create_dir(&cwd).unwrap();
    let out = home.dir.join("raw");
    let started = Instant::now();
    let attempt = home.attempt(&spec("claude", "developer", &cwd, &out, 600)).unwrap();
    assert!(started.elapsed() < TIMEOUT_CEILING, "{:?}", started.elapsed());
    let result = &attempt.result;
    assert!(result.timed_out && result.idle_killed, "{result:?}");
    assert!(result.stderr.starts_with(&format!("[claude 무진행 임계 {IDLE_SECONDS}s 넘음 · 실측 침묵 ")), "{}", result.stderr);
    #[cfg(unix)]
    {
        let mut leftovers = Leftovers::default();
        for pid in leftovers.read_all(&pids) {
            assert!(wait_dead(pid), "하네스 {pid} 가 남았다");
        }
    }
    let raw = std::fs::read_to_string(&attempt.raw_path).unwrap();
    assert!(raw.contains("(무진행 판정으로 중단)"));
}

/// 벽시계(2초)를 넘으면 벽시계 결과다.
#[test]
fn wall_clock_backstop_is_labelled_apart() {
    let home = Home::new("wall", &[]);
    let repo = home.repo("repo");
    home.harness("codex", "cat > /dev/null\nprintf '%s\\n' '{\"type\":\"thread.started\",\"thread_id\":\"t\"}'\nexec sleep 30", "echo {\"type\":\"x\"}\nping -n 30 127.0.0.1 >nul");
    let out = home.dir.join("raw");
    let attempt = home.attempt(&spec("codex", "developer", &repo, &out, 2)).unwrap();
    let result = &attempt.result;
    assert!(result.timed_out && !result.idle_killed, "{result:?}");
    assert!(result.stderr.starts_with("[codex 벽시계 백스톱 2s 초과 · 중단 시 실측 침묵 "), "{}", result.stderr);
}

/// 하네스는 끝났지만 손자가 출력을 쥐고 있으면 무진행 판정으로 끊고, 손자도 남지 않는다.
#[cfg(unix)]
#[test]
fn grandchild_holding_the_output_is_cut_and_removed() {
    let home = Home::new("grandchild", &[]);
    home.write_conf(&format!("harness.claude.idle_timeout = {IDLE_SECONDS}\n"));
    let pids = home.dir.join("pids");
    let ready = home.ready_clock();
    home.harness(
        "claude",
        &format!("{SLOW_START_UNIX}\nsleep 30 &\necho $! >> '{}'\nprintf '%s\\n' '{CLAUDE_WIRE}'\n{}\nexit 0", pids.display(), ready.mark_unix()),
        "",
    );
    let cwd = home.dir.join("cwd");
    std::fs::create_dir(&cwd).unwrap();
    let out = home.dir.join("raw");
    let attempt = home.timed_attempt(&spec("claude", "developer", &cwd, &out, 600), &ready).unwrap();
    let mut leftovers = Leftovers::default();
    let grandchildren = leftovers.read_all(&pids);
    assert_eq!(grandchildren.len(), 1);
    assert!(attempt.result.timed_out, "{:?}", attempt.result);
    assert_eq!(attempt.session_id.as_deref(), Some("s1"));
    assert!(wait_dead(grandchildren[0]), "손자가 남았다");
}

/// opencode 첫 이벤트 창(1초)·재시도 1 — 두 번 띄우고 멈춤 결과다. 띄운 하네스가 남지 않는다. 표지 시계는 띄울 때마다 다시 멈춰 두
/// 시도 모두 pid 를 적은 뒤에 첫 이벤트 창이 시작된다.
#[cfg(unix)]
#[test]
fn opencode_first_event_stall_retries_then_fails() {
    let home = Home::new("stall", &[("PM_OC_FIRST_EVENT_TIMEOUT", "1"), ("PM_OC_STALL_RETRIES", "1")]);
    let pids = home.dir.join("pids");
    let ready = home.ready_clock();
    home.harness("opencode", &format!("{SLOW_START_UNIX}\necho $$ >> '{}'\n{}\nexec sleep 30", pids.display(), ready.mark_unix()), "");
    let cwd = home.dir.join("cwd");
    std::fs::create_dir(&cwd).unwrap();
    let out = home.dir.join("raw");
    let attempt = home.timed_attempt(&spec("opencode", "developer", &cwd, &out, 600), &ready).unwrap();
    let mut leftovers = Leftovers::default();
    let spawned = leftovers.read_all(&pids);
    assert_eq!(spawned.len(), 2);
    assert!(attempt.result.stalled, "{:?}", attempt.result);
    for pid in spawned {
        assert!(wait_dead(pid));
    }
    assert!(!cwd.join(".project_manager").exists());
}

/// 실행 파일이 없으면 rc 127 기동 실패 결과이고, 읽기 역할 격리 폴더도 남지 않는다.
#[test]
fn missing_executable_is_a_launch_failure_and_cleans_up() {
    let home = Home::new("missing", &[]);
    let cwd = home.dir.join("cwd");
    std::fs::create_dir(&cwd).unwrap();
    let out = home.dir.join("raw");
    let attempt = home.attempt(&spec("claude", "code-reviewer", &cwd, &out, 60)).unwrap();
    assert_eq!((attempt.result.returncode, attempt.result.launch_failed), (127, true));
    assert!(attempt.result.stderr.starts_with("하네스 claude 실행 불가: "), "{}", attempt.result.stderr);
    assert_eq!(home.temp_leftovers(), Vec::<String>::new());
    assert_eq!(home.rows(&out)[0].get("rc").and_then(JValue::as_int), Some(127));
    assert!(!home.stderr().contains("정리 실패"));
}

/// 엔진 오류 꼴(시도 밖 실패) — 깨진 시간 설정은 띄우기 전에 엔진 오류이고 격리 폴더·기록 행·raw 파일을 남기지 않는다.
#[test]
fn broken_timeout_setting_is_an_engine_error_without_residue() {
    let home = Home::new("broken", &[]);
    home.write_conf("harness.claude.idle_timeout = soon\n");
    home.reporting_harness("claude", CLAUDE_WIRE);
    let cwd = home.dir.join("cwd");
    std::fs::create_dir(&cwd).unwrap();
    let out = home.dir.join("raw");
    match home.attempt(&spec("claude", "code-reviewer", &cwd, &out, 60)) {
        Err(AttemptError::Engine(error)) => {
            let _: &EngineError = &error;
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(home.report("claude", "cwd"), "");
    assert_eq!(home.temp_leftovers(), Vec::<String>::new());
    // 설정 오류는 raw 예약 앞에서 끝난다 — 기록 행도 raw 파일도 남지 않는다.
    assert!(!out.join("raw_outputs.json").exists());
    assert_eq!(std::fs::read_dir(&out).map(|entries| entries.count()).unwrap_or(0), 0);
    assert!(!home.root.join(".project_manager/.local/raw_outputs.json").exists());
}
