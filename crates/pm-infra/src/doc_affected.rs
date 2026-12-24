//! touch 경로와 domain 페이지 covers 대조 (Python `app/doc_affected.py` 가운데 좌표 없는 touch 의 갈래).
//!
//! 실재하는 폴더 touch 는 checkout 의 파일 단위로 펼치고(추적분과 무시되지 않은 미추적분) 파일마다 covers 글롭을 맞춘다.
//! 좌표가 있는 touch(`RepoPath::Slot`, Python `NormalizedRepoPath`)는 그 슬롯 폴더 기준으로 펼치고, `repo: upstream` 페이지 가운데
//! 소유 checkout 이 슬롯과 같은 저장소인 것만 받는다(R4-12). Python 판과 다르게 가는 곳: 저장소 정체성 확인 실패는 안내 뒤 빼기가
//! 아니라 엔진 오류(R2-11 `same_repository_checkouts`), 슬롯 폴더 경로 풀기 실패도 엔진 오류다.

use crate::doc_page_store::{Owner, Page, OWNER_SELF};
use crate::doc_staleness::same_repository_checkouts;
use crate::freshness_lint::{freshness_owner_repo, DocCtx, OWNER_UPSTREAM};
use crate::fs::is_dir;
use crate::paths::{display, resolve_lenient};
use crate::repo_coordinates::{normalize_repo_path, RepoCoordError, RepoPath};
use crate::repo_files::{list_repo_owned_files, RepoFileMode};
use pm_core::doc_pages::path_matches_covers;
use pm_core::exit::EngineError;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use std::path::{Path, PathBuf, MAIN_SEPARATOR};

/// 페이지 소유 checkout 을 풀지 못했을 때의 기본 사유(Python `_page_owner_repo`).
const OWNER_UNRESOLVED: &str = "페이지 repo 소유 checkout 미해소";

/// touch 글의 정규화 — OS 구분자와 역사선을 `/` 로, 앞 `./` 를 모두 뗀다.
fn posix_touch(touch: &str) -> String {
    let mut norm = touch.replace(MAIN_SEPARATOR, "/").replace('\\', "/");
    while let Some(rest) = norm.strip_prefix("./") {
        norm = rest.to_string();
    }
    norm
}

/// `_directory_touch_location(home, touch)` — 실재하고 checkout(좌표 없는 touch 는 홈 뿌리, 좌표 touch 는 슬롯 폴더) 안에 있는
/// 폴더 touch 의 (checkout, norm). 경로 풀기의 OS 오류·고리 링크는 엔진 오류다(Python 은 파일 touch 로 본다, T-1111 실패 자리 22).
pub fn directory_touch_location(checkout: &Path, touch: &str) -> Result<Option<(PathBuf, String)>, EngineError> {
    let norm = posix_touch(touch);
    let norm = norm.trim_end_matches('/');
    if norm.is_empty() {
        return Ok(None);
    }
    let checkout = resolve_lenient(checkout)?;
    let joined = checkout.join(norm);
    if !joined.is_absolute() {
        return Ok(None);
    }
    let directory = resolve_lenient(&joined)?;
    if directory.strip_prefix(&checkout).is_err() {
        return Ok(None);
    }
    if !is_dir(&directory)? {
        return Ok(None);
    }
    Ok(Some((checkout, norm.to_string())))
}

/// `_files_for_directory_touch(home, touch)` 의 checkout 을 정한 꼴(좌표 touch 는 슬롯 폴더 기준으로 편다) — 폴더 touch 는
/// checkout 기준 파일들로, 그 밖은 touch 그대로. 펼친 결과는 명령 하나 안에서 다시 쓴다.
pub fn files_for_directory_touch_in(ctx: &DocCtx, checkout: &Path, touch: &str) -> Result<Vec<String>, EngineError> {
    let Some((checkout, norm)) = directory_touch_location(checkout, touch)? else { return Ok(vec![touch.to_string()]) };
    let key = (checkout.clone(), norm.clone());
    if let Some((_, files)) = ctx.expansions.borrow().iter().find(|(seen, _)| *seen == key) {
        return Ok(files.clone());
    }
    let files = list_repo_owned_files(ctx.git.runner(), &checkout, &norm, RepoFileMode::Owned, ctx.out)?;
    ctx.expansions.borrow_mut().push((key, files.clone()));
    Ok(files)
}

/// `pages_for_path(home, path, pages)` (좌표 없는 touch) — 그 경로(폴더면 그 아래 파일 하나라도)를 covers 로 담는 페이지들,
/// 페이지 차례 그대로.
pub fn pages_for_path<'p>(ctx: &DocCtx, path: &str, pages: &'p [Page]) -> Result<Vec<&'p Page>, EngineError> {
    covers_matches(ctx, &ctx.home.root, path, pages)
}

/// checkout 기준으로 편 파일 가운데 하나라도 covers 로 담는 페이지들(페이지 차례).
fn covers_matches<'p>(ctx: &DocCtx, checkout: &Path, path: &str, pages: &'p [Page]) -> Result<Vec<&'p Page>, EngineError> {
    let candidates: Vec<String> =
        files_for_directory_touch_in(ctx, checkout, path)?.iter().map(|candidate| posix_touch(candidate)).collect();
    Ok(pages.iter().filter(|page| candidates.iter().any(|candidate| path_matches_covers(candidate, &page.covers))).collect())
}

