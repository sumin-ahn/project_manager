//! 검증 명령 실제 자식 (설계 11.3절 `tests/verify_process.rs`, Python `test_verification.py::test_run_returns_the_exit_code` 와
//! `test_board_regression.py` 의 되비추기 시험).
//!
//! 자식은 임시 폴더의 셸 명령이다(Unix `/bin/sh`, Windows `cmd.exe`). 물려받은 표준 출력을 더럽히지 않게 출력은 파일로 돌리거나
//! 되비추기(`run_tee`)로 받는다. 손자를 남기는 시험은 pid 를 파일로 받아 스스로 끝낸다.

use pm_infra::clock::{Clock, UtcInstant};
use pm_infra::ctx::Ctx;
use pm_infra::env::Env;
use pm_infra::git::RealGit;
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::home_at;
use pm_infra::shell_run::run_tee;
use pm_infra::verification::run;
use std::cell::RefCell;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> UtcInstant {
        UtcInstant { secs: 1_765_000_000, micros: 0 }
    }

    fn local_offset(&self, _at: UtcInstant) -> Result<i32, pm_core::exit::EngineError> {
        Ok(0)
    }
}

#[derive(Clone, Default)]
struct Shared(Rc<RefCell<Vec<u8>>>);

impl std::io::Write for Shared {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Shared {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.borrow()).into_owned()
    }
}

/// 임시 홈 — `work/app_1` 이 대상 트리다. 버려질 때 지운다.
struct Fixture {
    root: PathBuf,
    env: Env,
    stdout: Shared,
    stderr: Shared,
    out: Out,
}

