//! 빌드 정체: 이 checkout 의 커밋을 `PM_BUILD_COMMIT` 로 넣는다(`build_commit.rs`, 데스크톱 앱과 같은 원본). `pm --version` 과 맞춘 판
//! 기록 확인이 이 값을 쓴다.

#[path = "build_commit.rs"]
mod build_commit;

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo 가 CARGO_MANIFEST_DIR 를 준다"));
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build_commit.rs");
    match build_commit::emit_build_commit(&dir) {
        Ok(()) => ExitCode::SUCCESS,
        Err(text) => {
            eprintln!("빌드 정체 실패: {text} — {}", build_commit::REMEDY);
            ExitCode::FAILURE
        }
    }
}
