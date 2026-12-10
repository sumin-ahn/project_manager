//! `pathlib.Path.glob(<한 마디 패턴>)` 의 이름 대조 — 숨은 파일도 맞는다. 패턴 변환은 `pm_pycompat::pyfnmatch::translate` 다.

use crate::fs::{is_absent, FsError};
use crate::paths::display;
use pm_core::exit::EngineError;
use pm_pycompat::pyfnmatch::translate;
use regex::RegexBuilder;
use std::path::Path;

/// 한 디렉터리에서 패턴에 맞는 항목 이름 (디렉터리 읽기 순서 그대로).
///
/// 폴더가 없거나 파일이면 빈 목록이다(Python `is_dir()` 거짓). 그 밖의 폴더·항목 읽기 실패는 엔진 오류다. 패턴에 맞는
/// 이름이 UTF-8 이 아니면 엔진 오류이고, 맞지 않는 이름은 건너뛴다.
pub fn glob_names(dir: &Path, pattern: &str) -> Result<Vec<String>, EngineError> {
    let re = RegexBuilder::new(&translate(pattern))
        .case_insensitive(cfg!(windows))
        .build()
        .map_err(|error| EngineError::new("정규식", format!("패턴 {pattern} 을 정규식으로 만들지 못했다")).caused_by(error))?;
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if is_absent(&error) => return Ok(Vec::new()),
        Err(error) => return Err(FsError::io(error, dir).into()),
    };
    let mut names = Vec::new();
    for entry in entries {
        let name = entry.map_err(|error| EngineError::from(FsError::io(error, dir)))?.file_name();
        match name.into_string() {
            Ok(name) if re.is_match(&name) => names.push(name),
            Ok(_) => {}
            Err(raw) => {
                let lossy = raw.to_string_lossy().into_owned();
                if re.is_match(&lossy) {
                    return Err(EngineError::new(
                        "UnicodeDecodeError",
                        format!("파일 이름이 UTF-8 이 아닙니다: {}", display(&dir.join(&lossy))),
                    ));
                }
            }
        }
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_missing_or_file_parent_is_empty() {
        let d = crate::tempdir::TempDir::new();
        let file = d.path().join("file");
        std::fs::write(&file, "x").unwrap();
        assert_eq!(glob_names(&d.path().join("nope"), "T-*.md").unwrap(), Vec::<String>::new());
        assert_eq!(glob_names(&file, "T-*.md").unwrap(), Vec::<String>::new());
        std::fs::write(d.path().join("T-1-a.md"), "x").unwrap();
        assert_eq!(glob_names(d.path(), "T-*.md").unwrap(), ["T-1-a.md"]);
    }

    #[cfg(unix)]
    #[test]
    fn glob_unreadable_folder_is_engine_error() {
        use std::os::unix::fs::PermissionsExt;
        let d = crate::tempdir::TempDir::new();
        let locked = d.path().join("claimed");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::write(locked.join("T-1-a.md"), "x").unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = glob_names(&locked, "T-*.md");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        let error = result.unwrap_err();
        assert_eq!(error.kind, "PermissionError");
        assert_eq!(error.detail, format!("[Errno 13] Permission denied: {}", pm_pycompat::pyfmt::py_repr_str(&display(&locked))));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn glob_non_utf8_candidate_is_engine_error() {
        use std::os::unix::ffi::OsStrExt;
        let d = crate::tempdir::TempDir::new();
        let odd = std::ffi::OsStr::from_bytes(b"other-\xff.txt");
        std::fs::write(d.path().join(odd), "x").unwrap();
        std::fs::write(d.path().join("T-1-a.md"), "x").unwrap();
        assert_eq!(glob_names(d.path(), "T-*.md").unwrap(), ["T-1-a.md"], "맞지 않는 비 UTF-8 이름은 건너뛴다");
        let bad = std::ffi::OsStr::from_bytes(b"T-0009-\xff.md");
        std::fs::write(d.path().join(bad), "x").unwrap();
        let error = glob_names(d.path(), "T-*.md").unwrap_err();
        assert_eq!(error.kind, "UnicodeDecodeError");
        assert_eq!(error.detail, format!("파일 이름이 UTF-8 이 아닙니다: {}", display(&d.path().join("T-0009-\u{fffd}.md"))));
    }
}
