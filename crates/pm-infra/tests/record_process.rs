//! 대여 기록 잠금과 다른 프로세스 (다시 띄우기 시험, `fs_process.rs` 와 같은 방법).
//!
//! 부모 시험이 자기 시험 실행 파일을 무시 표시된 도우미 시험 하나만 돌도록 띄워 다른 프로세스 역할을 시킨다. 홈 뿌리는 환경
//! 변수 `PM_RECORD_TEST_HOME`, 도우미가 더하는 슬롯 이름의 머리는 `PM_RECORD_TEST_TAG` 로 넘긴다.

use pm_core::exit::EngineError;
use pm_core::worktree_records::Lease;
use pm_infra::paths::home_at;
use pm_infra::pool_store::{list_leases, read_leases, with_lease_lock, write_leases};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const HOME_VARIABLE: &str = "PM_RECORD_TEST_HOME";
const TAG_VARIABLE: &str = "PM_RECORD_TEST_TAG";
const STARTED_MARK: &str = "PM_RECORD_STARTED";
const LISTED_MARK: &str = "PM_RECORD_LISTED ";
/// 도우미 하나가 대여 행을 더하는 횟수.
const WRITES_PER_CHILD: usize = 20;
/// 읽기와 쓰기 사이에 쉬는 시간(잠금이 없으면 다른 프로세스의 쓰기와 겹치게 한다).
const HOLD_BETWEEN_READ_AND_WRITE: Duration = Duration::from_millis(10);
/// 부모가 잡은 동안 자식이 끝나지 않았음을 보는 시간.
const STILL_WAITING: Duration = Duration::from_millis(300);

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn work_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("record-process-{tag}-{}-{n}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 도우미 시험 하나만 도는 자식 프로세스.
fn spawn_helper(helper: &str, home: &Path, tag: &str) -> (Child, BufReader<ChildStdout>) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", &format!("record_process::{helper}"), "--nocapture", "--test-threads", "1"])
        .env(HOME_VARIABLE, home)
        .env(TAG_VARIABLE, tag)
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

fn helper_home() -> Option<pm_core::home::Home> {
    let root = std::env::var_os(HOME_VARIABLE)?;
    Some(home_at(Path::new(&root), None, None).unwrap())
}

/// 도우미: 잠금 → 읽기 → 행 하나 더하기 → 쉼 → 쓰기 를 `WRITES_PER_CHILD` 번 한다.
#[test]
#[ignore]
fn child_append_leases() {
    let Some(home) = helper_home() else { return };
    let tag = std::env::var(TAG_VARIABLE).unwrap();
    for index in 0..WRITES_PER_CHILD {
        with_lease_lock(&home, || {
            let mut leases = read_leases(&home).map_err(EngineError::from)?;
            let row = format!(r#"{{"slot": "work/{tag}_{index}", "repo": "{tag}", "session": "s", "started": "t", "state": "leased"}}"#);
            leases.push(Lease::from_row(leases.len(), &pm_pycompat::pyjson::loads(&row).unwrap()).unwrap());
            std::thread::sleep(HOLD_BETWEEN_READ_AND_WRITE);
            Ok(write_leases(&home, &leases)?)
        })
        .unwrap();
    }
}

/// 도우미: 표지 글을 찍고 `list_leases`(잠금을 잡는 조회)를 부른 뒤 행 수를 찍는다.
#[test]
#[ignore]
fn child_list_leases() {
    let Some(home) = helper_home() else { return };
    println!("{STARTED_MARK}");
    let leases = list_leases(&home).unwrap();
    println!("{LISTED_MARK}{}", leases.len());
}

#[test]
fn two_processes_lose_no_lease_writes() {
    let root = work_dir("append");
    let children: Vec<(Child, BufReader<ChildStdout>)> =
        ["A", "B"].iter().map(|tag| spawn_helper("child_append_leases", &root, tag)).collect();
    for (mut child, mut stdout) in children {
        let mut shown = String::new();
        stdout.read_to_string(&mut shown).unwrap();
        assert!(child.wait().unwrap().success(), "{shown}");
    }
    let home = home_at(&root, None, None).unwrap();
    let slots: BTreeSet<String> = list_leases(&home).unwrap().into_iter().map(|lease| lease.slot).collect();
    let expected: BTreeSet<String> =
        ["A", "B"].iter().flat_map(|tag| (0..WRITES_PER_CHILD).map(move |index| format!("work/{tag}_{index}"))).collect();
    assert_eq!(slots.len(), 2 * WRITES_PER_CHILD, "잃은 쓰기: {:?}", expected.difference(&slots).collect::<Vec<_>>());
    assert_eq!(slots, expected);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn lease_query_waits_for_lock_holder() {
    let root = work_dir("wait");
    let home = home_at(&root, None, None).unwrap();
    std::fs::create_dir_all(&home.local_dir).unwrap();
    std::fs::write(home.local_dir.join("worktree-leases.json"), r#"{"leases": [{"slot": "work/A_1", "repo": "A"}]}"#).unwrap();
    let (mut child, mut stdout) = with_lease_lock(&home, || {
        let (mut child, mut stdout) = spawn_helper("child_list_leases", &root, "");
        wait_mark(&mut stdout, STARTED_MARK);
        std::thread::sleep(STILL_WAITING);
        assert!(child.try_wait().unwrap().is_none(), "부모가 잡은 동안 조회가 끝나면 안 된다");
        Ok((child, stdout))
    })
    .unwrap();
    assert_eq!(wait_mark(&mut stdout, LISTED_MARK), "1", "놓은 뒤에는 조회가 끝난다");
    assert!(child.wait().unwrap().success());
    std::fs::remove_dir_all(&root).unwrap();
}
