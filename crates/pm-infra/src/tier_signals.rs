//! 티켓 tier 신호 (Python `app/tier_signals.py` 의 docs-only 몫).
//!
//! touches 를 저장소 소유 파일로 펴서 모두 문서인지 본다.

use crate::fs::is_dir;
use crate::git::GitRunner;
use crate::out::Out;
use crate::repo_files::{list_repo_owned_files, RepoFileMode};
use pm_core::exit::EngineError;
use pm_core::ticket_rules::{canonical_tier_touch, is_tier_document, TouchFileExpansion};
use std::collections::BTreeSet;
use std::path::{Component, Path};

/// 소유 파일 열거의 뿌리 subtree.
const WHOLE_REPO: &str = ".";

/// Python `PurePath(text).as_posix()` 의 상대 경로 몫 — 빈 마디와 `.` 를 뗀다.
fn as_posix(text: &str) -> String {
    let parts: Vec<String> = Path::new(text)
        .components()
        .filter(|component| !matches!(component, Component::CurDir))
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect();
    if parts.is_empty() { ".".to_string() } else { parts.join("/") }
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

/// `docs_only(repo, touches)` — touches 를 소유 파일로 편 결과가 있고, 풀지 못한 폴더가 없고, 모두 문서다. 소유 파일 열거는
/// touches 와 무관하게 먼저 한 번 한다(열거 실패는 엔진 오류).
pub fn docs_only(git: &dyn GitRunner, out: &Out, repo: &Path, touches: &[String]) -> Result<bool, EngineError> {
    let owned = list_repo_owned_files(git, repo, WHOLE_REPO, RepoFileMode::Owned, out)?;
    let expanded = expand_owned_touch_files(repo, touches, &|| Ok(owned.clone()))?;
    Ok(!expanded.paths.is_empty()
        && expanded.unresolved_directories.is_empty()
        && expanded.paths.iter().all(|path| is_tier_document(path)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_like_purepath() {
        assert_eq!(as_posix("a//b/./c"), "a/b/c");
        assert_eq!(as_posix("./."), ".");
    }
}
