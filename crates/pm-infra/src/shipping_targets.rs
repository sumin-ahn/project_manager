//! 실행 홈의 출하 템플릿 타깃 열거·해소 (Python `infra/shipping_targets.py`). render 누출 검사와 6단계(설치·갱신)가 쓴다.

use crate::fs::{is_dir, FsError};
use crate::paths::{display, resolve_lenient};
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_pycompat::pyfmt::py_repr_str;
use std::path::{Path, PathBuf, MAIN_SEPARATOR};

const TEMPLATES_DIR_NAME: &str = "templates";
const PARENT_SEGMENT: &str = "..";
const HIDDEN_PREFIX: char = '.';
const NO_TARGETS: &str = "(없음)";

/// 폴더의 항목 이름(읽기 순서). 폴더 읽기 실패는 엔진 오류다.
fn entry_names(dir: &Path) -> Result<Vec<String>, EngineError> {
    let listing = std::fs::read_dir(dir).map_err(|error| FsError::io(error, dir))?;
    let mut names = Vec::new();
    for entry in listing {
        let entry = entry.map_err(|error| EngineError::from(FsError::io(error, dir)))?;
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    Ok(names)
}

/// 폴더인 항목 이름의 글 정렬(`hidden` 이 거짓이면 점으로 시작하는 이름을 뺀다).
fn directory_names(dir: &Path, hidden: bool) -> Result<Vec<String>, EngineError> {
    let mut names = Vec::new();
    for name in entry_names(dir)? {
        if (hidden || !name.starts_with(HIDDEN_PREFIX)) && is_dir(&dir.join(&name))? {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// `discover_target_names(home)` — `templates/` 직계 폴더(점으로 시작하지 않는 것)의 이름 정렬. 폴더가 없으면 빈 목록.
pub fn discover_target_names(home: &Home) -> Result<Vec<String>, EngineError> {
    let templates = home.root.join(TEMPLATES_DIR_NAME);
    if !is_dir(&templates)? {
        return Ok(Vec::new());
    }
    directory_names(&templates, false)
}

/// `resolve_target_root(home, name)` — 단일 마디 이름만 받고, 해소한 경로의 부모가 해소한 `templates/` 인지, 폴더인지 본다.
pub fn resolve_target_root(home: &Home, target_name: &str) -> Result<PathBuf, EngineError> {
    let rejected = target_name.is_empty()
        || target_name.contains('/')
        || target_name.contains(MAIN_SEPARATOR)
        || target_name == PARENT_SEGMENT
        || target_name.starts_with("../")
        || target_name.split('/').any(|part| part == PARENT_SEGMENT);
    if rejected {
        return Err(EngineError::new(
            "ValueError",
            format!(
                "잘못된 타깃 이름: {}. 타깃은 단일 path segment 이어야 한다 ('/', '..', 빈 문자열 불허).",
                py_repr_str(target_name)
            ),
        ));
    }
    let templates = home.root.join(TEMPLATES_DIR_NAME);
    let templates_resolved = resolve_lenient(&templates)?;
    let candidate = resolve_lenient(&templates.join(target_name))?;
    if candidate.parent() != Some(templates_resolved.as_path()) {
        return Err(EngineError::new(
            "ValueError",
            format!(
                "타깃 경로 탈출 시도: {} → {}. 허용 범위: {}/<name>.",
                py_repr_str(target_name),
                display(&candidate),
                display(&templates_resolved)
            ),
        ));
    }
    if !is_dir(&candidate)? {
        let known = if is_dir(&templates)? { directory_names(&templates, true)? } else { Vec::new() };
        let hint = if known.is_empty() { NO_TARGETS.to_string() } else { known.join(", ") };
        return Err(EngineError::new(
            "FileNotFoundError",
            format!(
                "알 수 없는 타깃 또는 디렉토리 없음: {}. REPO/templates/<name>/ 디렉토리를 먼저 만들어라. 현재 발견된 타깃: {hint}",
                py_repr_str(target_name)
            ),
        ));
    }
    Ok(candidate)
}
