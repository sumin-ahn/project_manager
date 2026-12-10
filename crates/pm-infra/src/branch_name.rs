//! 브랜치 이름 정규화 (Python `infra/branch_store._normalize_branch_name`).
//!
//! git `check-ref-format --branch` 의 출력이 git 이 실제로 해석할 브랜치 이름이다(`@{-1}` 같은 revspec 을 펼친다). 종료 코드가
//! 0 이 아니거나 출력 꼴이 이상하거나 고정점이 아니면 None 이다. git 띄우기 실패·시간 초과는 오류로 올린다.

use crate::git::{run_captured, Captured, GitRunner};
use pm_core::exit::EngineError;
use pm_pycompat::pyfmt::{py_isspace, py_splitlines, py_strip};
use std::path::Path;

/// `-C <slot_dir> check-ref-format --branch <name>` 한 번 — 정규화된 이름 또는 None.
fn resolve(git: &dyn GitRunner, cwd: &Path, how: &Captured, slot_dir: &str, name: &str) -> Result<Option<String>, EngineError> {
    let (code, out) = run_captured(git, cwd, &["-C", slot_dir, "check-ref-format", "--branch", name], how)
        .map_err(|error| EngineError::new(error.type_name(), error.to_string()))?;
    if code != 0 {
        return Ok(None);
    }
    let text = py_strip(&out);
    if text.is_empty() || py_splitlines(text, false).len() != 1 || text.chars().any(py_isspace) {
        return Ok(None);
    }
    Ok(Some(text.to_string()))
}

/// `_normalize_branch_name(branch, git_runner=슬롯 바인딩 러너)` — `cwd` 에서 `git -C <slot_dir>` 로 묻는다.
pub fn normalize_branch_name(
    git: &dyn GitRunner,
    cwd: &Path,
    how: &Captured,
    slot_dir: &str,
    branch: &str,
) -> Result<Option<String>, EngineError> {
    let Some(first) = resolve(git, cwd, how, slot_dir, branch)? else { return Ok(None) };
    let again = resolve(git, cwd, how, slot_dir, &first)?;
    Ok((again.as_deref() == Some(first.as_str())).then_some(first))
}
