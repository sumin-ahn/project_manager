//! touch 경로와 domain 페이지 covers 대조 (Python `app/doc_affected.py` 가운데 좌표 없는 touch 의 갈래).
//!
//! 실재하는 폴더 touch 는 checkout 의 파일 단위로 펼치고(추적분과 무시되지 않은 미추적분) 파일마다 covers 글롭을 맞춘다.
//! 좌표가 있는 touch(`NormalizedRepoPath`)의 소유 저장소 대조는 4단계 몫이다.

use crate::doc_page_store::Page;
use crate::freshness_lint::DocCtx;
use crate::fs::is_dir;
use crate::paths::resolve_lenient;
use crate::repo_files::{list_repo_owned_files, RepoFileMode};
use pm_core::doc_pages::path_matches_covers;
use pm_core::exit::EngineError;
use pm_pycompat::pyfmt::py_strip;
use std::path::{PathBuf, MAIN_SEPARATOR};

/// touch 글의 정규화 — OS 구분자와 역사선을 `/` 로, 앞 `./` 를 모두 뗀다.
fn posix_touch(touch: &str) -> String {
    let mut norm = touch.replace(MAIN_SEPARATOR, "/").replace('\\', "/");
    while let Some(rest) = norm.strip_prefix("./") {
        norm = rest.to_string();
    }
    norm
}

/// `_directory_touch_location(home, touch)` — 실재하고 checkout 안에 있는 폴더 touch 의 (checkout, 폴더, norm). 경로 풀기의
/// OS 오류·고리 링크는 엔진 오류다(Python 은 파일 touch 로 본다, T-1111 실패 자리 22).
fn directory_touch_location(ctx: &DocCtx, touch: &str) -> Result<Option<(PathBuf, String)>, EngineError> {
    let norm = posix_touch(touch);
    let norm = norm.trim_end_matches('/');
    if norm.is_empty() {
        return Ok(None);
    }
    let checkout = resolve_lenient(&ctx.home.root)?;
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

/// `_files_for_directory_touch(home, touch)` — 폴더 touch 는 checkout 기준 파일들로, 그 밖은 touch 그대로. 펼친 결과는 명령
/// 하나 안에서 다시 쓴다.
fn files_for_directory_touch(ctx: &DocCtx, touch: &str) -> Result<Vec<String>, EngineError> {
    let Some((checkout, norm)) = directory_touch_location(ctx, touch)? else { return Ok(vec![touch.to_string()]) };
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
    let candidates: Vec<String> = files_for_directory_touch(ctx, path)?.iter().map(|candidate| posix_touch(candidate)).collect();
    Ok(pages.iter().filter(|page| candidates.iter().any(|candidate| path_matches_covers(candidate, &page.covers))).collect())
}

/// `uncovered_paths(home, touches, pages)` — 어느 페이지 covers 에도 잡히지 않은 파일 전체(발견 차례, 같은 경로는 하나).
pub fn uncovered_paths(ctx: &DocCtx, touches: &[String], pages: &[Page]) -> Result<Vec<String>, EngineError> {
    let mut seen: Vec<String> = Vec::new();
    let mut uncovered = Vec::new();
    for touch in touches {
        let norm = py_strip(touch);
        if norm.is_empty() {
            continue;
        }
        for candidate in files_for_directory_touch(ctx, norm)? {
            if seen.contains(&candidate) {
                continue;
            }
            seen.push(candidate.clone());
            if pages_for_path(ctx, &candidate, pages)?.is_empty() {
                uncovered.push(candidate);
            }
        }
    }
    Ok(uncovered)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc_page_store::{load_pages, Owner};
    use crate::freshness_lint::testkit::{ctx, Kit};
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

    // ── test_domain.py: uncovered_paths ──

    fn gaps(touches: &[&str], pages: &[Page]) -> Vec<String> {
        let kit = Kit::bare();
        let git = ScriptedGit::new();
        let touches: Vec<String> = touches.iter().map(|touch| touch.to_string()).collect();
        uncovered_paths(&ctx(&kit, &git), &touches, pages).unwrap()
    }

    fn gap_pages() -> Vec<Page> {
        vec![page("analysis", &["src/analysis/**"])]
    }

    #[test]
    fn uncovered_paths_excludes_covered() {
        assert!(gaps(&["src/analysis/x.py"], &gap_pages()).is_empty());
    }

    #[test]
    fn uncovered_paths_includes_uncovered() {
        assert_eq!(gaps(&["src/core/y.py"], &gap_pages()), ["src/core/y.py"]);
    }

    #[test]
    fn uncovered_paths_mixed_keeps_only_gaps() {
        assert_eq!(gaps(&["src/analysis/x.py", "src/core/y.py", "docs/readme.md"], &gap_pages()), ["src/core/y.py", "docs/readme.md"]);
    }

    #[test]
    fn uncovered_paths_dedups() {
        assert_eq!(gaps(&["src/core/y.py", "src/core/y.py"], &gap_pages()), ["src/core/y.py"]);
    }

    #[test]
    fn uncovered_paths_empty_returns_empty() {
        assert!(gaps(&[], &gap_pages()).is_empty());
    }

    /// 바꿔 옮김: touch 는 글 목록이라 글 아닌 값은 형으로 막히고, 빈 글·공백 글은 건너뛴다.
    #[test]
    fn uncovered_paths_drops_non_string_and_blank() {
        assert_eq!(gaps(&["src/core/y.py", "  ", ""], &gap_pages()), ["src/core/y.py"]);
    }

    #[test]
    fn uncovered_paths_no_pages_all_uncovered() {
        assert_eq!(gaps(&["a/b.py", "c/d.py"], &[]), ["a/b.py", "c/d.py"]);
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
        assert_eq!(uncovered_paths(&ctx, &["src".to_string()], &pages).unwrap(), ["src/nested/new.py"]);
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
        assert_eq!(files_for_directory_touch(&ctx, "src").unwrap(), want);
        assert_eq!(files_for_directory_touch(&ctx, "src").unwrap(), want);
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
            uncovered_paths(&ctx(&kit, &git), &["entries".to_string()], &[]).unwrap(),
            ["entries/dangling", "entries/directory-link", "entries/submodule"]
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
        assert_eq!(files_for_directory_touch(&ctx(&kit, &git), "pkg*").unwrap(), ["pkg*/literal.py"]);
    }
}
