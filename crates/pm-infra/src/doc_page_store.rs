//! domain 페이지 파일 읽기 (Python `infra/doc_page_store.py` 의 `parse_page`, `load_pages`, `_page_body`).
//!
//! 머리말은 `ticket_store::load_ticket` 으로 읽는다. 열거는 폴더 아래 모든 깊이의 `*.md` 이고(심볼릭 링크 폴더는 따라가지 않음),
//! 읽기·해석 실패는 그 경로를 담은 `DomainPageEnumerationError` 다. 폴더 순회의 OS 오류는 건너뛰지 않고 엔진 오류다
//! (Python 3.12 `rglob` 은 읽을 수 없는 하위 폴더를 조용히 뺀다, T-1111 다른 동작 11).

use crate::fnmatch::glob_names;
use crate::fs::{is_absent, is_dir, read_text, FsError};
use crate::out::Out;
use crate::areas_store::registered_repo_names;
use crate::paths::{display, domain_dir, rel_to_repo, resolve_lenient};
use pm_core::doc_drafts::{draft_body, draft_frontmatter, slugify, DRAFT_SUFFIX, SOURCE_TODO_PLACEHOLDER};
use pm_core::home::Home;
use crate::ticket_store::{load_ticket, name_order, LoadError};
use pm_core::doc_pages::{page_slug, DRAFT_STATUS, NON_PAGE_FILES};
use pm_core::module_rules::{doc_problems, read_module_doc, DocProblem, ModuleDoc, MODULE_TYPE};
use pm_core::exit::EngineError;
use pm_core::platform::Os;
use pm_pycompat::pyfmt::{py_lstrip, py_str, py_strip};
use pm_pycompat::pyyaml::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// 열거 오류 이름(Python `DomainPageEnumerationError`).
pub const DOMAIN_PAGE_ENUMERATION_ERROR: &str = "DomainPageEnumerationError";
const PAGE_GLOB: &str = "*.md";
const FRONTMATTER_DELIMITER: &str = "---";
/// 평면 폴더의 개수 열쇠(`Path(".").as_posix()`).
const FLAT_KEY: &str = ".";
/// 페이지 `repo:` 키가 없을 때의 값.
pub const OWNER_SELF: &str = "self";

/// 페이지 `repo:` 값 — 글은 앞뒤 공백을 뗀 값, 그 밖의 값(null 포함)은 그대로. 키가 없으면 `Text("self")`.
#[derive(Debug, Clone, PartialEq)]
pub enum Owner {
    Text(String),
    Other(Value),
}

/// `parse_page` 의 결과.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub path: PathBuf,
    /// `fm.get("title") or ""` — 참이 아닌 값은 빈 글.
    pub title: Value,
    pub page_type: Value,
    pub covers: Vec<String>,
    pub derived: bool,
    /// 없으면 Null.
    pub updated: Value,
    pub status: Option<String>,
    pub verified_at: Option<String>,
    pub repo: Owner,
}

/// `<무엇>이 <기대>가 아니다 (<형>)` 꼴의 `형식 오류`.
pub fn shape_error(what: &str, value: &Value) -> EngineError {
    EngineError::new("형식 오류", format!("{what} ({})", value.type_name()))
}

/// 머리말 읽기 실패의 엔진 오류(Python 예외 이름과 글).
pub fn load_error(error: LoadError) -> EngineError {
    match error {
        LoadError::Read(error) => error.into(),
        LoadError::Parse(error) => EngineError::new(error.type_name(), error.to_string()),
    }
}

fn falsy_to_empty(value: Option<&Value>) -> Value {
    match value {
        Some(value) if value.truthy() => value.clone(),
        _ => Value::Str(String::new()),
    }
}

/// `parse_page(path)`. 읽기·해석 실패와 참인 비매핑 머리말(`AttributeError`)은 그대로 오류다.
pub fn parse_page(path: &Path) -> Result<Page, EngineError> {
    let (fm, _) = load_ticket(path).map_err(load_error)?;
    if !matches!(fm, Value::Map(_)) {
        return Err(shape_error("머리말이 매핑이 아니다", &fm));
    }
    let covers = match fm.get("covers") {
        Some(Value::Str(text)) => vec![text.clone()],
        Some(Value::Seq(items)) => items.iter().filter_map(|item| item.as_str().map(str::to_string)).collect(),
        _ => Vec::new(),
    };
    let status = fm.get("status").and_then(Value::as_str).map(str::to_string);
    let verified_at = match fm.get("verified_at") {
        None | Some(Value::Null) => None,
        Some(value) => Some(py_strip(&py_str(value)).to_string()).filter(|text| !text.is_empty()),
    };
    let repo = match fm.get("repo") {
        None => Owner::Text(OWNER_SELF.into()),
        Some(Value::Str(text)) => Owner::Text(py_strip(text).to_string()),
        Some(other) => Owner::Other(other.clone()),
    };
    Ok(Page {
        path: path.to_path_buf(),
        title: falsy_to_empty(fm.get("title")),
        page_type: falsy_to_empty(fm.get("type")),
        covers,
        derived: fm.get("derived").is_some_and(Value::truthy),
        updated: fm.get("updated").cloned().unwrap_or(Value::Null),
        status,
        verified_at,
        repo,
    })
}

/// 열거 오류 — 읽거나 해석하지 못한 페이지 경로와 글(`<경로>: <원인>`, Python `DomainPageEnumerationError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumerationError {
    pub path: PathBuf,
    pub message: String,
}

