//! 두 프로세스가 같은 티켓을 동시에 잡는 시험 (Python `test_board_concurrency.py` 의 `concurrent_claim_only_one_wins`,
//! `two_clones_claim_race_arbitrated_by_remote_push`).
//!
//! 실제 실행 파일 `pm board claim T-0001 --task t1` 두 개를 잇달아 띄우고, 두 프로세스가 모두 띄워진 시각이 어느 쪽이 끝난
//! 시각보다도 앞인지(겹쳐 돌았는지) 본다. 홈마다 task `t1` 의 대여 기록과 브랜치 위 코드 슬롯을 둔다. git 은 작업 폴더 안 설정만
//! 읽는다(사용자 전역 설정을 읽지 않는다).

use crate::common;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const TICKET: &str = "T-0001";
const TASK: &str = "t1";
const LEASES: &str = r#"{"leases": [{"slot": "work/code_1", "repo": "code", "session": "t1", "state": "leased", "role": "work"}]}"#;
/// 프로세스 하나의 시간 상한.
const CHILD_LIMIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(20);
const TICKET_TEXT: &str = "---\nid: T-0001\ntitle: 잡을 티켓\nstatus: open\nclaimed_by: null\nclaimed_at: null\n---\n본문\n";

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// 시험 하나의 작업 폴더 — 버려질 때(단언 실패로 풀릴 때 포함) 지운다.
struct WorkDir(PathBuf);

impl std::ops::Deref for WorkDir {
    type Target = PathBuf;
    fn deref(&self) -> &PathBuf {
        &self.0
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn work_dir(tag: &str) -> WorkDir {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("claim-process-{tag}-{}-{n}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    WorkDir(dir)
}

/// 작업 폴더 안 git 설정(이름·줄 끝 그대로, 홈 `git-home` 의 `.gitconfig`)과 git 탐색 경계.
fn git_variables(dir: &Path) -> Vec<(String, String)> {
    let git_home = dir.join("git-home");
    std::fs::create_dir_all(&git_home).unwrap();
    std::fs::write(git_home.join(".gitconfig"), "[user]\n\tname = t\n\temail = t@t\n[core]\n\tautocrlf = false\n").unwrap();
    vec![
        ("HOME".into(), git_home.to_string_lossy().into_owned()),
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
        .env_remove("XDG_CONFIG_HOME")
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
    git(vars, dir, &["init", "-q", "--bare", &bare.to_string_lossy()]);
    git(vars, dir, &["--git-dir", &bare.to_string_lossy(), "symbolic-ref", "HEAD", "refs/heads/main"]);
    let seed = dir.join("seed");
    git(vars, dir, &["clone", "-q", &bare.to_string_lossy(), &seed.to_string_lossy()]);
    // 빈 저장소를 받은 clone 의 가지: git 2.31 미만은 원격 HEAD 를 받지 않아 master 로 시작한다.
    git(vars, &seed, &["symbolic-ref", "HEAD", "refs/heads/main"]);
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

/// 원격을 clone 한 홈(`<home>/.project_manager/board`) — task `t1` 의 대여 기록과 브랜치 `t1` 위의 코드 슬롯을 둔다.
fn clone_home(dir: &Path, vars: &[(String, String)], bare: &Path, name: &str) -> PathBuf {
    let home = dir.join(name);
    std::fs::create_dir_all(home.join(".project_manager/.local")).unwrap();
    common::write_engine_pin(&home);
    std::fs::write(home.join(".project_manager/.local/worktree-leases.json"), LEASES).unwrap();
    // 홈마다 다른 사용자 — 같은 사용자·같은 초의 claim 커밋은 바이트가 같아 두 push 가 모두 성공한다(같은 주인의 같은 claim).
    std::fs::write(home.join(".project_manager/local.conf"), format!("identity.user={name}\n")).unwrap();
    let slot = home.join("work/code_1");
    git(vars, dir, &["init", "-q", &slot.to_string_lossy()]);
    git(vars, &slot, &["symbolic-ref", "HEAD", &format!("refs/heads/{TASK}")]);
    git(vars, &slot, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let board = home.join(".project_manager/board");
    git(vars, dir, &["clone", "-q", &bare.to_string_lossy(), &board.to_string_lossy()]);
    home
}

fn board(home: &Path) -> PathBuf {
    home.join(".project_manager/board")
}

struct Outcome {
    result: String,
}

fn spawn(home: &Path, vars: &[(String, String)]) -> Child {
    common::pm_command(home.parent().unwrap())
        .arg("--home")
        .arg(home)
        .args(["board", "claim", TICKET, "--task", TASK])
        .current_dir(home)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("PM_SESSION_NAME")
        .env_remove("CLAUDE_SESSION_NAME")
        .envs(vars.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

/// 종료 코드와 표준 오류로 결과를 가른다.
fn classify(code: i32, err: &str) -> String {
    match code {
        0 => "claimed".to_string(),
        _ if err.contains("claim race lost on") && err.contains("롤백됨") => "race-lost:push".to_string(),
        _ if err.contains("claim race lost on") => "race-lost:prefetch".to_string(),
        _ if err.contains("cannot claim T-0001: currently in ") => {
            format!("rejected:{}", err.split("currently in ").nth(1).unwrap().trim().trim_end_matches('/'))
        }
        _ => format!("blocked:{}", err.lines().next().unwrap_or_default()),
    }
}

/// 두 프로세스를 잇달아 띄우고 끝날 때까지 기다린다. 둘이 모두 띄워진 시각이 먼저 끝난 시각보다 앞이어야 한다(겹쳐 돌았다).
fn race(homes: [&Path; 2], vars: &[(String, String)]) -> [Outcome; 2] {
    let started = Instant::now();
    let mut children = homes.map(|home| spawn(home, vars));
    let both_spawned = started.elapsed();
    let mut ends: [Option<(Duration, i32)>; 2] = [None, None];
    while ends.iter().any(Option::is_none) {
        for (index, child) in children.iter_mut().enumerate() {
            if ends[index].is_none() {
                if let Some(status) = child.try_wait().unwrap() {
                    ends[index] = Some((started.elapsed(), status.code().unwrap()));
                }
            }
        }
        assert!(started.elapsed() < CHILD_LIMIT, "프로세스가 시간 안에 끝나지 않았다");
        std::thread::sleep(POLL);
    }
    let earliest_end = ends.iter().map(|e| e.unwrap().0).min().unwrap();
    assert!(both_spawned < earliest_end, "겹쳐 돌지 않았다: 띄움 {both_spawned:?}, 끝 {earliest_end:?}");
    let mut index = 0;
    children.map(|mut child| {
        let mut err = String::new();
        child.stderr.take().unwrap().read_to_string(&mut err).unwrap();
        let code = ends[index].unwrap().1;
        index += 1;
        Outcome { result: classify(code, &err) }
    })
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
    eprintln!("결과: {:?}", outcomes.iter().map(|o| &o.result).collect::<Vec<_>>());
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
    // 앞선다, Python 판과 같은 결과).
    assert_eq!(results, ["claimed", "race-lost:prefetch"]);
    assert_eq!(git(&vars, &board(&home), &["status", "--porcelain"]), "");
    assert_eq!(claimed_files(&dir, &vars, &bare), (1, 0));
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
}
