//! 현재-진실 문서의 `verified_at` 고정 커밋 쓰기 (Python `app/freshness_pin.py`).
//!
//! architecture.md·status.md 와 covers 가 있는 domain 페이지(또는 `--page` 로 고른 문서)를 모두 읽고 머리말의 `repo`·`verified_at`
//! 두 줄을 바꿀 수 있는지 먼저 확인한 뒤(하나라도 안 되면 아무것도 쓰지 않음) 차례로 원자 교체한다. Python 판과 다른 곳: `--page` 의
//! 고리 링크는 선택 오류가 아니라 엔진 오류(R5-02 다른 동작 21), 교체 임시 파일 이름이 `.<이름>.<pid>.tmp` 다.

use crate::doc_page_store::{load_pages_checked, parse_page};
use crate::freshness_lint::DocCtx;
use crate::fs::{is_file, read_text, rewrite_keep_mode};
use crate::manifest_store::strict_exists;
use crate::paths::{architecture_file, display, domain_dir, resolve_lenient, status_file};
use pm_core::doc_pages::{DRAFT_STATUS, NON_PAGE_FILES};
use pm_core::exit::EngineError;
use pm_core::ticket_rules::parse_ticket_text;
use pm_pycompat::pyfmt::{py_isspace, py_repr, py_repr_str, py_splitlines, py_strip};
use pm_pycompat::pyyaml::{safe_load, Value};
use std::path::{Component, Path, PathBuf};

/// 문서 하나의 재핀 상태. 표시 글은 Python 상태 글이다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepinState {
    Updated,
    Same,
    NotWrittenValidationFailed,
    NotWrittenWriteFailed,
    ErrorRead(String),
    ErrorNoFrontmatter,
    ErrorYaml(String),
    ErrorEnumeration(String),
    ErrorWrite(String),
}

impl RepinState {
    /// `error:` 로 시작하는 상태인가.
    pub fn is_error(&self) -> bool {
        matches!(
            self,
            RepinState::ErrorRead(_) | RepinState::ErrorNoFrontmatter | RepinState::ErrorYaml(_) | RepinState::ErrorEnumeration(_) | RepinState::ErrorWrite(_)
        )
    }
}

impl std::fmt::Display for RepinState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RepinState::Updated => f.write_str("updated"),
            RepinState::Same => f.write_str("same"),
            RepinState::NotWrittenValidationFailed => f.write_str("not-written:validation-failed"),
            RepinState::NotWrittenWriteFailed => f.write_str("not-written:write-failed"),
            RepinState::ErrorRead(text) => write!(f, "error:read:{text}"),
            RepinState::ErrorNoFrontmatter => f.write_str("error:no-frontmatter"),
            RepinState::ErrorYaml(text) => write!(f, "error:yaml:{text}"),
            RepinState::ErrorEnumeration(text) => write!(f, "error:enumeration:{text}"),
            RepinState::ErrorWrite(text) => write!(f, "error:write:{text}"),
        }
    }
}

/// 재핀 대상 고르기의 실패 — 상태 줄에 적을 경로와 글.
type Selection = Result<Vec<PathBuf>, (PathBuf, String)>;

/// `_VerifiedAtPageSelectionError(root, page, reason)` — 경로는 빈·절대 선택이면 홈 뿌리, 아니면 뿌리 아래 그 선택.
fn selection_error(root: &Path, page: &str, reason: &str) -> (PathBuf, String) {
    let path = if !page.is_empty() && !Path::new(page).is_absolute() { root.join(page) } else { root.to_path_buf() };
    (path, format!("--page {}: {reason}", py_repr_str(page)))
}

/// `_verified_at_backfill_targets(home)` — architecture·status(있으면)와 covers 가 있는 domain 페이지. 페이지 열거 실패는 그 경로의
/// 선택 실패다.
fn backfill_targets(ctx: &DocCtx) -> Result<Selection, EngineError> {
    let mut targets = Vec::new();
    for path in [architecture_file(ctx.home), status_file(ctx.home)] {
        if strict_exists(&path)? {
            targets.push(path);
        }
    }
    match load_pages_checked(&domain_dir(ctx.home), ctx.out)? {
        Ok(pages) => targets.extend(pages.into_iter().filter(|page| !page.covers.is_empty()).map(|page| page.path)),
        Err(error) => return Ok(Err((error.path, error.message))),
    }
    Ok(Ok(targets))
}

