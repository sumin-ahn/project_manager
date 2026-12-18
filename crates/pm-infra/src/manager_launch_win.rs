//! Windows 관리자 손잡이와 콘솔 출력 풀기 (Python `_OutsideJobChild`, `encoding="oem"`, T-1159 설계 12장).
//!
//! WMI 가 멈춘 채 만든 관리자 프로세스를 `OpenProcess` 로 열고 스레드를 깨운다(`process::win::resume_threads`). 열기 전에 끝나 종료
//! 코드를 잃는 일이 없다. 손으로 적은 kernel32 선언이다(의존 없음).
#![allow(non_snake_case)]

use crate::manager_launch::LaunchedManager;
use pm_core::manager_launch_rules::EarlyEnd;
use std::ffi::c_void;
use std::io;

type Handle = *mut c_void;
const SYNCHRONIZE: u32 = 0x0010_0000;
const PROCESS_TERMINATE: u32 = 0x0001;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 0x0000_0102;
/// 끊은 관리자가 받는 종료 코드.
const TERMINATED_EXIT_CODE: u32 = 1;
/// `MultiByteToWideChar` 의 OEM 코드 페이지(CP_OEMCP).
const CP_OEMCP: u32 = 1;

#[link(name = "kernel32")]
extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
    fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
    fn GetExitCodeProcess(handle: Handle, code: *mut u32) -> i32;
    fn TerminateProcess(handle: Handle, code: u32) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn MultiByteToWideChar(code_page: u32, flags: u32, text: *const u8, length: i32, wide: *mut u16, wide_length: i32) -> i32;
}

/// WMI 가 만든 관리자 프로세스의 손잡이. 버려질 때 손잡이만 닫는다(프로세스는 그대로).
pub(crate) struct OutsideProcess {
    handle: Handle,
    exited: bool,
}

impl OutsideProcess {
    /// 손잡이를 열고 스레드를 깨운다. 열지 못하면 사유 글(멈춘 프로세스는 끊을 손잡이가 없어 남는다), 깨우지 못하면 끊고 사유 글.
    pub(crate) fn open_and_resume(pid: u32) -> Result<OutsideProcess, String> {
        // SAFETY: 값 인자만 넘긴다. 돌려받은 손잡이는 이 값이 닫는다.
        let handle = unsafe { OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE, 0, pid) };
        if handle.is_null() {
            return Err(format!("프로세스 손잡이를 열지 못했다: {}", io::Error::last_os_error()));
        }
        let mut process = OutsideProcess { handle, exited: false };
        if let Err(error) = crate::process::win::resume_threads(pid) {
            let _ = process.terminate();
            return Err(format!("스레드를 깨우지 못했다: {error}"));
        }
        Ok(process)
    }
}

impl LaunchedManager for OutsideProcess {
    fn ended(&mut self) -> io::Result<Option<EarlyEnd>> {
        // SAFETY: 살아 있는 손잡이다.
        match unsafe { WaitForSingleObject(self.handle, 0) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_OBJECT_0 => {
                let mut code: u32 = 0;
                // SAFETY: 살아 있는 손잡이와 지역 값이다.
                if unsafe { GetExitCodeProcess(self.handle, &mut code) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                self.exited = true;
                Ok(Some(EarlyEnd::Code(code as i32)))
            }
            _ => Err(io::Error::last_os_error()),
        }
    }

    fn terminate(&mut self) -> io::Result<()> {
        if self.exited {
            return Ok(());
        }
        // SAFETY: 살아 있는 손잡이다.
        if unsafe { TerminateProcess(self.handle, TERMINATED_EXIT_CODE) } == 0 {
            let error = io::Error::last_os_error();
            // 이미 끝난 프로세스면(접근 거부로 돌아온다) 끝 판정이 답한다.
            if matches!(self.ended(), Ok(Some(_))) {
                return Ok(());
            }
            return Err(error);
        }
        // SAFETY: 살아 있는 손잡이다. 끊긴 프로세스가 끝날 때까지 기다린다.
        unsafe { WaitForSingleObject(self.handle, u32::MAX) };
        self.exited = true;
        Ok(())
    }
}

impl Drop for OutsideProcess {
    fn drop(&mut self) {
        // SAFETY: 이 값이 연 손잡이를 한 번 닫는다(프로세스는 그대로다).
        unsafe { CloseHandle(self.handle) };
    }
}

/// 콘솔 출력 바이트를 OEM 코드 페이지로 푼다(PowerShell 이 오류 글을 그 코드 페이지로 낸다). 풀지 못하면 UTF-8 손실 풀기.
pub(crate) fn decode_oem(bytes: &[u8]) -> String {
    let Ok(length) = i32::try_from(bytes.len()) else { return String::from_utf8_lossy(bytes).into_owned() };
    if length == 0 {
        return String::new();
    }
    // SAFETY: 길이를 맞춘 입력과 빈 출력(길이 묻기)이다.
    let needed = unsafe { MultiByteToWideChar(CP_OEMCP, 0, bytes.as_ptr(), length, std::ptr::null_mut(), 0) };
    if needed <= 0 {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let mut wide = vec![0u16; needed as usize];
    // SAFETY: 출력 버퍼 길이는 위에서 물은 값이다.
    let written = unsafe { MultiByteToWideChar(CP_OEMCP, 0, bytes.as_ptr(), length, wide.as_mut_ptr(), needed) };
    if written <= 0 {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    String::from_utf16_lossy(&wide[..written as usize])
}
