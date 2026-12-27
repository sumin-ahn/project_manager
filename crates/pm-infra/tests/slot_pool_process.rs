//! 슬롯 만들기·대여와 다른 프로세스 (설계 12.4절, R3-02 `record_process.rs` 와 같은 방법).
//!
//! 부모 시험이 자기 시험 실행 파일을 무시 표시된 도우미 시험 하나만 돌도록 띄워 다른 프로세스 역할을 시킨다. 홈 뿌리는 환경 변수
//! `PM_SLOT_TEST_HOME`, 도우미 몫(저장소 이름이나 task 이름)은 `PM_SLOT_TEST_TAG`, 함께 시작할 신호 파일은 `PM_SLOT_TEST_GO`,
//! 대여 표식 폴더는 `PM_SLOT_TEST_MARKS` 로 넘긴다. 실제 git 은 상속한 `GIT_*`·`PM_*` 변수를 걸러 낸 격리 설정으로 돈다(도우미 자식도 둘을 지운 뒤 띄운다).

#[cfg(unix)]
use crate::fake_exec;

use pm_core::exit::EngineError;
use pm_core::worktree_records::Lease;
use pm_infra::clock::{Clock, UtcInstant};
use pm_infra::ctx::Ctx;
use pm_infra::env::Env;
use pm_infra::git::{GitRunner, RealGit};
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::{display, home_at};
use pm_infra::pool_store::{list_leases, with_lease_lock};
use pm_infra::worktree_pool::{alloc, create_slot, release, CreateSlot};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const HOME_VARIABLE: &str = "PM_SLOT_TEST_HOME";
const TAG_VARIABLE: &str = "PM_SLOT_TEST_TAG";
const GO_VARIABLE: &str = "PM_SLOT_TEST_GO";
const MARKS_VARIABLE: &str = "PM_SLOT_TEST_MARKS";
const STARTED_MARK: &str = "PM_SLOT_STARTED";
const CREATED_MARK: &str = "PM_SLOT_CREATED ";
/// 동시 생성 도우미 수(Python `test_concurrent_create_slot_no_lost_record_writes` 의 워커 넷).
const CREATE_WORKERS: usize = 4;
/// 대여 다툼 도우미 하나가 대여·반납을 되풀이하는 횟수.
const ALLOC_ROUNDS: usize = 5;
/// 대여 다툼에 쓰는 idle 슬롯 수.
const IDLE_SLOTS: usize = 4;
/// 부모가 잠금을 쥔 동안 자식이 끝나지 않았음을 보는 시간.
const STILL_WAITING: Duration = Duration::from_millis(300);
/// 자식 하나를 기다리는 상한(넘으면 자식을 끝내고 시험 실패).
const CHILD_DEADLINE: Duration = Duration::from_secs(120);
/// 신호 파일을 살피는 간격.
const POLL: Duration = Duration::from_millis(5);
/// 2026-12-10T00:00:00Z.
const FIXED_SECONDS: i64 = 1_796_860_800;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> UtcInstant {
        UtcInstant { secs: FIXED_SECONDS, micros: 0 }
    }

    fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
        Ok(9 * 3600)
    }
}

/// 시험 폴더(실패해도 Drop 에서 지운다).
struct WorkDir(PathBuf);

