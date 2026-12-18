//! `--log <파일>`: 이 실행의 출력 줄을 그 파일에 쓴다 (T-1159 설계 4.2절, 12장).
//!
//! Windows 의 `pm config manager` 는 관리자를 WMI 로 띄워 표준 핸들이 없다(창 하위 시스템). 그래서 관리자가 스스로 기록을 쓴다. 파일은
//! 덧붙여 쓰기로 연다(상대 경로는 작업 폴더 기준, 없으면 만든다). 주소 줄을 포함한 모든 출력 줄은 쓰자마자 flush 하고, 패닉 글도 그
//! 파일에 한 줄로 남긴다. 열지 못하면 실행은 종료 코드 1 로 끝난다(부르는 쪽).

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

/// 패닉 글 머리.
const PANIC_HEAD: &str = "[중단] 관리자가 멈췄다(panic)";

/// 줄을 쓰는 기록 파일.
pub struct LogFile {
    file: Mutex<File>,
}

impl LogFile {
    /// 덧붙여 쓰기로 연다(없으면 만든다).
    pub fn open(path: &Path) -> io::Result<LogFile> {
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(LogFile { file: Mutex::new(file) })
    }

    /// 한 줄을 쓰고 곧바로 flush 한다.
    pub fn line(&self, text: &str) -> io::Result<()> {
        let mut file = self.file.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        writeln!(file, "{text}").and_then(|()| file.flush())
    }
}

static INSTALLED: OnceLock<LogFile> = OnceLock::new();

/// 이 실행의 기록 파일로 정하고 패닉 글도 그 파일에 쓰게 한다. 한 실행에 한 번만 부른다(두 번째는 무시된다).
pub fn install(log: LogFile) {
    if INSTALLED.set(log).is_err() {
        return;
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(log) = INSTALLED.get() {
            let _unreportable = log.line(&panic_line(&info.to_string()));
        }
        previous(info);
    }));
}

/// 정한 기록 파일(없으면 None).
pub fn installed() -> Option<&'static LogFile> {
    INSTALLED.get()
}

/// 패닉 한 줄(여러 줄 글은 한 줄로 잇는다).
pub fn panic_line(message: &str) -> String {
    format!("{PANIC_HEAD}: {}", message.lines().collect::<Vec<_>>().join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("pm-manager-log-file-{name}-{}", std::process::id()));
        let _left_from_an_earlier_run = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("임시 폴더");
        dir
    }

    /// 덧붙여 쓰기(앞 바이트를 지우지 않는다), 줄마다 flush(닫기 전에 읽어도 줄이 있다), 없는 폴더는 열기 실패.
    #[test]
    fn the_log_file_appends_and_flushes_every_line() {
        let dir = scratch("append");
        let path = dir.join("manager.log");
        std::fs::write(&path, "앞 줄\n").expect("쓰기");
        let log = LogFile::open(&path).expect("열기");
        log.line("관리자 주소: http://127.0.0.1:5/").expect("줄");
        assert_eq!(std::fs::read_to_string(&path).expect("읽기"), "앞 줄\n관리자 주소: http://127.0.0.1:5/\n");
        log.line("둘째").expect("줄");
        assert_eq!(std::fs::read_to_string(&path).expect("읽기"), "앞 줄\n관리자 주소: http://127.0.0.1:5/\n둘째\n");
        assert!(LogFile::open(&dir.join("없는 폴더").join("x.log")).is_err());
        let _cleanup = std::fs::remove_dir_all(&dir);
    }

    /// 패닉 글은 머리와 한 줄이다.
    #[test]
    fn the_log_file_panic_line_is_one_line() {
        assert_eq!(panic_line("panicked at a.rs:1:2:\n깨짐"), "[중단] 관리자가 멈췄다(panic): panicked at a.rs:1:2: 깨짐");
    }
}
