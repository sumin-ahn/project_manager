//! domain 페이지 lint (Python `app/doc_lint.py`): stale·고립·크기·이력 누적 행과 `verified_at` 기준 freshness 행.
//!
//! R2-12 의 `lint`·`refresh` 는 `lint_domain`, `lint_architecture_freshness`, `lint_status_freshness`,
//! `lint_domain_freshness` 를 이 차례로 부른다(T-1111 동작 규칙 1).

use crate::areas_store::{registered_repo_names, repo_base};
use crate::doc_page_store::{load_pages, module_docs, page_body, shape_error, Owner, Page};
use crate::doc_staleness::{covers_pathspecs, page_stale};
use crate::freshness_lint::{freshness_owner_repo, short_sha, unverifiable_sha_reason, DocCtx};
use pm_core::lint_report::LintFinding;
use crate::doc_git::Pin;
use crate::paths::domain_dir;
use pm_core::doc_pages::{history_detail, history_leadins, page_slug, wikilink_targets};
use crate::git::BOARD_GIT_TIMEOUT;
use pm_core::exit::EngineError;
use pm_core::module_rules::{changed_bounds, overlaps, DocProblem, ModuleDoc};
use pm_core::ticket_rules::parse_ticket_text;
use pm_pycompat::pyfmt::{py_splitlines, py_str, py_strip};
use pm_pycompat::pyyaml::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

/// lint 행 하나 — (종류, 라벨, 글).
pub type PageFinding = (String, String, String);

/// 본문 줄 수 임계(`OVERSIZED_LINES`).
pub const OVERSIZED_LINES: usize = 200;
/// 본문 글자 수 임계. 한 줄이 긴 문서는 줄 수로 알 수 없다.
pub const OVERSIZED_CHARS: usize = 20_000;
pub const KIND_DOMAIN_UNVERIFIABLE: &str = "domain-unverifiable";
const UNVERIFIABLE_PREFIX: &str = "이 저장소에서 freshness 검증 불가(소유 페이지일 수 있음·소유 repo 에서 재검증) — ";

/// 페이지 제목의 비교 열쇠 `(page["title"] or "").strip().lower()` — 참인 글 아닌 제목은 `AttributeError` 다.
fn title_key(page: &Page) -> Result<String, EngineError> {
    match &page.title {
        Value::Str(title) => Ok(py_strip(title).to_lowercase()),
        other if !other.truthy() => Ok(String::new()),
        other => Err(shape_error("제목이 글이 아니다", other)),
    }
}

/// `page["title"] or slug`.
pub fn page_label(page: &Page) -> String {
    if page.title.truthy() { py_str(&page.title) } else { page_slug(&page.path) }
}

/// `lint_pages(home, pages, …)` — (종류, 라벨, 글). `owner_repo` 는 페이지마다 날짜 판정을 할 소유 저장소(None 은 미해소).
pub fn lint_pages(
    ctx: &DocCtx,
    pages: &[Page],
    owner_repo: &dyn Fn(&Page) -> Result<Option<PathBuf>, EngineError>,
    oversized_lines: usize,
) -> Result<Vec<PageFinding>, EngineError> {
    let mut findings: Vec<PageFinding> = Vec::new();
    // 같은 slug 의 페이지가 여럿이면 뒤 페이지의 본문이 남는다(Python dict 와 같음). 본문은 모두 읽는다.
    let mut bodies: HashMap<String, String> = HashMap::new();
    for page in pages {
        bodies.insert(page_slug(&page.path), page_body(page)?);
    }
    let mut inlinks: HashSet<String> = HashSet::new();
    for page in pages {
        let slug = page_slug(&page.path);
        let mut self_keys = HashSet::from([slug.to_lowercase()]);
        let title = title_key(page)?;
        if !title.is_empty() {
            self_keys.insert(title);
        }
        for target in wikilink_targets(&bodies[&slug]) {
            if !self_keys.contains(&target) {
                inlinks.insert(target);
            }
        }
    }
    for page in pages {
        let slug = page_slug(&page.path);
        let label = page_label(page);
        let body = &bodies[&slug];
        let repo = owner_repo(page)?;
        if page_stale(ctx, page, repo.as_deref())? == Some(true) {
            findings.push(("stale".into(), label.clone(), format!("covers 코드가 updated({}) 후 커밋됨", py_str(&page.updated))));
        }
        let title = title_key(page)?;
        let mut keys = HashSet::from([slug.to_lowercase()]);
        if !title.is_empty() {
            keys.insert(title);
        }
        if pages.len() >= 2 && keys.is_disjoint(&inlinks) {
            findings.push(("orphan".into(), label.clone(), "다른 domain 페이지에서 인링크 0 (고립)".into()));
        }
        let over = over_size(body, oversized_lines);
        if !over.is_empty() {
            findings.push(("oversized".into(), label.clone(), over.join(", ")));
        }
        let leadins = history_leadins(body);
        if !leadins.is_empty() {
            findings.push(("history".into(), label, history_detail(&leadins)));
        }
    }
    Ok(findings)
}

/// 본문이 넘은 상한마다의 글. 줄, 글자 차례다.
fn over_size(body: &str, lines: usize) -> Vec<String> {
    [(py_splitlines(body, false).len(), lines, "줄"), (body.chars().count(), OVERSIZED_CHARS, "자")]
        .into_iter()
        .filter(|(count, limit, _)| count > limit)
        .map(|(count, limit, unit)| format!("본문 {count}{unit} > {limit}"))
        .collect()
}

