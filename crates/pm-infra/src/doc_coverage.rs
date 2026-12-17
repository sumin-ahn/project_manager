//! 출하 엔진 도구의 domain coverage (Python `app/doc_coverage.py` 의 입출력 부분): 분모(engine.manifest 가 출하하는
//! `tools/*.py`), covers 미포함 도구와 면제, README 주장 대조.
//!
//! README 읽기의 없음 밖 실패와 UTF-8 아님, 폴더 목록·경로 풀기의 OS 오류, manifest 읽기 OS 오류, 출하 목록의 git 실패는
//! 엔진 오류다(Python 은 coverage 를 조용히 끄거나 finding 으로 바꾼다, T-1111 실패 자리 20~23).

use crate::doc_affected::uncovered_paths;
use crate::doc_page_store::Page;
use crate::freshness_lint::DocCtx;
use crate::fs::{is_dir, is_file, read_text, FsError};
use crate::manifest_store::{listed_by_git, strict_exists, manifest_entry_shipping_inventory, read_manifest, ShippingError, ShippingListing};
use crate::paths::{display, resolve_lenient};
use pm_core::doc_coverage_rules::{
    claim_intent_count, claim_values, numeric_coverage_prose, COVERAGE_COMMAND,
    COVERAGE_COMMAND_ALTERNATES,
};
use pm_core::doc_pages::{markdown_without_fenced_code, NON_PAGE_FILES};
use pm_core::exit::EngineError;
use pm_core::manifest_rules::source_root_rel;
use pm_core::platform::Os;
use pm_pycompat::pyfmt::py_strip;
use std::path::{Path, PathBuf};

/// coverage finding 종류와 라벨.
pub const COVERAGE_KIND: &str = "coverage";
pub const README_LABEL: &str = "README.md";
const DOMAIN_COVERAGE_LABEL: &str = "domain coverage";
const EXEMPTION_LABEL: &str = "면제 등재";
const README_NAME: &str = "README.md";
const TEMPLATE_NAME: &str = "_template.md";
const ENGINE_MANIFEST_NAME: &str = "engine.manifest";
/// 분모의 부모(`.project_manager/tools`).
const TOOLS_PARENT: [&str; 2] = [".project_manager", "tools"];
const PYTHON_SUFFIX: &str = ".py";
const NUMERIC_PROSE_DETAIL: &str = "수치형 coverage 산문 금지 — 도구·면제·gap 수는 집계 커맨드 결과를 가리킬 것";
/// 면제 등재(`DOMAIN_COVERAGE_EXEMPTIONS`) — 비어 있다.
pub const DOMAIN_COVERAGE_EXEMPTIONS: [(&str, &str); 0] = [];

/// coverage finding 하나 (종류, 라벨, 글).
pub type CoverageFinding = (String, String, String);

fn finding(label: &str, detail: impl Into<String>) -> CoverageFinding {
    (COVERAGE_KIND.to_string(), label.to_string(), detail.into())
}

/// `_numeric_coverage_prose_finding` 의 finding.
pub fn numeric_prose_finding() -> CoverageFinding {
    finding(README_LABEL, NUMERIC_PROSE_DETAIL)
}

/// 집계 결과의 상태.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverageStatus {
    Complete,
    Incomplete,
    Skipped,
    Error,
}

impl CoverageStatus {
    pub fn name(self) -> &'static str {
        match self {
            CoverageStatus::Complete => "complete",
            CoverageStatus::Incomplete => "incomplete",
            CoverageStatus::Skipped => "skipped",
            CoverageStatus::Error => "error",
        }
    }
}

/// `coverage_report` 의 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverageReport {
    pub status: CoverageStatus,
    pub reason: Option<String>,
    pub tools: Vec<String>,
    pub covered: Vec<String>,
    pub exemptions: Vec<(String, String)>,
    pub gaps: Vec<String>,
    pub exemption_errors: Vec<String>,
}

impl CoverageReport {
    fn failure(status: CoverageStatus, reason: String) -> CoverageReport {
        CoverageReport {
            status,
            reason: Some(reason),
            tools: Vec::new(),
            covered: Vec::new(),
            exemptions: Vec::new(),
            gaps: Vec::new(),
            exemption_errors: Vec::new(),
        }
    }
}

