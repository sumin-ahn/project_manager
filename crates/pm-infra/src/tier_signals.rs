//! 티켓 tier 신호 (Python `app/tier_signals.py`).
//!
//! touches 를 저장소 소유 파일로 펴고, 엔진 tools 아래 Python 파일의 import 를 읽어 두 파일 이상이 가져가는 공용 코드를 센다.
//! import 읽기는 `pm_core::py_imports` 다. 읽지 못하는 파일은 엔진 오류다(Python 판은 건너뜀, 다른 동작 3). 지운 파일
//! (`NotFound`)만 건너뛴다.

use crate::fs::{is_absent, is_dir, read_text, FsError};
use crate::git::GitRunner;
use crate::out::Out;
use crate::paths::display;
use crate::repo_files::{list_repo_owned_files, RepoFileMode};
use pm_core::exit::EngineError;
use pm_core::py_imports::scan_imports;
use pm_core::ticket_rules::{
    canonical_tier_touch, is_tier_document, is_tool_test_file, tier_tool_module_touches, TierSignals, TouchFileExpansion,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

/// 엔진 tools 폴더의 저장소 기준 표기.
const TOOLS_PREFIX: &str = ".project_manager/tools";
/// 소유 파일 열거의 뿌리 subtree.
const WHOLE_REPO: &str = ".";
const PYTHON_SUFFIX: &str = ".py";

/// Python `PurePath(text).as_posix()` 의 상대 경로 몫 — 빈 마디와 `.` 를 뗀다.
fn as_posix(text: &str) -> String {
    let parts: Vec<String> = Path::new(text)
        .components()
        .filter(|component| !matches!(component, Component::CurDir))
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect();
    if parts.is_empty() { ".".to_string() } else { parts.join("/") }
}

/// Python `PurePath.suffix`·`stem` — 이름의 마지막 점이 처음도 끝도 아닐 때만 확장자다.
fn split_suffix(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(index) if index > 0 && index < name.len() - 1 => (&name[..index], &name[index..]),
        _ => (name, ""),
    }
}