/// `_verified_at_targets(home, pages)` — 선택이 없으면 전체, 있으면 선택한 문서를 검사해 고른다(빈 선택, 빈 경로, 절대·`..`, 홈 밖,
/// 없음, 대상 아님, 초안·covers 없음은 선택 실패). 경로 풀기의 오류(고리 링크 포함)는 엔진 오류다.
pub fn verified_at_targets(ctx: &DocCtx, pages: Option<&[String]>) -> Result<Selection, EngineError> {
    let root = &ctx.home.root;
    let Some(pages) = pages else { return backfill_targets(ctx) };
    if pages.is_empty() {
        return Ok(Err(selection_error(root, "", "선택 문서가 비어 있음")));
    }
    let repo_root = resolve_lenient(root)?;
    let fixed = [resolve_lenient(&architecture_file(ctx.home))?, resolve_lenient(&status_file(ctx.home))?];
    let domain = resolve_lenient(&domain_dir(ctx.home))?;
    let mut targets: Vec<PathBuf> = Vec::new();
    for supplied in pages {
        let raw = py_strip(supplied);
        let relative = Path::new(raw);
        if raw.is_empty() {
            return Ok(Err(selection_error(root, raw, "빈 경로")));
        }
        if relative.is_absolute() || relative.components().any(|part| part == Component::ParentDir) {
            return Ok(Err(selection_error(root, raw, "REPO 상대 경로만 허용")));
        }
        let candidate = resolve_lenient(&root.join(relative))?;
        if candidate.strip_prefix(&repo_root).is_err() {
            return Ok(Err(selection_error(root, raw, "REPO 밖 경로")));
        }
        if !is_file(&candidate)? {
            return Ok(Err(selection_error(root, raw, "문서가 존재하지 않음")));
        }
        if !fixed.contains(&candidate) {
            if candidate.strip_prefix(&domain).is_err() {
                return Ok(Err(selection_error(root, raw, "architecture.md/status.md/covers domain 문서가 아님")));
            }
            let name = candidate.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            if candidate.extension().is_none_or(|extension| extension != "md") || NON_PAGE_FILES.contains(&name.as_str()) {
                return Ok(Err(selection_error(root, raw, "canonical domain 문서가 아님")));
            }
            let page = match parse_page(&candidate) {
                Ok(page) => page,
                Err(error) => return Ok(Err(selection_error(root, raw, &format!("domain 문서 실소비 파싱 실패:{}", error.detail)))),
            };
            if page.status.as_deref() == Some(DRAFT_STATUS) || page.covers.is_empty() {
                return Ok(Err(selection_error(root, raw, "covers 보유·비-draft domain 문서가 아님")));
            }
        }
        if !targets.contains(&candidate) {
            targets.push(candidate);
        }
    }
    Ok(Ok(targets))
}

/// `^---\s*$` — 줄(끝 줄바꿈 포함)이 `---` 와 공백뿐인가.
fn is_fence(line: &str) -> bool {
    line.strip_prefix("---").is_some_and(|rest| rest.chars().all(py_isspace))
}

/// 머리말 줄(끝 줄바꿈 포함)과 닫는 울타리 줄 번호. 첫 줄이 `---` 가 아니거나 닫히지 않으면 None.
fn fenced_lines(text: &str) -> Option<(Vec<String>, usize)> {
    let lines: Vec<String> = py_splitlines(text, true).into_iter().map(str::to_string).collect();
    if lines.first().is_none_or(|first| py_strip(first) != "---") {
        return None;
    }
    let close = (1..lines.len()).find(|&index| is_fence(&lines[index]))?;
    Some((lines, close))
}

/// 열 0 의 `repo`·`verified_at` 키 줄(따옴표로 싼 키 포함)이면 (키, 줄 끝).
fn freshness_key(line: &str) -> Option<(&'static str, &'static str)> {
    let (quote, rest) = match line.chars().next() {
        Some(quote @ ('"' | '\'')) => (Some(quote), &line[1..]),
        _ => (None, line),
    };
    let (key, rest) = [("verified_at", "verified_at"), ("repo", "repo")].iter().find_map(|(name, key)| rest.strip_prefix(name).map(|rest| (*key, rest)))?;
    let rest = match quote {
        Some(quote) => rest.strip_prefix(quote)?,
        None => rest,
    };
    let rest = rest.trim_start_matches(py_isspace);
    if !rest.starts_with(':') {
        return None;
    }
    let ending = if line.ends_with("\r\n") {
        "\r\n"
    } else if line.ends_with('\n') {
        "\n"
    } else {
        ""
    };
    Some((key, ending))
}

