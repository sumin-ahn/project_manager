//! `~`·`~user` 확장 (Python `infra/pm_paths.py` 의 `_expanduser_path`·`_expanded_user_path`).
//!
//! 확장은 pathlib `Path.expanduser`(첫 마디만)이고 홈은 OS 꼴마다 다르다: POSIX 는 `posixpath.expanduser`(`~` 는 `HOME`,
//! 없으면 passwd 의 현재 사용자, `~user` 는 passwd), Windows 는 `ntpath.expanduser`(`USERPROFILE` 이나 `HOMEDRIVE`+`HOMEPATH`,
//! `~user` 는 같은 부모 폴더의 그 이름으로 추측). `~user` 꼴은 그 사용자 홈이 폴더로 있어야 한다(없는 사용자는 두 OS 모두
//! 해소 실패). 판정 함수는 OS 꼴을 인자로 받아 Linux 에서도 Windows 꼴을 시험한다.

use crate::env::Env;
use crate::fs::{is_dir, FsError};
use pm_core::exit::EngineError;
use pm_core::platform::Os;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::PathBuf;

const TILDE: char = '~';
const POSIX_SEP: char = '/';
const WINDOWS_SEP: char = '\\';
const WINDOWS_ALTSEP: char = '/';
const UNC_PREFIX: &str = "\\\\?\\UNC\\";

/// passwd 조회 자리(시험이 바꿔 낀다).
pub trait PasswdLookup {
    /// `pwd.getpwnam(name).pw_dir` — 없는 사용자는 None.
    fn home_by_name(&self, name: &OsStr) -> io::Result<Option<OsString>>;
    /// `pwd.getpwuid(os.getuid()).pw_dir` — 항목이 없으면 None.
    fn home_of_current_user(&self) -> io::Result<Option<OsString>>;
}

/// 이 OS 의 passwd(Unix). Windows 에는 passwd 가 없어 부르지 않는다.
pub struct SystemPasswd;

impl PasswdLookup for SystemPasswd {
    fn home_by_name(&self, name: &OsStr) -> io::Result<Option<OsString>> {
        #[cfg(unix)]
        {
            crate::unix_sys::passwd_home_by_name(name)
        }
        #[cfg(not(unix))]
        {
            let _ = name;
            Ok(None)
        }
    }

    fn home_of_current_user(&self) -> io::Result<Option<OsString>> {
        #[cfg(unix)]
        {
            crate::unix_sys::passwd_home_of_current_user()
        }
        #[cfg(not(unix))]
        {
            Ok(None)
        }
    }
}

/// 확장 실패.
#[derive(Debug)]
pub enum UserPathError {
    /// 홈을 정하지 못함(pathlib `RuntimeError("Could not determine home directory.")`).
    NoHome,
    /// `~user` 의 홈 폴더가 없음.
    MissingUserHome { first: String, home: String },
    /// 처리하지 못하는 실패(passwd 조회 I/O 오류, 홈 확인의 OS 오류, UTF-8 아닌 값) — 엔진 오류로 끝난다.
    Engine(EngineError),
}

impl From<EngineError> for UserPathError {
    fn from(error: EngineError) -> Self {
        UserPathError::Engine(error)
    }
}

impl From<FsError> for UserPathError {
    fn from(error: FsError) -> Self {
        UserPathError::Engine(error.into())
    }
}

/// `Path.expanduser()` 의 결과 — 확장한 경로 글이거나 홈을 정하지 못함.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expansion {
    Path(String),
    NoHome,
}

fn utf8(value: OsString, what: &str) -> Result<String, EngineError> {
    value
        .into_string()
        .map_err(|raw| EngineError::new("UnicodeDecodeError", format!("{what} 값이 UTF-8 이 아니다: {raw:?}")))
}

fn passwd_failure(error: io::Error) -> EngineError {
    EngineError::new(crate::fs::io_type_name(&error), format!("passwd 조회 실패: {}", crate::fs::os_error_text(&error)))
}