impl WorkDir {
    fn new(tag: &str) -> WorkDir {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("slot-process-{tag}-{}-{n}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(&dir).unwrap();
        WorkDir(dir)
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 상속한 `GIT_*`·`PM_*` 를 걸러 내고 격리 전역 설정·시간대·언어를 둔 환경. 설정 파일은 `dir/git-home/.gitconfig`.
/// 물려받으면 지우는 변수 접두(git 설정·위치와 하네스 세션의 엔진 설정, 예: `PM_GIT_TIMEOUT`·`PM_SESSION_NAME`).
const INHERITED_PREFIXES: [&str; 2] = ["GIT_", "PM_"];

fn isolated_env(dir: &Path) -> Env {
    let mut pairs: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(name, _)| {
            let upper = name.to_string_lossy().to_ascii_uppercase();
            !INHERITED_PREFIXES.iter().any(|prefix| upper.starts_with(prefix))
                && !["LC_ALL", "LANGUAGE", "TZ", "HOME", "XDG_CONFIG_HOME"].contains(&upper.as_str())
        })
        .collect();
    // 시험 git 설정은 홈(`dir/git-home`)의 `.gitconfig` 다(git 2.25 는 전역 설정 파일을 가리키는 환경 변수(2.32 부터)를 읽지 않는다).
    let git_home = dir.join("git-home");
    std::fs::create_dir_all(&git_home).unwrap();
    let config = git_home.join(".gitconfig");
    if !config.exists() {
        std::fs::write(
            &config,
            "[user]\n\tname = alice\n\temail = alice@example.com\n[core]\n\tautocrlf = false\n\tlongpaths = true\n[maintenance]\n\tauto = false\n",
        )
        .unwrap();
    }
    pairs.push(("HOME".into(), git_home.into_os_string()));
    pairs.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
    pairs.push(("GIT_CEILING_DIRECTORIES".into(), dir.as_os_str().to_os_string()));
    pairs.push(("LC_ALL".into(), "C".into()));
    pairs.push(("LANGUAGE".into(), "".into()));
    pairs.push(("TZ".into(), "UTC".into()));
    Env::from_pairs(pairs)
}

fn sh(env: &Env, cwd: &Path, args: &[&str]) {
    let output = RealGit::new(env).unwrap().run(cwd, args, &[], Some(Duration::from_secs(60))).unwrap();
    assert_eq!(output.code, 0, "git {args:?}: {}", output.stderr);
}

/// 홈(`root/home`)과 저장소마다 원격(`root/remotes/<이름>.git`, 커밋 하나)·공용 저장소(`.repos/<이름>.git`, origin 받기 끝남).
fn make_home(root: &Path, repos: &[String]) -> PathBuf {
    let env = isolated_env(root);
    let home = root.join("home");
    std::fs::create_dir_all(home.join(".project_manager/.local")).unwrap();
    std::fs::create_dir_all(home.join(".repos")).unwrap();
    let seed = root.join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    sh(&env, &seed, &["init", "-q"]);
    sh(&env, &seed, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    std::fs::write(seed.join("a.txt"), "a\n").unwrap();
    sh(&env, &seed, &["add", "a.txt"]);
    sh(&env, &seed, &["commit", "-q", "-m", "first"]);
    for repo in repos {
        let remote = root.join("remotes").join(format!("{repo}.git"));
        sh(&env, root, &["clone", "-q", "--bare", &display(&seed), &display(&remote)]);
        let bare = home.join(".repos").join(format!("{repo}.git"));
        sh(&env, root, &["clone", "-q", "--bare", &display(&remote), &display(&bare)]);
        sh(&env, &bare, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
        sh(&env, &bare, &["fetch", "-q", "origin"]);
    }
    home
}

fn quiet() -> Out {
    let memory = || Sink { writer: Box::new(Vec::new()), terminal: false, encoding: Encoding::Utf8 };
    Out::new(memory(), memory())
}

/// 도우미 하나만 도는 자식 프로세스.
fn spawn_helper(helper: &str, home: &Path, tag: &str, go: &Path, marks: &Path) -> (Child, BufReader<ChildStdout>) {
    let mut command = Command::new(std::env::current_exe().unwrap());
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_ascii_uppercase();
        if INHERITED_PREFIXES.iter().any(|prefix| upper.starts_with(prefix)) {
            command.env_remove(&name);
        }
    }
    let mut child = command
        .args(["--ignored", "--exact", &format!("slot_pool_process::{helper}"), "--nocapture", "--test-threads", "1"])
        .env(HOME_VARIABLE, home)
        .env(TAG_VARIABLE, tag)
        .env(GO_VARIABLE, go)
        .env(MARKS_VARIABLE, marks)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    (child, stdout)
}

/// 상한 안에서 자식이 끝나기를 기다린다. 넘으면 자식을 끝내고 실패(남는 프로세스가 없게).
fn finish(mut child: Child, mut stdout: BufReader<ChildStdout>) -> (bool, String) {
    let deadline = Instant::now() + CHILD_DEADLINE;
    let reader = std::thread::spawn(move || {
        let mut shown = String::new();
        let _ = stdout.read_to_string(&mut shown);
        shown
    });
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(POLL);
    };
    let mut errors = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut errors);
    }
    let shown = reader.join().unwrap();
    match status {
        Some(status) => (status.success(), format!("{shown}\n{errors}")),
        None => (false, format!("상한 {CHILD_DEADLINE:?} 를 넘겨 끝냈다\n{shown}\n{errors}")),
    }
}

