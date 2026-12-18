//! domain 페이지 staleness 판정 (Python `app/doc_staleness.py`): covers 의 관찰 가능성 분할, 다른 저장소 소유 페이지의 없는
//! 최상위 계층, `updated` 뒤 covers 커밋 유무.
//!
//! git 판정은 `DocGit` 의 일괄 조회로 푼다(문서·글롭마다 git 을 부르지 않는다).

use crate::doc_git::Identity;
use crate::doc_page_store::{Owner, Page};
use crate::freshness_lint::{DocCtx, OWNER_UPSTREAM};
use crate::fs::{is_dir, FsError};
use crate::paths::{display, resolve_lenient};
use pm_core::doc_pages::{covers_glob_pathspec, parse_commit_date, parse_updated_date};
use pm_core::exit::EngineError;
use pm_pycompat::pyfmt::py_strip;
use std::path::{Path, PathBuf};

const DOC_GIT_ERROR: &str = crate::doc_git::DOC_GIT_ERROR;

/// `covers_pathspecs` 의 분할 — 모두 원본 글롭 글.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CoversSplit {
    /// HEAD 트리에 있거나 고정 커밋 뒤 바뀜.
    pub present: Vec<String>,
    /// HEAD 트리에 없고 고정 커밋 뒤 바뀜도 없음.
    pub absent: Vec<String>,
    /// 지원 밖 꼴.
    pub unmappable: Vec<String>,
}

/// 저장소 정체(`--git-common-dir` 을 저장소 폴더 기준으로 풀어 `resolve` 한 경로). 정체 확인이 실패하면 DocGitError 다.
fn repository_identity(ctx: &DocCtx, checkout: &Path) -> Result<PathBuf, EngineError> {
    let resolved = resolve_lenient(checkout)?;
    let Identity::Repo { common_dir, .. } = ctx.git.identity(&resolved)? else {
        return Err(EngineError::new(DOC_GIT_ERROR, format!("git rev-parse 실패: 저장소가 아님 ({})", display(&resolved))));
    };
    let text = py_strip(&common_dir);
    if text.is_empty() {
        return Err(EngineError::new(DOC_GIT_ERROR, format!("git rev-parse 출력 해석 실패: common-dir 이 비었음 ({})", display(&resolved))));
    }
    let common = PathBuf::from(text);
    let common = resolve_lenient(&if common.is_absolute() { common } else { resolved.join(common) })?;
    if !is_dir(&common)? {
        return Err(EngineError::new(DOC_GIT_ERROR, format!("git common-dir 디렉토리 부재: {} ({})", display(&common), display(&resolved))));
    }
    Ok(common)
}

/// `_same_repository_checkouts(touch, page)` — 두 checkout 이 같은 git common-dir 을 쓰는가.
pub fn same_repository_checkouts(ctx: &DocCtx, one: &Path, other: &Path) -> Result<bool, EngineError> {
    Ok(repository_identity(ctx, one)? == repository_identity(ctx, other)?)
}

/// `_missing_foreign_hierarchy(home, glob, covers, owner_repo)` — `repo: upstream` 페이지의 글롭이 별개 저장소에 있고 그
/// 최상위 글자 그대로 계층이 이 홈에 없는가.
fn missing_foreign_hierarchy(ctx: &DocCtx, glob: &str, page_owner: &Owner, owner_repo: &Path) -> Result<bool, EngineError> {
    if *page_owner != Owner::Text(OWNER_UPSTREAM.into()) {
        return Ok(false);
    }
    if same_repository_checkouts(ctx, &ctx.home.root, owner_repo)? {
        return Ok(false);
    }
    let value = py_strip(glob);
    let Some((top, _)) = value.split_once('/') else { return Ok(false) };
    if top.is_empty() || top.contains('*') {
        return Ok(false);
    }
    let path = ctx.home.root.join(top);
    match std::fs::metadata(&path) {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(FsError::io(error, &path).into()),
    }
}