/// `_replace_freshness_pin(text, sha, owner)` — 머리말 열 0 의 `repo`·`verified_at` 을 바꾸고 없으면 닫는 울타리 앞에 넣은 글. 머리말이
/// 없거나 닫히지 않으면 None.
pub fn replace_freshness_pin(text: &str, sha: &str, owner: &str) -> Option<String> {
    let (mut lines, mut close) = fenced_lines(text)?;
    let wanted = |key: &str| if key == "repo" { owner.to_string() } else { format!("\"{sha}\"") };
    let mut seen: Vec<&str> = Vec::new();
    for line in lines.iter_mut().take(close).skip(1) {
        let Some((key, ending)) = freshness_key(line) else { continue };
        *line = format!("{key}: {}{ending}", wanted(key));
        seen.push(key);
    }
    let missing: Vec<&str> = ["repo", "verified_at"].into_iter().filter(|key| !seen.contains(key)).collect();
    if !missing.is_empty() {
        let last = &mut lines[close - 1];
        if !last.is_empty() && !last.ends_with(['\n', '\r']) {
            last.push('\n');
        }
        for key in missing {
            lines.insert(close, format!("{key}: {}\n", wanted(key)));
            close += 1;
        }
    }
    Some(lines.concat())
}

/// `_frontmatter_mapping(text)` — 울타리 안을 YAML 로 읽은 매핑(빈 것은 빈 매핑). 실패는 글.
fn frontmatter_mapping(text: &str) -> Result<Vec<(Value, Value)>, String> {
    let lines = py_splitlines(text, true);
    if lines.first().is_none_or(|first| py_strip(first) != "---") {
        return Err("frontmatter 시작 구분자 없음".into());
    }
    let close = (1..lines.len()).find(|&index| is_fence(lines[index])).ok_or_else(|| "frontmatter 종료 구분자 없음".to_string())?;
    match safe_load(&lines[1..close].concat()).map_err(|error| error.to_string())? {
        Value::Null => Ok(Vec::new()),
        Value::Map(entries) => Ok(entries),
        other => Err(format!("frontmatter가 mapping 아님({})", other.type_name())),
    }
}

fn get<'v>(entries: &'v [(Value, Value)], key: &str) -> Option<&'v Value> {
    entries.iter().find(|(name, _)| name.as_str() == Some(key)).map(|(_, value)| value)
}

/// 두 매핑이 `repo`·`verified_at` 밖에서 같은가(키 차례 무관).
fn same_except_freshness(before: &[(Value, Value)], after: &[(Value, Value)]) -> bool {
    let others = |entries: &[(Value, Value)]| -> Vec<(Value, Value)> {
        entries.iter().filter(|(key, _)| !matches!(key.as_str(), Some("repo" | "verified_at"))).cloned().collect()
    };
    let (before, after) = (others(before), others(after));
    before.len() == after.len() && before.iter().all(|(key, value)| after.iter().any(|(other_key, other)| other_key == key && other == value))
}

fn repr_or_none(value: Option<&Value>) -> String {
    value.map_or_else(|| "None".to_string(), py_repr)
}

/// `_freshness_replacement_error(original, replaced, sha, owner)` — 바꾸기 전후 YAML 의미와 실제 소비 파서 확인. 문제가 없으면 None.
pub fn freshness_replacement_error(original: &str, replaced: &str, sha: &str, owner: &str) -> Result<Option<String>, EngineError> {
    let before = match frontmatter_mapping(original) {
        Ok(entries) => entries,
        Err(error) => return Ok(Some(format!("원본 YAML 파싱 실패:{error}"))),
    };
    let after = match frontmatter_mapping(replaced) {
        Ok(entries) => entries,
        Err(error) => return Ok(Some(format!("변환 YAML 파싱 실패:{error}"))),
    };
    match parse_ticket_text(replaced, "<repin 변환 결과>") {
        Err(error) => return Ok(Some(format!("변환 결과 실소비 파서 파싱 실패:{error}"))),
        Ok((Value::Map(_), _)) => {}
        Ok((other, _)) => return Ok(Some(format!("변환 결과 실소비 frontmatter가 mapping 아님({})", other.type_name()))),
    }
    let (repo, verified_at) = (get(&after, "repo"), get(&after, "verified_at"));
    if repo.and_then(Value::as_str) != Some(owner) || verified_at.and_then(Value::as_str) != Some(sha) {
        return Ok(Some(format!(
            "다중행/복합 freshness 값 안전 교체 불가(변환값 repo={}, verified_at={})",
            repr_or_none(repo),
            repr_or_none(verified_at)
        )));
    }
    if !same_except_freshness(&before, &after) {
        return Ok(Some("freshness 외 frontmatter 의미 변경 감지".into()));
    }
    Ok(None)
}