/// 표지 글이 든 줄까지 읽는다(상한은 부모가 자식을 끝내는 것으로 지킨다).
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

struct Helper {
    root: PathBuf,
    tag: String,
    go: PathBuf,
    marks: PathBuf,
}

fn helper() -> Option<Helper> {
    let home = PathBuf::from(std::env::var_os(HOME_VARIABLE)?);
    Some(Helper {
        root: home,
        tag: std::env::var(TAG_VARIABLE).unwrap(),
        go: PathBuf::from(std::env::var_os(GO_VARIABLE).unwrap()),
        marks: PathBuf::from(std::env::var_os(MARKS_VARIABLE).unwrap()),
    })
}

/// 도우미 안에서 엔진을 부른다(실제 git, 고정 시계, 홈 뿌리가 작업 폴더).
fn with_ctx<T>(root: &Path, body: impl FnOnce(&Ctx) -> T) -> T {
    let env = isolated_env(root.parent().unwrap());
    let git = RealGit::new(&env).unwrap();
    let out = quiet();
    let ctx = Ctx { home: home_at(root, None, None).unwrap(), cwd: root, env: &env, git: &git, out: &out, clock: &FixedClock };
    body(&ctx)
}

fn wait_for_go(go: &Path) {
    let deadline = Instant::now() + CHILD_DEADLINE;
    while !go.exists() {
        assert!(Instant::now() < deadline, "시작 신호가 오지 않았다");
        std::thread::sleep(POLL);
    }
}

fn request(repo: &str) -> CreateSlot<'_> {
    CreateSlot { repo, base: "main", owner_task: None, readonly: false, folders: None }
}

/// 도우미: 시작 신호를 기다렸다가 자기 저장소에 `create_slot` 한 번.
#[test]
#[ignore]
fn child_create_slot() {
    let Some(helper) = helper() else { return };
    println!("{STARTED_MARK}");
    wait_for_go(&helper.go);
    let lease = with_ctx(&helper.root, |ctx| create_slot(ctx, &request(&helper.tag))).unwrap_or_else(|error| panic!("{error}"));
    println!("{CREATED_MARK}{}", lease.slot);
}

/// 도우미: task 명의로 대여 → 표식 파일 `create_new` → 반납 직전 표식 지움 → 반납 을 되풀이한다.
#[test]
#[ignore]
fn child_alloc_release() {
    let Some(helper) = helper() else { return };
    println!("{STARTED_MARK}");
    wait_for_go(&helper.go);
    for _ in 0..ALLOC_ROUNDS {
        with_ctx(&helper.root, |ctx| {
            let lease = alloc(ctx, "R", &helper.tag, None).unwrap_or_else(|error| panic!("{error}"));
            let mark = helper.marks.join(lease.slot.replace('/', "_"));
            std::fs::OpenOptions::new().write(true).create_new(true).open(&mark).expect("같은 슬롯을 두 명의가 쥐었다");
            std::thread::sleep(POLL);
            std::fs::remove_file(&mark).unwrap();
            release(ctx, &lease.slot, Some(&helper.tag), None).unwrap_or_else(|error| panic!("{error}"));
        });
    }
}

fn read_rows(home: &Path) -> Vec<Lease> {
    list_leases(&home_at(home, None, None).unwrap()).unwrap()
}