/// `_coverage_readme_text(domain_dir)` — 울타리 코드를 뺀 README 본문. 없으면 None, 그 밖의 읽기 실패는 엔진 오류.
pub fn coverage_readme_text(domain_dir: &Path) -> Result<Option<String>, EngineError> {
    let readme = domain_dir.join(README_NAME);
    match read_text(&readme) {
        Ok(text) => Ok(Some(markdown_without_fenced_code(&text))),
        Err(FsError::Io { error, .. }) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn claim_active(body: Option<&str>) -> bool {
    body.is_some_and(|body| claim_intent_count(body) > 0)
}

/// pathlib 의 순수 경로 비교 꼴 — 마디(빈 마디·`.` 제외)와 절대 여부. Windows 는 `\` 도 구분자이고 비교는 소문자다.
struct PurePath {
    absolute: bool,
    parts: Vec<String>,
}

impl PurePath {
    fn new(text: &str) -> PurePath {
        let separators: &[char] = if Os::CURRENT == Os::Windows { &['/', '\\'] } else { &['/'] };
        PurePath {
            absolute: Path::new(text).is_absolute(),
            parts: text.split(separators).filter(|part| !part.is_empty() && *part != ".").map(str::to_string).collect(),
        }
    }

    fn key(part: &str) -> String {
        if Os::CURRENT == Os::Windows { part.to_lowercase() } else { part.to_string() }
    }

    fn same(a: &[String], b: &[&str]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| PurePath::key(x) == PurePath::key(y))
    }

    /// `PurePath.suffix` — 마지막 `.` 이 처음도 끝도 아닐 때 그 뒤.
    fn suffix(&self) -> &str {
        let Some(name) = self.parts.last() else { return "" };
        match name.rfind('.') {
            Some(index) if index > 0 && index < name.len() - 1 => &name[index..],
            _ => "",
        }
    }

    fn parent_is(&self, parent: &[&str]) -> bool {
        !self.parts.is_empty() && PurePath::same(&self.parts[..self.parts.len() - 1], parent)
    }

    fn posix(&self) -> String {
        if self.parts.is_empty() { ".".into() } else { self.parts.join("/") }
    }
}

/// 파일 오류가 "없음"(`NotFound`)인가. Python 은 그 `str(FileNotFoundError)` 를 finding 글로 쓴다(Windows 는 공유 읽기
/// `CreateFileW` 의 `[WinError 2] …: '<경로>'`, 그 밖은 `[Errno 2] …: '<경로>'` 이고 `FsError` 의 표시가 같은 꼴이다).
fn error_is_not_found(error: &FsError) -> bool {
    matches!(error, FsError::Io { error, .. } if error.kind() == std::io::ErrorKind::NotFound)
}

/// `engine_tool_paths(manifest_path)` — engine.manifest 가 출하하는 `.project_manager/tools` 바로 아래 `.py` 들(manifest 차례).
/// 출하 목록은 볼 항목 전부를 한 번에 열거한다.
pub fn engine_tool_paths(ctx: &DocCtx, manifest_path: &Path) -> Result<Vec<String>, ShippingError> {
    let repo_root = manifest_path.parent().and_then(Path::parent).unwrap_or(Path::new("")).to_path_buf();
    // manifest 가 없음(NotFound)과 UTF-8 아님은 Python 과 같은 finding 이다. 그 밖의 OS 오류는 엔진 오류다(다른 동작 13).
    let manifest = match read_manifest(manifest_path) {
        Ok(manifest) => manifest,
        Err(error @ FsError::Decode(_)) => return Err(ShippingError::Finding(error.to_string())),
        Err(error @ FsError::Io { .. }) if error_is_not_found(&error) => return Err(ShippingError::Finding(error.to_string())),
        Err(error) => return Err(error.into()),
    };
    let mut candidates = Vec::new();
    for (index, entry) in manifest.iter().enumerate() {
        let rel = PurePath::new(&entry.path);
        if rel.absolute || rel.parts.iter().any(|part| part == "..") {
            continue;
        }
        // `rel == tools_parent or tools_parent.is_relative_to(rel)` — rel 의 마디가 tools 부모 마디의 앞부분이다.
        let tools_tree = rel.parts.len() <= TOOLS_PARENT.len() && PurePath::same(&rel.parts, &TOOLS_PARENT[..rel.parts.len()]);
        let direct_python = rel.parent_is(&TOOLS_PARENT) && rel.suffix() == PYTHON_SUFFIX;
        if tools_tree || direct_python {
            candidates.push(index);
        }
    }
    let mut subtrees = Vec::new();
    for index in &candidates {
        let source = source_root_rel(&manifest[*index]);
        if strict_exists(&repo_root.join(source))? && listed_by_git(&repo_root, source)? {
            subtrees.push(source.to_string());
        }
    }
    let listing = ShippingListing::enumerate(ctx.git.runner(), &repo_root, &subtrees)?;
    let mut paths: Vec<String> = Vec::new();
    let mut seen: Vec<Vec<String>> = Vec::new();
    for index in candidates {
        let shipping =
            manifest_entry_shipping_inventory(ctx.git.runner(), ctx.out, &repo_root, &manifest, index, &repo_root, &listing)?;
        if shipping.missing {
            if shipping.target_owned {
                continue;
            }
            return Err(ShippingError::Finding(format!(
                "non-@target-owned manifest source가 없어 출하 inventory를 해석할 수 없음: {}",
                manifest[index].path
            )));
        }
        for (shipped, _) in shipping.files {
            let rel = PurePath::new(&shipped);
            let key: Vec<String> = rel.parts.iter().map(|part| PurePath::key(part)).collect();
            if !rel.parent_is(&TOOLS_PARENT) || rel.suffix() != PYTHON_SUFFIX || seen.contains(&key) {
                continue;
            }
            seen.push(key);
            paths.push(rel.posix());
        }
    }
    Ok(paths)
}

/// `_coverage_skip_reason(domain_dir, pages)` — 페이지 0장 구성의 사유(페이지가 있으면 None).
fn coverage_skip_reason(domain_dir: &Path, pages: &[Page]) -> Result<Option<String>, EngineError> {
    if !is_dir(domain_dir)? {
        return Ok(Some(format!("{} 디렉토리 없음", display(domain_dir))));
    }
    if !pages.is_empty() {
        return Ok(None);
    }
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(domain_dir).map_err(|error| EngineError::from(FsError::io(error, domain_dir)))? {
        let entry = entry.map_err(|error| EngineError::from(FsError::io(error, domain_dir)))?;
        entries.push(entry.path());
    }
    if entries.is_empty() {
        return Ok(Some("정식 domain 페이지 0장 (domain/ 디렉토리 비어 있음)".into()));
    }
    // 이름은 바이트로 견준다(UTF-8 아닌 이름은 어느 것과도 같지 않다).
    let non_page = |path: &PathBuf| NON_PAGE_FILES.iter().any(|known| path.file_name() == Some(std::ffi::OsStr::new(known)));
    let mut only_non_pages = true;
    for path in &entries {
        if !(is_file(path)? && non_page(path)) {
            only_non_pages = false;
            break;
        }
    }
    if only_non_pages && entries.iter().any(|path| path.file_name() == Some(std::ffi::OsStr::new(TEMPLATE_NAME))) {
        return Ok(Some("정식 domain 페이지 0장 (_template.md만 존재)".into()));
    }
    Ok(Some("정식 domain 페이지 0장 (파싱 실패·초안·비페이지 제외 후)".into()))
}

fn same_path(a: &Path, b: &Path) -> bool {
    if Os::CURRENT == Os::Windows {
        display(a).to_lowercase() == display(b).to_lowercase()
    } else {
        a == b
    }
}

/// `PurePath.relative_to` 가 되는가(마디 단위, Windows 는 소문자로).
fn is_inside(path: &Path, root: &Path) -> bool {
    if Os::CURRENT == Os::Windows {
        Path::new(&display(path).to_lowercase()).starts_with(display(root).to_lowercase())
    } else {
        path.starts_with(root)
    }
}

/// `_coverage_source_skip_reason(domain_dir, manifest_path, pages)` — 페이지·README·manifest 가 한 트리인가.
fn coverage_source_skip_reason(domain_dir: &Path, manifest_path: &Path, pages: &[Page]) -> Result<Option<String>, EngineError> {
    let domain_resolved = resolve_lenient(domain_dir)?;
    let manifest_resolved = resolve_lenient(manifest_path)?;
    let parent = domain_resolved.parent().and_then(Path::parent).unwrap_or(&domain_resolved);
    let expected = resolve_lenient(&parent.join(ENGINE_MANIFEST_NAME))?;
    if !same_path(&manifest_resolved, &expected) {
        return Ok(Some(format!(
            "pages/domain/engine.manifest 트리 불일치 (domain={}, manifest={})",
            display(&domain_resolved),
            display(&manifest_resolved)
        )));
    }
    for page in pages {
        let resolved = resolve_lenient(&page.path)?;
        if !is_inside(&resolved, &domain_resolved) {
            return Ok(Some(format!("pages 출처가 domain 트리와 불일치: {}", display(&page.path))));
        }
    }
    Ok(None)
}

/// `_coverage_unavailable_report(domain_dir, reason)` — README 가 claim 의도를 가지면 error, 아니면 skipped.
fn coverage_unavailable_report(domain_dir: &Path, reason: String) -> Result<CoverageReport, EngineError> {
    let body = coverage_readme_text(domain_dir)?;
    Ok(if claim_active(body.as_deref()) {
        CoverageReport::failure(CoverageStatus::Error, format!("claim 활성인데 coverage 집계 불가 — {reason}"))
    } else {
        CoverageReport::failure(CoverageStatus::Skipped, reason)
    })
}

/// `coverage_report(home, pages, domain_dir=, manifest_path=, exemptions=)`. `exemptions` 는 (경로, 사유 글 — 글이 아니면 None).
pub fn coverage_report(
    ctx: &DocCtx,
    pages: &[Page],
    domain_dir: &Path,
    manifest_path: &Path,
    exemptions: &[(String, Option<String>)],
) -> Result<CoverageReport, EngineError> {
    if let Some(reason) = coverage_skip_reason(domain_dir, pages)? {
        return coverage_unavailable_report(domain_dir, reason);
    }
    if let Some(reason) = coverage_source_skip_reason(domain_dir, manifest_path, pages)? {
        return coverage_unavailable_report(domain_dir, reason);
    }
    let tools = match engine_tool_paths(ctx, manifest_path) {
        Ok(tools) => tools,
        Err(ShippingError::Finding(text)) => {
            return Ok(CoverageReport::failure(CoverageStatus::Error, format!("engine.manifest 읽기 실패: {text}")));
        }
        Err(ShippingError::Engine(error)) => return Err(error),
    };
    if tools.is_empty() {
        return Ok(CoverageReport::failure(
            CoverageStatus::Error,
            "engine.manifest의 출하 Python 도구 분모가 0 — manifest가 비었거나 tools 엔트리를 해석할 수 없음".into(),
        ));
    }
    let raw_gaps = uncovered_paths(ctx, &tools, pages)?;
    let mut valid: Vec<(String, String)> = Vec::new();
    let mut exemption_errors = Vec::new();
    for (raw_path, raw_reason) in exemptions {
        let path = PurePath::new(raw_path).posix();
        let reason = raw_reason.as_deref().map(py_strip).unwrap_or("").to_string();
        if !tools.contains(&path) {
            exemption_errors.push(format!("{path}: engine.manifest 출하 도구가 아님"));
        } else if reason.is_empty() {
            exemption_errors.push(format!("{path}: 면제 사유가 비어 있음"));
        } else if !raw_gaps.contains(&path) {
            exemption_errors.push(format!("{path}: 이미 covers 됨 (stale 면제)"));
        } else {
            match valid.iter_mut().find(|(known, _)| *known == path) {
                Some(slot) => slot.1 = reason,
                None => valid.push((path, reason)),
            }
        }
    }
    let gaps: Vec<String> = raw_gaps.iter().filter(|path| !valid.iter().any(|(known, _)| known == *path)).cloned().collect();
    let covered: Vec<String> = tools.iter().filter(|path| !raw_gaps.contains(path)).cloned().collect();
    let status = if gaps.is_empty() && exemption_errors.is_empty() { CoverageStatus::Complete } else { CoverageStatus::Incomplete };
    Ok(CoverageReport { status, reason: None, tools, covered, exemptions: valid, gaps, exemption_errors })
}

/// `Path(path).name`.
fn path_name(path: &str) -> String {
    PurePath::new(path).parts.last().cloned().unwrap_or_default()
}

/// `coverage_findings(home, pages, domain_dir=, manifest_path=, exemptions=)`.
pub fn coverage_findings(
    ctx: &DocCtx,
    pages: &[Page],
    domain_dir: &Path,
    manifest_path: &Path,
    exemptions: &[(String, Option<String>)],
) -> Result<Vec<CoverageFinding>, EngineError> {
    let report = coverage_report(ctx, pages, domain_dir, manifest_path, exemptions)?;
    let reason = report.reason.clone().unwrap_or_default();
    match report.status {
        CoverageStatus::Skipped => {
            let body = coverage_readme_text(domain_dir)?;
            if claim_active(body.as_deref()) {
                return Ok(vec![finding(DOMAIN_COVERAGE_LABEL, format!("claim 활성인데 coverage 집계 불가 — {reason}"))]);
            }
            ctx.out.err_line(&format!("domain: coverage 검사 skip — {reason}"));
            return Ok(Vec::new());
        }
        CoverageStatus::Error => return Ok(vec![finding(DOMAIN_COVERAGE_LABEL, reason)]),
        CoverageStatus::Complete | CoverageStatus::Incomplete => {}
    }
    let mut findings: Vec<CoverageFinding> = Vec::new();
    for detail in &report.exemption_errors {
        findings.push(finding(EXEMPTION_LABEL, detail.clone()));
    }
    for path in &report.gaps {
        findings.push(finding(&path_name(path), format!("{path}: 담당 covers 또는 유효한 사유 면제 없음")));
    }
    let Some(body) = coverage_readme_text(domain_dir)? else {
        findings.push(finding(README_LABEL, "커버리지 README 없음"));
        return Ok(findings);
    };
    let refs: Vec<String> =
        std::iter::once(COVERAGE_COMMAND).chain(COVERAGE_COMMAND_ALTERNATES).map(|command| format!("`{command}`")).collect();
    let counts: Vec<usize> = refs.iter().map(|reference| body.matches(reference.as_str()).count()).collect();
    if counts.iter().all(|count| *count == 0) || counts.iter().any(|count| *count > 1) {
        findings.push(finding(
            README_LABEL,
            format!("허용 집계 커맨드를 inline-code로 하나 이상 가리키되 같은 표기를 반복하지 말 것: {}", refs.join(" 또는 ")),
        ));
    }
    let claims = claim_values(&body);
    if claim_intent_count(&body) != 1 || claims.len() != 1 {
        findings.push(finding(README_LABEL, "claim marker를 정확히 1개 둬야 함: <!-- domain-coverage-claim: complete|incomplete -->"));
    } else {
        let claimed = claims[0].to_lowercase();
        let actual = report.status.name();
        if claimed != actual {
            findings.push(finding(README_LABEL, format!("claim={claimed}, 실측={actual} — coverage 커맨드 결과와 불일치")));
        }
    }
    if numeric_coverage_prose(&body) {
        findings.push(numeric_prose_finding());
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc_lint::{lint_pages, OVERSIZED_LINES};
    use crate::doc_page_store::load_pages;
    use crate::freshness_lint::testkit::{ctx, Kit};
    use crate::git::scripted::ScriptedGit;

    const MARKER: &str = "<!-- domain-coverage-claim: complete -->";

    /// Python `_coverage_tree`: 홈 뿌리 저장소, 출하 도구, manifest, 페이지 하나(`alpha.py` 담당), 모두 색인에 넣음(커밋 없음).
    struct Tree {
        kit: Kit,
        manifest: PathBuf,
        readme: PathBuf,
    }

    fn tree_with(shipped: &[&str], entries: Option<&[&str]>, with_page: bool) -> Tree {
        let kit = Kit::new();
        for name in shipped {
            kit.write(&format!(".project_manager/tools/{name}"), "# tool\n");
        }
        std::fs::create_dir_all(kit.domain()).unwrap();
        let lines: Vec<String> = match entries {
            Some(entries) => entries.iter().map(|entry| entry.to_string()).collect(),
            None => shipped.iter().map(|name| format!(".project_manager/tools/{name}")).collect(),
        };
        let manifest = kit.write(".project_manager/engine.manifest", &(lines.join("\n") + if lines.is_empty() { "" } else { "\n" }));
        if with_page {
            kit.page("engine.md", "title: 엔진\ntype: concept\ncovers:\n  - .project_manager/tools/alpha.py", "# 엔진\n");
        }
        kit.sh(kit.root(), &["add", "-f", "-A"]);
        let readme = kit.domain().join("README.md");
        Tree { kit, manifest, readme }
    }

    fn tree() -> Tree {
        tree_with(&["alpha.py", "beta.py"], None, true)
    }

    fn alpha_tree() -> Tree {
        tree_with(&["alpha.py"], None, true)
    }

    fn readme_body(claim: &str) -> String {
        format!("# Domain coverage\n\n`{COVERAGE_COMMAND}`\n\n<!-- domain-coverage-claim: {claim} -->\n")
    }

    impl Tree {
        fn claim(&self, claim: &str) -> &Tree {
            std::fs::write(&self.readme, readme_body(claim)).unwrap();
            self
        }

        fn append(&self, text: &str) {
            let body = std::fs::read_to_string(&self.readme).unwrap();
            std::fs::write(&self.readme, body + text).unwrap();
        }

        fn pages(&self) -> Vec<Page> {
            load_pages(&self.kit.domain(), &self.kit.out).unwrap()
        }

        fn findings_with(&self, exemptions: &[(&str, Option<&str>)]) -> Vec<CoverageFinding> {
            let git = self.kit.git();
            let exemptions: Vec<(String, Option<String>)> =
                exemptions.iter().map(|(path, reason)| (path.to_string(), reason.map(str::to_string))).collect();
            coverage_findings(&ctx(&self.kit, &git), &self.pages(), &self.kit.domain(), &self.manifest, &exemptions).unwrap()
        }

        fn findings(&self) -> Vec<CoverageFinding> {
            self.findings_with(&[])
        }

        fn report_with(&self, exemptions: &[(&str, Option<&str>)]) -> CoverageReport {
            let git = self.kit.git();
            let exemptions: Vec<(String, Option<String>)> =
                exemptions.iter().map(|(path, reason)| (path.to_string(), reason.map(str::to_string))).collect();
            coverage_report(&ctx(&self.kit, &git), &self.pages(), &self.kit.domain(), &self.manifest, &exemptions).unwrap()
        }

        fn report(&self) -> CoverageReport {
            self.report_with(&[])
        }

        /// 날짜 판정 없는 `lint_pages`(Python 시험의 `page_stale` 대역 None).
        fn lint(&self) -> Vec<CoverageFinding> {
            let git = self.kit.git();
            let none = |_: &Page| -> Result<Option<PathBuf>, EngineError> { Ok(None) };
            lint_pages(&ctx(&self.kit, &git), &self.pages(), &none, OVERSIZED_LINES, None, &self.kit.domain(), &self.manifest).unwrap()
        }
    }

    fn any_detail(findings: &[CoverageFinding], fragment: &str) -> bool {
        findings.iter().any(|(_, _, detail)| detail.contains(fragment))
    }

    #[test]
    fn false_readme_complete_claim_is_finding() {
        let tree = tree();
        tree.claim("complete");
        assert!(any_detail(&tree.findings(), "claim=complete, 실측=incomplete"));
    }

    #[test]
    fn new_unowned_shipped_tool_is_finding() {
        let tree = alpha_tree();
        tree.claim("complete");
        assert_eq!(tree.findings(), []);
        tree.kit.write(".project_manager/tools/new_tool.py", "# new\n");
        let body = std::fs::read_to_string(&tree.manifest).unwrap();
        std::fs::write(&tree.manifest, body + ".project_manager/tools/new_tool.py\n").unwrap();
        tree.kit.sh(tree.kit.root(), &["add", "-f", ".project_manager/tools/new_tool.py"]);
        assert!(tree.findings().iter().any(|(_, label, detail)| label == "new_tool.py" && detail.contains("담당 covers")));
    }

    #[test]
    fn page_zero_shapes_skip_with_visible_reason() {
        for (shape, reason) in [("missing", "디렉토리 없음"), ("empty", "디렉토리 비어 있음"), ("template", "_template.md만 존재")] {
            let kit = Kit::bare();
            let domain = kit.domain();
            if shape != "missing" {
                std::fs::create_dir_all(&domain).unwrap();
            }
            if shape == "template" {
                std::fs::write(domain.join("_template.md"), "# template\n").unwrap();
            }
            let git = ScriptedGit::new();
            let findings = coverage_findings(&ctx(&kit, &git), &[], &domain, &kit.root().join("m"), &[]).unwrap();
            assert_eq!(findings, [], "{shape}");
            let stderr = kit.stderr();
            assert!(stderr.contains("coverage 검사 skip") && stderr.contains(reason), "{shape}: {stderr}");
        }
    }

    #[test]
    fn complete_claim_with_zero_pages_is_finding() {
        let tree = tree_with(&["alpha.py"], None, false);
        tree.claim("complete");
        assert_eq!(tree.report().status, CoverageStatus::Error);
        let findings = tree.lint();
        assert!(any_detail(&findings, "claim 활성인데 coverage 집계 불가"), "{findings:?}");
    }

    #[test]
    fn unclaimed_zero_page_tree_has_no_coverage_finding() {
        let tree = tree_with(&["alpha.py"], None, false);
        std::fs::write(&tree.readme, "# 우리 프로젝트 domain\n").unwrap();
        assert_eq!(tree.report().status, CoverageStatus::Skipped);
        assert_eq!(tree.lint(), []);
    }

    /// 바꿔 옮김(Python 은 `coverage_report` 를 바꿔 끼움): 실제 건너뜀 사유(다른 출처 pages) 둘이 claim 활성이면 finding 이다.
    #[test]
    fn active_claim_turns_any_future_skipped_report_into_finding() {
        let a = alpha_tree();
        a.claim("complete");
        let b = alpha_tree();
        let git = a.kit.git();
        let findings = coverage_findings(&ctx(&a.kit, &git), &b.pages(), &a.kit.domain(), &a.manifest, &[]).unwrap();
        assert!(any_detail(&findings, "claim 활성인데 coverage 집계 불가"), "{findings:?}");
    }

    #[test]
    fn exemption_requires_nonempty_reason_and_must_be_current_gap() {
        let tree = tree();
        tree.claim("complete");
        let beta = ".project_manager/tools/beta.py";
        let alpha = ".project_manager/tools/alpha.py";
        assert_eq!(tree.findings_with(&[(beta, Some("순수 생성기 상수 모듈"))]), []);
        assert!(any_detail(&tree.findings_with(&[(beta, Some("  "))]), "면제 사유가 비어 있음"));
        assert!(any_detail(&tree.findings_with(&[(alpha, Some("과거 사유"))]), "stale 면제"));
    }

    #[test]
    fn exemption_outside_manifest_is_finding() {
        let tree = tree();
        tree.claim("incomplete");
        assert!(any_detail(&tree.findings_with(&[(".project_manager/tools/not_shipped.py", Some("로컬 도구"))]), "engine.manifest 출하 도구가 아님"));
    }

    #[test]
    fn invalid_exemption_never_hides_its_gap() {
        let tree = tree();
        tree.claim("incomplete");
        let beta = ".project_manager/tools/beta.py";
        let report = tree.report_with(&[(beta, Some(""))]);
        assert!(report.gaps.contains(&beta.to_string()));
        assert!(report.exemption_errors.iter().any(|detail| detail.contains("면제 사유가 비어 있음")));
    }

    #[test]
    fn manifest_is_denominator_not_unshipped_tools_directory() {
        let tree = alpha_tree();
        tree.kit.write(".project_manager/tools/local_only.py", "# adopter local\n");
        tree.claim("complete");
        let report = tree.report();
        assert_eq!(report.status, CoverageStatus::Complete);
        assert!(report.tools.iter().all(|path| !path.ends_with("local_only.py")));
    }

    #[test]
    fn manifest_nested_python_entry_is_not_engine_tool() {
        let tree = tree_with(&["alpha.py"], Some(&[".project_manager/tools/alpha.py", ".project_manager/tools/nested/helper.py"]), true);
        tree.kit.write(".project_manager/tools/nested/helper.py", "# helper\n");
        tree.kit.sh(tree.kit.root(), &["add", "-f", ".project_manager/tools/nested/helper.py"]);
        tree.claim("complete");
        let report = tree.report();
        assert_eq!((report.status, report.tools), (CoverageStatus::Complete, vec![".project_manager/tools/alpha.py".to_string()]));
    }

    #[test]
    fn empty_manifest_denominator_is_error_not_complete() {
        let tree = tree_with(&["alpha.py"], Some(&[]), true);
        tree.claim("complete");
        let report = tree.report();
        assert!(report.status == CoverageStatus::Error && report.reason.unwrap().contains("분모가 0"));
    }

    #[test]
    fn empty_tracked_directory_inventory_is_error_not_complete() {
        let tree = tree_with(&[], Some(&[".project_manager/tools/"]), true);
        std::fs::create_dir_all(tree.kit.root().join(".project_manager/tools")).unwrap();
        tree.claim("complete");
        let report = tree.report();
        assert!(report.status == CoverageStatus::Error && report.reason.as_deref().unwrap().contains("출하 인벤토리가 0건"), "{report:?}");
    }

    #[test]
    fn manifest_tools_directory_expands_to_python_denominator() {
        let tree = tree_with(&["alpha.py", "beta.py"], Some(&[".project_manager/tools/"]), true);
        tree.claim("incomplete");
        let report = tree.report();
        assert_eq!(report.tools, [".project_manager/tools/alpha.py", ".project_manager/tools/beta.py"]);
        assert_eq!(report.status, CoverageStatus::Incomplete);
        assert_eq!(report.gaps, [".project_manager/tools/beta.py"]);
    }

    #[test]
    fn manifest_directory_excludes_untracked_and_ignored_python_files() {
        let tree = tree_with(&["alpha.py"], Some(&[".project_manager/tools/"]), true);
        tree.kit.write(".project_manager/tools/untracked.py", "# local\n");
        tree.kit.write(".project_manager/tools/ignored.py", "# ignored\n");
        tree.kit.write(".gitignore", ".project_manager/tools/ignored.py\n");
        tree.kit.sh(tree.kit.root(), &["add", ".gitignore"]);
        tree.claim("complete");
        let report = tree.report();
        assert_eq!((report.status, report.tools), (CoverageStatus::Complete, vec![".project_manager/tools/alpha.py".to_string()]));
    }

    #[test]
    fn manifest_directory_uses_source_remap_shipping_inventory() {
        let tree = tree_with(&["alpha.py"], Some(&[".project_manager/tools/ @source=canonical/project-tools"]), true);
        tree.kit.write("canonical/project-tools/alpha.py", "# canonical\n");
        tree.kit.sh(tree.kit.root(), &["add", "canonical/project-tools/alpha.py"]);
        tree.claim("complete");
        let report = tree.report();
        assert_eq!((report.status, report.tools), (CoverageStatus::Complete, vec![".project_manager/tools/alpha.py".to_string()]));
    }

    /// 하네스별 판의 manifest(그 판에만 있는 upstream `@source` 항목이 있음)의 분모가 기준 manifest 분모와 같다. 시험 홈 하나에
    /// 기준(`.project_manager/engine.manifest`)과 판(`templates/v/.project_manager/engine.manifest`)을 두고 출하 도구를 커밋한다
    /// (작업공간 저장소를 읽지 않는다, T-1111 수정 F-007).
    #[test]
    fn variant_manifest_engine_tool_paths_ignore_unrelated_upstream_sources() {
        let kit = Kit::new();
        for base in ["", "templates/v/"] {
            for tool in ["alpha.py", "beta.py"] {
                kit.write(&format!("{base}.project_manager/tools/{tool}"), "# tool\n");
            }
        }
        let canonical_manifest = kit.write(
            ".project_manager/engine.manifest",
            ".project_manager/tools/\n.claude/hook.py    @source=templates/claude_code/.claude/hook.py\n",
        );
        let variant_manifest = kit.write(
            "templates/v/.project_manager/engine.manifest",
            ".project_manager/tools/\n.agents/skills    @render @source=.claude/skills\n\
             .agents/skills/x/SKILL.md    @render @source=templates/v/.agents/skills/x/SKILL.md\n",
        );
        kit.commit(kit.root(), "manifests");
        let git = kit.git();
        let ctx = ctx(&kit, &git);
        let canonical = engine_tool_paths(&ctx, &canonical_manifest).unwrap();
        assert_eq!(canonical, [".project_manager/tools/alpha.py", ".project_manager/tools/beta.py"]);
        assert_eq!(engine_tool_paths(&ctx, &variant_manifest).unwrap(), canonical);
    }

    #[test]
    fn missing_target_owned_tool_is_not_shipping_denominator() {
        let tree = tree_with(&["alpha.py"], Some(&[".project_manager/tools/alpha.py", ".project_manager/tools/adopter_only.py @target-owned"]), true);
        tree.claim("complete");
        let report = tree.report();
        assert_eq!((report.status, report.tools), (CoverageStatus::Complete, vec![".project_manager/tools/alpha.py".to_string()]));
    }

    #[test]
    fn missing_engine_source_makes_denominator_error() {
        let tree = tree_with(&["alpha.py"], Some(&[".project_manager/tools/alpha.py", ".project_manager/tools/missing.py"]), true);
        tree.claim("complete");
        let report = tree.report();
        assert!(report.status == CoverageStatus::Error && report.reason.as_deref().unwrap().contains("non-@target-owned manifest source"), "{report:?}");
    }

    #[test]
    fn manifest_paths_are_parsed_by_canonical_pm_update_reader() {
        let tree = tree_with(&["alpha tool.py"], None, false);
        tree.kit.page("engine.md", "title: 엔진\ntype: concept\ncovers:\n  - .project_manager/tools/alpha tool.py", "# 엔진\n");
        tree.claim("complete");
        let report = tree.report();
        assert_eq!((report.status, report.tools), (CoverageStatus::Complete, vec![".project_manager/tools/alpha tool.py".to_string()]));
    }

    /// 바꿔 옮김(Python 은 `read_manifest` 를 바꿔 끼움): 분모는 공용 `read_manifest` 의 항목(꼬리 표지를 뗀 경로)이고, manifest 의
    /// 표지 줄·주석 줄은 분모가 아니다.
    #[test]
    fn engine_tool_denominator_consumes_shared_manifest_reader() {
        let tree = tree_with(&["alpha.py", "decoy.py"], Some(&["# 주석", ".project_manager/tools/alpha.py @source=.project_manager/tools/alpha.py"]), true);
        tree.claim("complete");
        let read: Vec<String> = read_manifest(&tree.manifest).unwrap().into_iter().map(|entry| entry.path).collect();
        let report = tree.report();
        assert_eq!(read, [".project_manager/tools/alpha.py"]);
        assert_eq!((report.status, report.tools), (CoverageStatus::Complete, read));
    }

    #[test]
    fn coverage_command_reference_must_appear_once() {
        for shape in ["missing", "duplicate"] {
            let tree = alpha_tree();
            let mut body = readme_body("complete");
            if shape == "missing" {
                body = body.replace(&format!("`{COVERAGE_COMMAND}`\n\n"), "");
            } else {
                body.push_str(&format!("\n`{COVERAGE_COMMAND}`\n"));
            }
            std::fs::write(&tree.readme, body).unwrap();
            assert!(any_detail(&tree.findings(), "같은 표기를 반복하지 말 것"), "{shape}");
        }
    }

    #[test]
    fn windows_and_posix_coverage_commands_may_be_documented_together() {
        let tree = alpha_tree();
        tree.claim("complete");
        tree.append(&format!("\nPOSIX: `{}`\nvenv: `{}`\n", COVERAGE_COMMAND_ALTERNATES[0], COVERAGE_COMMAND_ALTERNATES[1]));
        assert_eq!(tree.findings(), []);
    }

    #[test]
    fn claim_marker_must_be_exactly_one_valid_value() {
        for shape in ["missing", "duplicate", "typo"] {
            let tree = alpha_tree();
            let mut body = readme_body("complete");
            match shape {
                "missing" => body = body.replace(MARKER, ""),
                "duplicate" => body.push_str(&format!("\n{MARKER}\n")),
                _ => body = body.replace("complete -->", "complet -->"),
            }
            std::fs::write(&tree.readme, body).unwrap();
            assert!(any_detail(&tree.findings(), "claim marker를 정확히 1개"), "{shape}");
        }
    }

    #[test]
    fn claim_marker_counts_all_intent_before_validating_value() {
        let typo = "<!-- domain-coverage-claim: complet -->";
        for (markers, clean) in [(format!("{MARKER}\n{typo}"), false), (format!("{MARKER}\n{MARKER}"), false), (MARKER.to_string(), true), (typo.to_string(), false)] {
            let tree = alpha_tree();
            std::fs::write(&tree.readme, readme_body("complete").replace(MARKER, &markers)).unwrap();
            let findings = tree.findings();
            if clean {
                assert_eq!(findings, [], "{markers}");
            } else {
                assert!(any_detail(&findings, "claim marker를 정확히 1개"), "{markers}");
            }
        }
    }

    #[test]
    fn marker_and_command_inside_fence_are_examples_not_claim() {
        let tree = alpha_tree();
        std::fs::write(&tree.readme, format!("# 예시\n\n```md\n`{COVERAGE_COMMAND}`\n{MARKER}\n```\n")).unwrap();
        assert_eq!(tree.lint(), []);
        let explicit = tree.findings();
        assert!(any_detail(&explicit, "inline-code로 하나 이상") && any_detail(&explicit, "claim marker를 정확히 1개"));
    }

    #[test]
    fn numeric_prose_lint_cannot_be_disabled_by_marker_shape() {
        for shape in ["deleted", "fenced"] {
            let tree = alpha_tree();
            let mut body = readme_body("complete").replace(MARKER, "");
            if shape == "fenced" {
                body.push_str(&format!("\n```md\n{MARKER}\n```\n"));
            }
            body.push_str("\n엔진 17 도구 전부 담당 페이지가 있다. 면제 = 0.\n");
            std::fs::write(&tree.readme, body).unwrap();
            assert_eq!(tree.lint(), [numeric_prose_finding()], "{shape}");
        }
    }

    #[test]
    fn markerless_adopter_domain_does_not_join_engine_coverage() {
        let tree = tree();
        std::fs::write(&tree.readme, "# 우리 프로젝트 domain\n\n우리 결제 도구는 외부 승인과 내부 거래 내역을 함께 기록합니다.\n").unwrap();
        assert!(!tree.lint().iter().any(|(kind, _, _)| kind == "coverage"));
    }

    #[test]
    fn markerless_adopter_numeric_domain_prose_is_not_coverage_finding() {
        for prose in ["보험료 면제는 0.5%입니다.", "수수료 면제 = 0원입니다.", "커버리지 목표는 12 = 8 + 4입니다."] {
            let tree = tree();
            std::fs::write(&tree.readme, format!("# 우리 프로젝트 domain\n\n{prose}\n")).unwrap();
            assert!(!tree.lint().iter().any(|(kind, _, _)| kind == "coverage"), "{prose}");
        }
    }

    #[test]
    fn mixed_page_and_manifest_trees_skip_coverage_with_reason() {
        let a = alpha_tree();
        a.claim("complete");
        let b = alpha_tree();
        let git = a.kit.git();
        let findings = coverage_findings(&ctx(&a.kit, &git), &b.pages(), &a.kit.domain(), &a.manifest, &[]).unwrap();
        assert!(any_detail(&findings, "pages 출처가 domain 트리와 불일치"), "{findings:?}");
        assert_eq!(a.kit.stderr(), "");
    }

    #[test]
    fn numeric_coverage_prose_is_finding() {
        for claim in [
            "엔진 17 도구 전부 커버합니다.", "면제 = 0건입니다.", "coverage 합계는 17 = 17 + 0 입니다.", "면제는 0건이다.",
            "엔진 도구 17개 전부 커버합니다.", "**면제(exemption) = 0.**", "10 = 9 concept/guide + 1 research",
        ] {
            let tree = alpha_tree();
            tree.claim("complete");
            tree.append(&format!("\n{claim}\n"));
            assert!(any_detail(&tree.findings(), "수치형 coverage 산문 금지"), "{claim}");
        }
    }

    #[test]
    fn numeric_prose_lint_documented_boundaries_are_not_findings() {
        for prose in ["| 면제 | 0 |", "엔진 열일곱 도구 전부 커버합니다.", "면제 수는 다음 문장에서 밝힙니다.\n0건입니다.", "우선순위 계산은 3 = 1 + 2 규칙을 쓴다."] {
            let tree = alpha_tree();
            tree.claim("complete");
            tree.append(&format!("\n{prose}\n"));
            assert_eq!(tree.findings(), [], "{prose}");
        }
    }

    #[test]
    fn qualitative_coverage_prose_has_no_false_positive() {
        let tree = alpha_tree();
        tree.claim("complete");
        tree.append("\n엔진 도구와 면제 여부는 위 집계 커맨드 결과로 확인합니다.\n");
        assert_eq!(tree.findings(), []);
    }

    // ── Rust 판 몫: manifest 읽기 실패(PM 판단 4) ──

    /// manifest 없음은 Python 과 같은 finding 글(`engine.manifest 읽기 실패: <없음 오류>`)이고, 폴더인 manifest(없음 밖 OS 오류)는
    /// 엔진 오류다.
    #[test]
    fn manifest_missing_is_a_finding_and_other_errors_are_engine_errors() {
        let tree = alpha_tree();
        tree.claim("complete");
        std::fs::remove_file(&tree.manifest).unwrap();
        let report = tree.report();
        let reason = report.reason.unwrap();
        assert_eq!(report.status, CoverageStatus::Error);
        // 경로는 Python `str(FileNotFoundError)` 처럼 repr 꼴이다(Windows 는 역사선이 둘씩).
        assert!(reason.starts_with("engine.manifest 읽기 실패: ") && reason.ends_with("engine.manifest'"), "{reason}");
        assert!(reason.contains(if cfg!(windows) { "[WinError 2]" } else { "[Errno 2]" }), "{reason}");
        assert!(any_detail(&tree.findings(), "engine.manifest 읽기 실패"));
        std::fs::create_dir_all(&tree.manifest).unwrap();
        let git = tree.kit.git();
        assert!(coverage_report(&ctx(&tree.kit, &git), &tree.pages(), &tree.kit.domain(), &tree.manifest, &[]).is_err());
    }

    /// 홈이 git 저장소가 아니면 출하 목록 열거 실패는 coverage finding 으로 접지 않고 `RepoFilesGitError` 엔진 오류다.
    #[test]
    fn shipping_listing_failure_in_a_non_git_home_is_an_engine_error() {
        let kit = Kit::bare();
        kit.write(".project_manager/tools/alpha.py", "# tool\n");
        let manifest = kit.write(".project_manager/engine.manifest", ".project_manager/tools/alpha.py\n");
        kit.page("engine.md", "title: 엔진\ntype: concept\ncovers:\n  - .project_manager/tools/alpha.py", "# 엔진\n");
        std::fs::write(kit.domain().join("README.md"), readme_body("complete")).unwrap();
        let git = kit.git();
        let pages = load_pages(&kit.domain(), &kit.out).unwrap();
        let error = coverage_report(&ctx(&kit, &git), &pages, &kit.domain(), &manifest, &[]).unwrap_err();
        assert_eq!(error.kind, "RepoFilesGitError", "{error:?}");
    }
}
