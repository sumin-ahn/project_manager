//! Codex 위임 관측 로그 읽기 (Python `infra/codex_observation.scan_codex_observation_misses` 의 파일 몫). 짝 맞추기는
//! `pm_core::codex_observation` 이다.
//!
//! 돌린 파일(`codex-observations.*.jsonl`, 수정 시각과 이름 순서) 다음 본 파일을 읽는다. 잠금 파일이 있을 때만 잠그고 읽는다
//! (읽기 명령이 잠금 파일을 만들지 않는다). UTF-8 이 아닌 파일은 건너뛰고, 없음 밖의 OS 실패는 엔진 오류다. Python 이 읽는 줄을
//! Rust 가 읽지 못하면(겹침 상한 초과, 짝 없는 대리 코드) 파일과 줄 번호를 담은 엔진 오류다(다른 동작 14).

use crate::fnmatch::glob_names;
use crate::fs::{exclusive_file_lock, is_absent, is_dir, is_file, read_text, FsError};
use crate::paths::display;
use pm_core::codex_observation::{observation_misses, UnreadableLine};
use pm_core::exit::{EngineError, PmError};
use pm_pycompat::pyfmt::py_splitlines;
use pm_pycompat::pyjson::{JValue, JsonErrorKind};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// 본 관측 파일 이름.
pub const OBSERVATION_FILE_NAME: &str = "codex-observations.jsonl";
/// 돌린 관측 파일 이름 패턴(`{stem}.*{suffix}`).
const ROTATED_PATTERN: &str = "codex-observations.*.jsonl";
const LOCK_SUFFIX: &str = ".lock";
/// 관측 잠금 파일 모드(Python `mode=0o600`).
const LOCK_MODE: u32 = 0o600;

/// 수정 시각(나노초). 없으면 0.
fn mtime_ns(path: &Path) -> Result<i128, EngineError> {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if is_absent(&error) => return Ok(0),
        Err(error) => return Err(FsError::io(error, path).into()),
    };
    let modified = metadata.modified().map_err(|error| EngineError::from(FsError::io(error, path)))?;
    Ok(match modified.duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_nanos() as i128,
        Err(before) => -(before.duration().as_nanos() as i128),
    })
}

/// 읽을 파일 차례 — 돌린 파일을 (수정 시각, 이름) 순서로, 본 파일이 파일이면 끝에.
fn audit_paths(target: &Path) -> Result<Vec<PathBuf>, EngineError> {
    let parent = target.parent().expect("관측 파일은 폴더 아래에 있다");
    let mut rotated = Vec::new();
    for name in glob_names(parent, ROTATED_PATTERN)? {
        let path = parent.join(&name);
        if path != target {
            rotated.push((mtime_ns(&path)?, name, path));
        }
    }
    rotated.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    let mut paths: Vec<PathBuf> = rotated.into_iter().map(|(_, _, path)| path).collect();
    if is_file(target)? {
        paths.push(target.to_path_buf());
    }
    Ok(paths)
}

/// 읽은 파일마다 (경로, 줄 목록). 폴더·없음·UTF-8 아님은 건너뛴다.
fn read_lines(paths: &[PathBuf]) -> Result<Vec<(PathBuf, Vec<String>)>, EngineError> {
    let mut files = Vec::new();
    for path in paths {
        if is_dir(path)? {
            continue;
        }
        match read_text(path) {
            Ok(text) => files.push((path.clone(), py_splitlines(&text, false).into_iter().map(str::to_string).collect())),
            Err(FsError::Decode(_)) => {}
            Err(FsError::Io { error, .. }) if is_absent(&error) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(files)
}

/// 읽은 파일들의 짝 없는 줄. Rust 판만 읽지 못하는 줄은 엔진 오류(겹침 초과는 `RecursionError`, 위임 라운드 기록 읽기와 같은 꼴).
fn misses_in(files: Vec<(PathBuf, Vec<String>)>) -> Result<Vec<JValue>, EngineError> {
    let (paths, lines): (Vec<PathBuf>, Vec<Vec<String>>) = files.into_iter().unzip();
    observation_misses(&lines).map_err(|UnreadableLine { file, line, error }| {
        EngineError::new(
            if error.kind == JsonErrorKind::TooDeep { "RecursionError" } else { "Codex 관측 기록" },
            format!("Codex 관측 기록을 읽지 못했다: {}: line={line}: {}", display(&paths[file]), error.message),
        )
    })
}

/// `scan_codex_observation_misses(home, state_dir=…)` — `state_dir` 의 관측 로그에서 짝 없는 `SubagentStart` 줄.
pub fn scan_codex_observation_misses(state_dir: &Path) -> Result<Vec<JValue>, PmError> {
    let target = state_dir.join(OBSERVATION_FILE_NAME);
    let lock = state_dir.join(format!("{OBSERVATION_FILE_NAME}{LOCK_SUFFIX}"));
    let scan = || -> Result<Vec<JValue>, PmError> { Ok(misses_in(read_lines(&audit_paths(&target)?)?)?) };
    if !is_file(&lock).map_err(EngineError::from)? {
        return scan();
    }
    exclusive_file_lock(&lock, LOCK_MODE, scan)
}
