//! Windows 사용자 환경 변수 값 읽기·쓰기와 바뀜 알림 (T-1181 S5절 PATH 단계).
//!
//! HKCU 아래 키의 글 값(`REG_SZ`·`REG_EXPAND_SZ`)을 읽고 읽은 종류 그대로 쓴다. 바꾼 뒤 `WM_SETTINGCHANGE`("Environment")를
//! `SendMessageTimeoutW`(`HWND_BROADCAST`, `SMTO_ABORTIFHUNG`, 5초)로 알린다. `setx` 를 쓰지 않는다. 레지스트리 읽기·쓰기 실패는 엔진
//! 오류다. 손으로 적은 advapi32·user32 선언이다(다른 모듈과 같은 꼴, 의존 없음).
#![allow(non_snake_case)]

use crate::fs::{io_type_name, os_error_text};
use pm_core::exit::{EngineError, PmError};
use std::ffi::c_void;

/// 사용자 환경 변수 키(HKCU 아래).
pub const ENVIRONMENT_KEY: &str = "Environment";
/// 사용자 PATH 값 이름.
pub const PATH_VALUE: &str = "Path";

type Hkey = *mut c_void;

/// `HKEY_CURRENT_USER` — `(HKEY)(ULONG_PTR)(LONG)0x80000001`(부호 늘림).
fn current_user() -> Hkey {
    (0x8000_0001_u32 as i32) as isize as Hkey
}

const KEY_QUERY_VALUE: u32 = 0x0001;
const KEY_SET_VALUE: u32 = 0x0002;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const ERROR_SUCCESS: i32 = 0;
const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_MORE_DATA: i32 = 234;
/// 값 크기를 다시 물어보는 횟수(읽는 사이 다른 프로그램이 값을 늘린 경우).
const READ_ATTEMPTS: usize = 3;
const HWND_BROADCAST: isize = 0xffff;
const WM_SETTINGCHANGE: u32 = 0x001A;
const SMTO_ABORTIFHUNG: u32 = 0x0002;
/// 알림 방송의 창 하나당 상한(밀리초).
const BROADCAST_TIMEOUT_MS: u32 = 5_000;

#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(hkey: Hkey, sub_key: *const u16, options: u32, sam_desired: u32, result: *mut Hkey) -> i32;
    fn RegQueryValueExW(hkey: Hkey, value_name: *const u16, reserved: *mut u32, value_type: *mut u32, data: *mut u8, data_len: *mut u32) -> i32;
    fn RegSetValueExW(hkey: Hkey, value_name: *const u16, reserved: u32, value_type: u32, data: *const u8, data_len: u32) -> i32;
    fn RegCloseKey(hkey: Hkey) -> i32;
    #[cfg(test)]
    fn RegCreateKeyExW(
        hkey: Hkey,
        sub_key: *const u16,
        reserved: u32,
        class: *const u16,
        options: u32,
        sam_desired: u32,
        security: *const c_void,
        result: *mut Hkey,
        disposition: *mut u32,
    ) -> i32;
    #[cfg(test)]
    fn RegDeleteTreeW(hkey: Hkey, sub_key: *const u16) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn SendMessageTimeoutW(hwnd: isize, msg: u32, wparam: usize, lparam: isize, flags: u32, timeout: u32, result: *mut usize) -> isize;
}

/// 글 값의 종류 — 읽은 종류 그대로 쓴다(값이 없으면 새로 쓸 종류는 `Expand`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueKind {
    Plain,
    Expand,
}

