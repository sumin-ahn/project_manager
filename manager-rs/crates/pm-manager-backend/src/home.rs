//! 화면이 보낸 경로 풀기, PM 홈 표시 확인, 홈의 pm 자리 (Python `_pm_home`).

use crate::failure::{io_text, unresolvable, Failure};
use pm_infra::fs::{is_absent, is_dir};
use pm_infra::paths::{display, resolve_lenient};
use pm_manager_model::ErrorKind;
use std::path::{Path, PathBuf};

/// PM 홈의 표시 폴더 — 이것이 있어야 홈으로 본다.
pub(crate) const PM_HOME_MARKER: &str = ".project_manager";
/// 홈의 pm 자리(표시 폴더 아래). 실행 파일 이름은 OS 의 실행 파일 꼬리를 붙인다.
const HOME_PM_FOLDER: &str = "bin";
const HOME_PM_STEM: &str = "pm";

/// 경로 글을 절대 경로로 풀어 링크까지 푼다(`~` 는 풀지 않는다, Python `Path(path).resolve()`). 상대 경로는 `cwd` 에 붙인다.
/// 엔진 argv 에 실어야 하므로 풀린 경로는 UTF-8 이어야 한다.
pub(crate) fn resolve_path(path: &str, cwd: &Path) -> Result<PathBuf, Failure> {
    if path.is_empty() {
        return Err(Failure::new(ErrorKind::InvalidPath, "PM 홈 경로가 비었다"));
    }
    resolve_text(path, cwd)
}

/// 빈 글 확인 없이 `resolve_path` 의 풀기(등록부 자리 `--registry` 값에도 쓴다).
pub(crate) fn resolve_text(path: &str, cwd: &Path) -> Result<PathBuf, Failure> {
    let joined = cwd.join(path);
    if !joined.is_absolute() {
        return Err(unresolvable(path, "절대 경로로 풀리지 않는다"));
    }
    let resolved = resolve_lenient(&joined).map_err(|error| unresolvable(path, format!("{}: {}", error.kind, error.detail)))?;
    if resolved.to_str().is_none() {
        return Err(unresolvable(path, "풀린 경로가 UTF-8 이 아니다"));
    }
    Ok(resolved)
}

/// 풀린 경로 아래 표시 폴더가 있는 PM 홈.
pub(crate) fn resolve_home(path: &str, cwd: &Path) -> Result<PathBuf, Failure> {
    let home = resolve_path(path, cwd)?;
    match is_dir(&home.join(PM_HOME_MARKER)) {
        Ok(true) => Ok(home),
        Ok(false) => Err(Failure::new(
            ErrorKind::InvalidPath,
            format!("PM 홈이 아니다 ({PM_HOME_MARKER}/ 없음): {}", display(&home)),
        )),
        Err(error) => Err(unresolvable(path, error)),
    }
}

/// 홈의 pm 경로(`.project_manager/bin/pm`, Windows 는 `pm.exe`).
pub(crate) fn home_pm(home: &Path) -> PathBuf {
    home.join(PM_HOME_MARKER).join(HOME_PM_FOLDER).join(format!("{HOME_PM_STEM}{}", std::env::consts::EXE_SUFFIX))
}

/// 띄우기 전 확인 — 파일이 아니거나 없으면 먼저 갱신(F22), 그 밖의 확인 오류는 띄우기 실패(F29).
pub(crate) fn checked_home_pm(home: &Path) -> Result<PathBuf, Failure> {
    let pm = home_pm(home);
    let missing = || {
        Failure::new(
            ErrorKind::OldGeneration,
            format!("이 홈에는 실행 파일 {} 가 없다. v1.x 홈이거나 실행 파일을 받기 전인 홈이니 먼저 갱신하라.", display(&pm)),
        )
    };
    match std::fs::metadata(&pm) {
        Ok(metadata) if metadata.is_file() => Ok(pm),
        Ok(_) => Err(missing()),
        Err(error) if is_absent(&error) => Err(missing()),
        Err(error) => Err(launch_failure(&pm, io_text(error))),
    }
}

/// 홈의 pm 을 띄우지 못했다(F29).
pub(crate) fn launch_failure(pm: &Path, reason: impl std::fmt::Display) -> Failure {
    Failure::new(ErrorKind::Spawn, format!("{} 를 실행하지 못했다 ({reason})", display(pm)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("pm-manager-backend-home-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("시험 폴더");
        root
    }

    #[test]
    fn a_relative_pm_home_is_resolved_against_the_given_cwd() {
        let root = scratch("relative");
        std::fs::create_dir_all(root.join("homes/demo/.project_manager")).expect("홈");
        let cwd = resolve_lenient(&root.join("homes")).expect("풀기");
        let home = resolve_home("demo", &cwd);
        std::fs::remove_dir_all(&root).expect("정리");
        assert_eq!(home.expect("홈"), cwd.join("demo"));
    }

    #[test]
    fn an_empty_path_and_a_plain_folder_are_refused() {
        let root = scratch("refused");
        let cwd = resolve_lenient(&root).expect("풀기");
        let empty = resolve_home("", &cwd).unwrap_err();
        let plain = resolve_home(".", &cwd).unwrap_err();
        std::fs::remove_dir_all(&root).expect("정리");
        assert_eq!((empty.kind, empty.message.as_str(), empty.rc), (ErrorKind::InvalidPath, "PM 홈 경로가 비었다", None));
        assert_eq!(plain.message, format!("PM 홈이 아니다 (.project_manager/ 없음): {}", display(&cwd)));
    }

    #[cfg(unix)]
    #[test]
    fn a_path_with_a_nul_byte_is_an_unresolvable_path_not_a_panic() {
        let failure = resolve_home("/a\0b", Path::new("/")).unwrap_err();
        assert_eq!(failure.kind, ErrorKind::InvalidPath);
        assert!(failure.message.starts_with("경로를 풀지 못했다: /a\0b ("), "{}", failure.message);
    }

    #[test]
    fn the_home_pm_is_the_executable_under_the_marker_bin_folder() {
        let pm = home_pm(Path::new("/h"));
        let name = if cfg!(windows) { "pm.exe" } else { "pm" };
        assert_eq!(pm, Path::new("/h").join(".project_manager").join("bin").join(name));
    }
}