/// `pages_for_path(home, path, pages)` 의 좌표 갈래까지 — 좌표 없는 touch 는 `pages_for_path`, 좌표 touch(`RepoPath::Slot`)는 슬롯
/// 폴더 기준으로 펴 covers 가 맞는 페이지 가운데 `repo: upstream` 이고 소유 checkout 이 슬롯과 같은 저장소인 것만(페이지 차례).
/// 빠진 까닭은 안내 줄(self 채널, 소유 checkout 미해소, 다른 저장소)로 표준 오류에 낸다. 저장소 정체성 확인 실패는 엔진 오류다.
pub fn pages_for_repo_path<'p>(ctx: &DocCtx, path: &RepoPath, pages: &'p [Page]) -> Result<Vec<&'p Page>, EngineError> {
    repo_path_matches(ctx, path, pages, true)
}

/// `pages_for_path(..., warn_owner_mismatch=...)` — `warn` 이 거짓이면 빠진 까닭 안내 줄을 내지 않는다(판정은 같다).
fn repo_path_matches<'p>(ctx: &DocCtx, path: &RepoPath, pages: &'p [Page], warn: bool) -> Result<Vec<&'p Page>, EngineError> {
    let RepoPath::Slot { relative, repo, workspace } = path else { return pages_for_path(ctx, path.as_str(), pages) };
    let candidates = covers_matches(ctx, workspace, relative, pages)?;
    let upstream = Owner::Text(OWNER_UPSTREAM.to_string());
    let mut matches = Vec::new();
    let mut unresolved: Vec<String> = Vec::new();
    let mut mismatched: Option<(PathBuf, PathBuf)> = None;
    let named = Owner::Text(repo.clone());
    for page in &candidates {
        if page.repo == named {
            matches.push(*page);
            continue;
        }
        if page.repo != upstream {
            continue;
        }
        let page_repo = match freshness_owner_repo(ctx, &page.repo)? {
            Ok(page_repo) => page_repo,
            Err(reason) => {
                let reason = if reason.is_empty() { OWNER_UNRESOLVED.to_string() } else { reason };
                if !unresolved.contains(&reason) {
                    unresolved.push(reason);
                }
                continue;
            }
        };
        let workspace = resolve_lenient(workspace)?;
        if same_repository_checkouts(ctx, &workspace, &page_repo)? {
            matches.push(*page);
        } else if mismatched.is_none() {
            mismatched = Some((workspace, page_repo));
        }
    }
    if !warn {
        return Ok(matches);
    }
    let shown = py_repr_str(relative);
    let self_owner = Owner::Text(OWNER_SELF.to_string());
    if matches.is_empty() && candidates.iter().any(|page| page.repo == self_owner) {
        ctx.out.err_line(&format!("domain: touch {shown} covers 는 일치하나 repo 채널이 self — repin 검토"));
    }
    if !unresolved.is_empty() {
        ctx.out.err_line(&format!(
            "domain: touch {shown} repo({}) covers 는 일치하나 소유 checkout 미해소 — 매칭 제외 ({})",
            py_repr_str(repo),
            unresolved.join("; ")
        ));
    }
    if let Some((workspace, page_repo)) = mismatched {
        ctx.out.err_line(&format!(
            "domain: touch {shown} repo({}) workspace={}와 페이지 소유 checkout={}의 저장소 정체성이 다름 — 타 repo 매칭 제외",
            py_repr_str(repo),
            display(&workspace),
            display(&page_repo)
        ));
    }
    Ok(matches)
}

/// `pages_for_touches(home, touches, pages)` — touch 마다 `pages_for_repo_path` 를 불러 페이지 경로 기준으로 처음 나온 차례를 지키며
/// 합친다. 앞뒤 공백을 뗀 글이 빈 touch 는 건너뛰고, 공백을 뗀 좌표 touch 는 좌표 없는 글이 된다(Python `touch.strip()`).
pub fn pages_for_touches<'p>(ctx: &DocCtx, touches: &[RepoPath], pages: &'p [Page]) -> Result<Vec<&'p Page>, EngineError> {
    let mut found: Vec<&'p Page> = Vec::new();
    for touch in touches {
        let text = touch.as_str();
        let stripped = py_strip(text);
        if stripped.is_empty() {
            continue;
        }
        let plain;
        let touch = if stripped == text {
            touch
        } else {
            plain = RepoPath::Plain(stripped.to_string());
            &plain
        };
        for page in pages_for_repo_path(ctx, touch, pages)? {
            if !found.iter().any(|seen| seen.path == page.path) {
                found.push(page);
            }
        }
    }
    Ok(found)
}

/// 맡은 일의 touch 들을 읽은 것.
#[derive(Debug, Default)]
pub struct WorkTouches {
    pub paths: Vec<RepoPath>,
    /// 파일로 풀지 못한 touch 와 그 까닭.
    pub unresolved: Vec<(String, String)>,
}

/// 파일을 고치지 않는다는 touches 의 값.
const NO_FILES: &str = "none";

/// 티켓의 touches 를 좌표로 읽는다. `none` 과 빈 글은 파일이 없는 것이다.
pub fn work_touches(ctx: &DocCtx, touches: &[String]) -> Result<WorkTouches, EngineError> {
    let mut found = WorkTouches::default();
    for touch in touches.iter().map(|touch| py_strip(touch)).filter(|touch| !touch.is_empty() && *touch != NO_FILES) {
        match normalize_repo_path(touch, &ctx.home.root) {
            Ok(path) => found.paths.push(path),
            Err(RepoCoordError::Coordinate(reason)) => found.unresolved.push((touch.to_string(), reason)),
            Err(RepoCoordError::Engine(error)) => return Err(error),
        }
    }
    Ok(found)
}

