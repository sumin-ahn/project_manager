//! 표준 출력이 닫힌 뒤 띄운 대화형 git 이 끝까지 돌고 자기 종료 코드로 끝나는가 (다시 띄우기 시험, T-1114 설계 7.4절).
//!
//! 부모는 임시 저장소(bare 공용 저장소와 submodule 하나)를 만들고, 자기 시험 실행 파일을 무시 표시된 도우미 시험 하나만 돌도록
//! 자식으로 띄운다. 자식의 표준 출력은 부모가 읽는 파이프이고 표준 오류는 파일이다. 자식은 `Out::console` 과 `RealGit` 으로 대화형
//! `worktree add` 와 `submodule update` 를 차례로 돌리고, 사례가 정한 자리에서는 부모가 읽는 쪽을 닫은 뒤 만드는 표지 파일을 기다렸다가
//! 다음 git 을 띄운다. 끝에 두 종료 코드와 슬롯 유무를 결과 파일에 쓰고 `exit(0)` 으로 끝난다(시험 틀의 다음 출력을 닫힌 파이프에
//! 쓰지 않는다). 기대값은 두 OS 모두 종료 코드 0·0 과 슬롯 있음이다(Python 판은 Linux 에서 git 이 141 로 죽는다, 설계 실측).

use pm_infra::env::Env;
use pm_infra::git::{env_git_timeout, GIT_TIMEOUT_VAR, SUBMODULE_GIT_TIMEOUT_DEFAULT, SUBMODULE_TIMEOUT_VAR, WORKTREE_GIT_TIMEOUT_DEFAULT, GitRunner, RealGit};
use pm_infra::out::Out;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const CHILD_VARIABLE: &str = "PM_INTERACTIVE_TEST_DIR";
const CASE_VARIABLE: &str = "PM_INTERACTIVE_TEST_CASE";
/// 자식이 쓰는 표지 줄과 엔진 줄.
const READY_LINE: &str = "PM_INTERACTIVE_READY";
const ENGINE_LINE: &str = "PM_INTERACTIVE_ENGINE_LINE";
/// `worktree add --detach` 가 표준 출력에 쓰는 첫 줄의 머리. 시험 틀이 자식 시험 이름 줄(`test … ... `)을 줄바꿈 없이 먼저 쓰므로
/// 표지 줄·git 줄은 줄 안에 들어 있는지로 찾는다.
const GIT_ADD_LINE: &str = "HEAD is now at ";
/// 부모가 읽는 쪽을 닫았다는 표지 파일과 결과 파일.
const CLOSED_MARKER: &str = "closed";
const RESULT_FILE: &str = "result";
const MARKER_WAIT: Duration = Duration::from_secs(120);
const MARKER_POLL: Duration = Duration::from_millis(10);

/// 사례: 표지 줄을 읽은 뒤 닫음, git 의 첫 줄까지 읽고 닫음, 닫지 않음.
const CASE_CLOSE_BEFORE: &str = "close-before";
const CASE_CLOSE_AFTER_FIRST_GIT_LINE: &str = "close-after-first-git-line";
const CASE_KEEP_OPEN: &str = "keep-open";

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// 작업공간 `target/test-tmp` 아래 임시 폴더(값이 사라질 때 지운다).
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp");
        let dir = base.join(format!("interactive-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::SeqCst)));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(&dir).unwrap();
        let text = dir.canonicalize().unwrap().to_string_lossy().into_owned();
        Scratch(PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text)))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // 시험이 끝난 뒤 정리다(지우지 못해도 시험 결과는 이미 정해졌다).
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 자식·준비 git 의 격리 환경(사용자·시스템 git 설정을 읽지 않고, 로컬 경로 submodule 을 허용한다).
fn isolated(command: &mut Command, dir: &Path) {
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().to_ascii_uppercase().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    command
        .env("HOME", dir.join("git-home"))
        .env_remove("XDG_CONFIG_HOME")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CEILING_DIRECTORIES", dir)
        .env("LC_ALL", "C")
        .env_remove("PM_GIT_TIMEOUT")
        .env_remove("PM_SUBMODULE_TIMEOUT");
}