/// 검사 단계의 문서 상태 — 쓸 글이 있으면 준비됨.
enum Prepared {
    Ready(String),
    Done(RepinState),
}

/// 문서 하나를 읽고 바꿀 글을 검사한다.
fn prepare(path: &Path, sha: &str, owner: &str) -> Result<Prepared, EngineError> {
    let text = match read_text(path) {
        Ok(text) => text,
        Err(error) => return Ok(Prepared::Done(RepinState::ErrorRead(error.to_string()))),
    };
    let Some(new_text) = replace_freshness_pin(&text, sha, owner) else { return Ok(Prepared::Done(RepinState::ErrorNoFrontmatter)) };
    if let Some(problem) = freshness_replacement_error(&text, &new_text, sha, owner)? {
        return Ok(Prepared::Done(RepinState::ErrorYaml(problem)));
    }
    if new_text == text {
        return Ok(Prepared::Done(RepinState::Same));
    }
    Ok(Prepared::Ready(new_text))
}

/// `repin_verified_at(home, sha, owner, dry_run=, pages=)` — 모두 검사한 뒤 차례로 쓴다. 검사 오류가 하나라도 있으면 쓰지 않고
/// 준비된 문서는 `not-written:validation-failed`. 쓰기가 실패하면 그 문서는 `error:write:`, 뒤의 준비된 문서는
/// `not-written:write-failed` 다. 미리보기는 준비된 문서를 `updated` 로 적는다.
pub fn repin_verified_at(ctx: &DocCtx, sha: &str, owner: &str, dry_run: bool, pages: Option<&[String]>) -> Result<Vec<(PathBuf, RepinState)>, EngineError> {
    let targets = match verified_at_targets(ctx, pages)? {
        Ok(targets) => targets,
        Err((path, message)) => return Ok(vec![(path, RepinState::ErrorEnumeration(message))]),
    };
    let mut prepared = Vec::new();
    for path in targets {
        let state = prepare(&path, sha, owner)?;
        prepared.push((path, state));
    }
    let blocked = prepared.iter().any(|(_, state)| matches!(state, Prepared::Done(state) if state.is_error()));
    let settle = |state: Prepared, ready: RepinState| match state {
        Prepared::Ready(_) => ready,
        Prepared::Done(state) => state,
    };
    if blocked || dry_run {
        let ready = if blocked { RepinState::NotWrittenValidationFailed } else { RepinState::Updated };
        return Ok(prepared.into_iter().map(|(path, state)| (path, settle(state, ready.clone()))).collect());
    }
    let mut results = Vec::new();
    let mut failed = false;
    for (path, state) in prepared {
        let state = match state {
            Prepared::Ready(_) if failed => RepinState::NotWrittenWriteFailed,
            Prepared::Ready(text) => match rewrite_keep_mode(&path, text.as_bytes()) {
                Ok(()) => RepinState::Updated,
                Err(error) => {
                    failed = true;
                    RepinState::ErrorWrite(error.to_string())
                }
            },
            Prepared::Done(state) => state,
        };
        results.push((path, state));
    }
    Ok(results)
}

/// 상태 줄의 경로 표시 — 홈 뿌리 기준 `/` 경로(뿌리면 `.`), 밖이면 경로 그대로(Python `relative_to(root).as_posix()` 또는 `str`).
pub fn shown_path(root: &Path, path: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(relative) => {
            let parts: Vec<String> = relative.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect();
            if parts.is_empty() { ".".to_string() } else { parts.join("/") }
        }
        Err(_) => display(path),
    }
}

