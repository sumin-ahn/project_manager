//! 올바르지 않은 실행 파일을 띄우는 길이 멈추지 않고 띄우기 실패로 끝난다(T-1161). PATH 맨 앞 폴더에 글자 파일 하나(Windows `codex.exe`,
//! Unix 는 실행 권한 없는 `codex`)를 두고 `pm config delegate models --harness codex --json` 을 부른다. Windows 는 PATH 찾기가 실행 권한을
//! 보지 않아 그 파일을 띄우고, 오류 표시 방식이 켜져 있으면 바로 "올바른 Win32 응용 프로그램이 아니다" 로 실패한다(꺼져 있으면 오류 창
//! 때문에 돌아오지 않는다). Unix 는 실행 권한 없는 파일을 찾지 않아 실행 파일 없음 오류로 끝난다. 실제 하네스는 띄우지 않는다(나머지
//! PATH 는 실제 하네스 폴더를 뺀 것).

use crate::common;
use crate::slot_home::{Layout, SlotHome};
use std::time::{Duration, Instant};

/// 끝나기를 기다리는 한도(멈추면 이 시간 뒤 자기 자식만 끊고 실패한다).
const LAUNCH_FAILURE_LIMIT: Duration = Duration::from_secs(30);
/// 끝났는지 보는 간격.
const EXIT_POLL: Duration = Duration::from_millis(50);
/// 글자 파일 이름.
#[cfg(windows)]
const NOT_AN_EXECUTABLE: &str = "codex.exe";
#[cfg(not(windows))]
const NOT_AN_EXECUTABLE: &str = "codex";

#[test]
fn a_text_file_on_path_fails_to_launch_without_hanging() {
    let home = SlotHome::new("launch-failure", Layout::N);
    let bin = home.tmp.0.join("not-an-executable");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join(NOT_AN_EXECUTABLE), "this is not a program\n").unwrap();
    let joined = std::env::join_paths(std::iter::once(bin.clone()).chain(common::harness_free_path())).unwrap();
    let mut command = home.command(&["config", "delegate", "models", "--harness", "codex", "--json"]);
    command.env("PATH", joined).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let mut child = command.spawn().unwrap();
    let started = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if started.elapsed() > LAUNCH_FAILURE_LIMIT {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("{}초 안에 끝나지 않았다(띄우기가 멈춤)", LAUNCH_FAILURE_LIMIT.as_secs());
        }
        std::thread::sleep(EXIT_POLL);
    }
    let output = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&output.stderr);
    assert_ne!(output.status.code(), Some(0), "{err}");
    assert!(err.contains("codex"), "{err}");
}