// ── pathlib 파싱 ─────────────────────────────────────────────────────────

/// `posixpath.splitroot`.
fn posix_splitroot(p: &str) -> (String, String, String) {
    if !p.starts_with(POSIX_SEP) {
        (String::new(), String::new(), p.to_string())
    } else if !p[1..].starts_with(POSIX_SEP) || p[2..].starts_with(POSIX_SEP) {
        (String::new(), POSIX_SEP.to_string(), p[1..].to_string())
    } else {
        (String::new(), p[..2].to_string(), p[2..].to_string())
    }
}

/// `ntpath.splitroot` (구분자는 이미 `\` 로 바꾼 글이거나 아닌 글 모두).
fn windows_splitroot(p: &str) -> (String, String, String) {
    let norm = p.replace(WINDOWS_ALTSEP, &WINDOWS_SEP.to_string());
    let chars: Vec<char> = p.chars().collect();
    let norm_chars: Vec<char> = norm.chars().collect();
    let take = |range: std::ops::Range<usize>| chars[range.start.min(chars.len())..range.end.min(chars.len())].iter().collect::<String>();
    if norm_chars.first() == Some(&WINDOWS_SEP) {
        if norm_chars.get(1) == Some(&WINDOWS_SEP) {
            let head: String = norm_chars.iter().take(8).collect();
            let start = if head.to_uppercase() == UNC_PREFIX { 8 } else { 2 };
            let find = |from: usize| (from..norm_chars.len()).find(|index| norm_chars[*index] == WINDOWS_SEP);
            let Some(index) = find(start) else { return (p.to_string(), String::new(), String::new()) };
            let Some(index2) = find(index + 1) else { return (p.to_string(), String::new(), String::new()) };
            return (take(0..index2), take(index2..index2 + 1), take(index2 + 1..chars.len()));
        }
        return (String::new(), take(0..1), take(1..chars.len()));
    }
    if norm_chars.get(1) == Some(&':') {
        if norm_chars.get(2) == Some(&WINDOWS_SEP) {
            return (take(0..2), take(2..3), take(3..chars.len()));
        }
        return (take(0..2), String::new(), take(2..chars.len()));
    }
    (String::new(), String::new(), p.to_string())
}

/// pathlib `_parse_path` — (드라이브, 뿌리, 마디들). 빈 마디와 `.` 마디는 버린다.
fn parse_path(os: Os, path: &str) -> (String, String, Vec<String>) {
    if path.is_empty() {
        return (String::new(), String::new(), Vec::new());
    }
    let (sep, path) = match os {
        Os::Windows => (WINDOWS_SEP, path.replace(WINDOWS_ALTSEP, &WINDOWS_SEP.to_string())),
        Os::Other => (POSIX_SEP, path.to_string()),
    };
    let (drive, mut root, rest) = match os {
        Os::Windows => windows_splitroot(&path),
        Os::Other => posix_splitroot(&path),
    };
    if root.is_empty() && drive.starts_with(sep) && !drive.ends_with(sep) {
        let drive_parts: Vec<&str> = drive.split(sep).collect();
        if (drive_parts.len() == 4 && !"?.".contains(drive_parts[2])) || drive_parts.len() == 6 {
            root = sep.to_string();
        }
    }
    let tail = rest.split(sep).filter(|part| !part.is_empty() && *part != ".").map(str::to_string).collect();
    (drive, root, tail)
}

/// Python 3.12 `PurePath(path).is_absolute()` — POSIX 는 `/` 로 시작하는가, Windows 는 드라이브와 뿌리가 모두 있는가(`parse_path`).
/// 위임 채널 훅이 받은 cwd 를 이 OS 규칙으로 본다. OS 를 인자로 받아 두 OS 규칙을 한 PC 에서 시험한다.
pub fn pathlib_is_absolute(os: Os, path: &str) -> bool {
    match os {
        Os::Other => path.starts_with(POSIX_SEP),
        Os::Windows => {
            let (drive, root, _) = parse_path(Os::Windows, path);
            !drive.is_empty() && !root.is_empty()
        }
    }
}

