//! 사용자 자료 폴더와 웹뷰 자료 폴더. Linux 는 `XDG_DATA_HOME` 이 절대 경로면 그 값, 아니면 `~/.local/share`(Python
//! `desktop_entry.data_home`). Windows 는 `LOCALAPPDATA`. 정하지 못하면 오류이고 다른 자리로 넘어가지 않는다.
//! 웹뷰 자료 폴더는 `<사용자 자료 폴더>/project_manager/desktop/webview` 다(웹뷰가 만들고 쓴다, 이름은 엔진 상수).

use pm_core::engine_place_rules::DATA_FOLDER;
use pm_core::manager_launch_rules::{DESKTOP_FOLDER, WEBVIEW_FOLDER_NAME};
use pm_core::platform::Os;
use pm_infra::env::Env;
use pm_infra::user_home::{expanduser_text, Expansion, SystemPasswd};
use std::fmt;
use std::path::{Path, PathBuf};

const XDG_DATA_HOME: &str = "XDG_DATA_HOME";
const LOCAL_APP_DATA: &str = "LOCALAPPDATA";
const HOME_MARK: &str = "~";
const POSIX_DATA_FOLDER: [&str; 2] = [".local", "share"];
/// 사용자 자료 폴더 아래 웹뷰 자료 폴더(개발 도구의 창 확인도 이 표를 쓴다).
pub const WEBVIEW_FOLDER: [&str; 3] = [DATA_FOLDER, DESKTOP_FOLDER, WEBVIEW_FOLDER_NAME];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DataDirError {
    /// Windows `LOCALAPPDATA` 가 없거나 비었다.
    NoLocalAppData,
    /// 홈 폴더를 정하지 못했다(글은 그 까닭).
    NoHome(String),
}

impl fmt::Display for DataDirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DataDirError::NoLocalAppData => write!(f, "{LOCAL_APP_DATA} 가 비어 웹뷰 자료 폴더를 정하지 못했다."),
            DataDirError::NoHome(reason) => write!(f, "홈 폴더를 정하지 못해 웹뷰 자료 폴더를 정하지 못했다: {reason}"),
        }
    }
}

fn joined(base: PathBuf, parts: &[&str]) -> PathBuf {
    parts.iter().fold(base, |path, part| path.join(part))
}

pub fn user_data_home(os: Os, env: &Env) -> Result<PathBuf, DataDirError> {
    match os {
        Os::Windows => match env.get_os(LOCAL_APP_DATA) {
            Some(value) if !value.is_empty() => Ok(PathBuf::from(value)),
            _ => Err(DataDirError::NoLocalAppData),
        },
        Os::Other => {
            if let Some(configured) = env.get_os(XDG_DATA_HOME).filter(|value| Path::new(value).has_root()) {
                return Ok(PathBuf::from(configured));
            }
            match expanduser_text(os, env, &SystemPasswd, HOME_MARK) {
                Ok(Expansion::Path(home)) => Ok(joined(PathBuf::from(home), &POSIX_DATA_FOLDER)),
                Ok(Expansion::NoHome) => Err(DataDirError::NoHome("HOME 도 passwd 항목도 없다".to_string())),
                Err(error) => Err(DataDirError::NoHome(format!("{}: {}", error.kind, error.detail))),
            }
        }
    }
}

pub fn webview_dir(os: Os, env: &Env) -> Result<PathBuf, DataDirError> {
    user_data_home(os, env).map(|home| joined(home, &WEBVIEW_FOLDER))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn posix(pairs: &[(&str, &str)]) -> Result<PathBuf, DataDirError> {
        user_data_home(Os::Other, &Env::from_pairs(pairs.iter().copied()))
    }

    /// Linux 갈래: 절대 `XDG_DATA_HOME` 은 그대로, 빈 값·상대 값·없음은 `~/.local/share`
    /// (Python `test_the_data_folder_follows_xdg_data_home`).
    #[test]
    fn the_data_folder_follows_xdg_data_home() {
        let home_share = Ok(joined(PathBuf::from("/h/user"), &POSIX_DATA_FOLDER));
        assert_eq!(posix(&[("HOME", "/h/user"), ("XDG_DATA_HOME", "/x/data")]), Ok(PathBuf::from("/x/data")));
        assert_eq!(posix(&[("HOME", "/h/user"), ("XDG_DATA_HOME", "")]), home_share);
        assert_eq!(posix(&[("HOME", "/h/user"), ("XDG_DATA_HOME", "relative/data")]), home_share);
        assert_eq!(posix(&[("HOME", "/h/user")]), home_share);
        let webview = webview_dir(Os::Other, &Env::from_pairs([("HOME", "/h/user"), ("XDG_DATA_HOME", "/x/data")]));
        assert_eq!(webview, Ok(joined(PathBuf::from("/x/data"), &["project_manager", "desktop", "webview"])));
    }

    /// Windows 갈래: `LOCALAPPDATA` 있음은 그 아래, 빈 값·없음은 오류(다른 자리로 넘어가지 않는다).
    #[test]
    fn windows_uses_localappdata_and_an_empty_one_is_an_error() {
        let env = Env::from_pairs([("LOCALAPPDATA", "L"), ("XDG_DATA_HOME", "/x"), ("HOME", "/h")]);
        assert_eq!(webview_dir(Os::Windows, &env), Ok(joined(PathBuf::from("L"), &WEBVIEW_FOLDER)));
        for env in [Env::from_pairs([("LOCALAPPDATA", ""), ("HOME", "/h")]), Env::from_pairs([("HOME", "/h")])] {
            assert_eq!(webview_dir(Os::Windows, &env), Err(DataDirError::NoLocalAppData));
        }
        assert_eq!(DataDirError::NoLocalAppData.to_string(), "LOCALAPPDATA 가 비어 웹뷰 자료 폴더를 정하지 못했다.");
    }

    /// 홈을 정하지 못하면 오류 글(현재 폴더 같은 다른 자리로 넘어가지 않는다).
    #[cfg(unix)]
    #[test]
    fn a_home_that_cannot_be_read_is_an_error() {
        use std::os::unix::ffi::OsStringExt;
        let raw = std::ffi::OsString::from_vec(vec![b'/', 0xff]);
        let error = user_data_home(Os::Other, &Env::from_pairs([(std::ffi::OsString::from("HOME"), raw)])).expect_err("오류");
        let DataDirError::NoHome(reason) = &error else { panic!("{error:?}") };
        assert!(reason.contains("UTF-8"), "{reason}");
        assert!(error.to_string().starts_with("홈 폴더를 정하지 못해 웹뷰 자료 폴더를 정하지 못했다: "), "{error}");
    }
}
