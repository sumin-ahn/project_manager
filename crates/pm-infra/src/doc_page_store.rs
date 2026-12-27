//! domain 페이지 파일 읽기 (Python `infra/doc_page_store.py` 의 `parse_page`, `load_pages`, `_page_body`).
//!
//! 머리말은 `ticket_store::load_ticket` 으로 읽는다. 열거는 폴더 아래 모든 깊이의 `*.md` 이고(심볼릭 링크 폴더는 따라가지 않음),
//! 읽기·해석 실패는 그 경로를 담은 `DomainPageEnumerationError` 다. 폴더 순회의 OS 오류는 건너뛰지 않고 엔진 오류다
//! (Python 3.12 `rglob` 은 읽을 수 없는 하위 폴더를 조용히 뺀다, T-1111 다른 동작 11).

use crate::fnmatch::glob_names;
use crate::fs::{is_dir, read_text, FsError};
use crate::out::Out;
use crate::areas_store::registered_repo_names;
use crate::paths::{display, domain_dir, rel_to_repo};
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::freshness_lint::testkit::{write_file, Kit};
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
            "title: 이중 확인 리뷰\ntype: guide\ncovers:\n  - crates/pm-core/src/review.rs\n  - .claude/agents/code-reviewer.md\nderived: false\nupdated: 2026-06-19",
        );
        let page = parse_page(&path).unwrap();
        assert_eq!(page.path, path);
        assert_eq!((page.title.as_str(), page.page_type.as_str()), (Some("이중 확인 리뷰"), Some("guide")));
        assert_eq!(page.covers, ["crates/pm-core/src/review.rs", ".claude/agents/code-reviewer.md"]);
        assert!(!page.derived);
        assert_eq!(page.updated, Value::Date { year: 2026, month: 6, day: 19 });
    }

    /// 커밋 번호가 수처럼 생겨도 적은 글 그대로다.
    #[test]
    fn parse_page_keeps_the_written_commit() {
        let kit = Kit::bare();
        for (written, text) in [("123456789", "123456789"), ("012345678", "012345678"), ("0000000", "0000000"), ("1234e5678", "1234e5678"), ("12e45678", "12e45678"), ("1234_5678", "1234_5678"), ("\"012345670\"", "012345670")] {
            let path = page_file(&kit.domain(), "pin.md", &format!("title: 글\ntype: concept\nverified_at: {written}"));
            assert_eq!(parse_page(&path).unwrap().verified_at.as_deref(), Some(text), "{written}");
        }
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
}