fn last_part(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `expand_owned_touch_files(repo, touches)` — 폴더 touches 를 소유 파일로 편다(완료 기록의 PM-direct 재검이 부른다). 소유 파일
/// 열거는 폴더 touch 가 있을 때 저장소 전체를 한 번 한다. 열거할 수 없는 폴더는 미해소로 남긴다.
pub fn expand_touch_files(git: &dyn GitRunner, out: &Out, repo: &Path, touches: &[String]) -> Result<TouchFileExpansion, EngineError> {
    expand_owned_touch_files(repo, touches, &|| list_repo_owned_files(git, repo, WHOLE_REPO, RepoFileMode::Owned, out))
}

/// `expand_owned_touch_files(repo, touches)` — 폴더 touches 를 소유 파일로 편다. 열거할 수 없는 폴더는 미해소로 남긴다. `list_owned`
/// 는 처음 펼 폴더가 나올 때 한 번 부른다.
fn expand_owned_touch_files(
    repo: &Path,
    touches: &[String],
    list_owned: &dyn Fn() -> Result<Vec<String>, EngineError>,
) -> Result<TouchFileExpansion, EngineError> {
    let mut listed: Option<Vec<String>> = None;
    let mut paths = BTreeSet::new();
    let mut unresolved = BTreeSet::new();
    for raw in touches {
        let canonical = canonical_tier_touch(raw);
        let relative = Path::new(&canonical);
        let parent_part = relative.components().any(|component| matches!(component, Component::ParentDir));
        if canonical.is_empty() || relative.is_absolute() || parent_part {
            unresolved.insert(if canonical.is_empty() { raw.clone() } else { canonical });
            continue;
        }
        let posix = as_posix(&canonical);
        let target = repo.join(&posix);
        let declared_directory = raw.trim_end_matches(pm_pycompat::pyfmt::py_isspace).ends_with(['/', '\\']);
        if !(declared_directory || is_dir(&target)?) {
            paths.insert(posix);
            continue;
        }
        if !is_dir(&target)? {
            unresolved.insert(posix);
            continue;
        }
        let prefix = format!("{}/", posix.trim_end_matches('/'));
        if listed.is_none() {
            listed = Some(list_owned()?);
        }
        for item in listed.as_deref().unwrap_or_default() {
            let candidate = as_posix(item);
            if candidate.starts_with(&prefix) && !is_dir(&repo.join(&candidate))? {
                paths.insert(candidate);
            }
        }
    }
    Ok(TouchFileExpansion { paths: paths.into_iter().collect(), unresolved_directories: unresolved.into_iter().collect() })
}

/// 엔진 원본 하나의 글 — 지운 파일(`NotFound`·`NotADirectory`)은 None, 그 밖의 읽기 실패와 UTF-8 아님은 엔진 오류.
fn source_text(path: &Path) -> Result<Option<String>, EngineError> {
    match read_text(path) {
        Ok(text) => Ok(Some(text)),
        Err(FsError::Io { error, .. }) if is_absent(&error) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// `_shared_tool_code(tools_dir)` — 두 파일 이상이 가져가는 tools 아래 Python 파일(저장소 기준 표기).
fn shared_tool_code(repo: &Path, owned: &[String]) -> Result<Vec<String>, EngineError> {
    let prefix = format!("{TOOLS_PREFIX}/");
    let mut python_files: BTreeSet<String> = BTreeSet::new();
    for item in owned {
        let posix = as_posix(item);
        if posix.starts_with(&prefix) && split_suffix(last_part(&posix)).1 == PYTHON_SUFFIX && !is_tool_test_file(&posix[prefix.len()..]) {
            python_files.insert(posix);
        }
    }
    let mut by_stem: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for path in &python_files {
        by_stem.entry(split_suffix(last_part(path)).0).or_default().push(path);
    }
    let mut importers: BTreeMap<&str, BTreeSet<&str>> = python_files.iter().map(|path| (path.as_str(), BTreeSet::new())).collect();
    for importer in &python_files {
        let absolute = repo.join(importer);
        let Some(text) = source_text(&absolute)? else { continue };
        let scan = scan_imports(&text).map_err(|error| {
            EngineError::new("SyntaxError", format!("import 구문을 읽지 못했습니다: {} {error}", display(&absolute)))
        })?;
        for name in &scan.names {
            if let Some(candidates) = by_stem.get(name.as_str()) {
                if candidates.len() == 1 && candidates[0] != importer {
                    importers.get_mut(candidates[0]).expect("후보는 python_files 의 원소").insert(importer);
                }
            }
        }
        for target in &scan.engine_targets {
            let target = format!("{prefix}{}", target.join("/"));
            if target != *importer {
                if let Some(set) = importers.get_mut(target.as_str()) {
                    set.insert(importer);
                }
            }
        }
    }
    Ok(importers.into_iter().filter(|(_, set)| set.len() >= 2).map(|(path, _)| path.to_string()).collect())
}

/// `tier_signals(touches, tools_dir)` — `tools_dir` 는 `<코드 뿌리>/.project_manager/tools` 이고 저장소는 그 두 단계 위다.
pub fn tier_signals(git: &dyn GitRunner, out: &Out, touches: &[String], tools_dir: &Path) -> Result<TierSignals, EngineError> {
    let repo: PathBuf = tools_dir.parent().and_then(Path::parent).expect("tools 폴더는 두 단계 아래다").to_path_buf();
    let owned = list_repo_owned_files(git, &repo, WHOLE_REPO, RepoFileMode::Owned, out)?;
    let expanded = expand_owned_touch_files(&repo, touches, &|| Ok(owned.clone()))?;
    let modules = tier_tool_module_touches(&expanded.paths);
    let shared = shared_tool_code(&repo, &owned)?;
    let canonical: Vec<String> = touches.iter().map(|touch| canonical_tier_touch(touch)).collect();
    let mut touched: Vec<String> = shared
        .into_iter()
        .filter(|path| canonical.iter().filter(|t| !t.is_empty()).any(|t| path == t || path.starts_with(&format!("{t}/"))))
        .collect();
    touched.sort();
    let docs_only = !expanded.paths.is_empty()
        && expanded.unresolved_directories.is_empty()
        && expanded.paths.iter().all(|path| is_tier_document(path));
    let unresolved = expanded
        .unresolved_directories
        .iter()
        .filter(|path| *path == TOOLS_PREFIX || path.starts_with(&format!("{TOOLS_PREFIX}/")))
        .cloned()
        .collect();
    Ok(TierSignals { tool_modules: modules, shared_code: touched, docs_only, unresolved_directories: unresolved })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_and_suffix_like_purepath() {
        assert_eq!(as_posix("a//b/./c"), "a/b/c");
        assert_eq!(split_suffix(".py"), (".py", ""));
        assert_eq!(split_suffix("a.tar.py"), ("a.tar", ".py"));
        assert_eq!(split_suffix("a."), ("a.", ""));
    }
}
