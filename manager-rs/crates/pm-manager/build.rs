//! 빌드 정체(`PM_BUILD_COMMIT`, 엔진 `crates/pm-cli/build_commit.rs` 를 그대로 넣는다: `--version` 이 `pm-desktop <판> (<커밋>)` 이다)와
//! 화면 산출물 표.
//!
//! 화면 산출물 폴더(`manager-rs/target/ui-dist`, 개발 도구 `pm-manager-dev build` 가 쓰는 자리)의 파일을 실행 파일에 넣는 표를
//! `$OUT_DIR/ui_files.rs` 에 쓴다. 표는 `(상대 경로, include_bytes!(절대 경로))` 를 이름 순으로 늘어놓은 것이고 상대 경로는 `/` 로
//! 잇는다. `index.html` 이 파일이 아니거나, UTF-8 이 아닌 이름·심볼릭 링크·특수 파일이 있으면 빌드를 실패시킨다(건너뛰지 않는다).
//! 경로 글은 `include_bytes!` 인자로만 쓰여 실행 파일에 남지 않는다.

#[path = "../../../crates/pm-cli/build_commit.rs"]
mod build_commit;

use std::fs;
use std::path::{Path, PathBuf};

/// crate 폴더에서 화면 산출물 폴더까지.
const DIST_FROM_MANIFEST: [&str; 4] = ["..", "..", "target", "ui-dist"];
const INDEX_NAME: &str = "index.html";
const OUTPUT_NAME: &str = "ui_files.rs";
const NAME_SEPARATOR: &str = "/";

fn fail(message: String) -> ! {
    panic!("{message}");
}

fn collect(folder: &Path, prefix: &str, files: &mut Vec<(String, PathBuf)>) {
    let entries = fs::read_dir(folder).unwrap_or_else(|error| fail(format!("화면 산출물 폴더를 읽지 못했다: {} ({error})", folder.display())));
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry.unwrap_or_else(|error| fail(format!("화면 산출물 폴더를 읽지 못했다: {} ({error})", folder.display())));
        paths.push(entry.path());
    }
    paths.sort();
    println!("cargo:rerun-if-changed={}", folder.display());
    for path in paths {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_else(|| fail(format!("화면 산출물 파일 이름이 UTF-8 이 아니다: {}", path.display())));
        let relative = format!("{prefix}{name}");
        let kind = fs::symlink_metadata(&path)
            .unwrap_or_else(|error| fail(format!("화면 산출물을 읽지 못했다: {} ({error})", path.display())))
            .file_type();
        if kind.is_dir() {
            collect(&path, &format!("{relative}{NAME_SEPARATOR}"), files);
        } else if kind.is_file() {
            println!("cargo:rerun-if-changed={}", path.display());
            files.push((relative, path));
        } else {
            fail(format!("화면 산출물에 일반 파일도 폴더도 아닌 항목이 있다: {}", path.display()));
        }
    }
}

fn main() {
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_else(|| fail("CARGO_MANIFEST_DIR 가 없다".into())));
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../../crates/pm-cli/build_commit.rs");
    if let Err(text) = build_commit::emit_build_commit(&manifest) {
        fail(format!("빌드 정체 실패: {text} — {}", build_commit::REMEDY));
    }
    let dist = DIST_FROM_MANIFEST.iter().fold(manifest, |path, part| path.join(part));
    if !dist.join(INDEX_NAME).is_file() {
        fail(format!("화면 산출물이 없다: {} (먼저 cargo run --manifest-path manager-rs/Cargo.toml --locked -p pm-manager-dev -- build)", dist.display()));
    }
    let mut files = Vec::new();
    collect(&dist, "", &mut files);
    let mut code = String::from("pub static FILES: &[(&str, &[u8])] = &[\n");
    for (relative, path) in &files {
        code.push_str(&format!("    ({relative:?}, include_bytes!({:?})),\n", path.display().to_string()));
    }
    code.push_str("];\n");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_else(|| fail("OUT_DIR 가 없다".into()))).join(OUTPUT_NAME);
    fs::write(&out, code).unwrap_or_else(|error| fail(format!("화면 표를 쓰지 못했다: {} ({error})", out.display())));
}