#[cfg(test)]
mod tests {
    //! Python `test_domain_freshness.py` 의 재핀 함수 시험(871~1529행 가운데 함수 몫)과 다른 동작 21.
    use super::*;
    use crate::freshness_lint::testkit::{ctx, Kit};
    use crate::git::scripted::ScriptedGit;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    fn kit() -> Kit {
        let kit = Kit::bare();
        kit.write(".project_manager/wiki/architecture.md", "---\ntitle: arch\nrepo: upstream\nverified_at: \"old\"\n---\n\n본문\n");
        kit.write(".project_manager/wiki/status.md", "---\ntitle: status\n---\n본문\n");
        kit.page("a.md", "title: a\ntype: concept\ncovers: [src/a/**]", "\n본문\n");
        kit.page("b.md", "title: b\ntype: concept\ncovers: [src/b/**]", "\n본문\n");
        kit.page("abstract.md", "title: abstract\ntype: concept", "\n본문\n");
        kit
    }

    fn run(kit: &Kit, dry_run: bool, pages: Option<&[String]>) -> Vec<(String, String)> {
        let git = ScriptedGit::new();
        let ctx = ctx(kit, &git);
        repin_verified_at(&ctx, SHA, "self", dry_run, pages).unwrap().into_iter().map(|(path, state)| (shown_path(kit.root(), &path), state.to_string())).collect()
    }

    fn read(kit: &Kit, rel: &str) -> String {
        std::fs::read_to_string(rel.split('/').fold(kit.root().to_path_buf(), |path, part| path.join(part))).unwrap()
    }

