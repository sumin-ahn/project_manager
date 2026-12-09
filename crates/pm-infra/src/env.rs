//! 프로세스 환경 변수 표. 실행이 시작할 때 한 번 복사하고 엔진의 나머지는 이 표만 읽는다.

use pm_core::exit::EngineError;
use std::ffi::{OsStr, OsString};

pub struct Env {
    pairs: Vec<(OsString, OsString)>,
}

impl Env {
    /// 프로세스 환경을 복사한다. `std::env::vars_os` 를 부르는 유일한 자리다.
    pub fn capture() -> Env {
        Env { pairs: std::env::vars_os().collect() }
    }

    pub fn from_pairs<K: Into<OsString>, V: Into<OsString>>(pairs: impl IntoIterator<Item = (K, V)>) -> Env {
        Env { pairs: pairs.into_iter().map(|(name, value)| (name.into(), value.into())).collect() }
    }

    /// 값 바이트 그대로. Windows 는 이름의 ASCII 대소문자를 가리지 않는다.
    pub fn get_os(&self, name: &str) -> Option<&OsStr> {
        self.pairs.iter().find(|(key, _)| same_name(key, name)).map(|(_, value)| value.as_os_str())
    }

    /// 표 전체(이름, 값) — 하위 프로세스 환경을 이 표로 세울 때 쓴다.
    pub fn iter(&self) -> impl Iterator<Item = (&OsStr, &OsStr)> {
        self.pairs.iter().map(|(name, value)| (name.as_os_str(), value.as_os_str()))
    }

    /// UTF-8 값. UTF-8 이 아닌 값은 엔진 오류다(없는 값으로 삼키지 않는다).
    pub fn get(&self, name: &str) -> Result<Option<&str>, EngineError> {
        match self.get_os(name) {
            None => Ok(None),
            Some(value) => value
                .to_str()
                .map(Some)
                .ok_or_else(|| EngineError::new("환경 변수", format!("{name} 값이 UTF-8 이 아니다: {value:?}"))),
        }
    }
}

fn same_name(key: &OsStr, name: &str) -> bool {
    if cfg!(windows) {
        key.eq_ignore_ascii_case(name)
    } else {
        key == name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn present_and_absent_values() {
        let env = Env::from_pairs([("PM_SESSION_NAME", "main"), ("EMPTY", "")]);
        assert_eq!(env.get("PM_SESSION_NAME").unwrap(), Some("main"));
        assert_eq!(env.get("EMPTY").unwrap(), Some(""));
        assert_eq!(env.get("ABSENT").unwrap(), None);
        assert_eq!(env.get_os("ABSENT"), None);
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_value_is_an_engine_error_but_bytes_stay_readable() {
        use std::os::unix::ffi::OsStringExt;
        let env = Env::from_pairs([(OsString::from("PM_SESSION_NAME"), OsString::from_vec(vec![b'a', 0xff]))]);
        let error = env.get("PM_SESSION_NAME").unwrap_err();
        assert_eq!(error.kind, "환경 변수");
        assert!(error.detail.starts_with("PM_SESSION_NAME 값이 UTF-8 이 아니다"));
        assert_eq!(env.get_os("PM_SESSION_NAME").unwrap().len(), 2);
    }

    #[test]
    fn name_case_follows_the_os() {
        let env = Env::from_pairs([("Path", "x")]);
        assert_eq!(env.get("PATH").unwrap(), if cfg!(windows) { Some("x") } else { None });
        assert_eq!(env.get("Path").unwrap(), Some("x"));
    }
}
