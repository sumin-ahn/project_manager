//! OpenCode 플러그인(R7-09) — 출하 `templates/opencode/.opencode/lib` 의 엔진 호출(`pm board`·`pm log`·`pm principles`·
//! `pm hook opencode delegate-channel`)을 node 로 돌려 본다. node 가 PATH 에 없으면 이 시험은 실패한다(PM 판단 6: 조용히
//! 건너뛰지 않는다).
//!
//! `tests/opencode/*.test.cjs` 마다 `node <시험 파일> <가짜 pm> <실제 pm> <출하 .opencode> <작업 폴더>` 를 띄워 종료 코드 0 과
//! 마지막 줄 `SUITE_OK <n>`(n > 0)을 본다. 시험은 출하 lib·plugins 를 작업 폴더 아래 임시 홈에 복사해 쓰고, PATH 맨 앞 폴더에
//! 가짜 `pm`(`examples/hook_fake_pm.rs`) 또는 이 슬롯에서 지은 실제 `pm` 에 넘기는 가짜 `pm` 을 둔다. 플러그인은 언제나
//! `--home <임시 홈>` 을 넘긴다. 작업 폴더는 시스템 임시 폴더 아래이고(위 폴더에 홈 표지가 없음을 먼저 본다) 자식 환경의 `HOME`·
//! `USERPROFILE` 은 그 안, `PATH` 는 node 가 든 폴더와 git 폴더(Windows 는 설치 뿌리의 `cmd`)뿐이다(실제 하네스를 찾지 못한다). 그 두
//! 폴더에 `pm` 이 있으면 시험이 PATH 의 pm 없음을 만들 수 없어 시작 전에 실패한다. 하네스는 띄우지 않는다.
//!
//! 옮긴 Python 시험과 갈래는 R7-09 구현 라운드의 시험 대응표에 행마다 있다.

use crate::common;
use crate::hook_support;

use common::{hermetic, Tmp};
use hook_support::fake_pm_exe;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

const RECEIPT: [&str; 2] = [".project_manager", "install.json"];
const SUITE_SUFFIX: &str = ".test.cjs";
const SUITE_OK: &str = "SUITE_OK ";
/// 시험 파일 하나의 상한(넘으면 자식을 끝내고 실패로 적는다).
const SUITE_LIMIT: Duration = Duration::from_secs(600);
const POLL: Duration = Duration::from_millis(50);

/// PATH 에서 실행 파일이 든 폴더(Windows 는 `.exe`·`.cmd` 도 본다).
fn folder_with(name: &str) -> Option<PathBuf> {
    let names: Vec<String> = if cfg!(windows) { vec![format!("{name}.exe"), format!("{name}.cmd")] } else { vec![name.to_string()] };
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).find(|folder| names.iter().any(|file| folder.join(file).is_file()))
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).expect("작업공간 뿌리").to_path_buf()
}

fn suites() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("opencode");
    let mut found: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.ends_with(SUITE_SUFFIX)))
        .collect();
    found.sort();
    found
}

struct Outcome {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    timed_out: bool,
}

/// 자식을 띄우고 상한 안에서 기다린다. 출력은 따로 읽는 스레드가 모은다.
fn run_suite(mut cmd: std::process::Command) -> Outcome {
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("node 띄우기");
    let mut out_pipe = child.stdout.take().unwrap();
    let mut err_pipe = child.stderr.take().unwrap();
    let out_reader = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = out_pipe.read_to_end(&mut text);
        text
    });
    let err_reader = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = err_pipe.read_to_end(&mut text);
        text
    });
    let started = Instant::now();
    let (code, timed_out) = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break (status.code(), false);
        }
        if started.elapsed() > SUITE_LIMIT {
            let _ = child.kill();
            let _ = child.wait();
            break (None, true);
        }
        std::thread::sleep(POLL);
    };
    let stdout = String::from_utf8_lossy(&out_reader.join().unwrap()).into_owned();
    let stderr = String::from_utf8_lossy(&err_reader.join().unwrap()).into_owned();
    Outcome { code, stdout, stderr, timed_out }
}