fn setup_git(dir: &Path, cwd: &Path, args: &[&str]) {
    let mut command = Command::new("git");
    command.arg("-C").arg(cwd).args(args).stdin(Stdio::null());
    isolated(&mut command, dir);
    let output = command.output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

/// 원본(submodule 하나)과 그 bare clone.
fn repository(dir: &Path) -> PathBuf {
    // 시험 git 설정(홈 `dir/git-home` 의 `.gitconfig`). 로컬 경로 submodule 허용과 긴 경로는 엔진이 띄우는 git 도 받아야 해 여기 적는다.
    std::fs::create_dir_all(dir.join("git-home")).unwrap();
    std::fs::write(
        dir.join("git-home").join(".gitconfig"),
        "[user]\n\tname = t\n\temail = t@t\n[core]\n\tautocrlf = false\n\tlongpaths = true\n[maintenance]\n\tauto = false\n[protocol \"file\"]\n\tallow = always\n",
    )
    .unwrap();
    let sub = dir.join("sub");
    let origin = dir.join("origin");
    for (repo, file) in [(&sub, "s.txt"), (&origin, "a.txt")] {
        std::fs::create_dir_all(repo).unwrap();
        setup_git(dir, repo, &["init", "-q"]);
        setup_git(dir, repo, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        std::fs::write(repo.join(file), "x\n").unwrap();
        setup_git(dir, repo, &["add", "-A"]);
        setup_git(dir, repo, &["commit", "-q", "-m", "init"]);
    }
    setup_git(dir, &origin, &["submodule", "add", "-q", &sub.to_string_lossy(), "vendor/sub"]);
    setup_git(dir, &origin, &["commit", "-q", "-m", "sub"]);
    let bare = dir.join("R.git");
    setup_git(dir, dir, &["clone", "-q", "--bare", &origin.to_string_lossy(), &bare.to_string_lossy()]);
    bare
}

fn wait_for(path: &Path) {
    let started = Instant::now();
    while !path.exists() {
        assert!(started.elapsed() < MARKER_WAIT, "표지 파일을 기다리다 시간이 다 됐다: {}", path.display());
        std::thread::sleep(MARKER_POLL);
    }
}

/// 부모가 읽는 쪽을 닫았다는 표지를 기다린 뒤, Unix 에서는 자기 표준 출력의 읽는 쪽이 실제로 사라질 때까지(POLLERR·POLLHUP) 기다린다.
/// 묶은 실행 파일에서는 부모 프로세스의 다른 시험 스레드가 fork 한 자식이 exec 전까지 읽는 쪽 사본을 잠깐 쥐어, 표지 뒤에도 엔진이 열려 있다고 볼 수 있다.
fn wait_for_close(marker: &Path) {
    wait_for(marker);
    #[cfg(unix)]
    {
        let started = Instant::now();
        loop {
            let mut entry = libc::pollfd { fd: libc::STDOUT_FILENO, events: 0, revents: 0 };
            // SAFETY: entry 는 이 함수의 지역 값 하나이고 개수 1 과 맞다.
            let ready = unsafe { libc::poll(&mut entry, 1, 0) };
            if ready < 0 {
                let error = std::io::Error::last_os_error();
                assert_eq!(error.kind(), std::io::ErrorKind::Interrupted, "표준 출력 poll 실패: {error}");
            } else if entry.revents & (libc::POLLERR | libc::POLLHUP) != 0 {
                return;
            }
            assert!(started.elapsed() < MARKER_WAIT, "표준 출력의 읽는 쪽이 사라지기를 기다리다 시간이 다 됐다");
            std::thread::sleep(MARKER_POLL);
        }
    }
}

/// 도우미: 대화형 git 둘을 돌리고 결과를 파일에 쓴다.
#[test]
#[ignore]
fn child_run_interactive_git() {
    let Some(dir) = std::env::var_os(CHILD_VARIABLE).map(PathBuf::from) else { return };
    let case = std::env::var(CASE_VARIABLE).unwrap();
    let env = Env::capture();
    let out = Out::console(&env).unwrap();
    let git = RealGit::new(&env).unwrap();
    let bare = dir.join("R.git");
    let slot = dir.join("work").join("R_1");
    let marker = dir.join(CLOSED_MARKER);
    if case == CASE_KEEP_OPEN {
        out.line(ENGINE_LINE);
    } else {
        out.line(READY_LINE);
        out.flush();
    }
    if case == CASE_CLOSE_BEFORE {
        wait_for_close(&marker);
    }
    let slot_text = slot.to_string_lossy().into_owned();
    let add = git
        .run_interactive(&bare, &["worktree", "add", "--detach", &slot_text, "main"], out.child_streams().unwrap(), env_git_timeout(&env, GIT_TIMEOUT_VAR, WORKTREE_GIT_TIMEOUT_DEFAULT).unwrap())
        .unwrap();
    if case == CASE_CLOSE_AFTER_FIRST_GIT_LINE {
        wait_for_close(&marker);
    }
    let submodule = git
        .run_interactive(&slot, &["submodule", "update", "--init", "--recursive", "--force"], out.child_streams().unwrap(), env_git_timeout(&env, SUBMODULE_TIMEOUT_VAR, SUBMODULE_GIT_TIMEOUT_DEFAULT).unwrap())
        .unwrap();
    out.finish().unwrap();
    let populated = slot.join("vendor").join("sub").join("s.txt").is_file();
    std::fs::write(dir.join(RESULT_FILE), format!("{add} {submodule} {} {populated}", slot.join("a.txt").is_file())).unwrap();
    std::process::exit(0);
}

/// 사례 하나를 돌려 (결과 파일 글, 부모가 읽은 표준 출력 줄)을 돌려준다.
fn run_case(case: &str) -> (String, Vec<String>) {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    repository(dir);
    std::fs::create_dir_all(dir.join("work")).unwrap();
    let stderr = std::fs::File::create(dir.join("child-stderr")).unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--ignored", "--exact", "interactive_process::child_run_interactive_git", "--nocapture", "--test-threads", "1"])
        .env(CHILD_VARIABLE, dir)
        .env(CASE_VARIABLE, case)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(stderr);
    isolated(&mut command, dir);
    let mut child = command.spawn().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut lines = Vec::new();
    let read_line = |reader: &mut BufReader<std::process::ChildStdout>| {
        let mut line = String::new();
        let read = reader.read_line(&mut line).unwrap();
        (read > 0).then(|| line.trim_end().to_string())
    };
    let close_after = match case {
        CASE_CLOSE_BEFORE => Some(READY_LINE),
        CASE_CLOSE_AFTER_FIRST_GIT_LINE => Some(GIT_ADD_LINE),
        _ => None,
    };
    match close_after {
        Some(head) => {
            loop {
                let line = read_line(&mut reader).unwrap_or_else(|| panic!("표준 출력이 {head} 전에 끝났다: {lines:?}"));
                let found = line.contains(head);
                lines.push(line);
                if found {
                    break;
                }
            }
            drop(reader);
            std::fs::write(dir.join(CLOSED_MARKER), "").unwrap();
        }
        None => {
            while let Some(line) = read_line(&mut reader) {
                lines.push(line);
            }
        }
    }
    let status = child.wait().unwrap();
    let child_stderr = std::fs::read_to_string(dir.join("child-stderr")).unwrap_or_default();
    assert!(status.success(), "자식 실패 {status:?}: {child_stderr}");
    let result = std::fs::read_to_string(dir.join(RESULT_FILE)).unwrap_or_else(|_| panic!("결과 파일이 없다: {child_stderr}"));
    (result, lines)
}

/// 기대: worktree add 0, submodule update 0, 슬롯 파일과 submodule 파일이 있다.
const EXPECTED: &str = "0 0 true true";

#[test]
fn closed_before_git_runs_to_completion() {
    let (result, _) = run_case(CASE_CLOSE_BEFORE);
    assert_eq!(result, EXPECTED);
}

#[test]
fn closed_after_first_git_line_runs_to_completion() {
    let (result, lines) = run_case(CASE_CLOSE_AFTER_FIRST_GIT_LINE);
    assert_eq!(result, EXPECTED);
    assert!(lines.last().unwrap().contains(GIT_ADD_LINE), "{lines:?}");
}

#[test]
fn open_stdout_keeps_git_lines_before_buffered_engine_line() {
    let (result, lines) = run_case(CASE_KEEP_OPEN);
    assert_eq!(result, EXPECTED);
    let git_line = lines.iter().position(|line| line.contains(GIT_ADD_LINE));
    let engine_line = lines.iter().position(|line| line == ENGINE_LINE);
    let submodule_line = lines.iter().position(|line| line.starts_with("Submodule path 'vendor/sub'"));
    assert!(git_line.is_some() && submodule_line.is_some() && engine_line.is_some(), "{lines:?}");
    assert!(git_line < submodule_line && submodule_line < engine_line, "git 줄 뒤 엔진 줄(띄우기 전에 비우지 않는다): {lines:?}");
}
