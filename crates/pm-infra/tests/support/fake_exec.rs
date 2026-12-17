//! 시험용 가짜 실행 파일 쓰기(여러 시험 파일이 `#[path]` 로 함께 쓴다).
//!
//! 이 프로세스가 파일을 쓰기로 열어 둔 사이에 다른 시험 스레드가 자식을 fork 하면, 그 자식이 exec 로 기술자를 닫기 전까지
//! 쓰기 기술자 사본을 쥔다. 그때 그 파일을 실행하면 커널이 ETXTBSY(Errno 26)를 낸다. 쓰기를 자식 프로세스(`cat`)에 맡기면
//! 쓰기 기술자가 이 프로세스에 생기지 않아 다른 스레드의 fork 가 물려받을 것이 없다. Windows 는 이 경합이 없어 그대로 쓴다.
#![allow(dead_code)]

use std::path::Path;

/// `path` 에 `contents` 를 쓰고 실행 권한(0o755)을 준다(Unix). 쓰기는 자식 프로세스가 한다.
pub fn write_executable(path: &Path, contents: impl AsRef<[u8]>) {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let mut child = Command::new("/bin/sh")
            .args(["-c", r#"cat > "$1" && chmod 755 "$1""#, "sh"])
            .arg(path)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(contents.as_ref()).unwrap();
        assert!(child.wait().unwrap().success(), "가짜 실행 파일을 쓰지 못했다: {}", path.display());
    }
    #[cfg(not(unix))]
    std::fs::write(path, contents).unwrap();
}

/// `from` 을 `to` 로 복사한다(Unix 는 자식 프로세스 `cp` 가 쓴다. 까닭은 머리 주석). 새 파일의 권한 비트는 `from` 의 것이다.
pub fn copy_executable(from: &Path, to: &Path) {
    #[cfg(unix)]
    {
        let status = std::process::Command::new("/bin/sh").args(["-c", r#"cp -- "$1" "$2""#, "sh"]).arg(from).arg(to).status().unwrap();
        assert!(status.success(), "실행 파일을 복사하지 못했다: {} -> {}", from.display(), to.display());
    }
    #[cfg(not(unix))]
    std::fs::copy(from, to).unwrap();
}