/// `ntpath.splitdrive(p)[0]` 가 비지 않은가(`_format_parsed_parts` 의 `.` 붙이기 판정).
fn windows_has_drive(part: &str) -> bool {
    let (drive, _, _) = windows_splitroot(part);
    !drive.is_empty()
}

/// pathlib `_format_parsed_parts` 와 `str()` 의 빈 경로 `.`.
fn format_parts(os: Os, drive: &str, root: &str, tail: &[String]) -> String {
    let sep = match os {
        Os::Windows => WINDOWS_SEP.to_string(),
        Os::Other => POSIX_SEP.to_string(),
    };
    let text = if !drive.is_empty() || !root.is_empty() {
        format!("{drive}{root}{}", tail.join(&sep))
    } else if os == Os::Windows && tail.first().is_some_and(|first| windows_has_drive(first)) {
        format!(".{sep}{}", tail.join(&sep))
    } else {
        tail.join(&sep)
    };
    if text.is_empty() { ".".into() } else { text }
}

// ── 홈 ──────────────────────────────────────────────────────────────────

/// `posixpath.expanduser(part)` — 바꾸지 못하면 받은 글 그대로(`~` 로 시작).
fn posix_expanduser(env: &Env, lookup: &dyn PasswdLookup, part: &str) -> Result<String, EngineError> {
    if !part.starts_with(TILDE) {
        return Ok(part.to_string());
    }
    let end = part[1..].find(POSIX_SEP).map_or(part.len(), |index| index + 1);
    let home = if end == 1 {
        match env.get_os("HOME") {
            Some(value) => utf8(value.to_os_string(), "HOME")?,
            None => match lookup.home_of_current_user().map_err(passwd_failure)? {
                Some(home) => utf8(home, "passwd pw_dir")?,
                None => return Ok(part.to_string()),
            },
        }
    } else {
        match lookup.home_by_name(OsStr::new(&part[1..end])).map_err(passwd_failure)? {
            Some(home) => utf8(home, "passwd pw_dir")?,
            None => return Ok(part.to_string()),
        }
    };
    let joined = format!("{}{}", home.trim_end_matches(POSIX_SEP), &part[end..]);
    Ok(if joined.is_empty() { POSIX_SEP.to_string() } else { joined })
}

/// `ntpath.join(a, b)`.
fn windows_join(a: &str, b: &str) -> String {
    let (mut drive, mut root, mut path) = windows_splitroot(a);
    let (b_drive, b_root, b_path) = windows_splitroot(b);
    let is_sep = |c: char| c == WINDOWS_SEP || c == WINDOWS_ALTSEP;
    if !b_root.is_empty() {
        if !b_drive.is_empty() || drive.is_empty() {
            drive = b_drive;
        }
        root = b_root;
        path = b_path;
    } else {
        if !b_drive.is_empty() && b_drive != drive {
            if b_drive.to_lowercase() != drive.to_lowercase() {
                drive = b_drive;
                root = b_root;
                path = b_path;
                return finish_join(drive, root, path);
            }
            drive = b_drive;
        }
        if !path.is_empty() && !path.ends_with(is_sep) {
            path.push(WINDOWS_SEP);
        }
        path.push_str(&b_path);
    }
    finish_join(drive, root, path)
}

fn finish_join(drive: String, root: String, path: String) -> String {
    if !path.is_empty() && root.is_empty() && !drive.is_empty() && !drive.ends_with([':', WINDOWS_SEP, WINDOWS_ALTSEP]) {
        return format!("{drive}{WINDOWS_SEP}{path}");
    }
    format!("{drive}{root}{path}")
}

