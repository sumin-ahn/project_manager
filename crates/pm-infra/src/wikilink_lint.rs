//! wikilink 와 불안정 참조 lint (Python `app/wikilink_lint.py` 의 파일 몫). 정규식과 글은 `pm_core::wikilink_rules` 다.
//!
//! 대상 파일은 wiki·tickets 의 `rglob("*.md")`(Python 3.12 순서, `py_glob`), 홈 뿌리의 `CLAUDE.md`·`README.md`, 어댑터 폴더
//! 넷이다. 파일마다 한 번 읽어 링크 조각을 만들어 두고 두 검사가 함께 쓴다. 폴더·없는 항목은 건너뛰고, UTF-8 아님과 그 밖의
//! OS 읽기 실패는 엔진 오류다(Python 은 OS 실패를 조용히 건너뛰고 UTF-8 아님은 traceback, 다른 동작 6).

use crate::fnmatch::glob_names;
use crate::fs::{is_absent, is_dir, read_text, FsError};
use crate::manifest_store::strict_exists;
use crate::paths::{decisions_dir, ideas_dir, rel_to_repo, tickets_dir, wiki_dir};
use crate::py_glob::{rglob, GlobHit};
use crate::ticket_lint::{cached, LintCtx};
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_core::lint_report::LintFinding;
use pm_core::platform::Os;
use pm_core::rename_rules::former_names;
use pm_core::ticket_rules::{IDEA_STATUS_DIRS, STATUS_DIRS};
use pm_core::wikilink_rules::{dangling_findings, leading_num, link_facts, unstable_findings, FileLinks, StructPath, Targets};
use pm_pycompat::pyyaml::Value;
use std::collections::BTreeSet;
use std::path::Path;

const MD_SUFFIX: &str = ".md";
const NUMBERED_GLOB: &str = "[0-9]*.md";
/// 홈 뿌리의 문서.
const ROOT_DOCS: [&str; 2] = ["CLAUDE.md", "README.md"];
/// 어댑터 scaffold 폴더(홈 뿌리 기준 마디).
const SCAFFOLD_DIRS: [[&str; 2]; 4] = [[".claude", "agents"], [".claude", "skills"], [".opencode", "agents"], [".opencode", "command"]];

/// 같은 경로인가 — Python `Path` 같음(Windows 는 대소문자 무시).
fn path_key(path: &Path) -> String {
    let text = crate::paths::display(path);
    match Os::CURRENT {
        Os::Windows => text.to_lowercase(),
        Os::Other => text,
    }
}

/// `_collect_wikilink_files` — 대상 경로 차례(wiki 와 tickets 의 겹침은 처음 것만).
pub fn collect_wikilink_files(home: &Home) -> Result<Vec<GlobHit>, EngineError> {
    let mut files = rglob(&wiki_dir(home), MD_SUFFIX, Os::CURRENT)?;
    files.extend(rglob(&tickets_dir(home), MD_SUFFIX, Os::CURRENT)?);
    let mut seen = std::collections::HashSet::new();
    files.retain(|hit| seen.insert(path_key(&hit.path)));
    for name in ROOT_DOCS {
        let path = home.root.join(name);
        if strict_exists(&path)? {
            files.push(GlobHit { is_dir: is_dir(&path)?, path });
        }
    }
    for [top, sub] in SCAFFOLD_DIRS {
        files.extend(rglob(&home.root.join(top).join(sub), MD_SUFFIX, Os::CURRENT)?);
    }
    Ok(files)
}

/// 대상 파일들의 링크 조각(명령 하나에서 한 번 읽는다).
fn file_links<'c>(ctx: &'c LintCtx) -> Result<&'c Vec<FileLinks>, EngineError> {
    cached(&ctx.links, || {
        let mut links = Vec::new();
        for hit in collect_wikilink_files(ctx.home)? {
            if hit.is_dir {
                continue;
            }
            let text = match read_text(&hit.path) {
                Ok(text) => text,
                Err(FsError::Io { error, .. }) if is_absent(&error) => continue,
                Err(error) => return Err(error.into()),
            };
            links.push(FileLinks { src: rel_to_repo(ctx.home, &hit.path), facts: link_facts(&text) });
        }
        Ok(links)
    })
}

fn numbers(dir: &Path) -> Result<BTreeSet<String>, EngineError> {
    Ok(glob_names(dir, NUMBERED_GLOB)?.iter().filter_map(|name| leading_num(name)).collect())
}

/// `_resolve_wikilink_targets` — 티켓 훑기(경고를 다시 낸다)와 번호 대상.
fn targets(ctx: &LintCtx) -> Result<Targets, EngineError> {
    let mut ticket_ids = BTreeSet::new();
    for scanned in ctx.scan.scan(&STATUS_DIRS)? {
        if let Some(Value::Str(id)) = scanned.fm.get("id").filter(|id| id.truthy()) {
            ticket_ids.insert(id.clone());
        }
        // 지난 번호도 지금 티켓을 가리킨다.
        let former = former_names(&scanned.fm).map_err(|why| EngineError::new("값 오류", format!("{}: {why}", scanned.file_name())))?;
        ticket_ids.extend(former);
    }
    let decisions = decisions_dir(ctx.home);
    let adr_nums = if is_dir(&decisions)? { numbers(&decisions)? } else { BTreeSet::new() };
    let mut idea_nums = BTreeSet::new();
    for status in IDEA_STATUS_DIRS {
        idea_nums.extend(numbers(&ideas_dir(ctx.home).join(status))?);
    }
    Ok(Targets { ticket_ids, adr_nums, idea_nums })
}

/// `lint_wikilinks` — 구조 참조의 dangling.
pub fn lint_wikilinks(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    let targets = targets(ctx)?;
    Ok(dangling_findings(file_links(ctx)?, &targets))
}

/// 상태 폴더 가운데 첫 실재(`_find_ticket_file`·`_find_idea_file`).
fn exists_in_any(base: &Path, statuses: &[&str], file: &str) -> Result<bool, EngineError> {
    for status in statuses {
        if strict_exists(&base.join(status).join(file))? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `lint_unstable_refs` — 구조 폴더 경로 링크(없으면 차단, 있으면 권고)와 번호로 풀리는 숫자 선두 wikilink(권고).
pub fn lint_unstable_refs(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    let targets = targets(ctx)?;
    let home = ctx.home;
    unstable_findings(file_links(ctx)?, &targets, |path| match path {
        StructPath::Decision(file) => Ok(strict_exists(&decisions_dir(home).join(file))?),
        StructPath::Ticket(file) => exists_in_any(&tickets_dir(home), &STATUS_DIRS, file),
        StructPath::Idea(file) => exists_in_any(&ideas_dir(home), &IDEA_STATUS_DIRS, file),
    })
}