impl From<EnumerationError> for EngineError {
    fn from(error: EnumerationError) -> Self {
        EngineError::new(DOMAIN_PAGE_ENUMERATION_ERROR, error.message)
    }
}

fn enumeration_error(path: &Path, cause: impl std::fmt::Display) -> EnumerationError {
    EnumerationError { path: path.to_path_buf(), message: format!("{}: {cause}", display(path)) }
}

/// 페이지 후보(폴더 기준 상대 마디들, 경로). 심볼릭 링크 폴더는 따라가지 않는다.
fn collect_candidates(directory: &Path, relative: &[String], out: &mut Vec<(Vec<String>, PathBuf)>) -> Result<(), EngineError> {
    for name in glob_names(directory, PAGE_GLOB)? {
        let mut parts = relative.to_vec();
        parts.push(name.clone());
        out.push((parts, directory.join(name)));
    }
    let entries = std::fs::read_dir(directory).map_err(|error| EngineError::from(FsError::io(error, directory)))?;
    for entry in entries {
        let entry = entry.map_err(|error| EngineError::from(FsError::io(error, directory)))?;
        let kind = entry.file_type().map_err(|error| EngineError::from(FsError::io(error, &entry.path())))?;
        if kind.is_dir() {
            // UTF-8 이 아닌 폴더 이름은 페이지 파일 이름과 같이 엔진 오류다(마디는 정렬과 요약 줄에 쓴다).
            let name = entry.file_name().into_string().map_err(|raw| {
                EngineError::new(
                    "UTF-8 오류",
                    format!("폴더 이름이 UTF-8 이 아닙니다: {}", display(&directory.join(raw.to_string_lossy().as_ref()))),
                )
            })?;
            let mut parts = relative.to_vec();
            parts.push(name);
            collect_candidates(&entry.path(), &parts, out)?;
        }
    }
    Ok(())
}

/// `load_pages(domain_dir)` — 폴더가 없으면 빈 목록. frontmatter 구분자로 시작하지 않는 `.md` 는 폴더별로 세어 끝에 한 줄을
/// 표준 오류에 쓰고, `status: draft` 페이지는 뺀다. 순서는 Python `sorted(Path)`(마디 단위, Windows 는 마디마다 소문자)다.
pub fn load_pages(domain_dir: &Path, out: &Out) -> Result<Vec<Page>, EngineError> {
    Ok(load_pages_checked(domain_dir, out)??)
}

/// `load_pages` 의 열거 오류를 안쪽 값으로 돌려주는 꼴(재핀이 그 경로를 상태 줄에 적는다). 폴더 순회의 OS 오류는 바깥 엔진 오류다.
pub fn load_pages_checked(domain_dir: &Path, out: &Out) -> Result<Result<Vec<Page>, EnumerationError>, EngineError> {
    if !is_dir(domain_dir)? {
        return Ok(Ok(Vec::new()));
    }
    let mut candidates = Vec::new();
    collect_candidates(domain_dir, &[], &mut candidates)?;
    candidates.sort_by_key(|(parts, _)| parts.iter().map(|part| name_order(Os::CURRENT, part)).collect::<Vec<_>>());
    let mut pages = Vec::new();
    let mut non_page_counts: BTreeMap<String, usize> = BTreeMap::new();
    for (parts, path) in candidates {
        let name = parts.last().expect("이름이 하나 이상");
        if NON_PAGE_FILES.contains(&name.as_str()) {
            continue;
        }
        let text = match read_text(&path) {
            Ok(text) => text,
            Err(error) => return Ok(Err(enumeration_error(&path, error))),
        };
        if !py_lstrip(&text).starts_with(FRONTMATTER_DELIMITER) {
            let key = if parts.len() == 1 { FLAT_KEY.to_string() } else { parts[..parts.len() - 1].join("/") };
            *non_page_counts.entry(key).or_insert(0) += 1;
            continue;
        }
        let page = match parse_page(&path) {
            Ok(page) => page,
            Err(error) => return Ok(Err(enumeration_error(&path, error.detail))),
        };
        if page.status.as_deref() == Some(DRAFT_STATUS) {
            continue;
        }
        pages.push(page);
    }
    if !non_page_counts.is_empty() {
        let total: usize = non_page_counts.values().sum();
        let breakdown = non_page_counts.iter().map(|(key, count)| format!("{key}: {count}")).collect::<Vec<_>>().join(", ");
        out.err_line(&format!("domain: frontmatter 없는 파일 {total}개 skip ({breakdown})"));
    }
    Ok(Ok(pages))
}

/// 이 홈의 모듈 문서들.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModuleDocs {
    /// 읽은 문서. 경로 차례다.
    pub docs: Vec<ModuleDoc>,
    /// 칸의 꼴이 어긋나 읽지 못한 문서의 문제.
    pub unread: Vec<DocProblem>,
    /// 문서끼리의 문제.
    pub problems: Vec<DocProblem>,
}

impl ModuleDocs {
    /// 그 저장소의 일을 맡기지 못하게 하는 문제 전부.
    pub fn problems_of<'d>(&'d self, repo: &'d str) -> impl Iterator<Item = &'d DocProblem> {
        self.unread.iter().chain(&self.problems).filter(move |problem| problem.concerns(repo))
    }

    /// 그 이름의 모듈 문서.
    pub fn named(&self, repo: &str, name: &str) -> Option<&ModuleDoc> {
        self.docs.iter().find(|doc| doc.repo == repo && doc.name == name)
    }

    /// 그 저장소의 QA 문서.
    pub fn qa(&self, repo: &str) -> Option<&ModuleDoc> {
        self.docs.iter().find(|doc| doc.repo == repo && doc.qa)
    }
}