/// 역할 세션이 고친 PM 홈 문서를 받을 수 없는 까닭. `domain/` 아래의 문서만 본다. `before` 는 커밋된 글, `after` 는 지금 글(지웠으면 None)이다.
/// `bounds_fixed` 면 모듈 문서의 경계 칸(맡은 파일, 시험 등)을 고칠 수 없는 역할이다. 이미 상한을 넘은 문서는 더 길어지지 않으면 받는다.
pub fn page_submit_problems(path: &str, before: Option<&str>, after: Option<&str>, bounds_fixed: bool) -> Vec<String> {
    if !path.contains("/domain/") {
        return Vec::new();
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    let Some(after) = after else { return vec![format!("{path} 를 지웠다. 문서를 없애는 일은 `pm session send pm '<부탁>'` 로 부탁한다")] };
    let (front, body) = match parse_ticket_text(after, path) {
        Ok(read) => read,
        Err(error) => return vec![format!("{path} 의 머리말을 읽을 수 없다. {error}")],
    };
    let earlier = before.and_then(|before| parse_ticket_text(before, path).ok());
    let mut problems = Vec::new();
    let before_body = earlier.as_ref().map_or("", |(_, body)| body.as_str());
    let sizes = [(py_splitlines(&body, false).len(), py_splitlines(before_body, false).len(), OVERSIZED_LINES, "줄"), (body.chars().count(), before_body.chars().count(), OVERSIZED_CHARS, "자")];
    for (count, was, limit, unit) in sizes {
        if count > limit && count > was {
            problems.push(format!("{name} 의 본문이 {count}{unit}다. {limit}{unit}까지다. 지난 이야기를 빼고 지금의 사실만 남긴다"));
        }
    }
    let empty = Value::Null;
    let changed = changed_bounds(earlier.as_ref().map_or(&empty, |(front, _)| front), &front);
    if bounds_fixed && !changed.is_empty() {
        problems.push(format!("{name} 의 {} 를 고쳤다. 이 칸은 Architect 와 PM 만 고친다. 되돌리고 `pm session send pm '<부탁>'` 로 부탁한다", changed.join(", ")));
    }
    problems
}

/// 모듈 문서의 점검.
#[derive(Debug, Default, PartialEq)]
pub struct ModuleLint {
    /// 문서의 문제와 겹침.
    pub problems: Vec<DocProblem>,
    /// 파일 목록을 얻지 못해 겹침을 보지 못한 저장소의 문서와 까닭.
    pub unchecked: Vec<(String, String)>,
}

/// 모듈 문서의 문제와, 저장소마다 `areas.md` 의 `base`(없으면 `HEAD`)에 있는 파일로 본 겹침.
pub fn lint_modules(ctx: &DocCtx) -> Result<ModuleLint, EngineError> {
    let found = module_docs(ctx.home)?;
    let mut lint = ModuleLint { problems: found.unread.iter().chain(&found.problems).cloned().collect(), unchecked: Vec::new() };
    let repos: BTreeSet<&str> = found.docs.iter().map(|doc| doc.repo.as_str()).collect();
    for repo in repos {
        let docs: Vec<&ModuleDoc> = found.docs.iter().filter(|doc| doc.repo == repo).collect();
        if docs.len() < 2 {
            continue;
        }
        match base_files(ctx, repo)? {
            Ok(files) => lint.problems.extend(overlaps(&found.docs, repo, &files)),
            Err(reason) => lint.unchecked.push((docs[0].path.clone(), reason)),
        }
    }
    Ok(lint)
}

/// 저장소의 기준 브랜치에 있는 파일. 안쪽 `Err` 는 얻지 못한 까닭이다.
fn base_files(ctx: &DocCtx, repo: &str) -> Result<Result<Vec<String>, String>, EngineError> {
    let bare = match freshness_owner_repo(ctx, &Owner::Text(repo.to_string()))? {
        Ok(bare) => bare,
        Err(reason) => return Ok(Err(reason)),
    };
    let base = repo_base(ctx.home, repo)?;
    let tip = base.as_deref().unwrap_or("HEAD");
    let output = ctx.git.runner().run(&bare, &["ls-tree", "-r", "-z", "--name-only", tip], &[], Some(BOARD_GIT_TIMEOUT))?;
    if output.code != 0 {
        return Ok(Err(format!("저장소 {repo} 의 {tip} 에서 파일 목록을 얻지 못해 겹침을 보지 못했다 ({})", py_strip(&output.stderr))));
    }
    Ok(Ok(output.stdout.split('\0').filter(|file| !file.is_empty()).map(str::to_string).collect()))
}

/// 소유 저장소를 찾지 못한 문서의 지적. `reason` 은 `freshness_owner_repo` 의 사유다. 등록한 저장소의 이름이면 고칠 것은 머리말이 아니다.
pub fn unresolved_owner_detail(ctx: &DocCtx, owner: &Owner, reason: &str) -> Result<String, EngineError> {
    let registered = matches!(owner, Owner::Text(name) if registered_repo_names(ctx.home)?.contains(name));
    let fix = if registered { "" } else { ". 머리말의 `repo:` 를 등록한 저장소의 이름으로 바꾼다" };
    Ok(format!("{UNVERIFIABLE_PREFIX}소유 repo 미해소({reason}){fix}"))
}

/// `lint_domain_freshness(home)` — 페이지 `verified_at` 기준 freshness(소유 저장소 시계).
pub fn lint_domain_freshness(ctx: &DocCtx) -> Result<Vec<LintFinding>, EngineError> {
    let pages = load_pages(&domain_dir(ctx.home), ctx.out)?;
    let mut findings = Vec::new();
    for page in &pages {
        let Some(sha) = page.verified_at.as_deref() else { continue };
        if !page.covers.iter().any(|glob| !py_strip(glob).is_empty()) {
            continue;
        }
        let label = page_label(page);
        let repo = match freshness_owner_repo(ctx, &page.repo)? {
            Ok(repo) => repo,
            Err(reason) => {
                findings.push(LintFinding::new(&label, KIND_DOMAIN_UNVERIFIABLE, unresolved_owner_detail(ctx, &page.repo, &reason)?));
                continue;
            }
        };
        let full = match ctx.git.pin(&repo, sha)? {
            Pin::Ok(full) => full,
            other => {
                findings.push(LintFinding::new(
                    &label,
                    KIND_DOMAIN_UNVERIFIABLE,
                    format!("{UNVERIFIABLE_PREFIX}{}", unverifiable_sha_reason(&other, sha)),
                ));
                continue;
            }
        };
        let split = covers_pathspecs(ctx, page, &repo, &full)?;
        let mut reasons = Vec::new();
        if !split.absent.is_empty() {
            reasons.push(format!("covers 경로가 pin 이후 관찰 불가({}·pin 이전 삭제)", split.absent.join(", ")));
        }
        if !split.unmappable.is_empty() {
            reasons.push(format!("covers 패턴 미지원(형태·repo 밖·절대 경로): {}", split.unmappable.join(", ")));
        }
        if !reasons.is_empty() {
            findings.push(LintFinding::new(&label, KIND_DOMAIN_UNVERIFIABLE, format!("{UNVERIFIABLE_PREFIX}{}", reasons.join(" · "))));
        }
        if !split.present.is_empty() && ctx.git.commits_between(&repo, &full, &split.present)? == Some(true) {
            findings.push(LintFinding::new(
                &label,
                "domain-stale",
                format!("verified_at({}) 이후 covers 경로에 커밋 있음 — 페이지 재검증 필요", short_sha(sha)),
            ));
        }
    }
    Ok(findings)
}

/// `lint_domain(home)` — `lint_pages` 의 (종류, 라벨, 글)을 board 차례 (라벨, 종류, 글)로. 날짜 판정은 페이지 `repo:` 의
/// 소유 저장소에서 한다(미해소 페이지는 판정하지 않음).
pub fn lint_domain(ctx: &DocCtx) -> Result<Vec<LintFinding>, EngineError> {
    let domain = domain_dir(ctx.home);
    let pages = load_pages(&domain, ctx.out)?;
    let owner_repo = |page: &Page| -> Result<Option<PathBuf>, EngineError> { Ok(freshness_owner_repo(ctx, &page.repo)?.ok()) };
    let findings = lint_pages(ctx, &pages, &owner_repo, OVERSIZED_LINES)?;
    Ok(findings.into_iter().map(|(kind, label, detail)| LintFinding { label, kind, detail }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use crate::doc_page_store::load_pages;
    use crate::freshness_lint::testkit::{ctx, kinds, write_file, Kit};
    use crate::paths::display;
    use crate::git::scripted::{ok, ScriptedGit};
    use crate::git::{GitError, GitOutput, GitRunner, RealGit};
    use pm_core::doc_pages::HISTORY_DETAIL_LIMIT;
    use std::cell::RefCell;
    use std::time::Duration;

    fn freshness_page(kit: &Kit, covers: &[&str], verified_at: Option<&str>, title: &str) {
        let mut frontmatter = format!("title: {title}\ntype: concept");
        if !covers.is_empty() {
            frontmatter.push_str("\ncovers:");
            for glob in covers {
                frontmatter.push_str(&format!("\n  - \"{glob}\""));
            }
        }
        if let Some(sha) = verified_at {
            frontmatter.push_str(&format!("\nverified_at: {sha}"));
        }
        kit.page("p.md", &frontmatter, "\nbody\n");
    }

    /// `src/mod/x.py`·`src/old/y.py`·`src/gone/z.py` 를 두고 `src/gone` 을 고정 전에 지운 저장소. 고정 커밋을 돌려준다.
    fn pinned_repo() -> (Kit, String) {
        let kit = Kit::new();
        kit.write("src/mod/x.py", "1\n");
        kit.write("src/old/y.py", "1\n");
        kit.write("src/gone/z.py", "1\n");
        kit.commit(kit.root(), "before pin");
        std::fs::remove_dir_all(kit.root().join("src/gone")).unwrap();
        let pin = kit.commit(kit.root(), "pin");
        (kit, pin)
    }

    fn change_module(kit: &Kit) {
        kit.write("src/mod/x.py", "2\n");
        kit.commit(kit.root(), "module change");
    }

    fn run(kit: &Kit) -> Vec<LintFinding> {
        let git = kit.git();
        lint_domain_freshness(&ctx(kit, &git)).unwrap()
    }

    fn one(findings: &[LintFinding]) -> &LintFinding {
        assert_eq!(findings.len(), 1, "{findings:?}");
        &findings[0]
    }

    // ── test_domain_freshness.py: lint_domain_freshness ──

    #[test]
    fn present_path_with_change_flags_stale() {
        let (kit, pin) = pinned_repo();
        freshness_page(&kit, &["src/mod/**"], Some(&pin), "모듈");
        change_module(&kit);
        let findings = run(&kit);
        let finding = one(&findings);
        assert_eq!((finding.label.as_str(), finding.kind.as_str()), ("모듈", "domain-stale"));
        assert!(finding.detail.contains(&pin[..12]));
    }

    #[test]
    fn present_path_no_change_is_clean() {
        let (kit, pin) = pinned_repo();
        freshness_page(&kit, &["src/mod/**"], Some(&pin), "모듈");
        kit.commit(kit.root(), "page only");
        assert_eq!(run(&kit), []);
    }

    #[test]
    fn never_tracked_path_flags_unverifiable() {
        let (kit, pin) = pinned_repo();
        freshness_page(&kit, &["templates/codex/**"], Some(&pin), "codex 어댑터");
        let findings = run(&kit);
        let finding = one(&findings);
        assert_eq!((finding.label.as_str(), finding.kind.as_str()), ("codex 어댑터", KIND_DOMAIN_UNVERIFIABLE));
        assert!(finding.detail.contains("관찰 불가") && finding.detail.contains("templates/codex/**"));
    }

    #[test]
    fn unresolved_sha_flags_unverifiable() {
        let (kit, _pin) = pinned_repo();
        freshness_page(&kit, &["src/mod/**"], Some("deadbeef"), "모듈");
        let findings = run(&kit);
        let finding = one(&findings);
        assert_eq!(finding.kind, KIND_DOMAIN_UNVERIFIABLE);
        assert!(finding.detail.contains("deadbeef") && finding.detail.contains("해소 안 됨"));
    }

    #[test]
    fn non_ancestor_sha_flags_unverifiable() {
        let (kit, _pin) = pinned_repo();
        kit.sh(kit.root(), &["checkout", "-q", "-b", "side"]);
        kit.write("side.txt", "s\n");
        let side = kit.commit(kit.root(), "side");
        kit.sh(kit.root(), &["checkout", "-q", "main"]);
        freshness_page(&kit, &["src/mod/**"], Some(&side), "모듈");
        let finding = run(&kit);
        assert!(one(&finding).kind == KIND_DOMAIN_UNVERIFIABLE && one(&finding).detail.contains("선조 아님"), "{finding:?}");
    }

    #[test]
    fn ambiguous_abbrev_sha_flags_unverifiable() {
        let kit = Kit::bare();
        freshness_page(&kit, &["src/mod/**"], Some("25b0abc"), "모호핀");
        let git = ScriptedGit::new()
            .answer(&["rev-parse", "--verify", "--quiet", "25b0abc^{commit}"], || ok(1, "", ""))
            .answer(&["rev-parse", "--verify", "25b0abc^{commit}"], || {
                ok(128, "", "error: short object ID 25b0 is ambiguous\nfatal: Needed a single revision")
            });
        let findings = lint_domain_freshness(&ctx(&kit, &git)).unwrap();
        let finding = one(&findings);
        assert!(finding.kind == KIND_DOMAIN_UNVERIFIABLE && finding.detail.contains("모호") && finding.detail.contains("재핀"));
    }

    #[test]
    fn moving_ref_verified_at_is_unverifiable() {
        let kit = Kit::bare();
        freshness_page(&kit, &["src/mod/**"], Some("HEAD"), "모듈");
        let git = ScriptedGit::new();
        let findings = lint_domain_freshness(&ctx(&kit, &git)).unwrap();
        assert!(one(&findings).kind == KIND_DOMAIN_UNVERIFIABLE && one(&findings).detail.contains("고정 sha 아님"));
    }

    #[test]
    fn hex_named_ref_verified_at_is_unverifiable() {
        let (kit, _pin) = pinned_repo();
        kit.sh(kit.root(), &["branch", "deadbeef"]);
        freshness_page(&kit, &["src/mod/**"], Some("deadbeef"), "모듈");
        let findings = run(&kit);
        assert!(one(&findings).kind == KIND_DOMAIN_UNVERIFIABLE && one(&findings).detail.contains("고정 sha 아님"), "{findings:?}");
    }

    #[test]
    fn unverifiable_sha_skips_covers_judgment() {
        let (kit, _pin) = pinned_repo();
        freshness_page(&kit, &["templates/codex/**"], Some("3cf0f731"), "codex 어댑터");
        let findings = run(&kit);
        let finding = one(&findings);
        assert!(finding.detail.contains("해소 안 됨") && !finding.detail.contains("관찰 불가"));
    }

    #[test]
    fn deleted_after_pin_flags_stale() {
        let (kit, pin) = pinned_repo();
        freshness_page(&kit, &["src/old/**"], Some(&pin), "삭제된 모듈");
        std::fs::remove_dir_all(kit.root().join("src/old")).unwrap();
        kit.commit(kit.root(), "delete old");
        let findings = run(&kit);
        assert_eq!(kinds(&findings), [("삭제된 모듈".to_string(), "domain-stale".to_string())]);
    }

    #[test]
    fn deleted_before_pin_flags_unverifiable() {
        let (kit, pin) = pinned_repo();
        freshness_page(&kit, &["src/gone/**"], Some(&pin), "이전-삭제 모듈");
        let findings = run(&kit);
        assert_eq!(kinds(&findings), [("이전-삭제 모듈".to_string(), KIND_DOMAIN_UNVERIFIABLE.to_string())]);
        assert!(findings[0].detail.contains("관찰 불가"));
    }

    #[test]
    fn mixed_present_stale_and_absent_yields_both_findings() {
        let (kit, pin) = pinned_repo();
        freshness_page(&kit, &["src/mod/**", "templates/codex/**"], Some(&pin), "혼합");
        change_module(&kit);
        let mut found: Vec<String> = run(&kit).into_iter().map(|f| f.kind).collect();
        found.sort();
        assert_eq!(found, ["domain-stale", KIND_DOMAIN_UNVERIFIABLE]);
    }

    #[test]
    fn prefixless_glob_is_judged_not_skipped() {
        let (kit, pin) = pinned_repo();
        freshness_page(&kit, &["**/*.py"], Some(&pin), "전역 파이썬");
        change_module(&kit);
        assert_eq!(kinds(&run(&kit)), [("전역 파이썬".to_string(), "domain-stale".to_string())]);
    }

    #[test]
    fn verified_at_absent_is_skip() {
        let kit = Kit::bare();
        freshness_page(&kit, &["templates/codex/**"], None, "codex");
        assert_eq!(lint_domain_freshness(&ctx(&kit, &ScriptedGit::new())).unwrap(), []);
    }

    #[test]
    fn no_covers_is_skip() {
        let kit = Kit::bare();
        freshness_page(&kit, &[], Some("cafe0005"), "concept");
        assert_eq!(lint_domain_freshness(&ctx(&kit, &ScriptedGit::new())).unwrap(), []);
    }

    #[test]
    fn all_blank_covers_is_skip() {
        let kit = Kit::bare();
        freshness_page(&kit, &["   "], Some("cafe0005"), "concept");
        assert_eq!(lint_domain_freshness(&ctx(&kit, &ScriptedGit::new())).unwrap(), []);
    }

    #[test]
    fn repo_outside_glob_page_flags_unverifiable() {
        let (kit, pin) = pinned_repo();
        freshness_page(&kit, &["../outside/**"], Some(&pin), "repo밖");
        let findings = run(&kit);
        assert!(one(&findings).kind == KIND_DOMAIN_UNVERIFIABLE && one(&findings).detail.contains("../outside/**"));
    }

    #[test]
    fn wildcard_prefix_starstar_page_flags_unverifiable() {
        let (kit, pin) = pinned_repo();
        freshness_page(&kit, &["*/**"], Some(&pin), "와일드prefix");
        let findings = run(&kit);
        assert!(one(&findings).kind == KIND_DOMAIN_UNVERIFIABLE && one(&findings).detail.contains("*/**"));
    }

    #[test]
    fn unsupported_glob_page_flags_unverifiable() {
        let (kit, pin) = pinned_repo();
        freshness_page(&kit, &["**.py"], Some(&pin), "비경계");
        change_module(&kit);
        let findings = run(&kit);
        let finding = one(&findings);
        assert!(finding.kind == KIND_DOMAIN_UNVERIFIABLE && finding.detail.contains("미지원") && finding.detail.contains("**.py"));
    }

    fn pin_scripted(quiet: i32, merge_base: i32) -> ScriptedGit {
        let full = format!("{:0<40}", "cafe0006");
        let mut history = vec!["-c", "core.quotePath=true", "-c", "log.diffMerges=separate", "-c", "diff.relative=false", "log"];
        history.extend(["--no-color", "--no-renames", "--no-show-signature", "--ignore-submodules=none", "--root", "-m", "--raw", "-t"]);
        history.extend([pm_core::git_history::BATCH_LOG_FORMAT, "--skip=0", "--max-count=256", "HEAD"]);
        let head = "f".repeat(40);
        let merge = vec!["merge-base".to_string(), "--is-ancestor".into(), full.clone(), head.clone()];
        let merge: Vec<&str> = merge.iter().map(String::as_str).collect();
        let head_log = format!("\x01{head} {} 1 2026-01-01T00:00:00Z\x01\n", "e".repeat(40));
        ScriptedGit::new()
            .answer(&["rev-parse", "--verify", "--quiet", "cafe0006^{commit}"], move || ok(quiet, &format!("{full}\n"), ""))
            .answer(&["rev-parse", "--verify", "cafe0006^{commit}"], || ok(128, "", "fatal: not a git repository"))
            .answer(&history, move || ok(0, &head_log, ""))
            .answer(&merge, move || ok(merge_base, "", ""))
    }

    /// 바꿔 옮김(`env_error_rev_parse_is_silent_skip`): 고정 커밋 판정의 git 치명 종료(128)는 조용히 건너뛰지 않고 DocGitError 다.
    #[test]
    fn env_error_rev_parse_is_an_engine_error() {
        let kit = Kit::bare();
        freshness_page(&kit, &["src/mod/**"], Some("cafe0006"), "p");
        assert_eq!(lint_domain_freshness(&ctx(&kit, &pin_scripted(128, 0))).unwrap_err().kind, "DocGitError");
    }

    /// 바꿔 옮김(`env_error_merge_base_is_silent_skip`).
    #[test]
    fn env_error_merge_base_is_an_engine_error() {
        let kit = Kit::bare();
        freshness_page(&kit, &["src/mod/**"], Some("cafe0006"), "p");
        assert_eq!(lint_domain_freshness(&ctx(&kit, &pin_scripted(0, 128))).unwrap_err().kind, "DocGitError");
    }

    /// 바꿔 옮김(`git_unavailable_is_silent_skip`): PATH 에 git 이 없으면 `FileNotFoundError` 엔진 오류다.
    #[test]
    fn git_unavailable_is_an_engine_error() {
        let kit = Kit::bare();
        freshness_page(&kit, &["templates/codex/**"], Some("cafe0004"), "codex");
        let git = ScriptedGit::new().answer(&["rev-parse", "--verify", "--quiet", "cafe0004^{commit}"], || Err(GitError::Missing));
        assert_eq!(lint_domain_freshness(&ctx(&kit, &git)).unwrap_err().kind, "OS 오류");
    }

    /// 호출을 남기는 실제 git.
    struct Recording<'a> {
        inner: RealGit<'a>,
        calls: RefCell<Vec<(PathBuf, Vec<String>)>>,
    }

    impl GitRunner for Recording<'_> {
        fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
            self.calls.borrow_mut().push((cwd.to_path_buf(), args.iter().map(|arg| arg.to_string()).collect()));
            self.inner.run(cwd, args, env_add, timeout)
        }
    }

    /// 바꿔 옮김(`downstream_commands_use_full_oid_not_input`): 축약 `verified_at` 은 rev-parse 에만 들어가고 merge-base 와 범위
    /// 질문의 아래끝은 해소한 full OID 다(범위 질문은 메모리에서 푸므로 git 인자에 아래끝이 없다).
    #[test]
    fn downstream_commands_use_full_oid_not_input() {
        let (kit, pin) = pinned_repo();
        let short = &pin[..8];
        freshness_page(&kit, &["src/mod/**"], Some(short), "모듈");
        change_module(&kit);
        let recording = Recording { inner: kit.git(), calls: RefCell::new(Vec::new()) };
        let findings = lint_domain_freshness(&ctx(&kit, &recording)).unwrap();
        assert!(findings.iter().any(|f| f.kind == "domain-stale"), "{findings:?}");
        let calls = recording.calls.borrow();
        let merge = calls.iter().find(|(_, args)| args[0] == "merge-base").expect("merge-base");
        assert!(merge.1.contains(&pin));
        for (_, args) in calls.iter().filter(|(_, args)| args[0] != "rev-parse") {
            assert!(!args.iter().any(|arg| arg.contains(short) && *arg != pin), "{args:?}");
        }
    }

    /// 바꿔 옮김(`date_freshness_lint_uses_owner_repo_runner`): 날짜 판정은 페이지 `repo:` 의 소유 저장소에서 한다(홈 시계가
    /// 반대 답이어도).
    #[test]
    fn date_freshness_lint_uses_owner_repo_runner() {
        for (self_day, owner_day, want_stale) in [("2026-06-20T00:00:00Z", "2026-06-18T00:00:00Z", false), ("2026-06-18T00:00:00Z", "2026-06-20T00:00:00Z", true)] {
            let kit = Kit::new();
            kit.write("src/a.py", "self\n");
            kit.commit_with_date(kit.root(), "self", self_day);
            let owner = kit.dir.path().join("owner");
            kit.init(&owner);
            write_file(&owner.join("src/a.py"), "owner\n");
            kit.commit_with_date(&owner, "owner", owner_day);
            kit.upstream(&display(&owner));
            kit.page("p.md", "title: 소유페이지\ntype: concept\nupdated: 2026-06-19\nrepo: upstream\ncovers:\n  - \"src/**\"", "\nbody\n");
            let recording = Recording { inner: kit.git(), calls: RefCell::new(Vec::new()) };
            let findings = lint_domain(&ctx(&kit, &recording)).unwrap();
            assert_eq!(findings.iter().any(|f| f.kind == "stale"), want_stale, "{findings:?}");
            let log_dirs: Vec<PathBuf> = recording.calls.borrow().iter().filter(|(_, a)| a.contains(&"log".to_string())).map(|(d, _)| d.clone()).collect();
            assert!(!log_dirs.is_empty() && log_dirs.iter().all(|dir| crate::paths::resolve_lenient(dir).unwrap() == crate::paths::resolve_lenient(&owner).unwrap()), "{log_dirs:?}");
        }
    }

    // ── test_domain.py: lint_pages ──

    /// 날짜 판정 없이(소유 저장소 None) `lint_pages` 의 (종류, 라벨, 글).
    fn lint(kit: &Kit, oversized: usize) -> Vec<PageFinding> {
        let pages = load_pages(&kit.domain(), &kit.out).unwrap();
        let none = |_: &Page| -> Result<Option<PathBuf>, EngineError> { Ok(None) };
        lint_pages(&ctx(kit, &ScriptedGit::new()), &pages, &none, oversized).unwrap()
    }

    fn history_details(findings: &[PageFinding]) -> Vec<String> {
        findings.iter().filter(|(kind, _, _)| kind == "history").map(|(_, _, detail)| detail.clone()).collect()
    }

    const HISTORY_CHANGE_BLOCK: &str = "\n> **2026-07-26 (PM 12차) delta ([[T-0467]]):** 타임아웃 기본값을 올렸다.\n";

    #[test]
    fn lint_oversized_threshold_is_strict_gt() {
        let kit = Kit::bare();
        kit.page("p.md", "title: P\ntype: concept", &(0..5).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n"));
        assert!(!lint(&kit, 5).iter().any(|(kind, _, _)| kind == "oversized"));
        assert!(lint(&kit, 4).iter().any(|(kind, _, _)| kind == "oversized"));
    }

    #[test]
    fn lint_history_sensitivity_fires_on_reaccrual() {
        let kit = Kit::bare();
        let page = kit.page("clean.md", "title: 정리됨\ntype: concept", "\n지금 유효한 계약만 적혀 있다. 근거는 [[ADR-0022]].\n");
        assert_eq!(history_details(&lint(&kit, OVERSIZED_LINES)), Vec::<String>::new());
        let text = std::fs::read_to_string(&page).unwrap();
        std::fs::write(&page, text + HISTORY_CHANGE_BLOCK).unwrap();
        let details = history_details(&lint(&kit, OVERSIZED_LINES));
        assert_eq!(details.len(), 1);
        assert!(details[0].contains("1개"));
    }

    fn history_count(body: &str) -> Vec<String> {
        let kit = Kit::bare();
        kit.page("p.md", "title: 절\ntype: concept", body);
        history_details(&lint(&kit, OVERSIZED_LINES))
    }

    #[test]
    fn lint_history_detects_stamp_headed_heading() {
        let details = history_count("\n## T-0441 add-harness instance ownership\n본문.\n\n### v1.4.2 첫 실전 보강\n본문.\n");
        assert!(details.len() == 1 && details[0].contains("2개"), "{details:?}");
    }

    #[test]
    fn lint_history_counts_run_on_dated_quote_list() {
        let details = history_count("\n본문.\n\n> (2026-07-03) 재작성 — 3-tier → 2-tier.\n> (2026-07-10) pin 7→9.\n> (2026-07-14) pin 9→12.\n");
        assert!(details.len() == 1 && details[0].contains("3개"), "{details:?}");
    }

    #[test]
    fn lint_history_detects_label_only_heading() {
        let details = history_count("\n## 변경 이력\n- 처음엔 A 였다가 B 를 거쳐 지금 C 다.\n\n## changelog\n- 값이 올랐다.\n\n## 히스토리\n- 그리고 또 올랐다.\n");
        assert!(details.len() == 1 && details[0].contains("3개"), "{details:?}");
    }

    #[test]
    fn lint_history_label_only_rule_is_start_anchored() {
        assert!(history_count("\n## 호출 이력 조회 API\n지금 유효한 계약.\n\n## gotcha\n- 라이브 검증 history 는 log 에 있다.\n").is_empty());
    }

    #[test]
    fn lint_history_detects_bold_leadin_outside_quote() {
        let details = history_count("\n## 본문\n- **v1.5.2 코드 재검증:** 이번 릴리즈에서 이렇게 바뀌었다.\n- **지금 유효한 계약**: 이건 정상 현재-진실 서술이다.\n");
        assert!(details.len() == 1 && details[0].contains("1개"), "{details:?}");
    }

    #[test]
    fn lint_history_ignores_evidence_citation_in_prose() {
        assert!(history_count(
            "\n## 본문\n> 근거 = sealed spike `raw/spikes/harness-2026-07-20.md`(프로브 7회) + 코드 실측.\n\n- **gap 은 파일 단위로 판정한다** ([[T-0480]]): 지금 규칙은 이렇다.\n- 회사 기준 opencode 1.18.4 에서 재측정했다.\n\n### 7. brownout = 일시 hang 창\n지금도 밟는 함정.\n"
        )
        .is_empty());
    }

    #[test]
    fn lint_history_ignores_fenced_code() {
        assert!(history_count("\n규칙 예시:\n\n```\n> **2026-07-26 (PM 12차) 변경 기록:** 이렇게 쓰지 마라.\n```\n").is_empty());
    }

    #[test]
    fn lint_history_applies_to_research_type() {
        let kit = Kit::bare();
        kit.page("research.md", "title: 조사\ntype: research", &format!("\n조사 결과.\n{HISTORY_CHANGE_BLOCK}"));
        assert_eq!(history_details(&lint(&kit, OVERSIZED_LINES)).len(), 1);
    }

    #[test]
    fn lint_history_is_independent_of_page_size() {
        let kit = Kit::bare();
        kit.page("small.md", "title: 작음\ntype: concept", &format!("\n짧다.\n{HISTORY_CHANGE_BLOCK}"));
        kit.page("big.md", "title: 큼\ntype: concept", &format!("\n{}\n", (0..40).map(|i| format!("현재 계약 {i}.")).collect::<Vec<_>>().join("\n")));
        let findings = lint(&kit, 10);
        let labels = |wanted: &str| findings.iter().filter(|(kind, _, _)| kind == wanted).map(|(_, label, _)| label.clone()).collect::<Vec<_>>();
        assert_eq!(labels("history"), ["작음"]);
        assert_eq!(labels("oversized"), ["큼"]);
    }

    #[test]
    fn history_detail_caps_quoted_leadins() {
        let body: String = (1..=5).map(|i| format!("\n> **2026-08-0{i} (PM 3{i}차) 변경 기록:** {}\n", "가".repeat(200))).collect();
        let leadins = history_leadins(&body);
        assert_eq!(leadins.len(), 5);
        let detail = history_detail(&leadins);
        assert!(detail.contains("5개") && detail.contains(&format!("외 {}건", 5 - HISTORY_DETAIL_LIMIT)) && detail.contains('…'));
    }

    #[test]
    fn lint_unknown_stale_is_not_finding() {
        let kit = Kit::bare();
        kit.page("a.md", "title: A\ntype: concept", "\n[[b]]\n");
        kit.page("b.md", "title: B\ntype: concept", "\n[[a]]\n");
        assert!(!lint(&kit, OVERSIZED_LINES).iter().any(|(kind, _, _)| kind == "stale"));
    }

    /// 소유 저장소 미해소(None)인 페이지는 날짜 판정을 하지 않는다(기본 저장소로 다시 가지 않는다).
    #[test]
    fn lint_factory_unresolved_owner_does_not_fall_back_to_default_runner() {
        let kit = Kit::new();
        kit.write("src/x/a.py", "a\n");
        kit.commit_with_date(kit.root(), "x", "2026-06-20T00:00:00Z");
        kit.page("p.md", "title: 미해소\ntype: concept\nrepo: upstream\ncovers:\n  - src/x/**\nupdated: 2026-06-19", "\nbody\n");
        // 실제 `lint_domain` 의 소유 저장소 해소(local.conf 없음 → 미해소)를 지난다.
        let git = kit.git();
        let findings = lint_domain(&ctx(&kit, &git)).unwrap();
        assert!(!findings.iter().any(|finding| finding.kind == "stale"), "{findings:?}");
        // 같은 페이지를 홈 시계로 판정하면 stale 이다(대조군).
        let pages = load_pages(&kit.domain(), &kit.out).unwrap();
        let root = kit.root().to_path_buf();
        let home_clock = move |_: &Page| -> Result<Option<PathBuf>, EngineError> { Ok(Some(root.clone())) };
        let findings = lint_pages(&ctx(&kit, &git), &pages, &home_clock, OVERSIZED_LINES).unwrap();
        assert!(findings.iter().any(|(kind, _, _)| kind == "stale"));
    }

    #[test]
    fn page_slug_is_file_stem() {
        assert_eq!(page_slug(Path::new("/tmp/two-step-review.md")), "two-step-review");
    }

    // ── Rust 판 몫 ──

    /// 참인 글 아닌 제목은 Python 의 `'int' object has no attribute 'strip'` 엔진 오류이고, 자기 링크는 인링크가 아니다.
    #[test]
    fn non_string_title_and_self_links() {
        let kit = Kit::bare();
        kit.page("a.md", "title: 2026\ntype: concept", "\n[[b]]\n");
        kit.page("b.md", "title: B\ntype: concept", "\n[[a]]\n");
        let pages = load_pages(&kit.domain(), &kit.out).unwrap();
        let none = |_: &Page| -> Result<Option<PathBuf>, EngineError> { Ok(None) };
        let error = lint_pages(&ctx(&kit, &ScriptedGit::new()), &pages, &none, OVERSIZED_LINES).unwrap_err();
        assert_eq!((error.kind.as_str(), error.detail.as_str()), ("형식 오류", "제목이 글이 아니다 (int)"));
        let kit = Kit::bare();
        kit.page("a.md", "title: A\ntype: concept", "\n[[a]] [[A]]\n");
        kit.page("b.md", "title: B\ntype: concept", "\n[[a]]\n");
        let orphans: Vec<String> = lint(&kit, OVERSIZED_LINES).into_iter().filter(|(k, _, _)| k == "orphan").map(|(_, l, _)| l).collect();
        assert_eq!(orphans, ["B"]);
    }

    /// `lint_domain` 은 `lint_pages` 의 (종류, 라벨, 글)을 (라벨, 종류, 글)로 바꾸고 페이지 차례를 지킨다.
    #[test]
    fn lint_domain_reorders_fields_in_page_order() {
        let kit = Kit::bare();
        kit.page("b.md", "title: 비\ntype: concept", "\n본문\n");
        kit.page("a.md", "title: 에이\ntype: concept", "\n본문\n");
        let findings = lint_domain(&ctx(&kit, &ScriptedGit::new())).unwrap();
        assert_eq!(kinds(&findings), [("에이".to_string(), "orphan".to_string()), ("비".to_string(), "orphan".to_string())]);
    }

    /// `test_board_lint.py` 의 `test_lint_domain_graceful_when_dir_missing` — domain 폴더가 없으면 발견 0(git 을 부르지 않는다).
    #[test]
    fn lint_domain_graceful_when_dir_missing() {
        let kit = Kit::bare();
        assert!(!kit.domain().exists());
        assert!(lint_domain(&ctx(&kit, &ScriptedGit::new())).unwrap().is_empty());
    }
}
