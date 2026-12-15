//! 출하 파일을 실행 파일에 넣는 빌드 단계 — 모으기·확인·표 만들기는 `src/shipped_collect.rs` 가 한다. 실패하면 첫 실패의 글을
//! 표준 오류에 쓰고 1 로 끝난다(cargo 빌드 실패, 실행 파일이 생기지 않는다).

#[path = "src/shipped_collect.rs"]
mod shipped_collect;

use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo 가 주는 CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo 가 주는 OUT_DIR"));
    // 공개 제품 뿌리. canonicalize 하지 않는다(Windows 의 `\\?\` 경로를 피한다).
    let root = manifest_dir.join("..").join("..");
    let collected = match shipped_collect::collect(&root) {
        Ok(collected) => collected,
        Err(error) => exit_with(&error.to_string()),
    };
    if let Err(error) = shipped_collect::write_out(&collected, &out_dir) {
        exit_with(&format!("{}: {error}", out_dir.display()));
    }
    for path in &collected.rerun {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

fn exit_with(message: &str) -> ! {
    eprintln!("출하 파일 넣기 실패: {message}");
    std::process::exit(1)
}
