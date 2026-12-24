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

use crate::fs::{os_error_text, OS_ERROR_KIND};
use pm_core::exit::EngineError;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

/// 첫 호출의 버퍼 크기(UTF-16 단위, `MAX_PATH`).
const SYSTEM_DIR_FIRST_BUFFER: usize = 260;
/// 오류 표시 방식: 심각한 오류 창을 띄우지 않는다.
const SEM_FAILCRITICALERRORS: u32 = 0x0001;
/// `GetStdHandle` 의 표준 입력, 출력, 오류(-10, -11, -12).
const STD_HANDLES: [u32; 3] = [0xFFFF_FFF6, 0xFFFF_FFF5, 0xFFFF_FFF4];
const HANDLE_FLAG_INHERIT: u32 = 1;
/// 오류 표시 방식: 파일을 찾지 못한 창을 띄우지 않는다.
const SEM_NOOPENFILEERRORBOX: u32 = 0x8000;

#[link(name = "kernel32")]
extern "system" {
    fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    fn GetErrorMode() -> u32;
    fn SetErrorMode(mode: u32) -> u32;
    fn GetStdHandle(which: u32) -> *mut std::ffi::c_void;
    fn SetHandleInformation(handle: *mut std::ffi::c_void, mask: u32, flags: u32) -> i32;
}

/// 시스템 폴더(`GetSystemDirectoryW`, 보통 `C:\Windows\System32`). 환경 변수와 상관없다. 0 을 돌려주면 OS 오류를 엔진 오류로 낸다.
/// 버퍼가 모자라면 돌려준 크기로 한 번 더 부른다.
pub fn system_dir() -> Result<PathBuf, EngineError> {
    let mut buffer = vec![0u16; SYSTEM_DIR_FIRST_BUFFER];
    for _attempt in 0..2 {
        let size = u32::try_from(buffer.len()).map_err(|_| EngineError::new("OS 오류", "시스템 폴더 버퍼가 너무 크다"))?;
        // SAFETY: 버퍼는 size 칸이고 함수는 그 안에만 쓴다.
        let written = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), size) } as usize;
        if written == 0 {
            let error = std::io::Error::last_os_error();
            return Err(EngineError::new(OS_ERROR_KIND, os_error_text(&error)));
        }
        if written < buffer.len() {
            return Ok(PathBuf::from(OsString::from_wide(&buffer[..written])));
        }
        buffer = vec![0u16; written];
    }
    Err(EngineError::new("OS 오류", "시스템 폴더 경로의 길이가 두 번 모두 버퍼보다 길다"))
}

/// 이 프로세스의 오류 표시 방식에 `SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX` 를 더한다(부모가 준 다른 비트는 남긴다). 자식이
/// 물려받는다.
pub fn fail_fast_error_mode() {
    // SAFETY: 인자 없는 조회와 값 하나를 받는 설정이다.
    unsafe {
        SetErrorMode(GetErrorMode() | SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX);
    }
}

/// 이 프로세스의 표준 손잡이를 자식이 저절로 물려받지 않게 한다. Windows 의 자식은 물려받을 수 있는 손잡이를 모두 받으므로, 하네스가 띄워 둔
/// 서비스가 `pm` 의 출력 파이프를 쥔 채 남으면 `pm` 을 부른 쪽이 출력의 끝을 기다리며 멈춘다. 자식에게 물려주는 자리(`Stdio::inherit`)는
/// 표준 라이브러리가 따로 복제해 넘긴다. 콘솔이나 손잡이가 없는 프로세스에서는 바꿀 것이 없다.
pub fn keep_std_handles_from_children() {
    for which in STD_HANDLES {
        // SAFETY: 이 프로세스의 표준 손잡이에 표시 하나를 끈다. 없거나 틀린 손잡이면 아무것도 하지 않고 0 을 돌려준다.
        unsafe {
            SetHandleInformation(GetStdHandle(which), HANDLE_FLAG_INHERIT, 0);
        }
    }
}
