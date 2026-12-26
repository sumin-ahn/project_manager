// 세션 시험이 쓰는 가짜 하네스와, 시험이 띄우는 표준 라이브러리만 쓰는 가짜 프로그램.
//
// 가짜 하네스는 `examples/fake_harness.rs` 를 이 시험 프로세스가 `rustc` 로 한 번 컴파일한 실행 파일이고, 감싼 실행 파일(`codex`, `claude`,
// `opencode`, `agy`)이 상태 폴더 경로를 박아 부른다(하네스의 자식 환경은 허용 목록으로 줄여 환경 변수로 넘기지 않는다). `cargo test -p pm-cli
// --test it <이름>::` 하나만 돌려도 찾을 수 있게 cargo 의 예제 빌드에 기대지 않는다. 실제 하네스는 띄우지 않는다.
#![allow(dead_code)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

pub const HARNESSES: [&str; 4] = ["codex", "claude", "opencode", "agy"];
const FAKE_SOURCE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/fake_harness.rs");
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

/// 가짜 하네스 실행 파일(이 프로세스에서 한 번 컴파일).
pub fn fake_harness_exe() -> &'static Path {
    static EXE: OnceLock<PathBuf> = OnceLock::new();
    EXE.get_or_init(|| compile_fake("fake_harness", FAKE_SOURCE))
}

/// 표준 라이브러리만 쓰는 가짜 프로그램 하나를 컴파일한다.
pub fn compile_fake(name: &str, source: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{}-{}", name.replace('_', "-"), std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let exe = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let output = Command::new(rustc()).args(["--edition", EDITION, "--crate-name", name, "-o"]).arg(&exe).arg(source).output().unwrap();
    assert!(output.status.success(), "{name} 컴파일 실패: {}", String::from_utf8_lossy(&output.stderr));
    assert!(output.stderr.is_empty(), "{name} 컴파일 경고: {}", String::from_utf8_lossy(&output.stderr));
    exe
}

/// 감싼 실행 파일들을 `bin` 에 만든다(POSIX `#!/bin/sh` + `exec`, Windows `.cmd`).
pub fn install(bin: &Path, state: &Path, exe: &Path) {
    std::fs::create_dir_all(bin).unwrap();
    std::fs::create_dir_all(state).unwrap();
    for name in HARNESSES {
        #[cfg(unix)]
        crate::common::fake_exec::write_executable(&bin.join(name), format!("#!/bin/sh\nexec '{}' {name} '{}' \"$@\"\n", exe.display(), state.display()));
        #[cfg(windows)]
        std::fs::write(bin.join(format!("{name}.cmd")), format!("@\"{}\" {name} \"{}\" %*\r\n", exe.display(), state.display())).unwrap();
    }
}