/// `ntpath.split(p)` — (머리, 꼬리).
fn windows_split(p: &str) -> (String, String) {
    let (drive, root, rest) = windows_splitroot(p);
    let is_sep = |c: char| c == WINDOWS_SEP || c == WINDOWS_ALTSEP;
    let index = rest.rfind(is_sep).map_or(0, |index| index + 1);
    let (head, tail) = rest.split_at(index);
    (format!("{drive}{root}{}", head.trim_end_matches(is_sep)), tail.to_string())
}

/// `ntpath.expanduser(part)` — 바꾸지 못하면 받은 글 그대로.
fn windows_expanduser(env: &Env, part: &str) -> Result<String, EngineError> {
    if !part.starts_with(TILDE) {
        return Ok(part.to_string());
    }
    let is_sep = |c: char| c == WINDOWS_SEP || c == WINDOWS_ALTSEP;
    let end = part[1..].find(is_sep).map_or(part.len(), |index| index + 1);
    let mut home = match env.get("USERPROFILE")? {
        Some(profile) => profile.to_string(),
        None => match env.get("HOMEPATH")? {
            None => return Ok(part.to_string()),
            Some(home_path) => windows_join(env.get("HOMEDRIVE")?.unwrap_or(""), home_path),
        },
    };
    if end != 1 {
        let target = &part[1..end];
        let current = env.get("USERNAME")?;
        if current != Some(target) {
            let (parent, base) = windows_split(&home);
            if current != Some(base.as_str()) {
                return Ok(part.to_string());
            }
            home = windows_join(&parent, target);
        }
    }
    Ok(format!("{home}{}", &part[end..]))
}

fn flavor_expanduser(os: Os, env: &Env, lookup: &dyn PasswdLookup, part: &str) -> Result<String, EngineError> {
    match os {
        Os::Windows => windows_expanduser(env, part),
        Os::Other => posix_expanduser(env, lookup, part),
    }
}

/// `Path(value).expanduser()` 의 `str` — OS 꼴 `os` 의 pathlib 규칙. 홈을 정하지 못하면 `Expansion::NoHome`.
pub fn expanduser_text(os: Os, env: &Env, lookup: &dyn PasswdLookup, value: &str) -> Result<Expansion, EngineError> {
    let (drive, root, tail) = parse_path(os, value);
    if !drive.is_empty() || !root.is_empty() || !tail.first().is_some_and(|first| first.starts_with(TILDE)) {
        return Ok(Expansion::Path(format_parts(os, &drive, &root, &tail)));
    }
    let home = flavor_expanduser(os, env, lookup, &tail[0])?;
    if home.starts_with(TILDE) {
        return Ok(Expansion::NoHome);
    }
    let (home_drive, home_root, mut home_tail) = parse_path(os, &home);
    home_tail.extend(tail[1..].iter().cloned());
    Ok(Expansion::Path(format_parts(os, &home_drive, &home_root, &home_tail)))
}

/// `_expanded_user_path(value)` 를 OS 꼴 `os` 로 — 확장한 경로 글. `~user` 꼴(첫 마디가 `~` 로 시작하고 두 글자 이상)은 그
/// 사용자 홈이 폴더로 있어야 하고, `~` 는 있음을 보지 않는다.
pub fn expanded_user_path_for(os: Os, env: &Env, lookup: &dyn PasswdLookup, value: &str) -> Result<String, UserPathError> {
    let expanded = expanduser_text(os, env, lookup, value)?;
    let (drive, root, tail) = parse_path(os, value);
    let first = if !drive.is_empty() || !root.is_empty() { format!("{drive}{root}") } else { tail.first().cloned().unwrap_or_default() };
    if first.starts_with(TILDE) && first.chars().count() > 1 {
        match expanduser_text(os, env, lookup, &first)? {
            Expansion::NoHome => return Err(UserPathError::NoHome),
            Expansion::Path(home) => {
                if !is_dir(std::path::Path::new(&home))? {
                    return Err(UserPathError::MissingUserHome { first, home });
                }
            }
        }
    }
    match expanded {
        Expansion::Path(path) => Ok(path),
        Expansion::NoHome => Err(UserPathError::NoHome),
    }
}