/// `type: module` 문서를 모두 읽는다. 머리말을 읽을 수 없는 페이지가 하나라도 있으면 그 경로를 담은 오류다.
pub fn module_docs(home: &Home) -> Result<ModuleDocs, EngineError> {
    let (quiet, _) = Out::capture();
    let mut found = ModuleDocs::default();
    for page in load_pages(&domain_dir(home), &quiet)?.iter().filter(|page| page.page_type.as_str() == Some(MODULE_TYPE)) {
        let (front, _) = load_ticket(&page.path).map_err(load_error)?;
        match read_module_doc(&page_slug(&page.path), &page_shown(home, page), &front) {
            Ok(doc) => found.docs.push(doc),
            Err(problems) => found.unread.extend(problems),
        }
    }
    found.problems = doc_problems(&found.docs, &registered_repo_names(home)?);
    Ok(found)
}

/// 페이지의 PM 홈 기준 상대 경로(`/` 구분).
pub fn page_shown(home: &Home, page: &Page) -> String {
    rel_to_repo(home, &page.path).replace('\\', "/")
}

/// `_page_body(page)` — 머리말 뒤 본문. 읽기·해석 실패는 오류다.
pub fn page_body(page: &Page) -> Result<String, EngineError> {
    load_ticket(&page.path).map(|(_, body)| body).map_err(load_error)
}

// ── capture-draft (조사 글 → domain 초안 파일) ──

/// 초안이 인용하는 안내 블록이 있는 스캐폴드 파일 이름.
pub const DOMAIN_TEMPLATE_FILE: &str = "_template.md";
/// 제목에서 slug 를 얻지 못했을 때의 slug.
const DEFAULT_SLUG: &str = "draft";
/// 안내 블록을 찾는 표지 글.
pub const CURRENT_TRUTH_GUIDE_MARKER: &str = "현재-진실 vs 히스토리";
/// 출처 인자의 표준 입력 표기와 "없음" 표기.
const SOURCE_STDIN: &str = "-";
const SOURCE_NONE: &str = "(none)";
const COMMENT_OPEN: &str = "<!--";
const COMMENT_CLOSE: &str = "-->";

/// `pm domain capture-draft` 의 입력(slug 검사를 지난 값).
#[derive(Debug, Clone, Default)]
pub struct DraftInput {
    pub title: String,
    pub ptype: String,
    pub covers: Vec<String>,
    pub slug: Option<String>,
    pub source: Option<String>,
}

/// 출처 경로 — 현재 폴더 기준. 오류 글의 경로는 인자 그대로(Python `Path(source)` 의 `str(exc)`).
fn source_io_error(error: std::io::Error, source: &str) -> FsError {
    FsError::Io { error, path: Some(source.to_string()), path2: None }
}

/// `_read_source(source)` — `-` 는 표준 입력(UTF-8, CRLF·CR 은 LF), 파일 경로는 범용 개행 읽기, None·`(none)` 은 빈 글.
pub fn read_source(source: Option<&str>, cwd: &Path, stdin: &mut dyn std::io::Read) -> Result<String, FsError> {
    let Some(source) = source.filter(|source| *source != SOURCE_NONE) else { return Ok(String::new()) };
    if source == SOURCE_STDIN {
        let mut bytes = Vec::new();
        stdin.read_to_end(&mut bytes).map_err(|error| FsError::Io { error, path: None, path2: None })?;
        let text = match std::str::from_utf8(&bytes) {
            Ok(text) => text,
            Err(error) => return Err(FsError::Decode(crate::fs::utf8_error_message(&bytes, &error))),
        };
        return Ok(text.replace("\r\n", "\n").replace('\r', "\n"));
    }
    match read_text(&cwd.join(source)) {
        Err(FsError::Io { error, .. }) => Err(source_io_error(error, source)),
        other => other,
    }
}

/// `_normalize_source_label(home, source)` — 표준 입력·없음·홈 밖은 자리 표시, 홈 안 파일은 홈 기준 `/` 경로. 경로 풀기 실패는
/// 엔진 오류다(Python 은 자리 표시, R5-02 다른 동작 19).
pub fn normalize_source_label(home: &Home, cwd: &Path, source: Option<&str>) -> Result<String, EngineError> {
    let Some(source) = source.filter(|source| *source != SOURCE_NONE && *source != SOURCE_STDIN) else {
        return Ok(SOURCE_TODO_PLACEHOLDER.to_string());
    };
    let resolved = resolve_lenient(&cwd.join(source))?;
    let Ok(relative) = resolved.strip_prefix(&home.root) else { return Ok(SOURCE_TODO_PLACEHOLDER.to_string()) };
    let parts: Vec<String> = relative.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect();
    Ok(if parts.is_empty() { ".".to_string() } else { parts.join("/") })
}

/// `current_truth_guide_block(domain_dir)` — `_template.md` 의 표지 글을 품은 주석 블록. 파일이 없거나 표지·주석 꼴이 없으면 빈
/// 글이고, 그 밖의 읽기 실패(UTF-8 아님 포함)는 엔진 오류다(Python 은 빈 글, R5-02 다른 동작 19).
pub fn current_truth_guide_block(domain_dir: &Path) -> Result<String, EngineError> {
    let text = match read_text(&domain_dir.join(DOMAIN_TEMPLATE_FILE)) {
        Ok(text) => text,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(String::new()),
        Err(error) => return Err(error.into()),
    };
    let Some(marker) = text.find(CURRENT_TRUTH_GUIDE_MARKER) else { return Ok(String::new()) };
    let (Some(start), Some(end)) = (text[..marker].rfind(COMMENT_OPEN), text[marker..].find(COMMENT_CLOSE)) else {
        return Ok(String::new());
    };
    Ok(text[start..marker + end + COMMENT_CLOSE.len()].to_string())
}

