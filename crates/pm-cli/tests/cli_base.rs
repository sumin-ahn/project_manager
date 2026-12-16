//! `pm` 실행 파일의 바탕 — 홈 찾기 세 갈래, 인자 해석 종료 코드, 닫힌 표준 출력, 쓰기 실패.
//!
//! Python `tests/test_console_encoding.py` 의 `closed_reader_keeps_the_work_and_the_rc` 와
//! `pipe_output_drops_only_the_closed_pipe`(`/dev/full`) 를 실행 파일 수준으로 옮겼다.
//! 이 파일이 띄우는 `pm` 은 위로 찾기·못 찾음 시험만 `--home` 없이 돈다(시험 홈 안, 파일 시스템 뿌리).

use crate::common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static N: AtomicUsize = AtomicUsize::new(0);

const NOT_FOUND_TEXT: &str = "에서 위로 .project_manager/install.json 이 없다. --home 으로 지정하라";

/// `install.json` 을 둔 시험 홈(옛 배치 `wiki/tickets`) 과 티켓 하나.
struct TestHome(PathBuf);

impl TestHome {
    fn new(tag: &str) -> TestHome {
        let n = N.fetch_add(1, Ordering::SeqCst);
        let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("base-{tag}-{}-{n}", std::process::id()));
        if base.exists() {
            std::fs::remove_dir_all(&base).unwrap();
        }
        let pm_dir = base.join(".project_manager");
        for status in ["open", "claimed", "blocked", "done", "discarded"] {
            std::fs::create_dir_all(pm_dir.join("wiki/tickets").join(status)).unwrap();
        }
        std::fs::create_dir_all(pm_dir.join(".local")).unwrap();
        std::fs::write(pm_dir.join("install.json"), "{}\n").unwrap();
        std::fs::write(pm_dir.join("local.conf"), "identity.user=alice\n").unwrap();
        common::write_engine_pin(&base);
        std::fs::write(
            pm_dir.join("wiki/tickets/open/T-0001-first.md"),
            "---\nid: T-0001\ntitle: 첫 티켓 — 한글\nstatus: open\ntags: [a]\n---\n# 본문\n",
        )
        .unwrap();
        TestHome(plain_path(base.canonicalize().unwrap()))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

/// Windows `canonicalize` 의 `\\?\` 를 뗀다(실행 파일이 정리한 경로 표기와 맞춘다).
fn plain_path(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => path,
    }
}

fn file_system_root(path: &Path) -> PathBuf {
    path.ancestors().last().unwrap().to_path_buf()
}

fn pm_command(cwd: &Path, args: &[&str]) -> Command {
    // 작업 폴더가 파일 시스템 뿌리일 수 있어 격리 홈은 cargo 시험 임시 폴더 아래에 둔다(board 명령은 사용자 홈에 쓰지 않는다).
    let mut command = common::pm_command(Path::new(env!("CARGO_TARGET_TMPDIR")));
    command.args(args).current_dir(cwd);
    command.env_remove("PM_SESSION_NAME").env_remove("CLAUDE_SESSION_NAME");
    command.env("GIT_CONFIG_GLOBAL", Path::new(env!("CARGO_TARGET_TMPDIR")).join("no-gitconfig"));
    command.env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CEILING_DIRECTORIES", env!("CARGO_TARGET_TMPDIR"));
    command.stdin(Stdio::null());
    command
}

fn run(cwd: &Path, args: &[&str]) -> (i32, String, String) {
    let Output { status, stdout, stderr } = pm_command(cwd, args).output().unwrap();
    (status.code().unwrap(), String::from_utf8(stdout).unwrap(), String::from_utf8(stderr).unwrap())
}

