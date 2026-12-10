//! 두 프로세스가 같은 티켓을 동시에 잡는 시험 (Python `test_board_concurrency.py` 의 `concurrent_claim_only_one_wins`,
//! `two_clones_claim_race_arbitrated_by_remote_push`).
//!
//! 부모 시험이 자기 시험 실행 파일을 무시 표시된 도우미 `child_claim` 하나만 돌도록 두 번 띄운다. 홈·티켓은 환경 변수로 넘기고,
//! 도우미는 준비 표지를 찍은 뒤 표준 입력 한 줄을 기다렸다가 claim 조립(예제 `board_sync_drive` 의 `claim`, "동작 규칙" 1)을
//! 돌리고 시작·끝 시각과 결과 표지를 찍는다. 부모는 두 도우미가 준비된 뒤 잇달아 `go` 를 쓰고, 두 시작 시각이 어느 끝 시각보다도
//! 앞인지(겹쳐 돌았는지) 본다. git 은 작업 폴더 안 설정만 읽는다(사용자 전역 설정을 읽지 않는다).

#[allow(dead_code)]
#[path = "../examples/board_sync_drive.rs"]
mod drive;

use pm_infra::env::Env;
use pm_infra::git::RealGit;
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::home_at;
use std::cell::RefCell;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const HOME_VARIABLE: &str = "PM_CLAIM_TEST_HOME";
const READY_MARK: &str = "PM_CLAIM_READY";
const START_MARK: &str = "PM_CLAIM_START ";
const RESULT_MARK: &str = "PM_CLAIM_RESULT ";
const END_MARK: &str = "PM_CLAIM_END ";
const TICKET: &str = "T-0001";
const CLAIMED_AT: &str = "2026-12-10T00:00:00+00:00";
/// 도우미 하나의 시간 상한.
const CHILD_LIMIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(20);
const TICKET_TEXT: &str = "---\nid: T-0001\ntitle: 잡을 티켓\nstatus: open\nclaimed_by: null\nclaimed_at: null\n---\n본문\n";

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn work_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("claim-process-{tag}-{}-{n}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 작업 폴더 안 git 설정(이름·기본 브랜치·줄 끝 그대로)과 git 탐색 경계.
fn git_variables(dir: &Path) -> Vec<(String, String)> {
    let config = dir.join("gitconfig");
    std::fs::write(&config, "[user]\n\tname = t\n\temail = t@t\n[init]\n\tdefaultBranch = main\n[core]\n\tautocrlf = false\n")
        .unwrap();
    vec![
        ("GIT_CONFIG_GLOBAL".into(), config.to_string_lossy().into_owned()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_CEILING_DIRECTORIES".into(), dir.to_string_lossy().into_owned()),
    ]
}

fn git(vars: &[(String, String)], cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .envs(vars.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

/// bare 원격과 티켓 하나를 담은 처음 커밋.
fn remote(dir: &Path, vars: &[(String, String)]) -> PathBuf {
    let bare = dir.join("remote.git");
    git(vars, dir, &["init", "-q", "--bare", "-b", "main", &bare.to_string_lossy()]);
    let seed = dir.join("seed");
    git(vars, dir, &["clone", "-q", &bare.to_string_lossy(), &seed.to_string_lossy()]);
    std::fs::create_dir_all(seed.join("tickets/open")).unwrap();
    std::fs::write(seed.join("tickets/open/T-0001-a.md"), TICKET_TEXT).unwrap();
    std::fs::write(seed.join("areas.md"), "| prefix | 영역 |\n").unwrap();
    std::fs::write(seed.join(".gitattributes"), pm_core::board_git_rules::gitattributes_block()).unwrap();
    std::fs::write(seed.join(".gitignore"), pm_core::board_git_rules::GITIGNORE_BLOCK).unwrap();
    git(vars, &seed, &["add", "-A"]);
    git(vars, &seed, &["commit", "-q", "-m", "init"]);
    git(vars, &seed, &["push", "-q", "origin", "main"]);
    bare
}

/// 원격을 clone 한 홈(`<home>/.project_manager/board`).
fn clone_home(dir: &Path, vars: &[(String, String)], bare: &Path, name: &str) -> PathBuf {
    let home = dir.join(name);
    std::fs::create_dir_all(home.join(".project_manager")).unwrap();
    let board = home.join(".project_manager/board");
    git(vars, dir, &["clone", "-q", &bare.to_string_lossy(), &board.to_string_lossy()]);
    home
}

fn board(home: &Path) -> PathBuf {
    home.join(".project_manager/board")
}

fn now_millis() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis()
}

#[derive(Clone, Default)]
struct Memory(Rc<RefCell<Vec<u8>>>);

impl Write for Memory {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// 도우미: 준비 표지 → 표준 입력 한 줄 → claim 조립 → 시작·결과·끝 표지.
#[test]
#[ignore]
fn child_claim() {
    let Some(root) = std::env::var_os(HOME_VARIABLE) else { return };
    let env = Env::capture();
    let git = RealGit::new(&env).unwrap();
    let home = home_at(Path::new(&root), None, None).unwrap();
    let claimed_by = format!("me/{}", std::process::id());
    let (stdout, stderr) = (Memory::default(), Memory::default());
    let sink = |memory: &Memory| Sink { writer: Box::new(memory.clone()), terminal: true, encoding: Encoding::Utf8 };
    let out = Out::new(sink(&stdout), sink(&stderr));
    println!("{READY_MARK}");
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).unwrap();
    println!("{START_MARK}{}", now_millis());
    let code = drive::claim(&git, &home, &env, &out, TICKET, &claimed_by, CLAIMED_AT).unwrap_or_else(|e| panic!("{e:?}"));
    let end = now_millis();
    let err = String::from_utf8(stderr.0.borrow().clone()).unwrap();
    let result = match code {
        0 => "claimed".to_string(),
        _ if err.contains("claim race lost on") && err.contains("롤백됨") => "race-lost:push".to_string(),
        _ if err.contains("claim race lost on") => "race-lost:prefetch".to_string(),
        _ if err.contains("cannot claim T-0001: currently in ") => {
            format!("rejected:{}", err.split("currently in ").nth(1).unwrap().trim().trim_end_matches('/'))
        }
        _ => format!("blocked:{}", err.lines().next().unwrap_or_default()),
    };
    println!("{RESULT_MARK}{result}");
    println!("{END_MARK}{end}");
}

struct Helper {
    child: Child,
    stdout: BufReader<ChildStdout>,
}

fn spawn(home: &Path, vars: &[(String, String)]) -> Helper {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "child_claim", "--nocapture", "--test-threads", "1"])
        .env(HOME_VARIABLE, home)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .envs(vars.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    Helper { child, stdout }
}

/// 표지 글이 든 줄까지 읽고 그 줄의 표지 뒤 글을 돌려준다(libtest 가 같은 줄 앞에 글을 붙일 수 있다).
fn wait_mark(helper: &mut Helper, mark: &str) -> String {
    let mut line = String::new();
    loop {
        line.clear();
        assert!(helper.stdout.read_line(&mut line).unwrap() > 0, "도우미가 표지 {mark} 전에 끝났다");
        if let Some(index) = line.find(mark) {
            return line[index + mark.len()..].trim_end().to_string();
        }
    }
}

struct Outcome {
    result: String,
    start: u128,
    end: u128,
}

/// 두 도우미를 준비시킨 뒤 잇달아 `go` 를 쓰고 결과를 모은다. 두 시작이 어느 끝보다도 앞이어야 한다(겹쳐 돌았다).
fn race(homes: [&Path; 2], vars: &[(String, String)]) -> [Outcome; 2] {
    let mut helpers = homes.map(|home| spawn(home, vars));
    for helper in helpers.iter_mut() {
        wait_mark(helper, READY_MARK);
    }
    for helper in helpers.iter_mut() {
        let stdin = helper.child.stdin.as_mut().unwrap();
        stdin.write_all(b"go\n").unwrap();
        stdin.flush().unwrap();
    }
    let outcomes = helpers.map(|mut helper| {
        let start = wait_mark(&mut helper, START_MARK).parse().unwrap();
        let result = wait_mark(&mut helper, RESULT_MARK);
        let end = wait_mark(&mut helper, END_MARK).parse().unwrap();
        let started = Instant::now();
        loop {
            if let Some(status) = helper.child.try_wait().unwrap() {
                assert!(status.success(), "도우미 실패");
                break;
            }
            assert!(started.elapsed() < CHILD_LIMIT, "도우미가 시간 안에 끝나지 않았다");
            std::thread::sleep(POLL);
        }
        Outcome { result, start, end }
    });
    let latest_start = outcomes[0].start.max(outcomes[1].start);
    let earliest_end = outcomes[0].end.min(outcomes[1].end);
    assert!(latest_start < earliest_end, "겹쳐 돌지 않았다: 시작 {latest_start}, 끝 {earliest_end}");
    eprintln!(
        "겹침 근거: 시작 {} / {}, 끝 {} / {} ({})",
        outcomes[0].start, outcomes[1].start, outcomes[0].end, outcomes[1].end,
        outcomes.iter().map(|o| o.result.as_str()).collect::<Vec<_>>().join(", ")
    );
    outcomes
}

fn claimed_files(dir: &Path, vars: &[(String, String)], bare: &Path) -> (usize, usize) {
    let check = dir.join("check");
    git(vars, dir, &["clone", "-q", &bare.to_string_lossy(), &check.to_string_lossy()]);
    let listing = git(vars, &check, &["ls-tree", "-r", "--name-only", "HEAD", "--", "tickets/"]);
    let count = |status: &str| listing.lines().filter(|l| l.starts_with(&format!("tickets/{status}/T-0001"))).count();
    (count("claimed"), count("open"))
}

#[test]
fn two_clones_claim_race_arbitrated_by_remote_push() {
    let dir = work_dir("clones");
    let vars = git_variables(&dir);
    let bare = remote(&dir, &vars);
    let (first, second) = (clone_home(&dir, &vars, &bare, "a"), clone_home(&dir, &vars, &bare, "b"));
    let outcomes = race([&first, &second], &vars);
    let winners: Vec<usize> = (0..2).filter(|&i| outcomes[i].result == "claimed").collect();
    assert_eq!(winners.len(), 1, "승자는 정확히 하나: {:?}", outcomes.iter().map(|o| &o.result).collect::<Vec<_>>());
    let loser = 1 - winners[0];
    let loser_home = [&first, &second][loser];
    assert!(outcomes[loser].result.starts_with("race-lost"), "{}", outcomes[loser].result);
    assert_eq!(git(&vars, &board(loser_home), &["status", "--porcelain"]), "", "패자 board 는 깨끗해야 한다");
    let remote_head = git(&vars, &bare, &["rev-parse", "refs/heads/main"]);
    let loser_head = git(&vars, &board(loser_home), &["rev-parse", "HEAD"]);
    if outcomes[loser].result == "race-lost:push" {
        assert_eq!(loser_head, remote_head, "되돌린 뒤 원격(승자)을 받아 와야 한다");
    }
    assert_eq!(claimed_files(&dir, &vars, &bare), (1, 0));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn concurrent_claim_only_one_wins() {
    let dir = work_dir("same");
    let vars = git_variables(&dir);
    let bare = remote(&dir, &vars);
    let home = clone_home(&dir, &vars, &bare, "a");
    let outcomes = race([&home, &home], &vars);
    let mut results: Vec<&str> = outcomes.iter().map(|o| o.result.as_str()).collect();
    results.sort();
    // 늦은 쪽은 board git 잠금을 기다린 뒤 미리 받기에서 원격의 claim 을 보고 막힌다(원격이 있는 홈이라 티켓 상태 확인보다
    // 앞선다). 원격 받기를 건너뛰는 경로가 생기면 티켓 상태 확인에서 막힌다 — 어느 쪽이든 로컬 변경 0 이다.
    assert!(results == ["claimed", "race-lost:prefetch"] || results == ["claimed", "rejected:claimed"], "{results:?}");
    assert_eq!(git(&vars, &board(&home), &["status", "--porcelain"]), "");
    assert_eq!(claimed_files(&dir, &vars, &bare), (1, 0));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn no_remote_home_two_processes_commit_locally_once() {
    let dir = work_dir("noremote");
    let vars = git_variables(&dir);
    let bare = remote(&dir, &vars);
    let home = clone_home(&dir, &vars, &bare, "a");
    git(&vars, &board(&home), &["remote", "remove", "origin"]);
    let before: usize = git(&vars, &board(&home), &["rev-list", "--count", "HEAD"]).trim().parse().unwrap();
    let outcomes = race([&home, &home], &vars);
    let mut results: Vec<&str> = outcomes.iter().map(|o| o.result.as_str()).collect();
    results.sort();
    assert_eq!(results, ["claimed", "rejected:claimed"]);
    let after: usize = git(&vars, &board(&home), &["rev-list", "--count", "HEAD"]).trim().parse().unwrap();
    assert_eq!(after, before + 1, "로컬 커밋이 정확히 하나 늘어야 한다");
    assert_eq!(git(&vars, &board(&home), &["status", "--porcelain"]), "");
    std::fs::remove_dir_all(&dir).unwrap();
}