impl Fixture {
    fn new(tag: &str) -> Fixture {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("verify-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".project_manager/.local")).unwrap();
        std::fs::create_dir_all(root.join("work/app_1")).unwrap();
        let mut pairs: Vec<(String, OsString)> = ["PATH", "PATHEXT", "SYSTEMROOT", "SystemRoot", "ComSpec", "TEMP", "TMP"]
            .iter()
            .filter_map(|name| std::env::var_os(name).map(|value| (name.to_string(), value)))
            .collect();
        pairs.push(("KEEP_ME".into(), "kept".into()));
        pairs.push(("PYTHONIOENCODING".into(), "latin-1".into()));
        let env = Env::from_pairs(pairs);
        let (stdout, stderr) = (Shared::default(), Shared::default());
        let sink = |writer: Shared| Sink { writer: Box::new(writer), terminal: false, encoding: Encoding::Utf8 };
        let out = Out::new(sink(stdout.clone()), sink(stderr.clone()));
        Fixture { root, env, stdout, stderr, out }
    }

    fn tree(&self) -> PathBuf {
        self.root.join("work/app_1")
    }

    fn with<T>(&self, body: impl FnOnce(&Ctx) -> T) -> T {
        let git = RealGit::new(&self.env).unwrap();
        let ctx = Ctx { home: home_at(&self.root, None, None).unwrap(), cwd: &self.root, env: &self.env, git: &git, out: &self.out, clock: &FixedClock };
        body(&ctx)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[cfg(unix)]
fn exit_command(code: i32) -> String {
    format!("echo ran > ran.txt; exit {code}")
}

#[cfg(windows)]
fn exit_command(code: i32) -> String {
    format!("echo ran> ran.txt & exit /b {code}")
}

/// rc 그대로 돌려주고 대상 트리에서 돈다(Python `test_run_returns_the_exit_code`).
#[test]
fn run_returns_the_exit_code() {
    for code in [0, 1, 3] {
        let fixture = Fixture::new("rc");
        let rc = fixture.with(|ctx| run(ctx, &fixture.tree(), &exit_command(code))).unwrap();
        assert_eq!(rc, i64::from(code));
        assert!(fixture.tree().join("ran.txt").is_file());
        assert!(!fixture.root.join("ran.txt").exists());
    }
}

/// 띄우기 전에 모아 둔 표준 출력을 비운다(안내 줄이 자식 출력보다 먼저).
#[test]
fn run_flushes_buffered_output_first() {
    let fixture = Fixture::new("flush");
    fixture.out.line("before");
    fixture.with(|ctx| run(ctx, &fixture.tree(), &exit_command(0))).unwrap();
    assert_eq!(fixture.stdout.text(), "before\n");
}

/// 자식 환경 — 엔진 환경 그대로에 `PYTHONUTF8=1`·`PYTHONIOENCODING=utf-8` 를 덮는다.
#[cfg(unix)]
#[test]
fn run_child_gets_the_two_encoding_keys() {
    let fixture = Fixture::new("env");
    let command = "printf '%s %s %s' \"$PYTHONUTF8\" \"$PYTHONIOENCODING\" \"$KEEP_ME\" > env.txt";
    assert_eq!(fixture.with(|ctx| run(ctx, &fixture.tree(), command)).unwrap(), 0);
    assert_eq!(std::fs::read_to_string(fixture.tree().join("env.txt")).unwrap(), "1 utf-8 kept");
}

/// 신호로 끝난 자식은 음수 신호 번호다(Python `returncode`).
#[cfg(unix)]
#[test]
fn run_reports_a_signal_as_negative() {
    let fixture = Fixture::new("signal");
    assert_eq!(fixture.with(|ctx| run(ctx, &fixture.tree(), "kill -TERM $$")).unwrap(), -15);
}

/// 없는 작업 폴더는 엔진 오류다.
#[test]
fn run_in_a_missing_folder_is_an_engine_error() {
    let fixture = Fixture::new("missing");
    let missing = fixture.root.join("gone");
    assert!(fixture.with(|ctx| run(ctx, &missing, &exit_command(0))).is_err());
}

/// 손자는 기다리지 않는다(자식이 끝나면 돌아온다). 시험이 손자를 pid 로 끝낸다.
#[cfg(unix)]
#[test]
fn run_does_not_wait_for_a_grandchild() {
    let fixture = Fixture::new("grandchild");
    let started = std::time::Instant::now();
    let rc = fixture.with(|ctx| run(ctx, &fixture.tree(), "sleep 30 >/dev/null 2>&1 & echo $! > pid")).unwrap();
    assert_eq!(rc, 0);
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
    let pid = std::fs::read_to_string(fixture.tree().join("pid")).unwrap().trim().to_string();
    std::process::Command::new("kill").arg(&pid).status().unwrap();
}

/// 되비추기 — 줄마다 표준 출력·오류로 따로 되비추고 모은 표준 출력을 돌려준다. 줄 끝 CRLF·CR 은 LF 로 바꾸고, 마지막 줄바꿈 없는
/// 줄도 남기며, UTF-8 아닌 바이트는 바꿔 쓴다(Python `TextIOWrapper(errors="replace")`).
#[cfg(unix)]
#[test]
fn tee_stream_echoes_each_line_and_returns_all() {
    let fixture = Fixture::new("tee");
    let command = "printf 'a\\r\\nb\\rc'; printf 'err\\n' >&2; printf '\\nbad:\\377\\n'";
    let result = fixture.with(|ctx| run_tee(ctx, &fixture.tree(), command, &[("PM_QA_PLATFORM", "arm")])).unwrap();
    assert_eq!(result.rc, 0);
    assert_eq!(result.stdout, "a\nb\nc\nbad:\u{fffd}\n");
    fixture.out.flush();
    assert_eq!(fixture.stdout.text(), result.stdout);
    assert_eq!(fixture.stderr.text(), "err\n");
}

/// 되비추기 자식도 더한 환경과 두 인코딩 키를 받고 rc 를 돌려준다.
#[cfg(unix)]
#[test]
fn tee_child_gets_the_added_environment() {
    let fixture = Fixture::new("tee-env");
    let command = "printf '%s %s' \"$PM_QA_PLATFORM\" \"$PYTHONUTF8\"; exit 4";
    let result = fixture.with(|ctx| run_tee(ctx, &fixture.tree(), command, &[("PM_QA_PLATFORM", "arm")])).unwrap();
    assert_eq!((result.rc, result.stdout.as_str()), (4, "arm 1"));
}

/// Windows — `cmd.exe /c` 로 띄우고 CRLF 출력을 LF 로 되비춘다.
#[cfg(windows)]
#[test]
fn tee_translates_windows_line_ends() {
    let fixture = Fixture::new("tee-win");
    let result = fixture.with(|ctx| run_tee(ctx, &fixture.tree(), "echo one& echo two", &[])).unwrap();
    assert_eq!((result.rc, result.stdout.as_str()), (0, "one\ntwo\n"));
    assert_eq!(fixture.stderr.text(), "");
}