#[test]
fn opencode_plugin_node_suites_pass() {
    let node_dir = folder_with("node").expect("node 가 PATH 에 없다 — OpenCode 플러그인 시험은 node 가 있어야 돈다(PM 판단 6)");
    let node = node_dir.join(if cfg!(windows) { "node.exe" } else { "node" });
    let git_dir = folder_with("git").expect("git 이 PATH 에 없다");
    let git_dir = if cfg!(windows) { common::git_cmd_folder(&git_dir) } else { git_dir };
    let opencode = ["templates", "opencode", ".opencode"].iter().fold(workspace_root(), |path, part| path.join(part));
    assert!(opencode.join("lib").is_dir(), "출하 lib 없음: {}", opencode.display());
    let tmp = Tmp::new_in(&std::env::temp_dir(), "opencode-plugin");
    // 위 폴더에 홈 표지가 있으면 홈을 잘못 고른 플러그인이 바깥 홈의 실행 파일을 띄울 수 있다 — 그런 자리에서는 돌리지 않는다.
    for ancestor in tmp.0.ancestors() {
        assert!(!RECEIPT.iter().fold(ancestor.to_path_buf(), |path, part| path.join(part)).exists(), "시험 폴더 위에 홈 표지가 있다: {}", ancestor.display());
    }
    let user_home = tmp.0.join("user-home");
    std::fs::create_dir_all(&user_home).unwrap();
    // PATH 에 pm 이 없는 갈래를 시험이 만든다 — 자식 PATH 폴더에 pm 이 있으면 건너뛰지 않고 실패한다.
    for folder in [&node_dir, &git_dir] {
        for name in ["pm", "pm.exe"] {
            assert!(!folder.join(name).exists(), "자식 PATH 폴더에 {name} 이 있다: {}", folder.display());
        }
    }
    let path = std::env::join_paths([node_dir.clone(), git_dir]).unwrap();
    let fake = fake_pm_exe();
    let real = Path::new(env!("CARGO_BIN_EXE_pm"));
    let found = suites();
    assert!(!found.is_empty(), "node 시험 파일 없음");
    let mut failures = Vec::new();
    let mut counts = Vec::new();
    for suite in &found {
        let name = suite.file_name().unwrap().to_string_lossy().into_owned();
        let work = tmp.0.join(name.trim_end_matches(SUITE_SUFFIX));
        std::fs::create_dir_all(&work).unwrap();
        let mut cmd = hermetic(node.to_str().expect("node 경로"), &tmp);
        cmd.arg(suite).arg(fake).arg(real).arg(&opencode).arg(&work).current_dir(&work);
        cmd.env("PATH", &path).env("HOME", &user_home).env("USERPROFILE", &user_home);
        // node 시험이 만드는 홈에 쓸 판 고정 글(R6-07: 홈을 읽는 명령은 판 고정을 본다).
        cmd.env("ENGINE_PIN_TEXT_FOR_TEST", common::engine_pin::engine_pin_text());
        let outcome = run_suite(cmd);
        let count = outcome.stdout.lines().last().and_then(|line| line.strip_prefix(SUITE_OK)).and_then(|n| n.trim().parse::<usize>().ok());
        match (outcome.code, count) {
            (Some(0), Some(n)) if n > 0 => counts.push(format!("{name}: {n}")),
            _ => failures.push(format!(
                "{name}: 종료 {:?}{}\n{}\n{}",
                outcome.code,
                if outcome.timed_out { " (상한 넘음)" } else { "" },
                outcome.stdout,
                outcome.stderr
            )),
        }
    }
    assert!(failures.is_empty(), "node 시험 실패:\n{}", failures.join("\n"));
    eprintln!("node 시험: {}", counts.join(", "));
}