fn with_home<'a>(home: &'a Path, args: &[&'a str]) -> Vec<&'a str> {
    let mut full = vec!["--home", home.to_str().unwrap()];
    full.extend(args);
    full
}

#[test]
fn given_home_and_upward_search_print_the_same_bytes() {
    let home = TestHome::new("same");
    let given = run(Path::new(env!("CARGO_TARGET_TMPDIR")), &with_home(home.path(), &["board", "list", "--all"]));
    assert_eq!(given.0, 0, "{}", given.2);
    assert!(given.1.contains("T-0001") && given.1.starts_with(&format!("대상 저장소: {}", home.path().display())));
    let deep = home.path().join(".project_manager/wiki/tickets/open");
    let searched = run(&deep, &["board", "list", "--all"]);
    assert_eq!(searched, given);
}

#[test]
fn given_home_without_pm_dir_is_rejected() {
    let home = TestHome::new("reject");
    let plain = home.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let (code, stdout, stderr) = run(home.path(), &["--home", "plain", "board", "list"]);
    assert_eq!((code, stdout.as_str()), (1, ""));
    assert_eq!(
        stderr,
        format!(
            "[중단] PM 홈이 아니다: {} 에 .project_manager 가 없다. --home 에는 PM 홈을 지정하라\n",
            plain.display()
        )
    );
}

#[test]
fn no_home_from_the_file_system_root_is_rejected_with_1() {
    let root = file_system_root(Path::new(env!("CARGO_TARGET_TMPDIR")));
    let (code, stdout, stderr) = run(&root, &["board", "list"]);
    assert_eq!((code, stdout.as_str()), (1, ""));
    assert_eq!(stderr, format!("[중단] PM 홈을 찾지 못했다: {} {NOT_FOUND_TEXT}\n", root.display()));
}

#[test]
fn parse_errors_are_2_before_home_lookup() {
    let root = file_system_root(Path::new(env!("CARGO_TARGET_TMPDIR")));
    for args in [
        &["board", "list", "--bogus"][..],
        &["board", "list", "--status", "nope"],
        &["board", "show"],
        &["board", "bogus"],
        &["board"],
        &["board", "list", "--home", "x"],
    ] {
        let (code, stdout, stderr) = run(&root, args);
        assert_eq!((code, stdout.as_str()), (2, ""), "{args:?}");
        assert!(stderr.starts_with("error:"), "{args:?} {stderr}");
        assert!(stderr.ends_with("For more information, try '--help'.\n"), "{args:?} {stderr}");
    }
}

#[test]
fn help_is_0_on_stdout() {
    let root = file_system_root(Path::new(env!("CARGO_TARGET_TMPDIR")));
    let (code, stdout, stderr) = run(&root, &["board", "list", "-h"]);
    assert_eq!((code, stderr.as_str()), (0, ""));
    assert!(stdout.contains("--status"), "{stdout}");
}

/// 읽는 쪽을 먼저 닫은 파이프를 표준 출력(과 `merged` 면 표준 오류)으로 주고 (종료 코드, 표준 오류).
fn run_with_closed_stdout(home: &Path, args: &[&str], merged: bool) -> (i32, String) {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let mut command = pm_command(home, &with_home(home, args));
    if merged {
        command.stderr(Stdio::from(writer.try_clone().unwrap()));
    } else {
        command.stderr(Stdio::piped());
    }
    command.stdout(Stdio::from(writer));
    let output = command.output().unwrap();
    (output.status.code().unwrap(), String::from_utf8(output.stderr).unwrap())
}

#[test]
fn closed_reader_keeps_the_work_and_the_rc() {
    let home = TestHome::new("closed");
    assert_eq!(run_with_closed_stdout(home.path(), &["board", "list", "--all", "--status", "all"], false), (0, String::new()));
    assert_eq!(
        run_with_closed_stdout(home.path(), &["board", "show", "T-9999"], false),
        (2, "ticket not found: T-9999\n".to_string())
    );
    assert_eq!(run_with_closed_stdout(home.path(), &["board", "list", "--all", "--status", "all"], true).0, 0);
    assert_eq!(run_with_closed_stdout(home.path(), &["board", "show", "T-9999"], true).0, 2);
    assert_eq!(run_with_closed_stdout(home.path(), &["board", "show", "T-0001"], true).0, 0);
}

#[cfg(target_os = "linux")]
#[test]
fn other_write_failure_is_an_engine_error_and_1() {
    let home = TestHome::new("full");
    let full = std::fs::OpenOptions::new().write(true).open("/dev/full").unwrap();
    let output = pm_command(home.path(), &with_home(home.path(), &["board", "list", "--all"]))
        .stdout(Stdio::from(full))
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.starts_with("[엔진 오류] 출력: 표준 출력에 쓰지 못했다:"), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
}