/// 슬롯의 저장소에 든 파일들(폴더는 그 아래의 파일로 편다). 좌표 없는 touch 는 슬롯에서 편다.
pub fn touched_files(ctx: &DocCtx, touches: &[RepoPath], repo: &str, workspace: &Path) -> Result<Vec<String>, EngineError> {
    let mut files: Vec<String> = Vec::new();
    for touch in touches {
        let relative = match touch {
            RepoPath::Slot { relative, repo: named, .. } if named == repo => relative,
            RepoPath::Slot { .. } => continue,
            RepoPath::Plain(text) => text,
        };
        for file in files_for_directory_touch_in(ctx, workspace, relative)? {
            let file = posix_touch(&file);
            if !files.contains(&file) {
                files.push(file);
            }
        }
    }
    Ok(files)
}

/// 맡은 일이 볼 문서(페이지 차례). 좌표 없는 touch 는 PM 홈과 슬롯에서 모두 편다. 모듈 문서는 `repo` 가 슬롯의 저장소인 것만 받는다. 안내
/// 줄을 내지 않는다. 커밋한 파일의 목록도 같은 함수에 준다.
pub fn pages_for_work<'p>(ctx: &DocCtx, touches: &[RepoPath], repo: &str, workspace: &Path, pages: &'p [Page]) -> Result<Vec<&'p Page>, EngineError> {
    let home_owned = |page: &Page| matches!(&page.repo, Owner::Text(owner) if owner == OWNER_SELF || owner == OWNER_UPSTREAM);
    let mut found: Vec<&Path> = Vec::new();
    for touch in touches {
        if let RepoPath::Plain(text) = touch {
            found.extend(pages_for_path(ctx, text, pages)?.into_iter().filter(|page| home_owned(page)).map(|page| page.path.as_path()));
        }
        let in_slot = match touch {
            RepoPath::Plain(text) => &RepoPath::Slot { relative: text.clone(), repo: repo.to_string(), workspace: workspace.to_path_buf() },
            slot => slot,
        };
        found.extend(repo_path_matches(ctx, in_slot, pages, false)?.into_iter().map(|page| page.path.as_path()));
    }
    Ok(pages.iter().filter(|page| found.contains(&page.path.as_path())).collect())
}

/// touch 의 펼침 기준 — 좌표 touch 는 (슬롯 폴더, 슬롯 안 상대 경로), 그 밖은 (홈 뿌리, 글).
pub fn touch_checkout<'t>(ctx: &DocCtx, touch: &'t RepoPath) -> (PathBuf, &'t str) {
    match touch {
        RepoPath::Slot { relative, workspace, .. } => (workspace.clone(), relative),
        RepoPath::Plain(text) => (ctx.home.root.clone(), text),
    }
}