    fn pages(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    /// `test_repin_migration_replaces_owner_and_anchor_for_all_current_truth_docs` — 전체 대상의 두 줄 바꾸기·넣기.
    #[test]
    fn repin_migration_replaces_owner_and_anchor_for_all_current_truth_docs() {
        let kit = kit();
        let results = run(&kit, false, None);
        let shown: Vec<&str> = results.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(shown, [".project_manager/wiki/architecture.md", ".project_manager/wiki/status.md", ".project_manager/wiki/domain/a.md", ".project_manager/wiki/domain/b.md"]);
        assert!(results.iter().all(|(_, state)| state == "updated"));
        assert_eq!(read(&kit, ".project_manager/wiki/architecture.md"), format!("---\ntitle: arch\nrepo: self\nverified_at: \"{SHA}\"\n---\n\n본문\n"));
        assert_eq!(read(&kit, ".project_manager/wiki/status.md"), format!("---\ntitle: status\nrepo: self\nverified_at: \"{SHA}\"\n---\n본문\n"));
        assert!(run(&kit, false, None).iter().all(|(_, state)| state == "same"));
    }

    /// `test_repin_page_selector_changes_only_selected_document_bytes`.
    #[test]
    fn repin_page_selector_changes_only_selected_document_bytes() {
        let kit = kit();
        let before_b = read(&kit, ".project_manager/wiki/domain/b.md");
        let results = run(&kit, false, Some(&pages(&[".project_manager/wiki/domain/a.md", " .project_manager/wiki/domain/a.md "])));
        assert_eq!(results, [(".project_manager/wiki/domain/a.md".to_string(), "updated".to_string())]);
        assert!(read(&kit, ".project_manager/wiki/domain/a.md").contains(&format!("verified_at: \"{SHA}\"")));
        assert_eq!(read(&kit, ".project_manager/wiki/domain/b.md"), before_b);
    }

    /// `test_repin_page_selector_validates_entire_selected_set_before_writing` — 선택 집합의 한 문서가 깨지면 아무것도 쓰지 않는다.
    #[test]
    fn repin_page_selector_validates_entire_selected_set_before_writing() {
        let kit = kit();
        kit.write(".project_manager/wiki/status.md", "머리말 없음\n");
        let before = read(&kit, ".project_manager/wiki/domain/a.md");
        let results = run(&kit, false, Some(&pages(&[".project_manager/wiki/domain/a.md", ".project_manager/wiki/status.md"])));
        assert_eq!(results[0].1, "not-written:validation-failed");
        assert_eq!(results[1].1, "error:no-frontmatter");
        assert_eq!(read(&kit, ".project_manager/wiki/domain/a.md"), before);
    }

    /// `test_repin_page_selector_rejects_vacuous_inputs_without_changes`.
    #[test]
    fn repin_page_selector_rejects_vacuous_inputs_without_changes() {
        let kit = kit();
        assert_eq!(run(&kit, false, Some(&[])), [(".".to_string(), "error:enumeration:--page '': 선택 문서가 비어 있음".to_string())]);
        assert_eq!(run(&kit, false, Some(&pages(&["  "]))), [(".".to_string(), "error:enumeration:--page '': 빈 경로".to_string())]);
    }

    /// `test_repin_page_selector_rejects_noncanonical_targets_without_any_write` — 절대·`..`·없음·domain 밖·README·covers 없음.
    #[test]
    fn repin_page_selector_rejects_noncanonical_targets_without_any_write() {
        let kit = kit();
        kit.write(".project_manager/wiki/other.md", "---\ntitle: x\n---\n");
        kit.write(".project_manager/wiki/domain/README.md", "---\ntitle: r\ncovers: [x]\n---\n");
        let absolute = display(&kit.root().join("x.md"));
        let cases: Vec<(String, String)> = vec![
            ("../x.md".into(), "REPO 상대 경로만 허용".into()),
            ("없음.md".into(), "문서가 존재하지 않음".into()),
            (".project_manager/wiki/other.md".into(), "architecture.md/status.md/covers domain 문서가 아님".into()),
            (".project_manager/wiki/domain/README.md".into(), "canonical domain 문서가 아님".into()),
            (".project_manager/wiki/domain/abstract.md".into(), "covers 보유·비-draft domain 문서가 아님".into()),
        ];
        for (page, reason) in cases {
            let results = run(&kit, false, Some(&pages(&[&page])));
            assert_eq!(results, [(page.clone(), format!("error:enumeration:--page {}: {reason}", py_repr_str(&page)))]);
        }
        let results = run(&kit, false, Some(&pages(&[&absolute])));
        assert_eq!(results, [(".".to_string(), format!("error:enumeration:--page {}: REPO 상대 경로만 허용", py_repr_str(&absolute)))]);
    }

    /// `test_page_selector_reuses_domain_module_selection_contract` — 초안 페이지는 대상이 아니다.
    #[test]
    fn page_selector_reuses_domain_module_selection_contract() {
        let kit = kit();
        kit.page("d.draft.md", "title: d\ntype: concept\ncovers: [x/**]\nstatus: draft", "\n");
        let results = run(&kit, true, Some(&pages(&[".project_manager/wiki/domain/d.draft.md"])));
        assert!(results[0].1.ends_with("covers 보유·비-draft domain 문서가 아님"), "{results:?}");
    }

    /// `test_page_selector_rejects_domain_symlink_to_repo_internal_non_domain_document`.
    #[cfg(unix)]
    #[test]
    fn page_selector_rejects_domain_symlink_to_repo_internal_non_domain_document() {
        let kit = kit();
        let other = kit.write(".project_manager/wiki/other.md", "---\ncovers: [x]\n---\n");
        std::os::unix::fs::symlink(&other, kit.domain().join("link.md")).unwrap();
        let results = run(&kit, false, Some(&pages(&[".project_manager/wiki/domain/link.md"])));
        assert!(results[0].1.ends_with("architecture.md/status.md/covers domain 문서가 아님"), "{results:?}");
    }

    /// `test_page_selector_rejects_symlink_loop_as_controlled_selection_error` 바꿔 옮김 — 고리 링크는 엔진 오류(다른 동작 21), 쓰기 0.
    #[cfg(unix)]
    #[test]
    fn page_selector_symlink_loop_is_engine_error() {
        let kit = kit();
        std::os::unix::fs::symlink(kit.domain().join("loop2.md"), kit.domain().join("loop1.md")).unwrap();
        std::os::unix::fs::symlink(kit.domain().join("loop1.md"), kit.domain().join("loop2.md")).unwrap();
        let before = read(&kit, ".project_manager/wiki/domain/a.md");
        let git = ScriptedGit::new();
        let error = repin_verified_at(&ctx(&kit, &git), SHA, "self", false, Some(&pages(&[".project_manager/wiki/domain/a.md", ".project_manager/wiki/domain/loop1.md"]))).unwrap_err();
        assert_eq!(error.kind, "RuntimeError", "{error:?}");
        assert!(error.detail.starts_with("Symlink loop from "), "{}", error.detail);
        assert_eq!(read(&kit, ".project_manager/wiki/domain/a.md"), before);
    }

    /// `test_page_selector_resolves_normal_domain_path_and_deduplicates_symlink_alias`.
    #[cfg(unix)]
    #[test]
    fn page_selector_resolves_normal_domain_path_and_deduplicates_symlink_alias() {
        let kit = kit();
        std::os::unix::fs::symlink(kit.domain().join("a.md"), kit.domain().join("alias.md")).unwrap();
        let results = run(&kit, true, Some(&pages(&["./.project_manager/wiki/domain/a.md", ".project_manager/wiki/domain/alias.md"])));
        assert_eq!(results, [(".project_manager/wiki/domain/a.md".to_string(), "updated".to_string())]);
    }

    /// `test_page_selector_converts_non_mapping_frontmatter_to_controlled_selection_error`.
    #[test]
    fn page_selector_converts_non_mapping_frontmatter_to_controlled_selection_error() {
        let kit = kit();
        kit.write(".project_manager/wiki/domain/list.md", "---\n- a\n- b\n---\n");
        let results = run(&kit, false, Some(&pages(&[".project_manager/wiki/domain/list.md"])));
        assert_eq!(
            results[0].1,
            "error:enumeration:--page '.project_manager/wiki/domain/list.md': domain 문서 실소비 파싱 실패:'list' object has no attribute 'get'"
        );
    }

    /// `test_repin_only_replaces_or_inserts_column_zero_keys` — 들여쓴 같은 이름 키는 그대로, 열 0 키가 없으면 닫는 울타리 앞에 넣는다.
    #[test]
    fn repin_only_replaces_or_inserts_column_zero_keys() {
        let text = "---\ntitle: t\nnested:\n  repo: inner\n  verified_at: x\n---\n본문\n";
        assert_eq!(
            replace_freshness_pin(text, SHA, "self").unwrap(),
            format!("---\ntitle: t\nnested:\n  repo: inner\n  verified_at: x\nrepo: self\nverified_at: \"{SHA}\"\n---\n본문\n")
        );
        let crlf = "---\r\nrepo: upstream\r\ntitle: t\r\n---\r\n";
        assert_eq!(replace_freshness_pin(crlf, SHA, "self").unwrap(), format!("---\r\nrepo: self\r\ntitle: t\r\nverified_at: \"{SHA}\"\n---\r\n"));
        let no_newline = "---\ntitle: t---\n---";
        assert_eq!(replace_freshness_pin(no_newline, SHA, "self").unwrap(), format!("---\ntitle: t---\nrepo: self\nverified_at: \"{SHA}\"\n---"));
        assert_eq!(replace_freshness_pin("본문\n", SHA, "self"), None);
        assert_eq!(replace_freshness_pin("---\ntitle: t\n", SHA, "self"), None);
    }

    /// `test_repin_indented_fence_in_block_scalar_preserves_content` — 들여쓴 `---` 는 닫는 울타리가 아니다.
    #[test]
    fn repin_indented_fence_in_block_scalar_preserves_content() {
        let text = "---\nnote: |\n  ---\n  안\nrepo: self\n---\n";
        let replaced = replace_freshness_pin(text, SHA, "self").unwrap();
        assert_eq!(replaced, format!("---\nnote: |\n  ---\n  안\nrepo: self\nverified_at: \"{SHA}\"\n---\n"));
        assert_eq!(freshness_replacement_error(text, &replaced, SHA, "self").unwrap(), None);
    }

    /// `test_repin_quoted_freshness_keys_do_not_create_duplicates`.
    #[test]
    fn repin_quoted_freshness_keys_do_not_create_duplicates() {
        let text = "---\n\"repo\": upstream\n'verified_at' : old\n---\n";
        assert_eq!(replace_freshness_pin(text, SHA, "self").unwrap(), format!("---\nrepo: self\nverified_at: \"{SHA}\"\n---\n"));
        assert_eq!(replace_freshness_pin("---\n\"repo': x\n---\n", SHA, "self").unwrap(), format!("---\n\"repo': x\nrepo: self\nverified_at: \"{SHA}\"\n---\n"));
    }

    /// `test_repin_multiline_yaml_value_aborts_all_without_damage` — 여러 줄 값은 검사에서 걸려 모두 쓰지 않는다.
    #[test]
    fn repin_multiline_yaml_value_aborts_all_without_damage() {
        let kit = kit();
        kit.write(".project_manager/wiki/status.md", "---\nrepo: >\n  upstream\n  more\n---\n");
        let before = read(&kit, ".project_manager/wiki/architecture.md");
        let results = run(&kit, false, None);
        assert_eq!(results[0].1, "not-written:validation-failed");
        assert!(results[1].1.starts_with("error:yaml:"), "{results:?}");
        assert_eq!(read(&kit, ".project_manager/wiki/architecture.md"), before);
    }

    /// `test_repin_aborts_all_when_result_is_unreadable_by_consumer_parser` — 실제 소비 파서가 못 읽는 꼴(공백 붙은 울타리).
    #[test]
    fn repin_aborts_all_when_result_is_unreadable_by_consumer_parser() {
        let text = "---  \ntitle: t\n---\n";
        let replaced = replace_freshness_pin(text, SHA, "self").unwrap();
        assert_eq!(
            freshness_replacement_error(text, &replaced, SHA, "self").unwrap(),
            Some("변환 결과 실소비 파서 파싱 실패:missing frontmatter: <repin 변환 결과>".into())
        );
    }

    /// `test_repin_domain_parse_error_aborts_enumeration_and_changes_nothing` — 깨진 domain 페이지는 그 경로의 열거 오류 하나.
    #[test]
    fn repin_domain_parse_error_aborts_enumeration_and_changes_nothing() {
        let kit = kit();
        let broken = kit.write(".project_manager/wiki/domain/broken.md", "---\ntitle: [\n---\n");
        let before = read(&kit, ".project_manager/wiki/architecture.md");
        let results = run(&kit, false, None);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].0, ".project_manager/wiki/domain/broken.md");
        assert!(results[0].1.starts_with(&format!("error:enumeration:{}: ", display(&broken))), "{results:?}");
        assert_eq!(read(&kit, ".project_manager/wiki/architecture.md"), before);
    }

    /// `test_atomic_write_text_flush_failure_preserves_original_bytes_and_cleans_temp` 바꿔 옮김 — 임시 이름 자리에 폴더를 두면 교체가
    /// 실패하고 원래 바이트가 남는다.
    #[test]
    fn rewrite_failure_preserves_original_bytes() {
        let kit = kit();
        let target = kit.root().join(".project_manager").join("wiki").join("architecture.md");
        let blocker = target.with_file_name(format!(".architecture.md.{}.tmp", std::process::id()));
        std::fs::create_dir(&blocker).unwrap();
        std::fs::write(blocker.join("x"), "").unwrap();
        let before = std::fs::read_to_string(&target).unwrap();
        assert!(rewrite_keep_mode(&target, b"new").is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), before);
    }

    /// `test_repin_write_failure_reports_changed_prefix_and_stops` 바꿔 옮김 — 둘째 문서 쓰기가 실패하면 첫째는 바뀌고 뒤는 쓰지 않는다.
    #[test]
    fn repin_write_failure_reports_changed_prefix_and_stops() {
        let kit = kit();
        let status = kit.root().join(".project_manager").join("wiki").join("status.md");
        let blocker = status.with_file_name(format!(".status.md.{}.tmp", std::process::id()));
        std::fs::create_dir(&blocker).unwrap();
        std::fs::write(blocker.join("x"), "").unwrap();
        let before_status = read(&kit, ".project_manager/wiki/status.md");
        let before_a = read(&kit, ".project_manager/wiki/domain/a.md");
        let states: Vec<String> = run(&kit, false, None).into_iter().map(|(_, state)| state).collect();
        assert_eq!(states[0], "updated");
        assert!(states[1].starts_with("error:write:"), "{states:?}");
        assert_eq!(&states[2..], ["not-written:write-failed", "not-written:write-failed"]);
        assert_eq!(read(&kit, ".project_manager/wiki/status.md"), before_status);
        assert_eq!(read(&kit, ".project_manager/wiki/domain/a.md"), before_a);
    }

    /// 권한 유지(다른 동작 23) — 읽기 전용 아닌 0o640 문서가 교체 뒤에도 0o640.
    #[cfg(unix)]
    #[test]
    fn rewrite_keeps_mode() {
        use std::os::unix::fs::PermissionsExt;
        let kit = kit();
        let target = kit.root().join(".project_manager").join("wiki").join("architecture.md");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).unwrap();
        run(&kit, false, None);
        assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o640);
    }

    /// 미리보기는 쓰지 않고 준비된 문서를 `updated` 로 적는다.
    #[test]
    fn dry_run_marks_updated_without_writes() {
        let kit = kit();
        let before = read(&kit, ".project_manager/wiki/architecture.md");
        assert!(run(&kit, true, None).iter().all(|(_, state)| state == "updated"));
        assert_eq!(read(&kit, ".project_manager/wiki/architecture.md"), before);
    }
}
