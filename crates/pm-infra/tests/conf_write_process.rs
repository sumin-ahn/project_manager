//! 설정 잠금·보드 잠금과 다른 프로세스 (다시 띄우기 시험, `fs_process.rs` 와 같은 꼴).
//!
//! 부모 시험이 자기 시험 실행 파일을 무시 표시된 도우미 시험 하나만 돌도록 띄워 다른 프로세스 역할을 시킨다. 홈 뿌리는 환경
//! 변수 `PM_CONF_WRITE_HOME` 으로 넘기고, 도우미는 표지 글을 찍은 뒤 표준 입력 한 줄을 기다린다.

use pm_core::home::Home;
use pm_infra::areas_store::{areas_append, areas_set_cell, NewAreaRow};
use pm_infra::conf_store::write_init_local_conf;
use pm_infra::fs::{board_lock, local_conf_write_lock};
use pm_infra::paths::{areas_file, home_at};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const HOME_VARIABLE: &str = "PM_CONF_WRITE_HOME";
const NAME_VARIABLE: &str = "PM_CONF_WRITE_NAME";
const HELD_MARK: &str = "PM_CONF_WRITE_HELD";
const READY_MARK: &str = "PM_CONF_WRITE_READY";
const OPENED_MARK: &str = "PM_CONF_WRITE_OPENED";
const SEEN_MARK: &str = "PM_CONF_WRITE_SEEN ";
/// 잠금을 쥔 도우미가 놓기 전에 local.conf 끝에 더하는 줄.
const LATE_LINE: &str = "identity.user=late\n";
/// 동시에 행을 더하는 도우미 수.
const APPENDERS: usize = 4;
/// 다른 프로세스가 잡은 동안 부모가 끝나지 않았음을 보는 시간.
const STILL_WAITING: Duration = Duration::from_millis(300);
const FINISH_LIMIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(50);

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// 시험 작업 폴더 — 시험이 끝나면(실패로 끝나도) 지운다. 정상 끝에서 지우기 실패는 시험 실패다. 실패로 풀리는 중에는 두 번째
/// panic 이 프로세스를 멈추므로 지우기 결과를 보지 않는다.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let removed = std::fs::remove_dir_all(&self.0);
        if !std::thread::panicking() {
            removed.unwrap();
        }
    }
}