/// `_uncovered_path_groups(home, touches, pages, warn_owner_mismatch=False)` — touch 마다 (앞뒤 공백 뗀 touch 글, 어느 페이지
/// covers 에도 잡히지 않은 파일들). 같은 (저장소, 경로)는 처음 나온 묶음에만 둔다. 빠진 까닭 안내 줄은 내지 않는다(capture 는
/// `pages_for_touches` 가 이미 냈다). 공백을 뗀 좌표 touch 는 좌표 없는 글이 된다(`pages_for_touches` 와 같음).
pub fn uncovered_path_groups(ctx: &DocCtx, touches: &[RepoPath], pages: &[Page]) -> Result<Vec<(String, Vec<String>)>, EngineError> {
    let mut seen: Vec<(Option<String>, String)> = Vec::new();
    let mut groups = Vec::new();
    for touch in touches {
        let text = touch.as_str();
        let stripped = py_strip(text);
        if stripped.is_empty() {
            continue;
        }
        let plain;
        let touch = if stripped == text {
            touch
        } else {
            plain = RepoPath::Plain(stripped.to_string());
            &plain
        };
        let (checkout, relative) = touch_checkout(ctx, touch);
        let mut group = Vec::new();
        for candidate in files_for_directory_touch_in(ctx, &checkout, relative)? {
            let (key, candidate_path) = match touch {
                RepoPath::Slot { repo, workspace, .. } => (
                    Some(repo.clone()),
                    RepoPath::Slot { relative: candidate.clone(), repo: repo.clone(), workspace: workspace.clone() },
                ),
                RepoPath::Plain(_) => (None, RepoPath::Plain(candidate.clone())),
            };
            let key = (key, candidate.clone());
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            if repo_path_matches(ctx, &candidate_path, pages, false)?.is_empty() {
                group.push(candidate);
            }
        }
        groups.push((stripped.to_string(), group));
    }
    Ok(groups)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc_page_store::{load_pages, Owner};
    use crate::freshness_lint::testkit::{ctx, write_file, Kit};
    use crate::git::scripted::ScriptedGit;
    use crate::git::{GitError, GitOutput, GitRunner};
    use pm_pycompat::pyyaml::Value;
    use std::cell::RefCell;
    use std::path::Path;
    use std::time::Duration;

    fn page(title: &str, covers: &[&str]) -> Page {
        Page {
            path: PathBuf::from(format!("{title}.md")),
            title: Value::Str(title.into()),
            page_type: Value::Str("concept".into()),
            covers: covers.iter().map(|glob| glob.to_string()).collect(),
            derived: false,
            updated: Value::Null,
            status: None,
            verified_at: None,
            repo: Owner::Text("self".into()),
        }
    }

    fn titles(pages: &[&Page]) -> Vec<String> {
        let mut found: Vec<String> = pages.iter().map(|page| page.title.as_str().unwrap().to_string()).collect();
        found.sort();
        found
    }

    /// 실재하지 않는 경로만 묻는 맞춤(폴더 펼치기 없음, git 을 부르지 않음).
    fn hits(pages: &[Page], path: &str) -> Vec<String> {
        let kit = Kit::bare();
        let git = ScriptedGit::new();
        titles(&pages_for_path(&ctx(&kit, &git), path, pages).unwrap())
    }

    fn matched_pages() -> Vec<Page> {
        vec![page("analysis", &["src/analysis/**"]), page("single", &["src/core/*.py"]), page("literal", &["tools/exact.py"]), page("abstract", &[])]
    }

    // ── test_domain.py: pages_for_path ──

    #[test]
    fn glob_double_star_matches_nested() {
        assert_eq!(hits(&matched_pages(), "src/analysis/factor_beta.py"), ["analysis"]);
    }

    #[test]
    fn glob_double_star_matches_deep_nested() {
        assert_eq!(hits(&matched_pages(), "src/analysis/sub/deep/x.py"), ["analysis"]);
    }

    #[test]
    fn glob_double_star_misses_sibling() {
        assert_eq!(hits(&matched_pages(), "src/core/x.py"), ["single"]);
    }

    #[test]
    fn glob_single_star_one_segment_only() {
        assert!(hits(&matched_pages(), "src/core/sub/x.py").is_empty());
    }

    #[test]
    fn glob_literal_exact_match() {
        assert_eq!(hits(&matched_pages(), "tools/exact.py"), ["literal"]);
        assert!(hits(&matched_pages(), "tools/exact_other.py").is_empty());
    }

    #[test]
    fn empty_covers_matches_nothing() {
        for probe in ["abstract.md", "src/analysis/x.py", "anything"] {
            assert!(!hits(&matched_pages(), probe).contains(&"abstract".to_string()));
        }
    }

    #[test]
    fn path_matches_multiple_pages() {
        assert_eq!(hits(&[page("a", &["src/**"]), page("b", &["src/analysis/**"])], "src/analysis/x.py"), ["a", "b"]);
    }

    #[test]
    fn glob_double_star_does_not_match_prefix_outside_dir() {
        assert!(hits(&matched_pages(), "src/analysis_other/x.py").is_empty());
    }

    #[test]
    fn glob_trailing_double_star_matches_dir_itself() {
        let pages = [page("a", &["src/analysis/**"])];
        assert_eq!(hits(&pages, "src/analysis"), ["a"]);
        assert!(hits(&pages, "src/analysis_other").is_empty());
    }

    #[test]
    fn glob_middle_double_star_matches_zero_segments() {
        let pages = [page("mid", &["src/**/x.py"])];
        for path in ["src/x.py", "src/a/x.py", "src/a/b/x.py"] {
            assert_eq!(hits(&pages, path), ["mid"], "{path}");
        }
        assert!(hits(&pages, "src/x.pyy").is_empty() && hits(&pages, "other/x.py").is_empty());
    }

    #[test]
    fn glob_leading_double_star_matches_zero_segments() {
        let pages = [page("lead", &["**/x.py"])];
        for path in ["x.py", "a/x.py", "a/b/x.py"] {
            assert_eq!(hits(&pages, path), ["lead"], "{path}");
        }
    }

    #[test]
    fn glob_double_star_escapes_regex_meta_in_literal() {
        let pages = [page("meta", &["a.b/**"])];
        assert_eq!(hits(&pages, "a.b/x.py"), ["meta"]);
        assert_eq!(hits(&pages, "a.b"), ["meta"]);
        assert!(hits(&pages, "aXb/x.py").is_empty());
    }

    /// 스칼라 covers 를 읽은 페이지가 의도 경로만 맞춘다(글자로 쪼개지 않는다).
    #[test]
    fn scalar_covers_treated_as_single_glob_not_char_split() {
        let kit = Kit::bare();
        kit.page("scalar.md", "title: scalar\ntype: concept\ncovers: src/x/**", "\n");
        let pages = load_pages(&kit.domain(), &kit.out).unwrap();
        let git = ScriptedGit::new();
        let ctx = ctx(&kit, &git);
        assert_eq!(titles(&pages_for_path(&ctx, "src/x/y.py", &pages).unwrap()), ["scalar"]);
        assert!(pages_for_path(&ctx, "README", &pages).unwrap().is_empty());
        assert!(pages_for_path(&ctx, "other.py", &pages).unwrap().is_empty());
    }

    #[test]
    fn nonexistent_directory_shaped_touch_does_not_prefix_match() {
        assert!(hits(&[page("domain-layer", &["missing/domain.py"])], "missing").is_empty());
    }

    // ── test_domain.py: 폴더 touch 펼치기 ──

    /// 홈 뿌리를 커밋 하나 있는 저장소로 둔다(Python `_declare_repo`).
    fn declared() -> Kit {
        let kit = Kit::new();
        kit.write("seed.txt", "seed\n");
        kit.commit(kit.root(), "seed");
        kit
    }

    #[test]
    fn directory_recall_preserves_injected_page_order() {
        let kit = declared();
        kit.write("src/a.py", "# a\n");
        kit.write("src/b.py", "# b\n");
        let pages = [page("b", &["src/b.py"]), page("a", &["src/a.py"])];
        let git = kit.git();
        let found: Vec<&str> = pages_for_path(&ctx(&kit, &git), "src", &pages).unwrap().iter().map(|p| p.title.as_str().unwrap()).collect();
        assert_eq!(found, ["b", "a"]);
    }

    /// 옮김(`recall_and_gaps_expand_directory_with_the_same_file_unit` 의 `pages_for_touches` 를 뺀 두 단언).
    #[test]
    fn recall_and_gaps_expand_directory_with_the_same_file_unit() {
        let kit = declared();
        kit.write("src/covered.py", "# covered\n");
        kit.write("src/nested/new.py", "# gap\n");
        let pages = [page("owner", &["src/covered.py"])];
        let git = kit.git();
        let ctx = ctx(&kit, &git);
        assert_eq!(titles(&pages_for_path(&ctx, "src", &pages).unwrap()), ["owner"]);
        assert_eq!(uncovered_path_groups(&ctx, &plain(&["src"]), &pages).unwrap(), [("src".to_string(), vec!["src/nested/new.py".to_string()])]);
    }

    /// 호출을 남기는 실제 git.
    struct Recording<'a> {
        inner: crate::git::RealGit<'a>,
        calls: RefCell<Vec<(PathBuf, Vec<String>)>>,
    }

    impl GitRunner for Recording<'_> {
        fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
            self.calls.borrow_mut().push((cwd.to_path_buf(), args.iter().map(|arg| arg.to_string()).collect()));
            self.inner.run(cwd, args, env_add, timeout)
        }
    }

    /// 첫 `args` 호출 한 번만 실패(종료 코드 128)를 돌려주는 실제 git.
    struct FailOnce<'a> {
        inner: crate::git::RealGit<'a>,
        args: &'static [&'static str],
        failed: RefCell<bool>,
    }

    impl GitRunner for FailOnce<'_> {
        fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
            if args.starts_with(self.args) && !self.failed.replace(true) {
                return Ok(GitOutput { code: 128, stdout: String::new(), stderr: "fatal: 주입한 실패".into() });
            }
            self.inner.run(cwd, args, env_add, timeout)
        }
    }

    /// `test_capture_repository_identity_failure_is_consistent_then_next_query_retries` 바꿔 옮김 — 소유 checkout 의 정체성 조회가 한 번
    /// 실패하면 그 명령(같은 `DocCtx`)은 affected 에서 빼고 안내 한 줄, 빈틈에는 그 touch 가 남는다(두 절이 같은 실패를 본다). 다음
    /// 명령(새 `DocCtx`)은 다시 물어 받는다.
    #[test]
    fn capture_repository_identity_failure_is_consistent_then_next_query_retries() {
        let kit = Kit::bare();
        let workspace = kit.root().join("work").join("project_manager_1");
        kit.init(&workspace);
        kit.upstream(&workspace.display().to_string());
        let pages = [owned("engine", &["src/shared.py"], "upstream")];
        let touch = slot_touch("src/shared.py", &workspace);
        let failing = FailOnce { inner: kit.git(), args: &["rev-parse", "--is-inside-work-tree"], failed: RefCell::new(false) };
        let first = ctx(&kit, &failing);
        assert!(pages_for_touches(&first, &[touch.clone()], &pages).unwrap().is_empty());
        assert!(*failing.failed.borrow());
        assert_eq!(uncovered_path_groups(&first, &[touch.clone()], &pages).unwrap(), [("src/shared.py".to_string(), vec!["src/shared.py".to_string()])]);
        let notice = kit.stderr();
        assert!(notice.starts_with("domain: touch 'src/shared.py' repo('project_manager') covers 는 일치하나 소유 checkout 미해소 — 매칭 제외 (upstream 경로 git checkout 검증 실패("), "{notice}");
        assert_eq!(notice.lines().count(), 1, "{notice}");
        let next = ctx(&kit, &failing);
        assert_eq!(titles(&pages_for_touches(&next, &[touch.clone()], &pages).unwrap()), ["engine"]);
        assert!(uncovered_path_groups(&next, &[touch], &pages).unwrap()[0].1.is_empty());
    }

    /// `test_directory_expansion_failure_is_consistent_then_next_query_retries` 바꿔 옮김 — 폴더 펼치기(`ls-files`)가 한 번 실패하면
    /// 그 명령은 엔진 오류(Python 은 touch 그대로 빈틈, R4-12)이고, 다음 명령(새 `DocCtx`)은 다시 펼쳐 담당 페이지를 받는다.
    #[test]
    fn directory_expansion_failure_is_consistent_then_next_query_retries() {
        let kit = Kit::new();
        kit.write("src/covered.py", "# covered\n");
        kit.commit(kit.root(), "seed");
        let pages = [page("owner", &["src/covered.py"])];
        let failing = FailOnce { inner: kit.git(), args: &["ls-files"], failed: RefCell::new(false) };
        let first = ctx(&kit, &failing);
        assert!(pages_for_touches(&first, &plain(&["src"]), &pages).is_err());
        let next = ctx(&kit, &failing);
        assert_eq!(titles(&pages_for_touches(&next, &plain(&["src"]), &pages).unwrap()), ["owner"]);
        assert_eq!(uncovered_path_groups(&next, &plain(&["src"]), &pages).unwrap(), [("src".to_string(), vec![])]);
    }

    /// 추적분과 무시되지 않은 미추적분(줄바꿈 든 이름 포함)을 한 번의 `ls-files` 로 받고, 같은 명령 안의 두 번째 질문은 다시 묻지
    /// 않는다.
    #[test]
    fn directory_touch_git_path_collects_tracked_and_nonignored_untracked() {
        let kit = Kit::new();
        kit.write(".gitignore", "*.tmp\n");
        kit.write("src/tracked.py", "# tracked\n");
        if !cfg!(windows) {
            kit.write("src/untracked\npart.py", "# untracked\n");
        }
        kit.write("src/ignored.tmp", "ignored\n");
        kit.sh(kit.root(), &["add", "src/tracked.py"]);
        let recording = Recording { inner: kit.git(), calls: RefCell::new(Vec::new()) };
        let ctx = ctx(&kit, &recording);
        let want: Vec<&str> = if cfg!(windows) { vec!["src/tracked.py"] } else { vec!["src/tracked.py", "src/untracked\npart.py"] };
        assert_eq!(files_for_directory_touch_in(&ctx, &ctx.home.root, "src").unwrap(), want);
        assert_eq!(files_for_directory_touch_in(&ctx, &ctx.home.root, "src").unwrap(), want);
        let calls = recording.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, resolve_lenient(kit.root()).unwrap());
        assert_eq!(calls[0].1, ["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", ":(literal)src"]);
    }

    #[cfg(unix)]
    #[test]
    fn directory_touch_git_special_entries_remain_coverage_gaps() {
        let kit = Kit::new();
        std::fs::create_dir_all(kit.root().join("entries")).unwrap();
        std::os::unix::fs::symlink("missing-target", kit.root().join("entries/dangling")).unwrap();
        std::fs::create_dir_all(kit.root().join("target-directory")).unwrap();
        std::os::unix::fs::symlink("../target-directory", kit.root().join("entries/directory-link")).unwrap();
        let gitlink = kit.root().join("entries/submodule");
        kit.init(&gitlink);
        crate::freshness_lint::testkit::write_file(&gitlink.join("tracked.txt"), "gitlink\n");
        kit.commit(&gitlink, "gitlink seed");
        kit.sh(kit.root(), &["add", "entries/dangling", "entries/directory-link", "entries/submodule"]);
        for (entry, mode) in [("entries/dangling", "120000 "), ("entries/directory-link", "120000 "), ("entries/submodule", "160000 ")] {
            assert!(kit.sh(kit.root(), &["ls-files", "--stage", entry]).starts_with(mode), "{entry}");
        }
        let git = kit.git();
        assert_eq!(
            uncovered_path_groups(&ctx(&kit, &git), &plain(&["entries"]), &[]).unwrap(),
            [("entries".to_string(), vec!["entries/dangling".to_string(), "entries/directory-link".to_string(), "entries/submodule".to_string()])]
        );
    }

    /// 별표가 든 폴더 이름(NTFS 에서 만들 수 없음)은 글자 그대로 그 폴더만 펼친다.
    #[cfg(unix)]
    #[test]
    fn directory_touch_git_pathspec_treats_glob_magic_as_literal() {
        let kit = Kit::new();
        kit.write("pkg*/literal.py", "# literal\n");
        kit.write("pkga/decoy.py", "# glob decoy\n");
        kit.sh(kit.root(), &["add", "pkg*/literal.py", "pkga/decoy.py"]);
        let git = kit.git();
        let ctx = ctx(&kit, &git);
        assert_eq!(files_for_directory_touch_in(&ctx, &ctx.home.root, "pkg*").unwrap(), ["pkg*/literal.py"]);
    }

    // ── pages_for_touches·pages_for_repo_path (R4-12, test_domain.py) ──

    fn owned(title: &str, covers: &[&str], owner: &str) -> Page {
        Page { repo: Owner::Text(owner.into()), ..page(title, covers) }
    }

    fn plain(touches: &[&str]) -> Vec<RepoPath> {
        touches.iter().map(|touch| RepoPath::Plain(touch.to_string())).collect()
    }

    fn touched(pages: &[Page], touches: &[&str]) -> Vec<String> {
        let kit = Kit::bare();
        let git = ScriptedGit::new();
        pages_for_touches(&ctx(&kit, &git), &plain(touches), pages).unwrap().iter().map(|p| p.title.as_str().unwrap().to_string()).collect()
    }

    fn slot_touch(relative: &str, workspace: &Path) -> RepoPath {
        RepoPath::Slot { relative: relative.into(), repo: "project_manager".into(), workspace: workspace.to_path_buf() }
    }

    #[test]
    fn pages_for_touches_unions_across_touches() {
        let pages = [page("a", &["src/a/**"]), page("b", &["src/b/**"])];
        assert_eq!(touched(&pages, &["src/a/x.py", "src/b/y.py"]), ["a", "b"]);
    }

    /// 같은 페이지는 한 번, 처음 나온 차례(touch 차례, 같은 touch 안에서는 페이지 차례).
    #[test]
    fn pages_for_touches_dedup_order_stable() {
        let pages = [page("b", &["src/b/**", "src/a/**"]), page("a", &["src/a/**"])];
        assert_eq!(touched(&pages, &["src/a/x.py", "src/b/y.py", "src/a/z.py"]), ["b", "a"]);
    }

    #[test]
    fn pages_for_touches_strips_whitespace() {
        assert_eq!(touched(&[page("a", &["src/a.py"])], &["  src/a.py \n"]), ["a"]);
    }

    #[test]
    fn pages_for_touches_skips_blank_touch() {
        assert_eq!(touched(&[page("all", &["**"])], &["", "   ", "\t"]), Vec::<String>::new());
    }

    #[test]
    fn pages_for_touches_empty_returns_empty() {
        assert!(touched(&[page("a", &["src/**"])], &[]).is_empty());
    }

    #[test]
    fn pages_for_touches_no_match_returns_empty() {
        assert!(touched(&[page("a", &["src/**"])], &["docs/x.md"]).is_empty());
    }

    /// 없는 폴더 모양 touch 도 `src/analysis/**` 의 0 마디 맞춤으로 잡힌다.
    #[test]
    fn pages_for_touches_dir_touch_matches_trailing_double_star() {
        assert_eq!(touched(&[page("a", &["src/analysis/**"])], &["src/analysis"]), ["a"]);
    }

    /// 실재하는 폴더 touch 는 그 아래 파일로 펴서 파일 하나를 담는 페이지를 받는다.
    #[test]
    fn pages_for_touches_directory_expansion_matches_exact_file_cover() {
        let kit = declared();
        kit.write(".project_manager/tools/domain.py", "# covered\n");
        let pages = [page("domain-layer", &[".project_manager/tools/domain.py"])];
        let git = kit.git();
        let ctx = ctx(&kit, &git);
        assert_eq!(titles(&pages_for_touches(&ctx, &plain(&[".project_manager/tools"]), &pages).unwrap()), ["domain-layer"]);
        assert_eq!(uncovered_path_groups(&ctx, &plain(&[".project_manager/tools"]), &pages).unwrap(), [(".project_manager/tools".to_string(), vec![])]);
    }

    /// 여러 파일이 같은 페이지를 덮어도 결과는 페이지 하나다.
    #[test]
    fn pages_for_touches_directory_recall_dedups_page_after_multiple_files_expand() {
        let kit = declared();
        kit.write("src/a.py", "# a\n");
        kit.write("src/b.py", "# b\n");
        let pages = [page("owner", &["src/*.py"])];
        let git = kit.git();
        assert_eq!(titles(&pages_for_touches(&ctx(&kit, &git), &plain(&["src"]), &pages).unwrap()), ["owner"]);
    }

    /// 좌표 touch 는 같은 상대 경로라도 `repo: upstream` 이고 소유 checkout 이 슬롯과 같은 저장소인 페이지만 받는다. self 페이지만
    /// 맞으면 빈 결과와 repin 안내 줄이다.
    #[test]
    fn pages_for_repo_path_preserved_owner_filters_same_relative_path() {
        let kit = Kit::bare();
        let workspace = kit.root().join("work").join("project_manager_1");
        kit.init(&workspace);
        kit.upstream(&workspace.display().to_string());
        let pages = [owned("self", &["src/shared.py"], "self"), owned("upstream", &["src/shared.py"], "upstream")];
        let git = kit.git();
        let ctx = ctx(&kit, &git);
        let touch = slot_touch("src/shared.py", &workspace);
        assert_eq!(titles(&pages_for_repo_path(&ctx, &touch, &pages).unwrap()), ["upstream"]);
        assert_eq!(titles(&pages_for_touches(&ctx, &[touch.clone(), touch.clone()], &pages).unwrap()), ["upstream"]);
        assert!(kit.stderr().is_empty(), "{}", kit.stderr());
        assert!(pages_for_repo_path(&ctx, &touch, &pages[..1]).unwrap().is_empty());
        assert_eq!(kit.stderr(), "domain: touch 'src/shared.py' covers 는 일치하나 repo 채널이 self — repin 검토\n");
    }

    /// `test_uncovered_directory_files_preserve_normalized_repo_metadata` — 슬롯 폴더 touch 를 편 파일도 슬롯 좌표로 판정해, 다른
    /// 채널(self) 페이지가 빈틈을 숨기지 않는다. 빈틈 판정은 빠진 까닭 안내 줄을 내지 않는다.
    #[test]
    fn uncovered_directory_files_preserve_normalized_repo_metadata() {
        let kit = Kit::bare();
        let workspace = kit.root().join("work").join("repo_1");
        kit.init(&workspace);
        write_file(&workspace.join("src").join("covered.py"), "# covered\n");
        write_file(&workspace.join("src").join("gap.py"), "# gap\n");
        kit.commit(&workspace, "seed");
        kit.upstream(&workspace.display().to_string());
        let pages = [owned("upstream", &["src/covered.py"], "upstream"), owned("self", &["src/gap.py"], "self")];
        let git = kit.git();
        let ctx = ctx(&kit, &git);
        let touch = slot_touch("src", &workspace);
        assert_eq!(titles(&pages_for_touches(&ctx, &[touch.clone()], &pages).unwrap()), ["upstream"]);
        let before = kit.stderr();
        assert_eq!(uncovered_path_groups(&ctx, &[touch.clone(), touch], &pages).unwrap(), [("src".to_string(), vec!["src/gap.py".to_string()]), ("src".to_string(), vec![])]);
        assert_eq!(kit.stderr(), before, "빈틈 판정이 안내 줄을 냈다");
    }

    /// 묶음 키는 (저장소, 경로) — 같은 상대 경로라도 좌표 없는 touch 와 슬롯 touch 는 따로 센다. 공백만인 touch 는 건너뛴다.
    #[test]
    fn uncovered_path_groups_key_by_repository_and_path() {
        let kit = Kit::bare();
        let workspace = kit.root().join("work").join("repo_1");
        std::fs::create_dir_all(&workspace).unwrap();
        let git = kit.git();
        let ctx = ctx(&kit, &git);
        let touches = [RepoPath::Plain("src/x.py".into()), slot_touch("src/x.py", &workspace), RepoPath::Plain("  ".into()), RepoPath::Plain(" src/x.py ".into())];
        assert_eq!(
            uncovered_path_groups(&ctx, &touches, &[]).unwrap(),
            [("src/x.py".to_string(), vec!["src/x.py".to_string()]), ("src/x.py".to_string(), vec!["src/x.py".to_string()]), ("src/x.py".to_string(), vec![])]
        );
    }

    /// 같은 bare 의 다른 슬롯(연결 작업 트리)은 같은 저장소로 받는다.
    #[test]
    fn pages_for_repo_path_same_bare_linked_worktree_slots_match_repository_identity() {
        let kit = Kit::bare();
        let seed = kit.dir.path().join("seed");
        kit.init(&seed);
        write_file(&seed.join("src").join("shared.py"), "s\n");
        kit.commit(&seed, "seed");
        let bare = kit.dir.path().join("repo.git");
        kit.sh(kit.dir.path(), &["clone", "-q", "--bare", &crate::paths::display(&seed), &crate::paths::display(&bare)]);
        let (slot_a, slot_b) = (kit.root().join("work").join("repo_1"), kit.root().join("work").join("repo_2"));
        kit.sh(&bare, &["worktree", "add", "-q", "--detach", &crate::paths::display(&slot_a), "main"]);
        kit.sh(&bare, &["worktree", "add", "-q", "--detach", &crate::paths::display(&slot_b), "main"]);
        kit.upstream(&slot_b.display().to_string());
        let pages = [owned("same-repository", &["src/shared.py"], "upstream")];
        let git = kit.git();
        let ctx = ctx(&kit, &git);
        assert_eq!(titles(&pages_for_repo_path(&ctx, &slot_touch("src/shared.py", &slot_a), &pages).unwrap()), ["same-repository"]);
    }

    /// 소유 checkout 이 다른 저장소면 빼고, 첫 쌍을 안내 줄로 낸다.
    #[test]
    fn pages_for_repo_path_other_repository_is_filtered_with_a_notice() {
        let kit = Kit::bare();
        let workspace = kit.root().join("work").join("project_manager_1");
        kit.init(&workspace);
        let other = kit.dir.path().join("other");
        kit.init(&other);
        kit.upstream(&other.display().to_string());
        let git = kit.git();
        let ctx = ctx(&kit, &git);
        let pages = [owned("upstream", &["src/shared.py"], "upstream")];
        assert!(pages_for_repo_path(&ctx, &slot_touch("src/shared.py", &workspace), &pages).unwrap().is_empty());
        let (workspace, other) = (resolve_lenient(&workspace).unwrap(), resolve_lenient(&other).unwrap());
        assert_eq!(
            kit.stderr(),
            format!("domain: touch 'src/shared.py' repo('project_manager') workspace={}와 페이지 소유 checkout={}의 저장소 정체성이 다름 — 타 repo 매칭 제외\n", display(&workspace), display(&other))
        );
    }

    /// 소유 checkout 을 풀지 못하면(upstream 미설정) 빼고 사유를 안내한다. 슬롯 저장소 정체성 확인 실패는 엔진 오류다.
    #[test]
    fn pages_for_repo_path_unresolved_owner_is_filtered_with_a_notice() {
        let kit = Kit::bare();
        let workspace = kit.root().join("work").join("project_manager_1");
        kit.init(&workspace);
        let git = kit.git();
        let ctx = ctx(&kit, &git);
        let pages = [owned("upstream", &["src/shared.py"], "upstream")];
        assert!(pages_for_repo_path(&ctx, &slot_touch("src/shared.py", &workspace), &pages).unwrap().is_empty());
        assert_eq!(kit.stderr(), "domain: touch 'src/shared.py' repo('project_manager') covers 는 일치하나 소유 checkout 미해소 — 매칭 제외 (local.conf upstream.path 미설정으로 소유 repo 미해소)\n");
        let not_repo = kit.dir.path().join("plain");
        std::fs::create_dir_all(&not_repo).unwrap();
        kit.upstream(&kit.root().join("work").join("project_manager_1").display().to_string());
        let fresh = ctx_fresh(&kit, &git);
        assert!(pages_for_repo_path(&fresh, &slot_touch("src/shared.py", &not_repo), &pages).is_err());
    }

    /// 좌표 touch 의 폴더는 홈 뿌리가 아니라 슬롯 폴더 기준으로 편다.
    #[test]
    fn pages_for_repo_path_expands_directory_in_the_slot() {
        let kit = Kit::bare();
        let workspace = kit.root().join("work").join("project_manager_1");
        kit.init(&workspace);
        write_file(&workspace.join("pkg").join("inner.py"), "i\n");
        kit.upstream(&workspace.display().to_string());
        let git = kit.git();
        let ctx = ctx(&kit, &git);
        let pages = [owned("inner", &["pkg/inner.py"], "upstream")];
        assert_eq!(titles(&pages_for_repo_path(&ctx, &slot_touch("pkg", &workspace), &pages).unwrap()), ["inner"]);
        assert!(pages_for_path(&ctx, "pkg", &pages).unwrap().is_empty(), "홈 뿌리에는 pkg 가 없다");
    }

    /// 소유 해소 기억이 없는 새 맥락(같은 홈).
    fn ctx_fresh<'a>(kit: &'a Kit, runner: &'a dyn GitRunner) -> DocCtx<'a> {
        DocCtx::new(&kit.home, &kit.env, &kit.out, runner)
    }
}