/// `covers_pathspecs(home, covers, repo=, verified_at=)` — 빈 글롭은 빼고, 지원 밖 꼴은 `unmappable`, 나머지는 관찰 가능성으로
/// 나눈다. HEAD 에 커밋이 없는 저장소의 글롭은 어느 쪽에도 넣지 않는다.
pub fn covers_pathspecs(ctx: &DocCtx, page: &Page, repo: &Path, full_oid: &str) -> Result<CoversSplit, EngineError> {
    let mut split = CoversSplit::default();
    for glob in &page.covers {
        if py_strip(glob).is_empty() {
            continue;
        }
        if covers_glob_pathspec(glob).is_none() {
            split.unmappable.push(glob.clone());
            continue;
        }
        match ctx.git.observable(repo, full_oid, glob)? {
            None => continue,
            Some(true) => split.present.push(glob.clone()),
            Some(false) => {
                if !missing_foreign_hierarchy(ctx, glob, &page.repo, repo)? {
                    split.absent.push(glob.clone());
                }
            }
        }
    }
    Ok(split)
}

/// `page_stale(home, page)` — covers 코드의 마지막 커밋 날짜가 `updated` 보다 뒤인가. None 은 판정 불가(covers 없음,
/// `updated` 못 읽음, 지원 꼴 글롭 없음, 소유 저장소 미해소(`repo` None), HEAD 에 커밋이 없는 저장소, 맞는 커밋 없음)다.
pub fn page_stale(ctx: &DocCtx, page: &Page, repo: Option<&Path>) -> Result<Option<bool>, EngineError> {
    if page.covers.is_empty() {
        return Ok(None);
    }
    let Some(updated) = parse_updated_date(&page.updated) else { return Ok(None) };
    let globs: Vec<String> = page.covers.iter().filter(|glob| covers_glob_pathspec(glob).is_some()).cloned().collect();
    if globs.is_empty() {
        return Ok(None);
    }
    let Some(repo) = repo else { return Ok(None) };
    let Some(output) = ctx.git.last_commit_date(repo, &globs)? else { return Ok(None) };
    if py_strip(&output).is_empty() {
        return Ok(None);
    }
    let Some(committed) = parse_commit_date(&output) else {
        return Err(EngineError::new(
            DOC_GIT_ERROR,
            format!("git log 출력 해석 실패: 커밋 날짜를 읽지 못함 {output:?} ({})", display(repo)),
        ));
    };
    Ok(Some(committed > updated))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc_lint::lint_domain_freshness;
    use crate::freshness_lint::testkit::{ctx, write_file, Kit};
    use crate::git::scripted::{ok, ScriptedGit};
    use crate::git::GitRunner;
    use pm_core::doc_pages::{escape_glob_literals, path_matches_covers};
    use pm_pycompat::pyyaml::Value;

    fn page(covers: &[&str], updated: Value, owner: &str) -> Page {
        Page {
            path: PathBuf::from("/d/p.md"),
            title: Value::Str("p".into()),
            page_type: Value::Str("concept".into()),
            covers: covers.iter().map(|glob| glob.to_string()).collect(),
            derived: false,
            updated,
            status: None,
            verified_at: None,
            repo: Owner::Text(owner.into()),
        }
    }

    /// `covers_pathspecs` 의 (present, absent, unmappable).
    fn split(kit: &Kit, runner: &dyn GitRunner, covers: &[&str], pin: &str) -> (Vec<String>, Vec<String>, Vec<String>) {
        let split = covers_pathspecs(&ctx(kit, runner), &page(covers, Value::Null, "self"), kit.root(), pin).unwrap();
        (split.present, split.absent, split.unmappable)
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    /// `git ls-files -- <조건>` 의 줄(Python `_ls`).
    fn ls(kit: &Kit, spec: &str) -> Vec<String> {
        kit.sh(kit.root(), &["-c", "core.quotePath=false", "ls-files", "--", spec]).lines().map(str::to_string).collect()
    }

    /// 기본 저장소: `src/mod/x.py` 를 고정 커밋에 두고, `changed` 면 고정 뒤에 바꾼다.
    fn module_repo(changed: bool) -> (Kit, String) {
        let kit = Kit::new();
        kit.write("src/mod/x.py", "1\n");
        kit.write("src/old/gone.py", "old\n");
        let pin = kit.commit(kit.root(), "pin");
        if changed {
            kit.write("src/mod/x.py", "2\n");
        }
        std::fs::remove_dir_all(kit.root().join("src/old")).unwrap();
        kit.commit(kit.root(), "after pin");
        (kit, pin)
    }

    // ── test_domain_freshness.py: covers 관찰 가능성 ──

    #[test]
    fn covers_pathspecs_tracked_is_present() {
        let (kit, pin) = module_repo(false);
        let git = kit.git();
        assert_eq!(split(&kit, &git, &["src/mod/**"], &pin), (strings(&["src/mod/**"]), vec![], vec![]));
    }

    #[test]
    fn covers_pathspecs_deleted_after_pin_is_present() {
        let (kit, pin) = module_repo(false);
        let git = kit.git();
        assert_eq!(split(&kit, &git, &["src/old/**"], &pin), (strings(&["src/old/**"]), vec![], vec![]));
    }

    #[test]
    fn covers_pathspecs_never_or_pre_pin_is_absent() {
        let kit = Kit::new();
        kit.write("src/gone/a.py", "x\n");
        kit.commit(kit.root(), "before pin");
        std::fs::remove_dir_all(kit.root().join("src/gone")).unwrap();
        kit.write("keep.txt", "k\n");
        let pin = kit.commit(kit.root(), "pin");
        let git = kit.git();
        let (present, mut absent, unmappable) = split(&kit, &git, &["templates/codex/**", "src/gone/**"], &pin);
        absent.sort();
        assert_eq!((present, absent, unmappable), (vec![], strings(&["src/gone/**", "templates/codex/**"]), vec![]));
    }

    #[test]
    fn covers_pathspecs_distinguishes_present_from_absent() {
        let (kit, pin) = module_repo(false);
        let git = kit.git();
        assert_eq!(split(&kit, &git, &["src/mod/**", "templates/codex/**"], &pin), (strings(&["src/mod/**"]), strings(&["templates/codex/**"]), vec![]));
    }

    #[test]
    fn covers_pathspecs_blank_glob_is_skipped() {
        let (kit, pin) = module_repo(false);
        let git = kit.git();
        assert_eq!(split(&kit, &git, &["  ", "src/mod/**"], &pin), (strings(&["src/mod/**"]), vec![], vec![]));
    }

    #[test]
    fn covers_pathspecs_unsupported_glob_is_unmappable() {
        let (kit, pin) = module_repo(false);
        let git = kit.git();
        assert_eq!(split(&kit, &git, &["**.py", "src/mod/**"], &pin), (strings(&["src/mod/**"]), vec![], strings(&["**.py"])));
    }

    #[test]
    fn covers_pathspecs_repo_outside_is_unmappable() {
        let (kit, pin) = module_repo(false);
        let git = kit.git();
        let (present, _absent, mut unmappable) = split(&kit, &git, &["/abs/**", "../up/**", "src/mod/**"], &pin);
        unmappable.sort();
        assert_eq!((present, unmappable), (strings(&["src/mod/**"]), strings(&["../up/**", "/abs/**"])));
    }

    /// 바꿔 옮김(`covers_pathspecs_git_error_skips_pathspec`): 커밋 없는 저장소만 그 글롭을 어느 쪽에도 넣지 않고, 커밋 있는
    /// 저장소의 git 실패는 DocGitError 다.
    #[test]
    fn covers_pathspecs_git_error_skips_pathspec() {
        let kit = Kit::new();
        let git = kit.git();
        assert_eq!(split(&kit, &git, &["src/mod/**"], &"a".repeat(40)), (vec![], vec![], vec![]));
        let (kit, pin) = module_repo(false);
        let mut history = vec!["-c", "core.quotePath=true", "-c", "log.diffMerges=separate", "-c", "diff.relative=false", "log"];
        history.extend(["--no-color", "--no-renames", "--no-show-signature", "--ignore-submodules=none", "--root", "-m", "--raw", "-t"]);
        history.extend([pm_core::git_history::BATCH_LOG_FORMAT, "--skip=0", "--max-count=256", "HEAD"]);
        let failing = ScriptedGit::new()
            .answer(&history, || ok(128, "", "fatal: bad object"))
            .answer(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"], || ok(0, "x\n", ""));
        let error = covers_pathspecs(&ctx(&kit, &failing), &page(&["src/mod/**"], Value::Null, "self"), kit.root(), &pin).unwrap_err();
        assert_eq!(error.kind, DOC_GIT_ERROR);
    }

    /// 바꿔 옮김(`covers_pathspecs_passes_original_glob_as_magic_pathspec`): 원본 글롭이 `:(glob)` 조건이 되고(손실 접두가 아님)
    /// 그 조건은 `src` 밖의 같은 폴더 파일을 맞추지 않는다.
    #[test]
    fn covers_pathspecs_passes_original_glob_as_magic_pathspec() {
        assert_eq!(covers_glob_pathspec("src/*.py").as_deref(), Some(":(glob)src/*.py"));
        let kit = Kit::new();
        kit.write("src/nested/x.txt", "x\n");
        let pin = kit.commit(kit.root(), "init");
        let git = kit.git();
        assert_eq!(split(&kit, &git, &["src/*.py"], &pin), (vec![], strings(&["src/*.py"]), vec![]));
        kit.write("src/a.py", "a\n");
        kit.commit(kit.root(), "add");
        let git = kit.git();
        assert_eq!(split(&kit, &git, &["src/*.py"], &pin), (strings(&["src/*.py"]), vec![], vec![]));
    }

    #[test]
    fn literal_question_mark_not_treated_as_wildcard() {
        let kit = Kit::new();
        kit.write("src/fooX.py", "x\n");
        let pin = kit.commit(kit.root(), "init");
        assert!(ls(&kit, ":(glob)src/foo?.py").contains(&"src/fooX.py".to_string()));
        assert!(ls(&kit, &covers_glob_pathspec("src/foo?.py").unwrap()).is_empty());
        let git = kit.git();
        assert_eq!(split(&kit, &git, &["src/foo?.py"], &pin), (vec![], strings(&["src/foo?.py"]), vec![]));
    }

    #[test]
    fn literal_brackets_not_treated_as_charclass() {
        let kit = Kit::new();
        kit.write("src/a.py", "x\n");
        let pin = kit.commit(kit.root(), "init");
        if !cfg!(windows) {
            // Git for Windows 는 이스케이프한 대괄호도 문자 부류로 읽는다(다른 동작 2) — 두 git 질문은 Linux 의 뜻만 본다.
            assert!(ls(&kit, ":(glob)src/[ab].py").contains(&"src/a.py".to_string()));
            assert!(ls(&kit, &covers_glob_pathspec("src/[ab].py").unwrap()).is_empty());
        }
        let git = kit.git();
        assert_eq!(split(&kit, &git, &["src/[ab].py"], &pin), (vec![], strings(&["src/[ab].py"]), vec![]));
    }

    /// `?` 가 든 이름은 index 로만 넣는다. Git for Windows 는 그 이름을 index 에 받지 않아(`Invalid path`) Python 시험처럼
    /// POSIX 에서만 돈다.
    #[cfg(unix)]
    #[test]
    fn literal_special_char_file_matched_when_present() {
        let kit = Kit::new();
        kit.write("keep.txt", "k\n");
        kit.sh(kit.root(), &["add", "keep.txt"]);
        let blob = py_strip(&kit.sh(kit.root(), &["hash-object", "-w", "keep.txt"])).to_string();
        kit.sh(kit.root(), &["update-index", "--add", "--cacheinfo", &format!("100644,{blob},src/q?.py")]);
        let pin = commit_index(&kit, "init");
        let git = kit.git();
        assert_eq!(split(&kit, &git, &["src/q?.py"], &pin), (strings(&["src/q?.py"]), vec![], vec![]));
    }

    /// index 그대로 커밋한다(`add -A` 없이).
    #[cfg(unix)]
    fn commit_index(kit: &Kit, message: &str) -> String {
        let date = "1767225660 +0000";
        let output = kit.run(kit.root(), &["commit", "-q", "-m", message], &[("GIT_AUTHOR_DATE", date), ("GIT_COMMITTER_DATE", date)]);
        assert_eq!(output.code, 0, "{}", output.stderr);
        py_strip(&kit.sh(kit.root(), &["rev-parse", "HEAD"])).to_string()
    }

    const PROP_FILES: [&str; 12] = [
        "top.txt", "axb", "a.py", "src/b.py", "src/foo", "src/nested/c.py", "src/nested/deep/d.py", "pkg/e.py", "x.py", "src/x.py",
        "src/a/x.py", "src/sub.py.bak",
    ];
    const PROP_EQUIVALENT_GLOBS: [&str; 10] =
        ["src/b.py", "src/a/x.py", "src/**", "src/nested/**", "src/*.py", "src/*", "*.py", "**/x.py", "src/**/x.py", "**/*.py"];

    fn prop_repo(files: &[&str]) -> Kit {
        let kit = Kit::new();
        for file in files {
            kit.write(file, "x\n");
        }
        kit.commit(kit.root(), "init");
        kit
    }

    #[test]
    fn supported_globs_match_git_equivalently() {
        let kit = prop_repo(&PROP_FILES);
        for glob in PROP_EQUIVALENT_GLOBS {
            let spec = covers_glob_pathspec(glob).unwrap_or_else(|| panic!("{glob}"));
            let mut git_set = ls(&kit, &spec);
            git_set.sort();
            let mut ours: Vec<String> = PROP_FILES.iter().filter(|f| path_matches_covers(f, &[glob.to_string()])).map(|f| f.to_string()).collect();
            ours.sort();
            assert_eq!(ours, git_set, "{glob}");
        }
    }

    #[test]
    fn wildcard_prefix_trailing_starstar_divergence_refused() {
        let files = ["top.py", "axb", "src/foo", "src/b.py", "src/nested/c.py"];
        let kit = prop_repo(&files);
        for (glob, ours_only) in [("*/**", &["axb", "top.py"][..]), ("a*b/**", &["axb"][..]), ("src/*/**", &["src/foo", "src/b.py"][..])] {
            let git_set = ls(&kit, &format!(":(glob){}", escape_glob_literals(glob)));
            let ours: Vec<&str> = files.iter().copied().filter(|f| path_matches_covers(f, &[glob.to_string()])).collect();
            for only in ours_only {
                assert!(ours.contains(only) && !git_set.contains(&only.to_string()), "{glob}: {ours:?} {git_set:?}");
            }
            assert_eq!(covers_glob_pathspec(glob), None, "{glob}");
        }
    }

    #[test]
    fn bare_dir_exact_path_git_subtree() {
        let kit = prop_repo(&["src/b.py"]);
        assert_eq!(ls(&kit, &covers_glob_pathspec("src").unwrap()), ["src/b.py"]);
        assert!(!path_matches_covers("src/b.py", &["src".to_string()]));
    }

    #[test]
    fn non_boundary_starstar_mistranslation_refused() {
        let kit = prop_repo(&["src/nested/deep.py", "top.py"]);
        assert!(path_matches_covers("src/nested/deep.py", &["**.py".to_string()]));
        assert!(!ls(&kit, ":(glob)**.py").contains(&"src/nested/deep.py".to_string()));
        assert_eq!(covers_glob_pathspec("**.py"), None);
    }

    #[test]
    fn staged_add_not_in_head_is_absent() {
        let kit = Kit::new();
        kit.write("src/committed.py", "x\n");
        let pin = kit.commit(kit.root(), "init");
        kit.write("src/staged.py", "n\n");
        kit.sh(kit.root(), &["add", "src/staged.py"]);
        assert!(ls(&kit, ":(glob)src/*.py").contains(&"src/staged.py".to_string()));
        let git = kit.git();
        assert_eq!(split(&kit, &git, &["src/staged.py"], &pin), (vec![], strings(&["src/staged.py"]), vec![]));
    }

    #[test]
    fn staged_delete_stays_present() {
        let kit = Kit::new();
        kit.write("src/keep.py", "x\n");
        let pin = kit.commit(kit.root(), "init");
        kit.sh(kit.root(), &["rm", "-q", "--cached", "src/keep.py"]);
        assert!(!ls(&kit, ":(glob)src/*.py").contains(&"src/keep.py".to_string()));
        let git = kit.git();
        assert_eq!(split(&kit, &git, &["src/keep.py"], &pin), (strings(&["src/keep.py"]), vec![], vec![]));
    }

    #[test]
    fn sha256_repo_head_tree_judgment() {
        let kit = Kit::bare();
        kit.sh(kit.root(), &["init", "-q", "--object-format=sha256"]);
        kit.sh(kit.root(), &["symbolic-ref", "HEAD", "refs/heads/main"]);
        kit.write("src/committed.py", "x\n");
        let pin = kit.commit(kit.root(), "init");
        assert_eq!(pin.len(), 64);
        let git = kit.git();
        assert_eq!(split(&kit, &git, &["src/committed.py"], &pin), (strings(&["src/committed.py"]), vec![], vec![]));
        kit.write("src/staged.py", "n\n");
        kit.sh(kit.root(), &["add", "src/staged.py"]);
        let git = kit.git();
        assert_eq!(split(&kit, &git, &["src/staged.py"], &pin), (vec![], strings(&["src/staged.py"]), vec![]));
    }

    // ── test_domain_freshness.py: 다른 저장소 소유 페이지의 없는 최상위 계층 ──

    fn upstream_page(kit: &Kit, glob: &str, pin: &str, title: &str) {
        kit.page("p.md", &format!("title: {title}\ntype: concept\ncovers:\n  - \"{glob}\"\nverified_at: {pin}\nrepo: upstream"), "\nbody\n");
    }

    #[test]
    fn downstream_omits_absent_upstream_only_hierarchy() {
        let kit = Kit::new();
        let owner = kit.dir.path().join("owner");
        kit.init(&owner);
        write_file(&owner.join("seed.txt"), "owner\n");
        let pin = kit.commit(&owner, "owner pin");
        write_file(&owner.join("templates/opencode/plugin.js"), "plugin\n");
        upstream_page(&kit, "templates/opencode/plugin.js", &pin, "upstream adapter");
        kit.upstream(&display(&owner));
        kit.commit(kit.root(), "downstream page");
        assert!(!kit.root().join("templates").exists());
        let git = kit.git();
        assert_eq!(lint_domain_freshness(&ctx(&kit, &git)).unwrap(), []);
    }

    #[test]
    fn owner_repo_keeps_full_covers_validation() {
        let kit = Kit::new();
        kit.write("templates/opencode/plugin.js", "plugin\n");
        let pin = kit.commit(kit.root(), "owner pin");
        upstream_page(&kit, "templates/opencode/plugin.js", &pin, "owner adapter");
        kit.upstream(&display(kit.root()));
        kit.commit(kit.root(), "owner page");
        let git = kit.git();
        assert_eq!(lint_domain_freshness(&ctx(&kit, &git)).unwrap(), []);
        std::fs::remove_file(kit.root().join("templates/opencode/plugin.js")).unwrap();
        kit.commit(kit.root(), "delete covered path");
        let git = kit.git();
        let findings = lint_domain_freshness(&ctx(&kit, &git)).unwrap();
        assert_eq!(findings.iter().map(|f| f.kind.as_str()).collect::<Vec<_>>(), ["domain-stale"]);
    }

    #[test]
    fn downstream_existing_hierarchy_keeps_absent_finding() {
        let kit = Kit::new();
        let owner = kit.dir.path().join("owner");
        kit.init(&owner);
        write_file(&owner.join("seed.txt"), "owner\n");
        let pin = kit.commit(&owner, "owner pin");
        kit.write("src/existing.py", "present hierarchy\n");
        upstream_page(&kit, "src/removed.py", &pin, "upstream source");
        kit.upstream(&display(&owner));
        kit.commit(kit.root(), "downstream source page");
        let git = kit.git();
        let findings = lint_domain_freshness(&ctx(&kit, &git)).unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!((findings[0].label.as_str(), findings[0].kind.as_str()), ("upstream source", "domain-unverifiable"));
        assert!(findings[0].detail.contains("src/removed.py"));
    }

    /// 다른 저장소 판정의 `stat` 이 없음 밖 OS 오류를 내면 엔진 오류다(Python 은 거짓, 다른 동작 13). 이름 하나가 폴더가 아닌
    /// 파일 밑을 가리키는 최상위 계층(`file/…`)으로 만든다.
    #[test]
    fn foreign_hierarchy_stat_error_is_an_engine_error() {
        let kit = Kit::new();
        let owner = kit.dir.path().join("owner");
        kit.init(&owner);
        write_file(&owner.join("seed.txt"), "owner\n");
        let pin = kit.commit(&owner, "owner pin");
        upstream_page(&kit, "src/removed.py", &pin, "upstream source");
        kit.upstream(&display(&owner));
        kit.commit(kit.root(), "page");
        let git = kit.git();
        let ctx = ctx(&kit, &git);
        let page = Page { repo: Owner::Text(OWNER_UPSTREAM.into()), ..page(&["src/removed.py"], Value::Null, OWNER_UPSTREAM) };
        // 최상위 계층 이름에 NUL 이 든 글롭: `stat` 이 InvalidInput(없음이 아닌 오류)을 낸다.
        assert!(missing_foreign_hierarchy(&ctx, "bad\0name/x.py", &page.repo, &owner).is_err());
        assert!(missing_foreign_hierarchy(&ctx, "src/removed.py", &page.repo, &owner).unwrap());
    }

    // ── test_domain.py: page_stale ──

    /// covers `src/x/**` 에 날짜를 정한 커밋 하나가 있는 저장소.
    fn dated_repo(day: &str) -> Kit {
        let kit = Kit::new();
        kit.write("src/x/a.py", "a\n");
        kit.commit_with_date(kit.root(), "covers", day);
        kit.write("other.txt", "o\n");
        kit.commit_with_date(kit.root(), "unrelated later", "2026-12-31T00:00:00Z");
        kit
    }

    fn stale(kit: &Kit, runner: &dyn GitRunner, covers: &[&str], updated: Value) -> Result<Option<bool>, EngineError> {
        page_stale(&ctx(kit, runner), &page(covers, updated, "self"), Some(kit.root()))
    }

    fn text(value: &str) -> Value {
        Value::Str(value.into())
    }

    #[test]
    fn page_stale_newer_commit_is_true() {
        let kit = dated_repo("2026-06-20T10:00:00+09:00");
        let git = kit.git();
        assert_eq!(stale(&kit, &git, &["src/x/**"], text("2026-06-19")).unwrap(), Some(true));
    }

    #[test]
    fn page_stale_older_commit_is_false() {
        let kit = dated_repo("2026-06-18T10:00:00+09:00");
        let git = kit.git();
        assert_eq!(stale(&kit, &git, &["src/x/**"], text("2026-06-19")).unwrap(), Some(false));
    }

    #[test]
    fn page_stale_same_day_commit_is_false() {
        let kit = dated_repo("2026-06-19T23:59:00+09:00");
        let git = kit.git();
        assert_eq!(stale(&kit, &git, &["src/x/**"], text("2026-06-19")).unwrap(), Some(false));
    }

    #[test]
    fn page_stale_updated_as_date_object() {
        let date = Value::Date { year: 2026, month: 6, day: 19 };
        let kit = dated_repo("2026-06-20T00:00:00Z");
        let git = kit.git();
        assert_eq!(stale(&kit, &git, &["src/x/**"], date.clone()).unwrap(), Some(true));
        let kit = dated_repo("2026-06-18T00:00:00Z");
        let git = kit.git();
        assert_eq!(stale(&kit, &git, &["src/x/**"], date).unwrap(), Some(false));
    }

    /// 바꿔 옮김: git 종료 코드 실패 가운데 None 은 커밋 없는 저장소뿐이고, 커밋 있는 저장소의 실패는 DocGitError 다.
    #[test]
    fn page_stale_git_error_rc_returns_none() {
        let kit = Kit::new();
        let git = kit.git();
        assert_eq!(stale(&kit, &git, &["src/x/**"], text("2026-06-19")).unwrap(), None);
    }

    #[test]
    fn page_stale_git_empty_output_returns_none() {
        let kit = dated_repo("2026-06-20T00:00:00Z");
        let git = kit.git();
        assert_eq!(stale(&kit, &git, &["never/**"], text("2026-06-19")).unwrap(), None);
    }

    #[test]
    fn page_stale_empty_covers_returns_none() {
        let kit = Kit::new();
        let git = ScriptedGit::new();
        assert_eq!(stale(&kit, &git, &[], text("2026-06-19")).unwrap(), None);
        assert!(git.calls.borrow().is_empty());
    }

    #[test]
    fn page_stale_broken_updated_returns_none() {
        let kit = Kit::new();
        let git = ScriptedGit::new();
        for bad in [text("not-a-date"), text(""), Value::Null] {
            assert_eq!(stale(&kit, &git, &["src/x/**"], bad).unwrap(), None);
        }
        assert!(git.calls.borrow().is_empty());
    }

    #[test]
    fn page_stale_all_unmappable_covers_returns_none() {
        let kit = Kit::new();
        let git = ScriptedGit::new();
        assert_eq!(stale(&kit, &git, &["src/**.py", "a**b"], text("2026-06-19")).unwrap(), None);
        assert!(git.calls.borrow().is_empty());
    }

    /// 실행기 오류(git 없음)는 None 으로 접지 않고 엔진 오류로 전한다.
    #[test]
    fn page_stale_runner_raises_returns_none() {
        let kit = Kit::new();
        let failing = ScriptedGit::new().answer(&history_head_argv(), || Err(crate::git::GitError::Missing));
        assert_eq!(stale(&kit, &failing, &["src/x/**"], text("2026-06-19")).unwrap_err().kind, "FileNotFoundError");
    }

    fn history_head_argv() -> Vec<&'static str> {
        let mut argv = vec!["-c", "core.quotePath=true", "-c", "log.diffMerges=separate", "-c", "diff.relative=false", "log"];
        argv.extend(["--no-color", "--no-renames", "--no-show-signature", "--ignore-submodules=none", "--root", "-m", "--raw", "-t"]);
        argv.extend([pm_core::git_history::BATCH_LOG_FORMAT, "--skip=0", "--max-count=256", "HEAD"]);
        argv
    }

    /// 여러 글롭은 원본 글롭의 `:(glob)` 조건 합집합으로 한 질문에 묻는다(두 글롭 가운데 하나만 바뀌어도 그 날짜).
    #[test]
    fn page_stale_passes_pathspecs_to_git() {
        let kit = Kit::new();
        kit.write("src/analysis/a.py", "a\n");
        kit.commit_with_date(kit.root(), "analysis", "2026-06-10T00:00:00Z");
        kit.write("tools/exact.py", "t\n");
        kit.commit_with_date(kit.root(), "exact", "2026-06-20T00:00:00Z");
        let git = kit.git();
        assert_eq!(stale(&kit, &git, &["src/analysis/**", "tools/exact.py"], text("2026-06-19")).unwrap(), Some(true));
        assert_eq!(stale(&kit, &git, &["src/analysis/**"], text("2026-06-19")).unwrap(), Some(false));
    }

    #[test]
    fn page_stale_prefixless_glob_is_judged_not_skipped() {
        let kit = Kit::new();
        kit.write("deep/dir/x.py", "x\n");
        kit.commit_with_date(kit.root(), "x", "2026-06-20T10:00:00+09:00");
        let git = kit.git();
        assert_eq!(stale(&kit, &git, &["**/x.py"], text("2026-06-19")).unwrap(), Some(true));
    }

    /// `src/*.py` 는 `src` 의 다른 파일 커밋으로 stale 이 되지 않는다(접두 `src` 로 넓히지 않는다).
    #[test]
    fn page_stale_single_star_passes_original_glob_not_prefix() {
        let kit = Kit::new();
        kit.write("src/a.py", "a\n");
        kit.commit_with_date(kit.root(), "a", "2026-06-18T00:00:00Z");
        kit.write("src/nested/x.txt", "x\n");
        kit.commit_with_date(kit.root(), "nested", "2026-06-20T00:00:00Z");
        let git = kit.git();
        assert_eq!(stale(&kit, &git, &["src/*.py"], text("2026-06-19")).unwrap(), Some(false));
    }

    /// 소유 저장소가 미해소(None)면 판정하지 않는다.
    #[test]
    fn page_stale_without_owner_repo_is_none() {
        let kit = Kit::new();
        let git = ScriptedGit::new();
        assert_eq!(page_stale(&ctx(&kit, &git), &page(&["src/**"], text("2026-06-19"), "self"), None).unwrap(), None);
    }
}
