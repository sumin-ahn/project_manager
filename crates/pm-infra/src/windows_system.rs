//! Windows 시스템 폴더와 오류 표시 방식 (T-1161).
//!
//! 엔진이 띄우는 Windows 시스템 명령(`whoami`, `icacls`, 검증·회귀 셸 `cmd.exe`)은 `system_dir()` 아래 절대경로로 띄운다. 자식 환경의
//! PATH 를 바꾸면 Rust 표준 라이브러리는 그 PATH 를 시스템 폴더보다 먼저 찾아, PATH 앞의 같은 이름 도구(Git 의 `usr\bin\whoami.exe` 등)가
//! 뜬다. 시스템 폴더를 얻지 못하면 엔진 오류이고 이름만으로 다시 띄우지 않는다.
//!
//! 오류 표시 방식(`SetErrorMode`)의 기본값 0 에서는 올바른 실행 파일이 아닌 것을 띄우면 Windows 가 오류 창을 띄우고 닫힐 때까지
//! `CreateProcess` 가 돌아오지 않는다. `fail_fast_error_mode()` 를 프로세스 시작 때 한 번 불러 바로 띄우기 실패로 돌아오게 한다(자식이
//! 물려받는다). 손으로 적은 kernel32 선언이다(다른 모듈과 같은 꼴, 의존 없음).
#![cfg(windows)]

use crate::fs::{io_type_name, os_error_text};
use pm_core::exit::EngineError;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

/// 첫 호출의 버퍼 크기(UTF-16 단위, `MAX_PATH`).
const SYSTEM_DIR_FIRST_BUFFER: usize = 260;
/// 오류 표시 방식: 심각한 오류 창을 띄우지 않는다.
const SEM_FAILCRITICALERRORS: u32 = 0x0001;
/// 오류 표시 방식: 파일을 찾지 못한 창을 띄우지 않는다.
const SEM_NOOPENFILEERRORBOX: u32 = 0x8000;

#[link(name = "kernel32")]
extern "system" {
    fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    fn GetErrorMode() -> u32;
    fn SetErrorMode(mode: u32) -> u32;
}

/// 시스템 폴더(`GetSystemDirectoryW`, 보통 `C:\Windows\System32`). 환경 변수와 상관없다. 0 을 돌려주면 OS 오류를 엔진 오류로 낸다.
/// 버퍼가 모자라면 돌려준 크기로 한 번 더 부른다.
pub fn system_dir() -> Result<PathBuf, EngineError> {
    let mut buffer = vec![0u16; SYSTEM_DIR_FIRST_BUFFER];
    for _attempt in 0..2 {
        let size = u32::try_from(buffer.len()).map_err(|_| EngineError::new("OSError", "시스템 폴더 버퍼가 너무 크다"))?;
        // SAFETY: 버퍼는 size 칸이고 함수는 그 안에만 쓴다.
        let written = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), size) } as usize;
        if written == 0 {
            let error = std::io::Error::last_os_error();
            return Err(EngineError::new(io_type_name(&error), os_error_text(&error)));
        }
        if written < buffer.len() {
            return Ok(PathBuf::from(OsString::from_wide(&buffer[..written])));
        }
        buffer = vec![0u16; written];
    }
    Err(EngineError::new("OSError", "시스템 폴더 경로의 길이가 두 번 모두 버퍼보다 길다"))
}

/// 이 프로세스의 오류 표시 방식에 `SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX` 를 더한다(부모가 준 다른 비트는 남긴다). 자식이
/// 물려받는다.
pub fn fail_fast_error_mode() {
    // SAFETY: 인자 없는 조회와 값 하나를 받는 설정이다.
    unsafe {
        SetErrorMode(GetErrorMode() | SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX);
    }
}