/// `write_draft_page(...)` — `<domain_dir>/<slug>.draft.md` 를 새로 만들어 쓴 경로. 출처 읽기·폴더 만들기·파일 쓰기의 OS·UTF-8
/// 오류는 안쪽 Err(명령이 rc 1 로 보고), 있는 파일은 덮어쓰지 않는다(`File exists`). 출처 표기·안내 블록 실패는 엔진 오류다.
/// git 은 부르지 않는다.
pub fn write_draft_page(
    home: &Home,
    cwd: &Path,
    draft: &DraftInput,
    domain_dir: &Path,
    today: &str,
    stdin: &mut dyn std::io::Read,
) -> Result<Result<PathBuf, FsError>, EngineError> {
    let slug = match draft.slug.as_deref() {
        Some(slug) => slug.to_string(),
        None => Some(slugify(&draft.title)).filter(|slug| !slug.is_empty()).unwrap_or_else(|| DEFAULT_SLUG.to_string()),
    };
    let prose = match read_source(draft.source.as_deref(), cwd, stdin) {
        Ok(prose) => prose,
        Err(error) => return Ok(Err(error)),
    };
    let source_label = normalize_source_label(home, cwd, draft.source.as_deref())?;
    let guide = current_truth_guide_block(domain_dir)?;
    if let Err(error) = std::fs::create_dir_all(domain_dir) {
        return Ok(Err(FsError::Io { error, path: Some(display(domain_dir)), path2: None }));
    }
    let path = domain_dir.join(format!("{slug}{DRAFT_SUFFIX}"));
    let text = format!(
        "---\n{}---\n{}",
        draft_frontmatter(&draft.title, &draft.ptype, &draft.covers, &source_label, today),
        draft_body(&draft.title, &draft.covers, &prose, &guide)
    );
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .and_then(|mut file| std::io::Write::write_all(&mut file, text.as_bytes()));
    Ok(match written {
        Ok(()) => Ok(path),
        Err(error) => Err(FsError::Io { error, path: Some(display(&path)), path2: None }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::freshness_lint::testkit::{write_file, Kit};
    use crate::tempdir::TempDir;
    use pm_core::doc_drafts::DEFAULT_DRAFT_TYPE;
    use pm_pycompat::pyyaml::Value;

    fn page_file(dir: &Path, name: &str, frontmatter: &str) -> PathBuf {
        write_file(&dir.join(name), &format!("---\n{frontmatter}\n---\n\n본문\n"))
    }

    fn titles(pages: &[Page]) -> Vec<String> {
        pages.iter().map(|page| page.title.as_str().unwrap().to_string()).collect()
    }

    fn load(kit: &Kit) -> Result<Vec<Page>, EngineError> {
        load_pages(&kit.domain(), &kit.out)
    }

    // ── test_domain.py: parse_page ──

    #[test]
    fn parse_page_full() {
        let kit = Kit::bare();
        let path = page_file(
            &kit.domain(),
            "review.md",
            "title: 이중 확인 리뷰\ntype: guide\ncovers:\n  - .project_manager/tools/additional_reviewer.py\n  - .claude/agents/code-reviewer.md\nderived: false\nupdated: 2026-06-19",
        );
        let page = parse_page(&path).unwrap();
        assert_eq!(page.path, path);
        assert_eq!((page.title.as_str(), page.page_type.as_str()), (Some("이중 확인 리뷰"), Some("guide")));
        assert_eq!(page.covers, [".project_manager/tools/additional_reviewer.py", ".claude/agents/code-reviewer.md"]);
        assert!(!page.derived);
        assert_eq!(page.updated, Value::Date { year: 2026, month: 6, day: 19 });
    }

    #[test]
    fn parse_page_derived_true() {
        let kit = Kit::bare();
        assert!(parse_page(&page_file(&kit.domain(), "gen.md", "title: 자동생성\ntype: concept\nderived: true")).unwrap().derived);
    }

    #[test]
    fn parse_page_missing_covers_defaults_empty() {
        let kit = Kit::bare();
        let page = parse_page(&page_file(&kit.domain(), "concept.md", "title: 코드-무관\ntype: concept")).unwrap();
        assert!(page.covers.is_empty() && !page.derived);
    }

    #[test]
    fn scalar_covers_treated_as_single_glob_not_char_split() {
        let kit = Kit::bare();
        assert_eq!(parse_page(&page_file(&kit.domain(), "scalar.md", "title: scalar\ntype: concept\ncovers: src/x/**")).unwrap().covers, ["src/x/**"]);
    }

    #[test]
    fn covers_non_string_list_elements_dropped() {
        let kit = Kit::bare();
        let path = page_file(&kit.domain(), "mixed.md", "title: mixed\ntype: concept\ncovers:\n  - src/ok/**\n  - 123\n  - null");
        assert_eq!(parse_page(&path).unwrap().covers, ["src/ok/**"]);
    }

    #[test]
    fn parse_page_status_field() {
        let kit = Kit::bare();
        let drafted = page_file(&kit.domain(), "d.md", "title: D\ntype: research\nstatus: draft");
        let official = page_file(&kit.domain(), "o.md", "title: O\ntype: concept");
        assert_eq!(parse_page(&drafted).unwrap().status.as_deref(), Some("draft"));
        assert_eq!(parse_page(&official).unwrap().status, None);
    }

    // ── test_domain.py: load_pages ──

    #[test]
    fn load_pages_excludes_readme_and_template() {
        let kit = Kit::bare();
        page_file(&kit.domain(), "README.md", "title: idx\ntype: index");
        page_file(&kit.domain(), "_template.md", "title: tpl\ntype: concept");
        page_file(&kit.domain(), "real.md", "title: 실페이지\ntype: guide");
        assert_eq!(titles(&load(&kit).unwrap()), ["실페이지"]);
    }

    fn enumeration_error_path(kit: &Kit, name: &str) -> EngineError {
        let error = load(kit).unwrap_err();
        assert_eq!(error.kind, "DomainPageEnumerationError", "{error:?}");
        assert!(error.detail.contains(&display(&kit.domain().join(name))), "{error:?}");
        error
    }

    #[test]
    fn load_pages_frontmatterless_silent_with_summary_line() {
        let kit = Kit::bare();
        let domain = kit.domain();
        write_file(&domain.join("note1.md"), "그냥 메모\n");
        write_file(&domain.join("note2.md"), "\n\n앞 공백 후 본문\n");
        write_file(&domain.join("empty.md"), "");
        write_file(&domain.join("area/sub.md"), "하위 메모\n");
        page_file(&domain, "ok.md", "title: 정상\ntype: concept");
        assert_eq!(titles(&load(&kit).unwrap()), ["정상"]);
        let stderr = kit.stderr();
        for name in ["note1.md", "note2.md", "empty.md", "sub.md"] {
            assert!(!stderr.contains(name));
        }
        let lines: Vec<&str> = stderr.lines().filter(|line| !line.trim().is_empty()).collect();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("frontmatter 없는 파일 4개 skip") && lines[0].contains(".: 3") && lines[0].contains("area: 1"), "{}", lines[0]);
    }

    #[test]
    fn load_pages_no_frontmatterless_prints_no_summary() {
        let kit = Kit::bare();
        page_file(&kit.domain(), "ok.md", "title: 정상\ntype: concept");
        load(&kit).unwrap();
        assert_eq!(kit.stderr().trim(), "");
    }

    #[test]
    fn load_pages_malformed_warns_individually_no_summary() {
        let kit = Kit::bare();
        write_file(&kit.domain().join("broken.md"), "---\ntitle: x\n닫힘 없음\n");
        page_file(&kit.domain(), "ok.md", "title: 정상\ntype: concept");
        enumeration_error_path(&kit, "broken.md");
        assert!(!kit.stderr().contains("frontmatter 없는 파일"));
    }

    /// UTF-8 아닌 파일은 경로를 담은 열거 오류다(원인 `UnicodeDecodeError`).
    #[test]
    fn load_pages_non_utf8_file_no_crash_warns_individually() {
        let kit = Kit::bare();
        std::fs::create_dir_all(kit.domain()).unwrap();
        // cp949 "한글" 두 글자.
        std::fs::write(kit.domain().join("cp949.md"), [0xc7, 0xd1, 0xb1, 0xdb]).unwrap();
        page_file(&kit.domain(), "ok.md", "title: 정상\ntype: concept");
        let error = enumeration_error_path(&kit, "cp949.md");
        assert!(format!("{error:?}").contains("UTF-8 오류") || error.detail.contains("decode"), "{error:?}");
        assert!(!kit.stderr().contains("frontmatter 없는 파일"));
    }

    #[test]
    fn load_pages_missing_dir_returns_empty() {
        let kit = Kit::bare();
        assert!(load_pages(&kit.root().join("does-not-exist"), &kit.out).unwrap().is_empty());
    }

    #[test]
    fn load_pages_empty_dir_returns_empty() {
        let kit = Kit::bare();
        std::fs::create_dir_all(kit.domain()).unwrap();
        assert!(load(&kit).unwrap().is_empty());
    }

    #[test]
    fn load_pages_recurses_subfolders() {
        let kit = Kit::bare();
        page_file(&kit.domain(), "top.md", "title: 최상위\ntype: concept");
        page_file(&kit.domain().join("area"), "nested.md", "title: 하위\ntype: guide");
        page_file(&kit.domain().join("area/deep"), "deeper.md", "title: 더깊이\ntype: concept");
        let mut found = titles(&load(&kit).unwrap());
        found.sort();
        assert_eq!(found, ["더깊이", "최상위", "하위"]);
    }

    #[test]
    fn load_pages_excludes_readme_template_in_subfolders() {
        let kit = Kit::bare();
        let area = kit.domain().join("area");
        page_file(&area, "README.md", "title: idx\ntype: index");
        page_file(&area, "_template.md", "title: tpl\ntype: concept");
        page_file(&area, "real.md", "title: 실하위\ntype: guide");
        assert_eq!(titles(&load(&kit).unwrap()), ["실하위"]);
    }

    #[test]
    fn load_pages_excludes_draft_status_marker_not_suffix() {
        let kit = Kit::bare();
        page_file(&kit.domain(), "plain-named.md", "title: 초안A\ntype: research\nstatus: draft");
        page_file(&kit.domain(), "suffixed.draft.md", "title: 정식B\ntype: concept");
        assert_eq!(titles(&load(&kit).unwrap()), ["정식B"]);
    }

    /// Rust 판 몫: 순서는 Python `sorted(Path)` 의 마디 단위다(`a-c.md` 와 `a/b.md`).
    #[test]
    fn load_pages_orders_by_path_parts() {
        let kit = Kit::bare();
        page_file(&kit.domain(), "a-c.md", "title: 붙임표\ntype: concept");
        page_file(&kit.domain().join("a"), "b.md", "title: 하위\ntype: concept");
        assert_eq!(titles(&load(&kit).unwrap()), ["하위", "붙임표"]);
    }

    /// 읽을 수 없는 하위 폴더는 건너뛰지 않고 엔진 오류다(Python `rglob` 은 조용히 건너뜀, 다른 동작 13). root 로 돌면 권한이
    /// 막지 않아 이 시험은 실패로 드러난다(조용히 지나가지 않는다).
    #[cfg(unix)]
    #[test]
    fn unreadable_subfolder_is_an_engine_error() {
        use std::os::unix::fs::PermissionsExt;
        let kit = Kit::bare();
        page_file(&kit.domain(), "ok.md", "title: 정상\ntype: concept");
        let locked = kit.domain().join("locked");
        page_file(&locked, "hidden.md", "title: 숨김\ntype: concept");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = load(&kit);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        let error = result.unwrap_err();
        assert!(error.kind == "OS 오류" || error.detail.contains("locked"), "{error:?}");
    }

    /// 심볼릭 링크 폴더는 따라가지 않는다(Python `rglob` 과 같음). 링크 파일 `.md` 는 페이지 후보다.
    #[cfg(unix)]
    #[test]
    fn symlinked_folders_are_not_followed() {
        let kit = Kit::bare();
        page_file(&kit.domain(), "ok.md", "title: 정상\ntype: concept");
        let outside = kit.dir.path().join("outside");
        page_file(&outside, "far.md", "title: 바깥\ntype: concept");
        std::os::unix::fs::symlink(&outside, kit.domain().join("linked")).unwrap();
        assert_eq!(titles(&load(&kit).unwrap()), ["정상"]);
    }

    /// UTF-8 이 아닌 하위 폴더 이름은 손실 변환해 계속하지 않고 엔진 오류다(UTF-8 이 아닌 페이지 파일 이름과 같다, PM 추가 지시).
    #[cfg(unix)]
    #[test]
    fn non_utf8_subfolder_name_is_an_engine_error() {
        use std::os::unix::ffi::OsStrExt;
        let kit = Kit::bare();
        page_file(&kit.domain(), "ok.md", "title: 정상\ntype: concept");
        let folder = kit.domain().join(std::ffi::OsStr::from_bytes(b"area\xff"));
        page_file(&folder, "inner.md", "title: 안\ntype: concept");
        let error = load(&kit).unwrap_err();
        assert_eq!(error.kind, "UTF-8 오류", "{error:?}");
        assert!(error.detail.contains("폴더 이름이 UTF-8 이 아닙니다"), "{error:?}");
    }

    // ── capture-draft 초안 쓰기(Python `test_domain.py` 2814~3224, `test_template_scaffold_parity.py` 201) ──

    const TODAY: &str = "2026-06-27";

    fn draft(title: &str) -> DraftInput {
        DraftInput { title: title.into(), ptype: DEFAULT_DRAFT_TYPE.into(), ..DraftInput::default() }
    }

    /// 표준 입력을 쓰지 않는 갈래의 초안 쓰기(성공만).
    fn write(kit: &Kit, input: &DraftInput, domain: &Path) -> (PathBuf, String) {
        let path = write_draft_page(&kit.home, kit.root(), input, domain, TODAY, &mut std::io::empty()).unwrap().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        (path, text)
    }

    /// `test_capture_draft_writes_scaffold_with_draft_status`.
    #[test]
    fn capture_draft_writes_scaffold_with_draft_status() {
        let kit = Kit::bare();
        let input = DraftInput { covers: vec!["src/analysis/**".into()], ..draft("Factor Beta Pipeline") };
        let (path, text) = write(&kit, &input, &kit.domain());
        assert_eq!(path, kit.domain().join("factor-beta-pipeline.draft.md"));
        for expected in ["title: \"Factor Beta Pipeline\"", "status: draft", "repo: self", "derived: false", "updated: 2026-06-27", "covers: [src/analysis/**]", "source: \"<!-- TODO PM: 출처 -->\"", "# Factor Beta Pipeline", "## 조사 결과"] {
            assert!(text.contains(expected), "{expected}: {text}");
        }
    }

    fn scaffold_with_guide(domain: &Path) -> String {
        let guide = format!(
            "<!-- {CURRENT_TRUTH_GUIDE_MARKER} (무엇이 이 페이지에 남나)\n  판정: \"지금 X다\"로 쓸 수 있으면 페이지, \"언제 X로 바뀌었다\"로만 쓸 수 있으면 log. -->"
        );
        write_file(&domain.join(DOMAIN_TEMPLATE_FILE), &format!("---\ntitle: tpl\ntype: concept\n---\n\n{guide}\n\n# <제목>\n"));
        guide
    }

    /// `test_capture_draft_carries_current_truth_guide_from_scaffold` — 안내는 머리말 뒤·제목 앞.
    #[test]
    fn capture_draft_carries_current_truth_guide_from_scaffold() {
        let kit = Kit::bare();
        let guide = scaffold_with_guide(&kit.domain());
        let (_, text) = write(&kit, &DraftInput { covers: vec!["src/**".into()], ..draft("샘플 개념") }, &kit.domain());
        let at = text.find(&guide).expect("안내가 실렸다");
        assert!(text.starts_with("---") && at > text.find("status: draft").unwrap() && at < text.find("# 샘플 개념").unwrap());
    }

    /// `test_capture_draft_without_scaffold_omits_guide`.
    #[test]
    fn capture_draft_without_scaffold_omits_guide() {
        let kit = Kit::bare();
        let (_, text) = write(&kit, &draft("샘플 개념"), &kit.domain());
        assert!(!text.contains(CURRENT_TRUTH_GUIDE_MARKER) && text.starts_with("---") && text.contains("# 샘플 개념"));
    }

    /// 다른 동작 19 — `_template.md` 가 UTF-8 이 아니거나 폴더면 엔진 오류(빈 안내로 바꾸지 않는다). 표지·주석 꼴이 없으면 빈 글.
    #[test]
    fn unreadable_template_is_engine_error() {
        let kit = Kit::bare();
        let domain = kit.domain();
        std::fs::create_dir_all(&domain).unwrap();
        std::fs::write(domain.join(DOMAIN_TEMPLATE_FILE), b"\xff").unwrap();
        assert_eq!(current_truth_guide_block(&domain).unwrap_err().kind, "UTF-8 오류");
        std::fs::remove_file(domain.join(DOMAIN_TEMPLATE_FILE)).unwrap();
        std::fs::create_dir_all(domain.join(DOMAIN_TEMPLATE_FILE)).unwrap();
        assert!(current_truth_guide_block(&domain).is_err());
        let other = kit.root().join("other");
        write_file(&other.join(DOMAIN_TEMPLATE_FILE), &format!("{CURRENT_TRUTH_GUIDE_MARKER} 주석 밖\n"));
        assert_eq!(current_truth_guide_block(&other).unwrap(), "");
        assert!(!kit.domain().join("draft.draft.md").exists());
    }

    /// `test_capture_draft_source_file_prose_verbatim` — 홈 밖 출처는 자리 표시.
    #[test]
    fn capture_draft_source_file_prose_verbatim() {
        let kit = Kit::bare();
        let outside = TempDir::new();
        let prose = "factor beta 는 X 로 추정.\n  - 근거 1\n  - 근거 2 (미해결: Y)\n";
        let src = write_file(&outside.path().join("research.txt"), prose);
        let input = DraftInput { slug: Some("beta".into()), source: Some(display(&src)), ..draft("베타") };
        let (_, text) = write(&kit, &input, &kit.domain());
        assert!(text.contains(prose.trim_end()) && !text.contains(&display(&src)));
        assert!(text.contains("source: \"<!-- TODO PM: 출처 -->\""));
    }

    /// 출처는 현재 폴더 기준 상대 경로도 받고, 홈 안이면 홈 기준 `/` 경로(`test_capture_draft_source_inside_repo_is_relative`).
    #[test]
    fn capture_draft_source_inside_repo_is_relative() {
        let kit = Kit::bare();
        write_file(&kit.root().join("scratchpad").join("research-note.md"), "repo 내 prose.\r\n둘째 줄\r\n");
        let input = DraftInput { slug: Some("inside".into()), source: Some(["scratchpad", "research-note.md"].iter().collect::<PathBuf>().display().to_string()), ..draft("안") };
        let (_, text) = write(&kit, &input, &kit.domain());
        assert!(text.contains("source: \"scratchpad/research-note.md\""), "{text}");
        assert!(text.contains("repo 내 prose.\n둘째 줄\n") && !text.contains('\r'));
        assert!(!text.contains(&display(kit.root())));
    }

    /// `test_normalize_source_label_unit` — 없는 파일도 경로로 판정, 홈 자체는 `.`.
    #[test]
    fn normalize_source_label_unit() {
        let kit = Kit::bare();
        let root = kit.root();
        let outside = TempDir::new();
        for source in [None, Some("(none)"), Some("-")] {
            assert_eq!(normalize_source_label(&kit.home, root, source).unwrap(), SOURCE_TODO_PLACEHOLDER);
        }
        assert_eq!(normalize_source_label(&kit.home, root, Some(&display(&outside.path().join("bar.md")))).unwrap(), SOURCE_TODO_PLACEHOLDER);
        assert_eq!(normalize_source_label(&kit.home, root, Some(&display(&root.join("a").join("b.md")))).unwrap(), "a/b.md");
        assert_eq!(normalize_source_label(&kit.home, &root.join("a"), Some("b.md")).unwrap(), "a/b.md");
        assert_eq!(normalize_source_label(&kit.home, root, Some(&display(root))).unwrap(), ".");
    }

    /// 다른 동작 19 — 출처 경로 풀기의 고리 링크는 엔진 오류(자리 표시로 바꾸지 않는다), 쓰기 0.
    #[cfg(unix)]
    #[test]
    fn source_label_symlink_loop_is_engine_error() {
        let kit = Kit::bare();
        let root = kit.root();
        std::os::unix::fs::symlink(root.join("loop-b"), root.join("loop-a")).unwrap();
        std::os::unix::fs::symlink(root.join("loop-a"), root.join("loop-b")).unwrap();
        assert!(normalize_source_label(&kit.home, root, Some("loop-a")).is_err());
    }

    /// `test_capture_draft_no_covers_todo_placeholder`·`no_source_todo_placeholder`·`source_unspecified_is_placeholder`.
    #[test]
    fn capture_draft_placeholders_without_covers_and_source() {
        let kit = Kit::bare();
        let (_, text) = write(&kit, &DraftInput { slug: Some("undef".into()), ..draft("미정") }, &kit.domain());
        for expected in ["covers: []", "TODO PM: covers 글롭", "TODO PM: 조사 prose", "source: \"<!-- TODO PM: 출처 -->\""] {
            assert!(text.contains(expected), "{expected}");
        }
        assert!(!text.contains("\"(none)\""));
    }

    /// `test_capture_draft_default_type_research`.
    #[test]
    fn capture_draft_default_type_research() {
        let kit = Kit::bare();
        assert!(write(&kit, &DraftInput { slug: Some("t".into()), ..draft("기본타입") }, &kit.domain()).1.contains("type: research"));
        let concept = DraftInput { slug: Some("c".into()), ptype: "concept".into(), ..draft("개념") };
        assert!(write(&kit, &concept, &kit.domain()).1.contains("type: concept"));
    }

    /// `test_capture_draft_slug_from_title_when_unspecified`·`non_ascii_title_falls_back_to_draft_slug`.
    #[test]
    fn capture_draft_slug_from_title_or_draft() {
        let kit = Kit::bare();
        assert_eq!(write(&kit, &draft("Hello World v2"), &kit.domain()).0.file_name().unwrap(), "hello-world-v2.draft.md");
        assert_eq!(write(&kit, &draft("순한글제목"), &kit.domain()).0.file_name().unwrap(), "draft.draft.md");
    }

    /// `test_capture_draft_no_auto_commit_git_status_unchanged` — 파일만 쓰고 색인·커밋은 그대로.
    #[test]
    fn capture_draft_no_auto_commit_git_status_unchanged() {
        let kit = Kit::bare();
        let repo = kit.root().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        kit.init(&repo);
        write(&kit, &DraftInput { slug: Some("d".into()), ..draft("드래프트") }, &repo.join("domain"));
        assert_eq!(kit.sh(&repo, &["diff", "--cached", "--name-only"]).trim(), "");
        assert!(kit.sh(&repo, &["status", "--porcelain", "-uall"]).contains("?? domain/d.draft.md"));
        assert_ne!(kit.run(&repo, &["rev-parse", "HEAD"], &[]).code, 0);
    }

    /// `test_capture_draft_excluded_from_load_pages_index`·`test_promote_simulation_status_removal_includes_page`.
    #[test]
    fn draft_excluded_until_status_removed() {
        let kit = Kit::bare();
        let domain = kit.domain();
        let (path, text) = write(&kit, &DraftInput { slug: Some("promote-me".into()), covers: vec!["src/y/**".into()], ..draft("승격대상") }, &domain);
        assert!(load_pages(&domain, &kit.out).unwrap().is_empty());
        page_file(&domain, "official.md", "title: 정식\ntype: concept\ncovers:\n  - src/x/**");
        assert_eq!(titles(&load_pages(&domain, &kit.out).unwrap()), ["정식"]);
        std::fs::write(&path, text.replace("status: draft\n", "")).unwrap();
        assert_eq!(titles(&load_pages(&domain, &kit.out).unwrap()), ["정식", "승격대상"]);
    }

    /// 다른 동작 17 — 있는 초안은 덮어쓰지 않는다(`File exists`, 원래 바이트). 출처 읽기 실패도 안쪽 Err 이고 쓰기 0.
    #[test]
    fn existing_draft_and_missing_source_are_reported_not_written() {
        let kit = Kit::bare();
        let domain = kit.domain();
        let existing = write_file(&domain.join("dup.draft.md"), "기존 초안\n");
        let input = DraftInput { slug: Some("dup".into()), ..draft("Dup") };
        let error = write_draft_page(&kit.home, kit.root(), &input, &domain, TODAY, &mut std::io::empty()).unwrap().unwrap_err();
        let exists = std::fs::OpenOptions::new().write(true).create_new(true).open(&existing).unwrap_err();
        assert_eq!(error.to_string(), FsError::io(exists, &existing).to_string());
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "기존 초안\n");
        let input = DraftInput { slug: Some("x".into()), source: Some("nosuch.md".into()), ..draft("X") };
        let error = write_draft_page(&kit.home, kit.root(), &input, &domain, TODAY, &mut std::io::empty()).unwrap().unwrap_err();
        assert!(error.to_string().ends_with(": 'nosuch.md'"), "{error}");
        assert!(!domain.join("x.draft.md").exists());
    }

    /// 표준 입력 — UTF-8 엄격(틀리면 Python `UnicodeDecodeError` 글), CRLF·CR 은 LF(다른 동작 20).
    #[test]
    fn read_source_stdin_is_strict_utf8_with_lf() {
        let kit = Kit::bare();
        let mut input: &[u8] = "줄1\r\n줄2\r줄3\n".as_bytes();
        assert_eq!(read_source(Some("-"), kit.root(), &mut input).unwrap(), "줄1\n줄2\n줄3\n");
        let mut bad: &[u8] = b"ok\xff";
        assert_eq!(read_source(Some("-"), kit.root(), &mut bad).unwrap_err().to_string(), "'utf-8' codec can't decode byte 0xff in position 2: invalid start byte");
        assert_eq!(read_source(None, kit.root(), &mut std::io::empty()).unwrap(), "");
        assert_eq!(read_source(Some("(none)"), kit.root(), &mut std::io::empty()).unwrap(), "");
    }

    /// `test_domain_template_anchors_capture_draft_derivation` — 출하 `_template.md`(뿌리 원본, 출하 판 셋도 이 글이다)에서 안내 블록을 뽑는다.
    #[test]
    fn domain_template_anchors_capture_draft_derivation() {
        let domain = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join(".project_manager").join("wiki").join("domain");
        let text = std::fs::read_to_string(domain.join(DOMAIN_TEMPLATE_FILE)).unwrap();
        assert!(text.contains(CURRENT_TRUTH_GUIDE_MARKER));
        assert!(!current_truth_guide_block(&domain).unwrap().is_empty());
    }
}