fn worktree_slots(root: &Path, home: &Path, repo: &str) -> Vec<String> {
    let env = isolated_env(root);
    let output = RealGit::new(&env)
        .unwrap()
        .run(&home.join(".repos").join(format!("{repo}.git")), &["worktree", "list", "--porcelain"], &[], Some(Duration::from_secs(60)))
        .unwrap();
    output
        .stdout
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .filter_map(|path| Path::new(path).file_name().map(|name| format!("work/{}", name.to_string_lossy())))
        .filter(|slot| slot != &format!("work/{repo}.git"))
        .collect()
}

/// Python `test_concurrent_create_slot_no_lost_record_writes`(워커 넷, 실제 git). 잠금이 번호 고르기와 확정 쓰기를 한 구간으로
/// 묶지 않으면 행이 사라진다(민감도 S6).
#[test]
fn concurrent_create_slot_keeps_every_row() {
    let work = WorkDir::new("create");
    let repos: Vec<String> = (0..CREATE_WORKERS).map(|index| format!("R{index}")).collect();
    let home = make_home(&work.0, &repos);
    let go = work.0.join("go");
    let marks = work.0.join("marks");
    let children: Vec<_> = repos
        .iter()
        .map(|repo| {
            let (child, mut stdout) = spawn_helper("child_create_slot", &home, repo, &go, &marks);
            wait_mark(&mut stdout, STARTED_MARK);
            (child, stdout)
        })
        .collect();
    std::fs::write(&go, "").unwrap();
    for (child, stdout) in children {
        let (ok, shown) = finish(child, stdout);
        assert!(ok, "{shown}");
    }
    let rows = read_rows(&home);
    let mut slots: Vec<(String, String)> = rows.iter().map(|lease| (lease.slot.clone(), lease.state.clone())).collect();
    slots.sort();
    let expected: Vec<(String, String)> = repos.iter().map(|repo| (format!("work/{repo}_1"), "idle".to_string())).collect();
    assert_eq!(slots, expected);
    for repo in &repos {
        assert_eq!(worktree_slots(&work.0, &home, repo), [format!("work/{repo}_1")]);
    }
}

/// 두 명의가 idle 슬롯 넷을 두고 대여·반납을 되풀이해도 같은 슬롯을 함께 쥐지 않고 행이 모두 남는다.
#[test]
fn alloc_release_race_keeps_every_row() {
    let work = WorkDir::new("alloc");
    let home = make_home(&work.0, &["R".to_string()]);
    for _ in 0..IDLE_SLOTS {
        with_ctx(&home, |ctx| create_slot(ctx, &request("R"))).unwrap_or_else(|error| panic!("{error}"));
    }
    let go = work.0.join("go");
    let marks = work.0.join("marks");
    std::fs::create_dir_all(&marks).unwrap();
    let children: Vec<_> = ["A", "B"]
        .iter()
        .map(|task| {
            let (child, mut stdout) = spawn_helper("child_alloc_release", &home, task, &go, &marks);
            wait_mark(&mut stdout, STARTED_MARK);
            (child, stdout)
        })
        .collect();
    std::fs::write(&go, "").unwrap();
    for (child, stdout) in children {
        let (ok, shown) = finish(child, stdout);
        assert!(ok, "{shown}");
    }
    let rows = read_rows(&home);
    assert_eq!(rows.len(), IDLE_SLOTS);
    assert!(rows.iter().all(|lease| lease.state == "idle" && lease.session.is_empty()), "{rows:?}");
    assert_eq!(std::fs::read_dir(&marks).unwrap().count(), 0);
}

