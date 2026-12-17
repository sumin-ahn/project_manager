//! 다른 프로세스와의 잠금·교체 (다시 띄우기 시험).
//!
//! 부모 시험이 자기 시험 실행 파일을 무시 표시된 도우미 시험 하나만 돌도록 띄워 다른 프로세스 역할을 시킨다.
//! 경로는 환경 변수 `PM_FS_TEST_PATH` 로 넘기고, 도우미는 표지 글을 찍은 뒤 표준 입력 한 줄을 기다린다.

use pm_infra::fs::{atomic_replace, exclusive_file_lock, DEFAULT_LOCK_MODE};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const PATH_VARIABLE: &str = "PM_FS_TEST_PATH";
const HELD_MARK: &str = "PM_FS_HELD";
const OPENED_MARK: &str = "PM_FS_OPENED";
const SEEN_MARK: &str = "PM_FS_SEEN ";
/// 다른 프로세스가 잡은 동안 부모가 끝나지 않았음을 보는 시간.
const STILL_WAITING: Duration = Duration::from_millis(300);
const FINISH_LIMIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(50);

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn work_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("fs-process-{tag}-{}-{n}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 도우미 시험 하나만 도는 자식 프로세스.
fn spawn_helper(helper: &str, path: &Path) -> (Child, BufReader<ChildStdout>) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", &format!("fs_process::{helper}"), "--nocapture", "--test-threads", "1"])
        .env(PATH_VARIABLE, path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    (child, stdout)
}

/// 표지 글이 든 줄까지 읽고 그 줄의 표지 뒤 글을 돌려준다. libtest 가 같은 줄 앞에 `test 이름 ... ` 을 붙일 수 있다.
fn wait_mark(stdout: &mut BufReader<ChildStdout>, mark: &str) -> String {
    let mut line = String::new();
    loop {
        line.clear();
        let read = stdout.read_line(&mut line).unwrap();
        assert!(read > 0, "자식이 표지 글 {mark} 전에 끝났다");
        if let Some(index) = line.find(mark) {
            return line[index + mark.len()..].trim_end().to_string();
        }
    }
}

fn tell_child(child: &mut Child) {
    let stdin = child.stdin.as_mut().unwrap();
    stdin.write_all(b"go\n").unwrap();
    stdin.flush().unwrap();
}

fn wait_finished<T>(handle: &std::thread::JoinHandle<T>) -> bool {
    let start = Instant::now();
    while start.elapsed() < FINISH_LIMIT {
        if handle.is_finished() {
            return true;
        }
        std::thread::sleep(POLL);
    }
    false
}

fn read_stdin_line() {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).unwrap();
}

/// 도우미: 잠금을 잡고 표지 글을 찍은 뒤 표준 입력 한 줄을 받으면 놓는다.
#[test]
#[ignore]
fn child_hold_lock() {
    let Some(path) = std::env::var_os(PATH_VARIABLE) else { return };
    exclusive_file_lock(Path::new(&path), DEFAULT_LOCK_MODE, || {
        println!("{HELD_MARK}");
        read_stdin_line();
        Ok(())
    })
    .unwrap();
}

/// 도우미: 파일을 열어 3바이트를 읽고 표지 글을 찍은 뒤, 표준 입력 한 줄을 받으면 나머지를 읽어 찍는다.
#[test]
#[ignore]
fn child_hold_reader() {
    let Some(path) = std::env::var_os(PATH_VARIABLE) else { return };
    let mut reader = std::fs::File::open(&path).unwrap();
    let mut head = [0u8; 3];
    reader.read_exact(&mut head).unwrap();
    println!("{OPENED_MARK}");
    read_stdin_line();
    let mut rest = Vec::new();
    reader.read_to_end(&mut rest).unwrap();
    println!("{SEEN_MARK}{}", String::from_utf8([head.as_slice(), rest.as_slice()].concat()).unwrap());
}

#[test]
fn other_process_lock_waits_until_release() {
    let dir = work_dir("wait");
    let lock = dir.join("board.lock");
    let (mut child, mut stdout) = spawn_helper("child_hold_lock", &lock);
    wait_mark(&mut stdout, HELD_MARK);
    let other = std::fs::OpenOptions::new().read(true).write(true).open(&lock).unwrap();
    assert!(matches!(other.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
    drop(other);
    let waiter_lock = lock.clone();
    let waiter = std::thread::spawn(move || exclusive_file_lock(&waiter_lock, DEFAULT_LOCK_MODE, || Ok("잡음")));
    std::thread::sleep(STILL_WAITING);
    assert!(!waiter.is_finished(), "다른 프로세스가 잡은 동안 기다려야 한다");
    tell_child(&mut child);
    assert!(child.wait().unwrap().success());
    assert!(wait_finished(&waiter), "놓은 뒤에는 잡아야 한다");
    assert_eq!(waiter.join().unwrap().unwrap(), "잡음");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn killed_holder_releases_lock() {
    let dir = work_dir("kill");
    let lock = dir.join("board.lock");
    let (mut child, mut stdout) = spawn_helper("child_hold_lock", &lock);
    wait_mark(&mut stdout, HELD_MARK);
    let waiter_lock = lock.clone();
    let waiter = std::thread::spawn(move || exclusive_file_lock(&waiter_lock, DEFAULT_LOCK_MODE, || Ok(())));
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(wait_finished(&waiter), "죽은 보유자의 잠금은 OS 가 푼다");
    waiter.join().unwrap().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn other_process_reader_keeps_old_view() {
    let dir = work_dir("reader");
    let target = dir.join("ticket.md");
    let source = dir.join("ticket.md.tmp");
    std::fs::write(&target, "OLD-CONTENT").unwrap();
    let (mut child, mut stdout) = spawn_helper("child_hold_reader", &target);
    wait_mark(&mut stdout, OPENED_MARK);
    std::fs::write(&source, "NEW-CONTENT").unwrap();
    atomic_replace(&source, &target).unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "NEW-CONTENT");
    tell_child(&mut child);
    assert_eq!(wait_mark(&mut stdout, SEEN_MARK), "OLD-CONTENT");
    assert!(child.wait().unwrap().success());
    std::fs::remove_dir_all(&dir).unwrap();
}