/// 보드 폴더가 있는 시험 홈(`<작업>/home`).
fn work_home(tag: &str) -> (Scratch, Home) {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("conf-write-{tag}-{}-{n}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    let root = dir.join("home");
    std::fs::create_dir_all(root.join(".project_manager/board/tickets")).unwrap();
    let home = home_at(&root, None, None).unwrap();
    (Scratch(dir), home)
}

fn helper_home() -> Option<Home> {
    let root = std::env::var_os(HOME_VARIABLE)?;
    Some(home_at(Path::new(&root), None, None).unwrap())
}

/// 도우미 시험 하나만 도는 자식 프로세스.
fn spawn_helper(helper: &str, home: &Home, name: &str) -> (Child, BufReader<ChildStdout>) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", &format!("conf_write_process::{helper}"), "--nocapture", "--test-threads", "1"])
        .env(HOME_VARIABLE, &home.root)
        .env(NAME_VARIABLE, name)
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

/// 도우미: 설정 잠금을 잡고 표지 글을 찍은 뒤 표준 입력 한 줄을 받으면 local.conf 끝에 한 줄을 더하고 놓는다.
#[test]
#[ignore]
fn child_hold_conf_lock_then_append() {
    let Some(home) = helper_home() else { return };
    local_conf_write_lock(&home.local_conf, || {
        println!("{HELD_MARK}");
        read_stdin_line();
        let mut file = std::fs::OpenOptions::new().append(true).open(&home.local_conf).unwrap();
        file.write_all(LATE_LINE.as_bytes()).unwrap();
        Ok(())
    })
    .unwrap();
}

/// 도우미: 설정 잠금을 잡고 표지 글을 찍은 뒤 표준 입력 한 줄을 받으면 놓는다.
#[test]
#[ignore]
fn child_hold_conf_lock() {
    let Some(home) = helper_home() else { return };
    local_conf_write_lock(&home.local_conf, || {
        println!("{HELD_MARK}");
        read_stdin_line();
        Ok(())
    })
    .unwrap();
}

/// 도우미: 보드 잠금을 잡고 표지 글을 찍은 뒤 표준 입력 한 줄을 받으면 놓는다.
#[test]
#[ignore]
fn child_hold_board_lock() {
    let Some(home) = helper_home() else { return };
    board_lock(&home, || {
        println!("{HELD_MARK}");
        read_stdin_line();
        Ok(())
    })
    .unwrap();
}

/// 도우미: 준비 표지를 찍고 표준 입력 한 줄을 받으면 자기 이름의 행을 더한다.
#[test]
#[ignore]
fn child_append_row() {
    let Some(home) = helper_home() else { return };
    let name = std::env::var(NAME_VARIABLE).unwrap();
    println!("{READY_MARK}");
    read_stdin_line();
    areas_append(&home, &NewAreaRow { repo: &name, prefix: &name, git: "", owner: "w", base: "", protected: "", area_owner: "" })
        .unwrap();
}

/// 도우미: local.conf 를 열어 3바이트를 읽고 표지 글을 찍은 뒤, 표준 입력 한 줄을 받으면 나머지를 읽어 찍는다.
#[test]
#[ignore]
fn child_hold_conf_reader() {
    let Some(home) = helper_home() else { return };
    let mut reader = std::fs::File::open(&home.local_conf).unwrap();
    let mut head = [0u8; 3];
    reader.read_exact(&mut head).unwrap();
    println!("{OPENED_MARK}");
    read_stdin_line();
    let mut rest = Vec::new();
    reader.read_to_end(&mut rest).unwrap();
    println!("{SEEN_MARK}{}", String::from_utf8([head.as_slice(), rest.as_slice()].concat()).unwrap().replace('\n', "\\n"));
}

/// 다른 프로세스가 설정 잠금을 쥔 동안 init 쓰기는 끝나지 않고, 놓은 뒤에 끝난다(test_local_conf_writer_serialization 옮김:
/// 최초 생성도 같은 잠금 안이다).
#[test]
fn init_write_waits_for_the_conf_lock() {
    let (_scratch, home) = work_home("wait");
    let (mut child, mut stdout) = spawn_helper("child_hold_conf_lock", &home, "");
    wait_mark(&mut stdout, HELD_MARK);
    let writer_home = home.clone();
    let writer = std::thread::spawn(move || write_init_local_conf(&writer_home));
    std::thread::sleep(STILL_WAITING);
    assert!(!writer.is_finished(), "다른 프로세스가 설정 잠금을 쥔 동안 기다려야 한다");
    assert!(!home.local_conf.exists(), "잠금을 기다리는 동안 쓰지 않는다");
    tell_child(&mut child);
    assert!(wait_finished(&writer), "놓은 뒤에는 쓴다");
    writer.join().unwrap().unwrap();
    assert!(child.wait().unwrap().success());
    let text = std::fs::read_to_string(&home.local_conf).unwrap();
    assert!(text.contains("ctx.compact_at_pct=90\n"), "{text}");
}

/// 잠금을 쥔 다른 프로세스가 놓기 전에 더한 줄이 기다리던 init 병합 결과에 남는다 — 병합은 잠금 안에서 읽는다
/// (test_local_conf_writer_serialization 옮김).
#[test]
fn init_merge_reads_the_conf_inside_the_lock() {
    let (_scratch, home) = work_home("merge");
    std::fs::write(&home.local_conf, "project.name=pm\n").unwrap();
    let (mut child, mut stdout) = spawn_helper("child_hold_conf_lock_then_append", &home, "");
    wait_mark(&mut stdout, HELD_MARK);
    let writer_home = home.clone();
    let writer = std::thread::spawn(move || write_init_local_conf(&writer_home));
    std::thread::sleep(STILL_WAITING);
    assert!(!writer.is_finished());
    tell_child(&mut child);
    assert!(child.wait().unwrap().success());
    assert!(wait_finished(&writer));
    writer.join().unwrap().unwrap();
    assert_eq!(
        std::fs::read_to_string(&home.local_conf).unwrap(),
        format!("project.name=pm\n{LATE_LINE}ctx.checkpoint_at_pct=70\nctx.precompact_at_pct=80\nctx.compact_at_pct=90\n")
    );
}

/// 다른 프로세스가 보드 잠금을 쥔 동안 칸 고치기는 끝나지 않는다(test_board_per_repo 옮김: 쓰기는 보드 잠금 안이다).
#[test]
fn set_cell_waits_for_the_board_lock() {
    let (_scratch, home) = work_home("cell");
    areas_append(&home, &NewAreaRow { repo: "service-a", prefix: "", git: "", owner: "me", base: "", protected: "", area_owner: "" })
        .unwrap();
    let before = std::fs::read_to_string(areas_file(&home).unwrap()).unwrap();
    let (mut child, mut stdout) = spawn_helper("child_hold_board_lock", &home, "");
    wait_mark(&mut stdout, HELD_MARK);
    let writer_home = home.clone();
    let writer = std::thread::spawn(move || areas_set_cell(&writer_home, "service-a", "protected", "release"));
    std::thread::sleep(STILL_WAITING);
    assert!(!writer.is_finished(), "다른 프로세스가 보드 잠금을 쥔 동안 기다려야 한다");
    assert_eq!(std::fs::read_to_string(areas_file(&home).unwrap()).unwrap(), before);
    tell_child(&mut child);
    assert!(child.wait().unwrap().success());
    assert!(wait_finished(&writer));
    assert_eq!(writer.join().unwrap().unwrap(), Ok((String::new(), "release".to_string())));
}

/// 프로세스 넷이 없는 areas.md 에 동시에 행을 더해도 머리는 한 번, 행은 넷 모두 남는다(test_board_concurrency 옮김).
#[test]
fn concurrent_appends_keep_one_header_and_every_row() {
    let (_scratch, home) = work_home("append");
    let mut children: Vec<(Child, BufReader<ChildStdout>)> =
        (0..APPENDERS).map(|n| spawn_helper("child_append_row", &home, &format!("p{n}"))).collect();
    for (_, stdout) in children.iter_mut() {
        wait_mark(stdout, READY_MARK);
    }
    for (child, _) in children.iter_mut() {
        tell_child(child);
    }
    for (mut child, _) in children {
        assert!(child.wait().unwrap().success());
    }
    let text = std::fs::read_to_string(areas_file(&home).unwrap()).unwrap();
    assert_eq!(text.matches("# Area Registry\n").count(), 1, "{text}");
    for n in 0..APPENDERS {
        assert_eq!(text.matches(&format!("| p{n} | p{n} |  |  | w |  |  |  |\n")).count(), 1, "{text}");
    }
    assert_eq!(text.lines().filter(|line| line.starts_with("| p")).count(), APPENDERS);
}

/// 다른 프로세스가 읽는 중에 init 쓰기가 원자 교체하면 그 프로세스는 옛 내용을 끝까지 읽는다(잘린 파일이 보이지 않는다).
#[test]
fn reader_never_sees_a_truncated_conf() {
    let (_scratch, home) = work_home("reader");
    let old = "identity.user=a\nproject.name=x\n";
    std::fs::write(&home.local_conf, old).unwrap();
    let (mut child, mut stdout) = spawn_helper("child_hold_conf_reader", &home, "");
    wait_mark(&mut stdout, OPENED_MARK);
    write_init_local_conf(&home).unwrap();
    assert!(std::fs::read_to_string(&home.local_conf).unwrap().ends_with("ctx.compact_at_pct=90\n"));
    tell_child(&mut child);
    assert_eq!(wait_mark(&mut stdout, SEEN_MARK), old.replace('\n', "\\n"));
    assert!(child.wait().unwrap().success());
}
