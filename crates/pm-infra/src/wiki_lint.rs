//! wiki 운영 문서 lint (Python `app/wiki_lint.py` 의 파일 몫): status.md 완료 행 누적, family scope, ADR 수명주기와 작성자.
//! 판정과 글은 `pm_core::wiki_lint` 다.
//!
//! ADR·명세 머리말의 내용 문제(머리말 없음, YAML 오류, UTF-8 아님)와 폴더·없는 항목은 건너뛰고(Python 과 같음), OS 읽기 실패는
//! 엔진 오류다(다른 동작 9). ADR 머리말이 참인 비매핑 값이면 그 파일을 건너뛴다(Python 은 traceback, 다른 동작 10).

use crate::areas_store::registered_prefixes;
use crate::fs::{is_absent, is_dir, read_text, FsError};
use crate::manifest_store::strict_exists;
use crate::paths::{decisions_dir, rel_to_repo, specs_dir, status_file};
use crate::ticket_lint::{cached, LintCtx};
use crate::ticket_store::{load_ticket, sorted_glob, LoadError};
use pm_core::exit::EngineError;
use pm_core::lint_report::LintFinding;
use pm_core::wiki_lint::{adr_author_finding, adr_id_from_file_name, adr_lifecycle_findings, scope_finding, status_done_rows, status_finding};
use pm_pycompat::pyyaml::Value;
use std::path::Path;

const ADR_GLOB: &str = "[0-9]*.md";
const DOC_GLOB: &str = "*.md";
const FAMILY_SCOPE_KEY: &str = "family_scope";

/// 이름 순서로 읽은 ADR 하나 — (ID, 머리말 매핑).
pub struct AdrDoc {
    pub id: String,
    pub fm: Value,
}

/// `load_ticket(path)` 를 문서 순회용으로 — 폴더·없음·UTF-8 아님·머리말 문제는 None, 그 밖의 OS 읽기 실패는 엔진 오류.
fn load_document(path: &Path) -> Result<Option<Value>, EngineError> {
    if is_dir(path)? {
        return Ok(None);
    }
    match load_ticket(path) {
        Ok((fm, _)) => Ok(Some(fm)),
        Err(LoadError::Parse(_)) | Err(LoadError::Read(FsError::Decode(_))) => Ok(None),
        Err(LoadError::Read(FsError::Io { error, .. })) if is_absent(&error) => Ok(None),
        Err(LoadError::Read(error)) => Err(error.into()),
    }
}

/// `lint_status` — status.md 가 없으면 0건. 읽기 실패는 엔진 오류(Python 도 잡지 않는다).
pub fn lint_status(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    let path = status_file(ctx.home);
    if !strict_exists(&path)? {
        return Ok(Vec::new());
    }
    let text = read_text(&path)?;
    Ok(status_finding(status_done_rows(&text)).into_iter().collect())
}

/// `lint_scopes` — decisions·specs 문서의 `family_scope` 원본 값 권고.
pub fn lint_scopes(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    let known = registered_prefixes(ctx.home)?;
    let mut findings = Vec::new();
    for base in [decisions_dir(ctx.home), specs_dir(ctx.home)] {
        if !is_dir(&base)? {
            continue;
        }
        for path in sorted_glob(&base, DOC_GLOB)? {
            let Some(fm @ Value::Map(_)) = load_document(&path)? else { continue };
            let Some(raw) = fm.get(FAMILY_SCOPE_KEY) else { continue };
            findings.extend(scope_finding(&rel_to_repo(ctx.home, &path), raw, &known));
        }
    }
    Ok(findings)
}

/// decisions 의 `[0-9]*.md` 를 이름 순서로 — 거짓 머리말은 빈 매핑, 참인 비매핑 머리말과 읽지 않는 파일은 뺀다.
fn adr_docs<'c>(ctx: &'c LintCtx) -> Result<&'c Vec<AdrDoc>, EngineError> {
    cached(&ctx.adrs, || {
        let directory = decisions_dir(ctx.home);
        let mut docs = Vec::new();
        if !is_dir(&directory)? {
            return Ok(docs);
        }
        for path in sorted_glob(&directory, ADR_GLOB)? {
            let fm = match load_document(&path)? {
                None => continue,
                Some(fm) if !fm.truthy() => Value::Map(Vec::new()),
                Some(fm @ Value::Map(_)) => fm,
                Some(_) => continue,
            };
            let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            docs.push(AdrDoc { id: adr_id_from_file_name(&name), fm });
        }
        Ok(docs)
    })
}

/// `lint_adr_lifecycle` — amends·supersedes 의 back-ref 와 상태, 자기 일관.
pub fn lint_adr_lifecycle(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    let adrs: Vec<(String, Value)> = adr_docs(ctx)?.iter().map(|doc| (doc.id.clone(), doc.fm.clone())).collect();
    Ok(adr_lifecycle_findings(&adrs))
}

/// `lint_adr_author` — ADR 마다 `author` 권고.
pub fn lint_adr_author(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    Ok(adr_docs(ctx)?.iter().filter_map(|doc| adr_author_finding(&doc.id, doc.fm.get("author"))).collect())
}