/// 이 OS 의 `_expanded_user_path(value)`.
pub fn expanded_user_path(env: &Env, value: &str) -> Result<PathBuf, UserPathError> {
    expanded_user_path_for(Os::CURRENT, env, &SystemPasswd, value).map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;
    use std::collections::HashMap;

    /// 표로 된 passwd(이름 → 홈, 현재 사용자 홈).
    pub(crate) struct TablePasswd {
        pub names: HashMap<String, String>,
        pub current: Option<String>,
    }

    impl PasswdLookup for TablePasswd {
        fn home_by_name(&self, name: &OsStr) -> io::Result<Option<OsString>> {
            Ok(self.names.get(name.to_str().unwrap()).map(OsString::from))
        }
        fn home_of_current_user(&self) -> io::Result<Option<OsString>> {
            Ok(self.current.clone().map(OsString::from))
        }
    }

    struct FailingPasswd;

    impl PasswdLookup for FailingPasswd {
        fn home_by_name(&self, _: &OsStr) -> io::Result<Option<OsString>> {
            Err(io::Error::from_raw_os_error(5))
        }
        fn home_of_current_user(&self) -> io::Result<Option<OsString>> {
            Err(io::Error::from_raw_os_error(5))
        }
    }

    fn table(names: &[(&str, &str)], current: Option<&str>) -> TablePasswd {
        TablePasswd {
            names: names.iter().map(|(n, h)| (n.to_string(), h.to_string())).collect(),
            current: current.map(str::to_string),
        }
    }

    // ── test_user_home_expansion_parity.py (옮김 2) ──

    /// 없는 사용자는 두 OS 꼴 모두 해소 실패다(Windows 꼴은 홈 형제 폴더를 조립하지만 그 폴더가 없어 실패한다).
    #[test]
    fn a_missing_user_home_fails_on_both_platforms() {
        let d = TempDir::new();
        let posix_env = Env::from_pairs([("HOME", d.path().join("me").into_os_string())]);
        let error = expanded_user_path_for(Os::Other, &posix_env, &table(&[], None), "~nosuchuser/repo").unwrap_err();
        assert!(matches!(error, UserPathError::NoHome), "{error:?}");
        let profile = d.path().join("Users").join("me");
        std::fs::create_dir_all(&profile).unwrap();
        let windows_env = Env::from_pairs([
            ("USERPROFILE", profile.to_str().unwrap()),
            ("USERNAME", "me"),
        ]);
        let error = expanded_user_path_for(Os::Windows, &windows_env, &table(&[], None), "~nosuchuser\\repo").unwrap_err();
        assert!(matches!(error, UserPathError::MissingUserHome { ref first, .. } if first == "~nosuchuser"), "{error:?}");
    }

    /// `~` 는 있음을 보지 않는다(홈 폴더가 아직 없는 구성을 막지 않는다).
    #[test]
    fn the_current_user_home_is_not_existence_checked() {
        let d = TempDir::new();
        let home = d.path().join("not-yet");
        let env = Env::from_pairs([("HOME", home.as_os_str())]);
        let got = expanded_user_path_for(Os::Other, &env, &table(&[], None), "~/repo").unwrap();
        assert_eq!(got, format!("{}/repo", home.to_str().unwrap()));
        let env = Env::from_pairs([("USERPROFILE", "C:\\Users\\me")]);
        assert_eq!(expanded_user_path_for(Os::Windows, &env, &table(&[], None), "~\\repo").unwrap(), "C:\\Users\\me\\repo");
    }

    // ── Rust 판 몫 ──

    /// 있는 `~user` 는 그 홈으로, 홈이 파일이면 실패, passwd 조회의 I/O 오류는 엔진 오류다(다른 동작 14).
    #[test]
    fn named_user_home_and_engine_errors() {
        let d = TempDir::new();
        std::fs::create_dir_all(d.path().join("bob")).unwrap();
        std::fs::write(d.path().join("file"), "x").unwrap();
        let bob = d.path().join("bob");
        let passwd = table(&[("bob", bob.to_str().unwrap()), ("eve", d.path().join("file").to_str().unwrap())], None);
        let env = Env::from_pairs([("HOME", "/h")]);
        assert_eq!(expanded_user_path_for(Os::Other, &env, &passwd, "~bob/x").unwrap(), format!("{}/x", bob.to_str().unwrap()));
        assert!(matches!(expanded_user_path_for(Os::Other, &env, &passwd, "~eve/x"), Err(UserPathError::MissingUserHome { .. })));
        let error = expanded_user_path_for(Os::Other, &env, &FailingPasswd, "~bob/x").unwrap_err();
        assert!(matches!(error, UserPathError::Engine(ref e) if e.detail.starts_with("passwd 조회 실패")), "{error:?}");
        // HOME 이 없으면 현재 사용자 passwd, 그것도 없으면 홈을 정하지 못한다.
        let empty = Env::from_pairs(Vec::<(String, String)>::new());
        assert_eq!(expanded_user_path_for(Os::Other, &empty, &table(&[], Some("/u")), "~").unwrap(), "/u");
        assert!(matches!(expanded_user_path_for(Os::Other, &empty, &table(&[], None), "~"), Err(UserPathError::NoHome)));
        assert!(matches!(expanded_user_path_for(Os::Other, &empty, &FailingPasswd, "~"), Err(UserPathError::Engine(_))));
        // `~` 로 시작하지 않으면 그대로(pathlib 정규화만).
        assert_eq!(expanded_user_path_for(Os::Other, &env, &passwd, "a//./b/").unwrap(), "a/b");
        assert_eq!(expanded_user_path_for(Os::Windows, &env, &passwd, "a/./b").unwrap(), "a\\b");
    }

    /// 홈 확인의 없음 밖 OS 오류는 엔진 오류다(Python 은 없는 사용자처럼 advisory, 다른 동작 14).
    #[cfg(unix)]
    #[test]
    fn home_check_os_error_is_an_engine_error() {
        let d = TempDir::new();
        let looped = d.path().join("loop");
        std::os::unix::fs::symlink(&looped, &looped).unwrap();
        let passwd = table(&[("bob", looped.to_str().unwrap())], None);
        let env = Env::from_pairs([("HOME", "/h")]);
        let error = expanded_user_path_for(Os::Other, &env, &passwd, "~bob").unwrap_err();
        assert!(matches!(error, UserPathError::Engine(ref e) if e.kind == "OSError"), "{error:?}");
    }

    /// `test_foreign_cwd_notation_is_not_a_verdict_input` 바꿔 옮김 — 두 OS 의 대표 입력(전체 28입력은 `hook_channel_parity`).
    #[test]
    fn pathlib_is_absolute_on_both_platforms() {
        for (path, windows, posix) in [
            ("C:\\x", true, false),
            ("C:/x", true, false),
            ("C:x", false, false),
            ("ab:\\x", false, false),
            ("\\\\server\\share", true, false),
            ("\\\\server", false, false),
            ("//server/share/x", true, true),
            ("/x", false, true),
            ("/x ", false, true),
            (" /x", false, false),
            ("~/x", false, false),
            ("", false, false),
        ] {
            assert_eq!(pathlib_is_absolute(Os::Windows, path), windows, "Windows {path:?}");
            assert_eq!(pathlib_is_absolute(Os::Other, path), posix, "POSIX {path:?}");
        }
    }
}
