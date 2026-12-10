//! Ctrl+C(SIGINT) 처리 시험 — 감시 중 SIGINT 가 오면 트리를 끊고 `KeyboardInterrupt` 로 끝나며, 감시가 끝나면 처리기를 되돌린다.
//!
//! 신호 처리기는 프로세스 전체 상태라 이 시험 프로세스 안에서 걸지 않는다. 자기 시험 실행 파일을 무시 표시된 도우미 시험 하나만
//! 돌도록 자식으로 띄우고(선례 `clock_process.rs`), 그 자식이 처리기를 건다. 가짜 하네스가 부모(도우미)에게 SIGINT 를 보낸다.
#![cfg(unix)]

use pm_infra::harness::watchdog::{run_with_first_event_watchdog, WatchdogFailure, WatchdogRun};
use pm_infra::process::{ExecSearch, InterruptGuard, RealLauncher, SpawnSpec, SystemClock, KILL_GRACE};
use std::ffi::OsString;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

const CHILD_FLAG: &str = "PM_HARNESS_INTERRUPT_CHILD";
const DIR_VARIABLE: &str = "PM_HARNESS_INTERRUPT_DIR";
const RESULT_MARK: &str = "PM_INTERRUPT_RESULT ";
const SIGINT: i32 = 2;

fn script(dir: &Path, name: &str, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.to_string_lossy().into_owned()
}

fn watch_once(dir: &Path, argv: &[String], guard: Option<&InterruptGuard>) -> Result<(), pm_infra::harness::watchdog::WatchdogError> {
    let env = vec![(OsString::from("PATH"), OsString::from("/usr/bin:/bin"))];
    let spec = SpawnSpec { argv: argv.to_vec(), cwd: Some(dir.to_path_buf()), env, stdin: None, grace: KILL_GRACE };
    let mut launcher = RealLauncher { spec, search: ExecSearch { path: None, pathext: None, base: dir }, clock: Arc::new(SystemClock) };
    let run = WatchdogRun { argv, first_event_timeout: None, overall_timeout: 30.0, retries: 0, idle_timeout: Some(20.0), poll_interval: 0.05 };
    run_with_first_event_watchdog(&run, &mut launcher, &SystemClock, &mut |_| {}, &mut || {}, guard).map(|_| ())
}

/// 도우미: 처리기를 걸고 감시한다. 가짜 하네스는 손자를 띄우고 부모(이 도우미)에게 SIGINT 를 보낸 뒤 잔다. 감시가 끝나면 결과를 찍고
/// 처리기를 되돌린 뒤 같은 하네스를 처리기 없이 다시 돌린다 — 되돌렸으면 두 번째 SIGINT 가 이 도우미를 끝낸다.
#[test]
#[ignore]
fn child_watch_with_interrupt() {
    let Some(dir) = std::env::var_os(DIR_VARIABLE).map(PathBuf::from) else { return };
    if std::env::var_os(CHILD_FLAG).is_none() {
        return;
    }
    let harness = script(&dir, "harness", "echo $$ >> pids\nsleep 30 &\necho $! >> pids\nprintf 'FIRST\\n'\nkill -INT $PPID\nexec sleep 30");
    let argv = vec![harness];
    let guard = InterruptGuard::install().unwrap();
    let error = watch_once(&dir, &argv, Some(&guard)).unwrap_err();
    let interrupted = matches!(error.failure, WatchdogFailure::Interrupted);
    println!("{RESULT_MARK}{} {} {}", error.type_name(), interrupted, error.child_existed);
    drop(guard);
    let _ = watch_once(&dir, &argv, None);
    println!("{RESULT_MARK}handler-not-restored");
}

fn alive(pid: u32) -> bool {
    let output = Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().unwrap();
    let stat = String::from_utf8_lossy(&output.stdout);
    !stat.trim().is_empty() && !stat.trim().starts_with('Z')
}

/// 감시 중 SIGINT → 트리 끊기와 `KeyboardInterrupt`, 감시 뒤 처리기 되돌림(PM 확인 3, D9).
#[test]
fn sigint_kills_tree_and_returns_interrupted() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("harness-interrupt-{}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    let started = Instant::now();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_watch_with_interrupt", "--ignored", "--nocapture", "--test-threads=1"])
        .env(CHILD_FLAG, "1")
        .env(DIR_VARIABLE, &dir)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let results: Vec<&str> = stdout.lines().filter_map(|line| line.split_once(RESULT_MARK).map(|(_, rest)| rest)).collect();
    // pids: 첫 감시의 하네스·손자, 두 번째 감시(처리기 없음)의 하네스·손자. 두 번째 것은 도우미가 SIGINT 로 죽어 남으므로 끊는다.
    let pids: Vec<u32> = std::fs::read_to_string(dir.join("pids")).unwrap().lines().map(|line| line.trim().parse().unwrap()).collect();
    let leftovers: Vec<u32> = pids.iter().copied().filter(|pid| alive(*pid)).collect();
    for pid in &leftovers {
        let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
    }
    assert_eq!(results, ["KeyboardInterrupt true true"], "{stdout}\n{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(output.status.signal(), Some(SIGINT), "처리기를 되돌리지 않았다: {:?}", output.status);
    assert_eq!(pids.len(), 4, "{pids:?}");
    assert!(!leftovers.contains(&pids[0]) && !leftovers.contains(&pids[1]), "첫 감시의 트리가 남았다: {leftovers:?}");
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
}
