//! 실제 환경 시험의 명령과, 남은 must-fix 표시(`release-must-fix`)의 자리와 쓰기.
//!
//! 표시는 잠금 안에서 `<표시>.tmp` 에 쓰고 바꿔 끼운다(실패하면 임시 파일을 남기지 않는다).

use crate::fs::{write_atomic, FsError};
use crate::paths::display;
use crate::review_rounds::REVIEW_ROUNDS_RECORD_NAME;
use crate::stores::local_config;
use pm_core::home::Home;
use pm_pycompat::pyfmt::py_strip;
use std::path::{Path, PathBuf};

/// 릴리즈 라이브 시험 명령의 설정 키(실행 홈 local.conf).
pub const LIVE_TEST_COMMAND_KEY: &str = "qa.live.cmd";
/// 명령을 정하지 않았을 때의 글.
pub const LIVE_TEST_COMMAND_UNSET: &str = "live-test: 릴리즈 라이브 시험 명령을 정하지 않았다(local.conf `qa.live.cmd`). 실행·기록하지 않는다. 정하는 명령: `pm config apply --set \"qa.live.cmd=<명령>\"`.";
/// 보호 훅이 셸만으로 읽는 남은 must-fix 표시(한 줄 `clear` 또는 `blocked`).
pub const RELEASE_MUST_FIX_MARKER_NAME: &str = "release-must-fix";
pub const RELEASE_MUST_FIX_CLEAR: &str = "clear";
pub const RELEASE_MUST_FIX_BLOCKED: &str = "blocked";
/// 라운드 기록 잠금 파일 이름(라운드 기록 옆).
const ROUNDS_LOCK_NAME: &str = "review_rounds.lock";

/// `_MUST_FIX_BLOCK_GUIDANCE` — 건수, 사유 줄, 해결 명령, 라운드 기록 경로.
pub fn must_fix_block_guidance(problems: &[String], record_path: &Path) -> String {
    format!(
        "live-test: fail — 미해소로 남은 must-fix {}건 (릴리즈 차단 · 우회 플래그 없음).\n{}\n  해결 방법 — 현재 티켓 fix의 기계 확인 증거로 리뷰 집계 티켓마다 처분을 선언하세요:\n    pm additional-reviewer --resolve-review <T-NNNN> --pm-verified\n  라운드 기록: {}",
        problems.len(),
        problems.join("\n"),
        display(record_path)
    )
}

/// `live_test_command(home)` — 실행 홈 local.conf 의 릴리즈 라이브 시험 명령(없거나 빈 값이면 None).
pub fn live_test_command(home: &Home) -> Result<Option<String>, crate::fs::FsError> {
    let values = local_config(home)?;
    let value = values.iter().rev().find(|(key, _)| key == LIVE_TEST_COMMAND_KEY).map(|(_, value)| py_strip(value).to_string());
    Ok(value.filter(|value| !value.is_empty()))
}

fn sibling(flag: &Path, name: &str) -> PathBuf {
    flag.parent().map_or_else(|| PathBuf::from(name), |parent| parent.join(name))
}

/// 시험 기록 `flag` 와 같은 `.local` 의 리뷰 라운드 기록.
pub fn release_rounds_records(flag: &Path) -> PathBuf {
    sibling(flag, REVIEW_ROUNDS_RECORD_NAME)
}

/// `_release_must_fix_marker(flag)`.
pub fn release_must_fix_marker(flag: &Path) -> PathBuf {
    sibling(flag, RELEASE_MUST_FIX_MARKER_NAME)
}

/// `_release_rounds_lock(record_path)` — 라운드 기록 옆 `review_rounds.lock`(실행 홈 기준이 아니라 기록 자리 기준).
pub fn release_rounds_lock(record_path: &Path) -> PathBuf {
    record_path.with_file_name(ROUNDS_LOCK_NAME)
}

/// `_write_release_must_fix_marker(flag, problems)` — 표시를 `clear\n`·`blocked\n` 한 줄로 바꿔 끼운다. 라운드 기록 잠금을 쥔 쪽이
/// 부른다. 폴더가 없으면 만든다.
pub fn write_release_must_fix_marker(flag: &Path, blocked: bool) -> Result<PathBuf, FsError> {
    let marker = release_must_fix_marker(flag);
    if let Some(parent) = marker.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|error| FsError::io(error, parent))?;
    }
    let state = if blocked { RELEASE_MUST_FIX_BLOCKED } else { RELEASE_MUST_FIX_CLEAR };
    write_atomic(&marker, format!("{state}\n").as_bytes())?;
    Ok(marker)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

    /// 표시는 끝 줄바꿈이 있는 한 줄이고, 잠금 안 고정 임시 이름(`<표시>.tmp`)이라 쓰고 나면 남지 않는다.
    #[test]
    fn marker_is_one_line_with_newline() {
        let dir = TempDir::new();
        let flag = dir.path().join("nested/.local/regression.jsonl");
        let marker = write_release_must_fix_marker(&flag, true).unwrap();
        assert_eq!(marker, dir.path().join("nested/.local/release-must-fix"));
        assert_eq!(std::fs::read(&marker).unwrap(), b"blocked\n");
        write_release_must_fix_marker(&flag, false).unwrap();
        assert_eq!(std::fs::read(&marker).unwrap(), b"clear\n");
        let names: Vec<String> =
            std::fs::read_dir(marker.parent().unwrap()).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["release-must-fix"]);
    }

    /// D8 — 표시 교체가 실패해도(자리에 폴더) 임시 파일이 남지 않는다.
    #[test]
    fn marker_write_leaves_no_temp_on_failure() {
        let dir = TempDir::new();
        let flag = dir.path().join(".local/regression.jsonl");
        std::fs::create_dir_all(dir.path().join(".local/release-must-fix/inner")).unwrap();
        assert!(write_release_must_fix_marker(&flag, true).is_err());
        assert!(!dir.path().join(".local/release-must-fix.tmp").exists());
    }

    /// 라운드 기록·잠금·표시는 기록 자리(flag) 옆이다(engine-root 모드에서 실행 홈 `.local` 과 다를 수 있다).
    #[test]
    fn record_locations_follow_the_flag() {
        let flag = Path::new("/engine/.project_manager/.local/regression.jsonl");
        let record = release_rounds_records(flag);
        assert_eq!(record, Path::new("/engine/.project_manager/.local/review_rounds.json"));
        assert_eq!(release_rounds_lock(&record), Path::new("/engine/.project_manager/.local/review_rounds.lock"));
        assert_eq!(release_must_fix_marker(flag), Path::new("/engine/.project_manager/.local/release-must-fix"));
    }

    #[test]
    fn guidance_lists_problems_and_record_path() {
        let text = must_fix_block_guidance(&["  · T-1: a".to_string(), "  · T-2: b".to_string()], Path::new("/x/review_rounds.json"));
        assert!(text.starts_with("live-test: fail — 미해소로 남은 must-fix 2건 (릴리즈 차단 · 우회 플래그 없음).\n  · T-1: a\n  · T-2: b\n"));
        assert!(text.ends_with("  라운드 기록: /x/review_rounds.json"));
    }
}