impl ValueKind {
    fn code(self) -> u32 {
        match self {
            ValueKind::Plain => REG_SZ,
            ValueKind::Expand => REG_EXPAND_SZ,
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn registry_error(status: i32, what: &str) -> PmError {
    let error = std::io::Error::from_raw_os_error(status);
    PmError::Engine(EngineError::new(io_type_name(&error), format!("{what}: {}", os_error_text(&error))))
}

/// 연 키 — 버려질 때 닫는다.
struct OpenKey(Hkey);

impl Drop for OpenKey {
    fn drop(&mut self) {
        // SAFETY: 이 값이 연 키 손잡이다.
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

fn open(sub_key: &str, access: u32) -> Result<OpenKey, PmError> {
    let name = wide(sub_key);
    let mut key: Hkey = std::ptr::null_mut();
    // SAFETY: 이름은 NUL 로 끝나고 결과 자리는 이 함수의 변수다.
    let status = unsafe { RegOpenKeyExW(current_user(), name.as_ptr(), 0, access, &mut key) };
    if status != ERROR_SUCCESS {
        return Err(registry_error(status, &format!("HKCU\\{sub_key} 를 열지 못했다")));
    }
    Ok(OpenKey(key))
}

/// HKCU `sub_key` 의 글 값(값이 없으면 None). 글 종류가 아니거나 UTF-16 이 아니면 엔진 오류다.
pub fn read_user_value(sub_key: &str, value: &str) -> Result<Option<(String, ValueKind)>, PmError> {
    let key = open(sub_key, KEY_QUERY_VALUE)?;
    let name = wide(value);
    let what = format!("HKCU\\{sub_key} 의 {value} 를 읽지 못했다");
    let mut size: u32 = 0;
    for _attempt in 0..READ_ATTEMPTS {
        let mut kind: u32 = 0;
        // SAFETY: 크기만 묻는다(자료 자리 null).
        let status = unsafe { RegQueryValueExW(key.0, name.as_ptr(), std::ptr::null_mut(), &mut kind, std::ptr::null_mut(), &mut size) };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status != ERROR_SUCCESS {
            return Err(registry_error(status, &what));
        }
        let mut buffer = vec![0u16; (size as usize).div_ceil(2) + 1];
        let mut filled = u32::try_from(buffer.len() * 2).map_err(|_| PmError::Engine(EngineError::new("OSError", format!("{what}: 값이 너무 크다"))))?;
        // SAFETY: 버퍼는 filled 바이트이고 함수는 그 안에만 쓴다.
        let status = unsafe { RegQueryValueExW(key.0, name.as_ptr(), std::ptr::null_mut(), &mut kind, buffer.as_mut_ptr().cast::<u8>(), &mut filled) };
        if status == ERROR_MORE_DATA {
            size = filled;
            continue;
        }
        if status != ERROR_SUCCESS {
            return Err(registry_error(status, &what));
        }
        let kind = match kind {
            REG_SZ => ValueKind::Plain,
            REG_EXPAND_SZ => ValueKind::Expand,
            other => return Err(PmError::Engine(EngineError::new("OSError", format!("{what}: 글 값이 아니다(종류 {other})")))),
        };
        buffer.truncate(filled as usize / 2);
        while buffer.last() == Some(&0) {
            buffer.pop();
        }
        let text = String::from_utf16(&buffer).map_err(|_| PmError::Engine(EngineError::new("UnicodeDecodeError", format!("{what}: UTF-16 이 아니다"))))?;
        return Ok(Some((text, kind)));
    }
    Err(PmError::Engine(EngineError::new("OSError", format!("{what}: 읽는 동안 값이 계속 바뀌었다"))))
}

/// HKCU `sub_key` 의 글 값을 쓴다(그 종류로).
pub fn write_user_value(sub_key: &str, value: &str, text: &str, kind: ValueKind) -> Result<(), PmError> {
    let key = open(sub_key, KEY_SET_VALUE)?;
    let name = wide(value);
    let data = wide(text);
    let bytes = u32::try_from(data.len() * 2).map_err(|_| PmError::Engine(EngineError::new("OSError", "쓸 값이 너무 크다")))?;
    // SAFETY: 자료는 bytes 바이트의 NUL 로 끝나는 UTF-16 이다.
    let status = unsafe { RegSetValueExW(key.0, name.as_ptr(), 0, kind.code(), data.as_ptr().cast::<u8>(), bytes) };
    if status != ERROR_SUCCESS {
        return Err(registry_error(status, &format!("HKCU\\{sub_key} 의 {value} 를 쓰지 못했다")));
    }
    Ok(())
}

/// 환경 변수가 바뀌었다고 창마다 알린다(응답 없는 창은 건너뛴다). 실패하면 엔진 오류다.
pub fn broadcast_environment_change() -> Result<(), PmError> {
    let area = wide(ENVIRONMENT_KEY);
    let mut result: usize = 0;
    // SAFETY: lparam 은 이 호출 동안 사는 NUL 로 끝나는 UTF-16 이다.
    let sent = unsafe {
        SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, area.as_ptr() as isize, SMTO_ABORTIFHUNG, BROADCAST_TIMEOUT_MS, &mut result)
    };
    if sent == 0 {
        let error = std::io::Error::last_os_error();
        return Err(PmError::Engine(EngineError::new(io_type_name(&error), format!("환경 변수 바뀜 알림을 보내지 못했다: {}", os_error_text(&error)))));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 시험 전용 임시 키 — 버려질 때 지운다.
    struct TempKey(String);

    impl TempKey {
        fn new() -> TempKey {
            let name = format!("Software\\project_manager_test-{}-{}", std::process::id(), crate::random::uuid4_hex().unwrap());
            let wide_name = wide(&name);
            let mut key: Hkey = std::ptr::null_mut();
            let mut disposition: u32 = 0;
            // SAFETY: 이름은 NUL 로 끝나고 결과 자리는 이 함수의 변수다.
            let status = unsafe {
                RegCreateKeyExW(current_user(), wide_name.as_ptr(), 0, std::ptr::null(), 0, KEY_QUERY_VALUE | KEY_SET_VALUE, std::ptr::null(), &mut key, &mut disposition)
            };
            assert_eq!(status, ERROR_SUCCESS, "임시 키 만들기");
            drop(OpenKey(key));
            TempKey(name)
        }
    }

    impl Drop for TempKey {
        fn drop(&mut self) {
            let name = wide(&self.0);
            // SAFETY: 이름은 NUL 로 끝난다.
            unsafe {
                RegDeleteTreeW(current_user(), name.as_ptr());
            }
        }
    }

    /// 임시 키에서 — 없는 값은 None, 쓴 값과 종류(`REG_SZ`·`REG_EXPAND_SZ`)를 그대로 읽는다, 한글과 `%이름%` 도 그대로. 사용자
    /// PATH(`Environment`)는 건드리지 않는다.
    #[test]
    fn temporary_key_round_trip_keeps_the_kind() {
        let key = TempKey::new();
        assert_eq!(read_user_value(&key.0, PATH_VALUE).unwrap(), None);
        let text = r"C:\x;%LOCALAPPDATA%\project_manager\bin;D:\한글";
        write_user_value(&key.0, PATH_VALUE, text, ValueKind::Expand).unwrap();
        assert_eq!(read_user_value(&key.0, PATH_VALUE).unwrap(), Some((text.to_string(), ValueKind::Expand)));
        write_user_value(&key.0, PATH_VALUE, "C:\\y", ValueKind::Plain).unwrap();
        assert_eq!(read_user_value(&key.0, PATH_VALUE).unwrap(), Some(("C:\\y".to_string(), ValueKind::Plain)));
        write_user_value(&key.0, PATH_VALUE, "", ValueKind::Plain).unwrap();
        assert_eq!(read_user_value(&key.0, PATH_VALUE).unwrap(), Some((String::new(), ValueKind::Plain)));
    }
}
