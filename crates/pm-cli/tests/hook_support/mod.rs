// 훅 명령 글·OpenCode 플러그인 시험의 가짜 `pm`(`examples/hook_fake_pm.rs`)과 실제 `pm` 을 PATH 폴더에 놓는 도우미
// (`tests/shipped_hook_commands.rs`·`tests/opencode_plugin.rs` 가 함께 쓴다). 가짜 `pm` 은 이 시험 프로세스가 `rustc` 로 한 번
// 컴파일한다(`cargo test -p pm-cli --test it <이름>::` 하나만 돌려도 찾을 수 있게 cargo 의 예제 빌드에 기대지 않는다).
#![allow(dead_code)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

const FAKE_SOURCE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/hook_fake_pm.rs");
const EDITION: &str = "2021";

/// `rustc` 경로 — `RUSTC`, cargo 실행 파일 옆, PATH 차례.
fn rustc() -> OsString {
    if let Some(rustc) = std::env::var_os("RUSTC") {
        return rustc;
    }
    if let Some(cargo) = std::env::var_os("CARGO") {
        let sibling = Path::new(&cargo).with_file_name(if cfg!(windows) { "rustc.exe" } else { "rustc" });
        if sibling.is_file() {
            return sibling.into_os_string();
        }
    }
    OsString::from("rustc")
}

/// 가짜 `pm` 실행 파일(이 프로세스에서 한 번 컴파일).
pub fn fake_pm_exe() -> &'static Path {
    static EXE: OnceLock<PathBuf> = OnceLock::new();
    EXE.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("hook-fake-pm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join(if cfg!(windows) { "hook_fake_pm.exe" } else { "hook_fake_pm" });
        let output = Command::new(rustc()).args(["--edition", EDITION, "--crate-name", "hook_fake_pm", "-o"]).arg(&exe).arg(FAKE_SOURCE).output().unwrap();
        assert!(output.status.success(), "가짜 pm 컴파일 실패: {}", String::from_utf8_lossy(&output.stderr));
        assert!(output.stderr.is_empty(), "가짜 pm 컴파일 경고: {}", String::from_utf8_lossy(&output.stderr));
        exe
    })
}

/// `exe` 를 PATH 에 넣을 폴더 `dir` 에 이 OS 의 pm 이름(`pm`, Windows `pm.exe`)으로 복사한다(권한 비트도 복사된다).
pub fn place_pm(dir: &Path, exe: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let target = dir.join(if cfg!(windows) { "pm.exe" } else { "pm" });
    crate::common::fake_exec::copy_executable(exe, &target);
    target
}

/// 실행 파일 옆 거동 파일(`<이름>.rc` 등)을 쓴다.
pub fn set_mode(binary: &Path, extension: &str, text: &str) {
    std::fs::write(binary.with_extension(extension), text).unwrap();
}
