//! repo 등록부(areas.md) lint (Python `app/areas_lint.py` 의 파일 몫). 글은 `pm_core::areas_lint` 다.
//!
//! `merge=union` 판정은 `.gitattributes` 파일 내용만 본다(git 을 부르지 않는다). UTF-8 이 아닌 `.gitattributes` 는 0건(Python 과
//! 같음), OS 읽기 실패는 엔진 오류다(Python 은 0건, 다른 동작 15).

use crate::areas_store::registered_repo_names;
use crate::fs::{is_file, read_text, FsError};
use crate::manifest_store::strict_exists;
use crate::paths::{areas_file, rel_to_repo};
use crate::stores::areas_rows;
use crate::ticket_lint::LintCtx;
use pm_core::areas_lint::{duplicate_repo_findings, inline_fix, merge_union_finding, separated_fix, unregistered_finding};
use pm_core::exit::EngineError;
use pm_core::gitattributes_rules::{areas_union_declared, BOARD_AREAS_ATTR_TARGETS, INLINE_AREAS_ATTR_TARGETS};
use pm_core::lint_report::LintFinding;

const GIT_DIR_NAME: &str = ".git";
const GITATTRIBUTES_NAME: &str = ".gitattributes";

/// `lint_areas_repo_unregistered` — 등록된 repo 행이 없으면 안내 한 건.
pub fn lint_areas_repo_unregistered(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    Ok(if registered_repo_names(ctx.home)?.is_empty() { vec![unregistered_finding()] } else { Vec::new() })
}

/// `lint_areas_duplicate_repo` — 같은 repo 행이 둘 이상.
pub fn lint_areas_duplicate_repo(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    let rows = areas_rows(ctx.home)?;
    Ok(duplicate_repo_findings(&rows, &rel_to_repo(ctx.home, &areas_file(ctx.home)?)))
}

/// `lint_areas_merge_union` — areas.md 를 담은 git 의 `.gitattributes` 에 `merge=union` 이 유효한가.
pub fn lint_areas_merge_union(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    let home = ctx.home;
    let areas = areas_file(home)?;
    if !strict_exists(&areas)? {
        return Ok(Vec::new());
    }
    let root = &home.board_root;
    let separated = strict_exists(&root.join(GIT_DIR_NAME))? && areas.parent() == Some(root.as_path());
    let (attrs, targets, fix) = if separated {
        let attrs = root.join(GITATTRIBUTES_NAME);
        let fix = separated_fix(&rel_to_repo(home, &attrs));
        (attrs, &BOARD_AREAS_ATTR_TARGETS, fix)
    } else {
        let repo = root.parent().and_then(|parent| parent.parent()).unwrap_or(root);
        let attrs = repo.join(GITATTRIBUTES_NAME);
        let fix = inline_fix(&rel_to_repo(home, &attrs));
        (attrs, &INLINE_AREAS_ATTR_TARGETS, fix)
    };
    let text = if is_file(&attrs)? {
        match read_text(&attrs) {
            Ok(text) => text,
            Err(FsError::Decode(_)) => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        }
    } else {
        String::new()
    };
    if areas_union_declared(&text, targets) {
        return Ok(Vec::new());
    }
    Ok(vec![merge_union_finding(&rel_to_repo(home, &areas), &fix)])
}