/// 부모가 대여 기록 잠금을 쥔 동안 도우미의 `create_slot` 은 끝나지 않고, 놓으면 끝난다.
#[test]
fn create_slot_waits_for_lease_lock_holder() {
    let work = WorkDir::new("wait");
    let home = make_home(&work.0, &["R".to_string()]);
    let go = work.0.join("go");
    std::fs::write(&go, "").unwrap();
    let marks = work.0.join("marks");
    let (child, stdout) = with_lease_lock(&home_at(&home, None, None).unwrap(), || {
        let (mut child, mut stdout) = spawn_helper("child_create_slot", &home, "R", &go, &marks);
        wait_mark(&mut stdout, STARTED_MARK);
        std::thread::sleep(STILL_WAITING);
        let waiting = child.try_wait().unwrap().is_none();
        if !waiting {
            let _ = child.wait();
        }
        assert!(waiting, "부모가 잡은 동안 슬롯 만들기가 끝나면 안 된다");
        Ok((child, stdout))
    })
    .unwrap();
    let (ok, shown) = finish(child, stdout);
    assert!(ok, "{shown}");
    assert!(shown.contains(&format!("{CREATED_MARK}work/R_1")), "{shown}");
    assert_eq!(read_rows(&home).len(), 1);
}

/// 다른 동작 D4(Python `test_create_slot_keyboard_interrupt_rolls_back_and_removes_provisional` 를 바꿔 옮김): `worktree add` 도중에
/// 프로세스가 끝나면 `creating` 임시 행이 남고 대조가 incomplete 로 보이며, `remove --force` 로 정리된다. 공용 저장소의
/// `post-checkout` 훅이 표지 파일을 만들고 멈춤 파일을 기다려 add 도중을 만든다(기다림은 상한이 있다).
#[cfg(unix)]
#[test]
fn interrupted_create_leaves_creating_row_until_forced_remove() {
    use pm_infra::worktree_pool::{reconcile_worktrees, remove_slot};
    let work = WorkDir::new("interrupt");
    let home = make_home(&work.0, &["R".to_string()]);
    let adding = work.0.join("adding");
    let stop = work.0.join("stop");
    let done = work.0.join("hook-done");
    let hook = home.join(".repos/R.git/hooks/post-checkout");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fake_exec::write_executable(
        &hook,
        &format!(
            "#!/bin/sh\ntouch '{}'\ni=0\nwhile [ ! -f '{}' ] && [ $i -lt 1200 ]; do sleep 0.1; i=$((i+1)); done\ntouch '{}'\n",
            display(&adding),
            display(&stop),
            display(&done)
        ),
    );
    let go = work.0.join("go");
    std::fs::write(&go, "").unwrap();
    let (mut child, stdout) = spawn_helper("child_create_slot", &home, "R", &go, &work.0.join("marks"));
    let deadline = Instant::now() + CHILD_DEADLINE;
    while !adding.exists() {
        assert!(Instant::now() < deadline, "worktree add 가 훅에 닿지 않았다");
        std::thread::sleep(POLL);
    }
    child.kill().unwrap();
    let _ = child.wait();
    drop(stdout);
    std::fs::write(&stop, "").unwrap();
    while !done.exists() {
        assert!(Instant::now() < deadline, "훅이 끝나지 않았다");
        std::thread::sleep(POLL);
    }
    std::fs::remove_file(&hook).unwrap();
    let rows = read_rows(&home);
    assert_eq!(rows.iter().map(|lease| (lease.slot.as_str(), lease.state.as_str())).collect::<Vec<_>>(), [("work/R_1", "creating")]);
    let report = with_ctx(&home, reconcile_worktrees).unwrap();
    assert_eq!(report.incomplete.iter().map(|lease| lease.slot.as_str()).collect::<Vec<_>>(), ["work/R_1"]);
    // 주인 잃은 git 이 add 를 끝내기를(잠금 표지가 사라짐) 상한 안에서 기다린 뒤 정리한다.
    let locked = home.join(".repos/R.git/worktrees/R_1/locked");
    while locked.exists() {
        assert!(Instant::now() < deadline, "add 가 끝나지 않았다");
        std::thread::sleep(POLL);
    }
    with_ctx(&home, |ctx| remove_slot(ctx, "work/R_1", true, &Default::default())).unwrap_or_else(|error| panic!("{error}"));
    assert!(read_rows(&home).is_empty());
    assert!(!home.join("work/R_1").exists());
}
