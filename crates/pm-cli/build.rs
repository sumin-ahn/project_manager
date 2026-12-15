//! 빌드 정체 (R6-07 설계 7.4절): 이 checkout 의 `git rev-parse HEAD`(40자)를 `PM_BUILD_COMMIT` 로 넣는다. `pm --version` 과 판 고정 확인이
//! 이 값을 쓴다. 커밋이 바뀌면 다시 돌도록 HEAD·지금 가지 ref·packed-refs 파일에 `rerun-if-changed` 를 건다(있는 파일만. 없는 파일을
//! 걸면 cargo 가 빌드마다 다시 돌린다). git 이 없거나 checkout 이 아니면 빌드를 멈춘다(정체 없는 실행 파일은 판 고정과 맞댈 수 없다).
//! 네트워크를 쓰지 않는다.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

/// 커밋 값의 길이(SHA-1 16진수).
const COMMIT_HEX_LEN: usize = 40;
/// 멈춘 뒤 할 일.
const REMEDY: &str = "git 을 PATH 에 두고 이 저장소의 git checkout 안에서 다시 빌드한다(내려받은 소스 묶음에서는 빌드하지 않는다)";
/// 바깥에서 물려받으면 다른 저장소를 가리킬 수 있는 git 변수.
const REDIRECTING_GIT_VARIABLES: [&str; 4] = ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR"];

fn git(dir: &Path, args: &[&str]) -> Result<Option<String>, String> {
    let mut command = Command::new("git");
    command.arg("-C").arg(dir).args(args);
    for name in REDIRECTING_GIT_VARIABLES {
        command.env_remove(name);
    }
    let output = command.output().map_err(|error| format!("git 을 띄우지 못했다: {error}"))?;
    if !output.status.success() {
        return Ok(None);
    }
    let text = String::from_utf8(output.stdout).map_err(|_| format!("git {args:?} 출력이 UTF-8 이 아니다"))?;
    Ok(Some(text.trim_end_matches(['\n', '\r']).to_string()))
}

fn commit_of(dir: &Path) -> Result<String, String> {
    let head = git(dir, &["rev-parse", "HEAD"])?.ok_or_else(|| format!("{} 는 git checkout 이 아니다(git rev-parse HEAD 실패)", dir.display()))?;
    let is_hex = head.len() == COMMIT_HEX_LEN && head.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if !is_hex {
        return Err(format!("git rev-parse HEAD 값이 40자 16진수가 아니다: '{head}'"));
    }
    Ok(head)
}

/// 커밋이 바뀌면 바뀌는 파일들(있는 것만).
fn watched_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let git_path = |name: &str| git(dir, &["rev-parse", "--path-format=absolute", "--git-path", name]);
    let mut names = vec!["HEAD".to_string(), "packed-refs".to_string()];
    if let Some(branch) = git(dir, &["symbolic-ref", "-q", "HEAD"])? {
        names.push(branch);
    }
    let mut files = Vec::new();
    for name in names {
        if let Some(path) = git_path(&name)? {
            let path = PathBuf::from(path);
            if path.is_file() {
                files.push(path);
            }
        }
    }
    Ok(files)
}

fn main() -> ExitCode {
    let dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo 가 CARGO_MANIFEST_DIR 를 준다"));
    println!("cargo:rerun-if-changed=build.rs");
    let found = commit_of(&dir).and_then(|commit| Ok((commit, watched_files(&dir)?)));
    match found {
        Ok((commit, files)) => {
            for file in files {
                println!("cargo:rerun-if-changed={}", file.display());
            }
            println!("cargo:rustc-env=PM_BUILD_COMMIT={commit}");
            ExitCode::SUCCESS
        }
        Err(text) => {
            eprintln!("빌드 정체 실패: {text} — {REMEDY}");
            ExitCode::FAILURE
        }
    }
}
