//! 추론 값의 허용 값 조회(`reasoning_allowed`)를 가짜 `opencode`(Unix `sh`, Windows `.cmd`)로 보는 실제 프로세스 시험.
//!
//! 가짜 실행 파일은 자식 프로세스(`sh -c 'cat > … && chmod 755 …'`)가 쓴다(쓰기와 실행이 겹치는 `Text file busy` 를 피한다).
//! 시험 폴더는 끝날 때(실패 길 포함) 지운다. 프로세스 전체 상태(환경 변수)를 바꾸지 않는다.

use pm_infra::env::Env;
use pm_infra::harness::contract::{reasoning_allowed, ListingCtx, ModelListings};
use pm_infra::process::{child_env_of, ChildEnv, SystemClock};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

static COUNTER: AtomicUsize = AtomicUsize::new(0);
const CALLS: &str = "opencode-calls.txt";
const LISTING_ARGS: &str = "api GET /api/model --standalone";
const VARIANT_MODEL: &str = "ollama/ornith1.5:35b-a3b";
const LISTING: &str = r#"{"location": {"directory": "."}, "data": [{"id": "ornith1.5:35b-a3b", "providerID": "ollama", "variants": [{"id": "low"}, {"id": "high"}], "limit": {"context": 200000, "output": 32000}}]}"#;

/// 시험 폴더 — 끝날 때(실패 길 포함) 지운다.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn work(tag: &str) -> Scratch {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("render-process-{tag}-{}-{n}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    Scratch(if cfg!(windows) { dir } else { dir.canonicalize().unwrap() })
}

/// 가짜 `opencode` 를 `bin` 에 둔다 — 부를 때마다 작업 폴더와 인자를 `bin/opencode-calls.txt` 에 적고 목록을 낸다.
fn fake_opencode(bin: &Path) {
    std::fs::create_dir_all(bin).unwrap();
    std::fs::write(bin.join("output.txt"), LISTING).unwrap();
    let calls = bin.join(CALLS);
    let output = bin.join("output.txt");
    if cfg!(windows) {
        let body = format!("@echo off\r\n>> \"{}\" echo %CD%\t%*\r\ntype \"{}\"\r\n", calls.display(), output.display());
        std::fs::write(bin.join("opencode.cmd"), body).unwrap();
    } else {
        let body = format!("#!/bin/sh\nprintf '%s\\t%s\\n' \"$(pwd -P)\" \"$*\" >> '{}'\ncat '{}'\n", calls.display(), output.display());
        let target = bin.join("opencode");
        let mut child = std::process::Command::new("sh")
            .arg("-c")
            .arg("cat > \"$1\" && chmod 755 \"$1\"")
            .arg("sh")
            .arg(&target)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(child.stdin.as_mut().unwrap(), body.as_bytes()).unwrap();
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
    }
}

/// 자식 환경 — Unix 는 PATH 만(가짜 폴더 + 시스템 폴더), Windows 는 이 프로세스 환경에 가짜 폴더를 PATH 앞에 둔다.
fn child_env(bin: &Path) -> ChildEnv {
    if cfg!(windows) {
        let mut env = child_env_of(&Env::capture());
        let joined = std::env::join_paths(
            std::iter::once(bin.to_path_buf()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())),
        )
        .unwrap();
        env.retain(|(name, _)| !name.eq_ignore_ascii_case("PATH"));
        env.push((OsString::from("PATH"), joined));
        env
    } else {
        vec![(OsString::from("PATH"), OsString::from(format!("{}:/usr/bin:/bin", bin.display())))]
    }
}

fn calls(bin: &Path) -> Vec<(String, String)> {
    match std::fs::read_to_string(bin.join(CALLS)) {
        Ok(text) => text
            .replace("\r\n", "\n")
            .lines()
            .map(|line| {
                let (cwd, args) = line.split_once('\t').unwrap();
                (cwd.trim_end().to_string(), args.trim_end().to_string())
            })
            .collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => panic!("{error}"),
    }
}

/// 두 실행 홈은 각자의 홈 뿌리에서 모델 목록을 조회한다(Python `test_two_execution_homes_keep_destinations_and_reasoning_cwd_separate`).
#[test]
fn two_execution_homes_keep_reasoning_cwd_separate() {
    let dir = work("homes");
    let bin = dir.0.join("bin");
    fake_opencode(&bin);
    let child_env = child_env(&bin);
    let homes = [dir.0.join("engine-a"), dir.0.join("engine-b")];
    for home in &homes {
        std::fs::create_dir_all(home).unwrap();
        let mut listings = ModelListings::new();
        let env = Env::from_pairs(Vec::<(String, String)>::new());
        let listing = ListingCtx { listings: std::cell::RefCell::new(&mut listings), env: &env, base: home, clock: Arc::new(SystemClock), interrupt: None };
        assert_eq!(reasoning_allowed("opencode", Some(VARIANT_MODEL), home, &child_env, &listing).unwrap(), ["low", "high"]);
    }
    let expected: Vec<(String, String)> = homes.iter().map(|home| (home.display().to_string(), LISTING_ARGS.to_string())).collect();
    assert_eq!(calls(&bin), expected);
}
