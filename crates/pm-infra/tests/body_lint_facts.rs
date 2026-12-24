//! 본문 사실 검사 — Python `test_board_promote_content_check.py` 의 함수 시험(이름 그대로)과 `test_ticket_design_stage.py` 의
//! `_body_lint_issues` 시험 둘. 명령 시험(promote)은 `pm-cli/tests/board_new.rs` 에 있다.
//!
//! 홈은 git 저장소(Python `init_git_repo`)이고 board 는 `.project_manager/board/tickets`. 임시 폴더는 버려질 때 지운다.

use pm_core::body_lint::{LintIssue, PROMOTE_ADVISORY_KINDS};
use pm_infra::body_lint::{body_lint_issues, FactSources, LintOptions};
use pm_infra::env::Env;
use pm_infra::git::{GitRunner, RealGit};
use pm_infra::lease_store::read_lease_rows_once;
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::home_at;
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const NEW_KINDS: [&str; 4] = ["touches-missing", "citation-unresolved", "architect-review-pending", "content-unverifiable"];
const SUBDIR_CITATIONS: [(&str, &str); 2] =
    [(".project_manager/wiki/decisions/0001-x.md", "wiki/decisions/0001-x.md"), (".opencode/lib/guard.cjs", "lib/guard.cjs")];
const SUBDIR_ABSENT: [&str; 2] = ["wiki/definitely-missing.md", "lib/definitely-missing.cjs"];
const DESIGN_FILLED: &str = "## 설계\n- **경계 실측**: 활성 티켓 전수를 검사에 태워 오차단 수를 셌다.\n- **불변식**: 형식 검사 판정·메시지는 무변경이다.\n- **표면 상한**: 차단은 인용 부재/범위초과와 점검 라운드를 돌려받지 않은 경우 둘뿐.\n- **테스트 전략**: 양방향 픽스처로 red/green 을 고정한다.\n\n";

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// 시험 하나의 임시 홈. 버려질 때 지운다.
struct Fixture {
    root: PathBuf,
    env: Env,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.root.parent().unwrap());
    }
}

impl Fixture {
    fn new() -> Fixture {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("bodylint-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let git_home = base.join("git-home");
        std::fs::create_dir_all(&git_home).unwrap();
        std::fs::write(git_home.join(".gitconfig"), "[user]\n\tname = t\n\temail = t@t\n[core]\n\tautocrlf = false\n").unwrap();
        // 물려받은 `GIT_` 변수와 지역 설정을 걸러 내고 시험 전용 전역 설정을 쓴다(`board_git::testhome::hermetic_env` 와 같은 꼴).
        let mut pairs: Vec<(String, std::ffi::OsString)> = std::env::vars_os()
            .map(|(name, value)| (name.to_string_lossy().into_owned(), value))
            .filter(|(name, _)| {
                let upper = name.to_ascii_uppercase();
                !upper.starts_with("GIT_") && !["LC_ALL", "LANGUAGE", "HOME", "XDG_CONFIG_HOME"].contains(&upper.as_str())
            })
            .collect();
        pairs.push(("HOME".into(), git_home.into_os_string()));
        pairs.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
        pairs.push(("GIT_CEILING_DIRECTORIES".into(), base.clone().into_os_string()));
        pairs.push(("LC_ALL".into(), "C".into()));
        let root = base.join("proj");
        std::fs::create_dir_all(root.join(".project_manager/board/tickets/open")).unwrap();
        std::fs::create_dir_all(root.join(".project_manager/.local")).unwrap();
        let fixture = Fixture { root, env: Env::from_pairs(pairs) };
        fixture.git(&["init", "-q"]);
        fixture.git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
        fixture
    }

    fn git(&self, args: &[&str]) {
        let output = RealGit::new(&self.env).unwrap().run(&self.root, args, &[], None).unwrap();
        assert_eq!(output.code, 0, "git {args:?}: {}", output.stderr);
    }

    fn write(&self, relative: &str, text: &str) -> PathBuf {
        write(&self.root, relative, text)
    }

    /// 대여 기록 한 행(`work/demo_1`, repo demo)과 그 폴더(git 작업 폴더).
    fn register_slot(&self) -> PathBuf {
        let slot = self.register_slot_folder();
        for args in [&["init", "-q"][..], &["symbolic-ref", "HEAD", "refs/heads/main"]] {
            let output = RealGit::new(&self.env).unwrap().run(&slot, args, &[], None).unwrap();
            assert_eq!(output.code, 0, "git {args:?}: {}", output.stderr);
        }
        slot
    }

    /// 대여 기록 한 행과 `.git` 없는 그 폴더.
    fn register_slot_folder(&self) -> PathBuf {
        self.write(".project_manager/.local/worktree-leases.json", "{\"leases\": [{\"slot\": \"work/demo_1\", \"repo\": \"demo\", \"state\": \"leased\"}]}");
        let slot = self.root.join("work/demo_1");
        std::fs::create_dir_all(&slot).unwrap();
        slot
    }

    fn seed_round(&self, role: &str, collected: bool) {
        let label = if role == "architect" { "설계" } else { "구현 보충" };
        let header = format!("## {label} ({role} · 2026-01-01)");
        let text = if collected {
            format!("{header}\n\n실측 대조 결과를 적었다.\n")
        } else {
            format!("{header}\n\n{}", pm_core::round_form::render_plain_role_form(role).unwrap())
        };
        self.write(&format!(".project_manager/board/tickets/rounds/T-0001/01-{role}.md"), &text);
    }

    fn issues(&self, body: &str, touches: Option<&[&str]>, design: Option<&str>, content_facts: bool) -> Vec<(String, String)> {
        self.all(body, touches, design, content_facts, false).into_iter().filter(|(kind, _)| NEW_KINDS.contains(&kind.as_str())).collect()
    }

    fn all(&self, body: &str, touches: Option<&[&str]>, design: Option<&str>, content_facts: bool, strict: bool) -> Vec<(String, String)> {
        let home = home_at(&self.root, None, None).unwrap();
        let git = RealGit::new(&self.env).unwrap();
        let out = null_out();
        let leases = read_lease_rows_once(&home).unwrap();
        let sources = FactSources { git: &git, home: &home, leases: &leases, out: &out };
        let touches = touches.map(|items| Value::Seq(items.iter().map(|item| Value::Str(item.to_string())).collect()));
        let design = design.map(|text| Value::Str(text.into()));
        let opts = LintOptions { strict_sections: strict, design: design.as_ref(), touches: touches.as_ref(), content_facts };
        let found: Vec<LintIssue> = body_lint_issues(&sources, "T-0001", body, &opts).unwrap();
        found.into_iter().map(|issue| (issue.kind.to_string(), issue.detail)).collect()
    }
}

fn write(root: &Path, relative: &str, text: &str) -> PathBuf {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path
}

fn null_out() -> Out {
    let sink = || Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: Encoding::Utf8 };
    Out::new(sink(), sink())
}

fn body(extra: &str, design_section: &str) -> String {
    format!(
        "# T-0001 — 실 제목\n\n## 목표\n승격 순간에 본문 사실성을 판정한다.\n\n## 인터페이스\n승격 검사가 인용과 touches 를 함께 본다.\n\n## 결정\n부재 touches 는 경고, 범위 밖 인용은 차단.\n\n{design_section}## 완료 조건 (Definition of Done)\n- [ ] 검사 + 단위 테스트\n\n## 참고\n- 형식 검사는 `_body_lint_issues` 단일 깔때기\n{extra}\n## 메모\n"
    )
}

fn plain() -> String {
    body("", "")
}

fn kinds(issues: &[(String, String)]) -> Vec<&str> {
    issues.iter().map(|(kind, _)| kind.as_str()).collect()
}

// ── touches ─────────────────────────────────────────────────────────────

#[test]
fn touches_in_pm_home_is_silent() {
    let fixture = Fixture::new();
    fixture.write(".project_manager/wiki/pm_role.md", "한 줄\n");
    assert!(fixture.issues(&plain(), Some(&[".project_manager/wiki/pm_role.md"]), None, true).is_empty());
}

#[test]
fn touches_only_in_slot_worktree_is_silent() {
    let fixture = Fixture::new();
    let slot = fixture.register_slot();
    write(&slot, "tests/test_engine.py", "한 줄\n");
    assert!(fixture.issues(&plain(), Some(&["tests/test_engine.py"]), None, true).is_empty());
}

#[test]
fn missing_touches_is_one_warning_line_and_never_blocks() {
    let fixture = Fixture::new();
    let issues = fixture.issues(&plain(), Some(&["tests/test_new.py", "tools/absent.py"]), None, true);
    assert_eq!(kinds(&issues), ["touches-missing"]);
    assert!(issues[0].1.contains("tests/test_new.py") && issues[0].1.contains("tools/absent.py"));
    assert!(PROMOTE_ADVISORY_KINDS.contains(&"touches-missing"));
}

/// `none` 은 고칠 파일이 없다는 값이라 실재를 보지 않는다. 함께 적은 없는 경로는 그대로 알린다.
#[test]
fn touches_naming_no_files_are_not_missing() {
    let fixture = Fixture::new();
    assert!(fixture.issues(&plain(), Some(&["none"]), None, true).is_empty());
    let issues = fixture.issues(&plain(), Some(&["none", "tools/absent.py"]), None, true);
    assert_eq!(kinds(&issues), ["touches-missing"]);
    assert!(issues[0].1.contains("1건") && !issues[0].1.contains("none"), "{issues:?}");
}

#[test]
fn worktree_prefixed_touches_resolve_after_normalization() {
    let fixture = Fixture::new();
    let slot = fixture.register_slot();
    write(&slot, "tools/engine.py", "한 줄\n");
    assert!(fixture.issues(&plain(), Some(&["work/demo_1/tools/engine.py"]), None, true).is_empty());
}

#[test]
fn worktree_prefixed_touches_without_records_are_unverifiable() {
    let fixture = Fixture::new();
    let issues = fixture.issues(&plain(), Some(&["work/demo_1/tools/engine.py"]), None, true);
    assert_eq!(kinds(&issues), ["content-unverifiable"]);
    assert!(issues[0].1.contains("touches 좌표 1건"), "{}", issues[0].1);
}

// ── 인용 ────────────────────────────────────────────────────────────────

#[test]
fn repo_relative_citation_in_range_is_silent() {
    let fixture = Fixture::new();
    fixture.write(".project_manager/tools/board.py", "a\nb\nc\n");
    assert!(fixture.issues(&body("- 근거 `.project_manager/tools/board.py:3`\n", ""), None, None, true).is_empty());
}

#[test]
fn citation_beyond_line_count_is_blocking() {
    let fixture = Fixture::new();
    fixture.write(".project_manager/tools/board.py", "a\nb\nc\n");
    let issues = fixture.issues(&body("- 근거 `.project_manager/tools/board.py:41`\n", ""), None, None, true);
    assert_eq!(kinds(&issues), ["citation-unresolved"]);
    assert!(issues[0].1.contains("3줄"), "{}", issues[0].1);
    assert!(!PROMOTE_ADVISORY_KINDS.contains(&"citation-unresolved"));
}

#[test]
fn citation_missing_file_under_existing_anchor_is_blocking() {
    let fixture = Fixture::new();
    fixture.write(".project_manager/tools/board.py", "a\n");
    assert_eq!(kinds(&fixture.issues(&body("- 근거 `.project_manager/tools/absent_module.py:10`\n", ""), None, None, true)), ["citation-unresolved"]);
}

#[test]
fn basename_only_citation_is_counted_not_judged() {
    let fixture = Fixture::new();
    fixture.write(".project_manager/tools/board.py", "a\n");
    let issues = fixture.issues(&body("- 근거 `board.py:9999`\n", ""), None, None, true);
    assert_eq!(kinds(&issues), ["content-unverifiable"]);
    assert!(issues[0].1.contains("인용 1건"));
}

#[test]
fn subdirectory_citation_resolving_uniquely_is_silent_in_range() {
    for (stored, cited) in SUBDIR_CITATIONS {
        let fixture = Fixture::new();
        fixture.write(stored, "a\nb\nc\n");
        assert!(fixture.issues(&body(&format!("- 근거 `{cited}:2`\n"), ""), None, None, true).is_empty(), "{cited}");
    }
}

#[test]
fn subdirectory_citation_beyond_line_count_is_blocking() {
    for (stored, cited) in SUBDIR_CITATIONS {
        let fixture = Fixture::new();
        fixture.write(stored, "a\nb\nc\n");
        let issues = fixture.issues(&body(&format!("- 근거 `{cited}:41`\n"), ""), None, None, true);
        assert_eq!(kinds(&issues), ["citation-unresolved"], "{cited}");
        assert!(issues[0].1.contains("3줄"));
    }
}

#[test]
fn subdirectory_citation_with_no_file_anywhere_is_blocking() {
    for cited in SUBDIR_ABSENT {
        let fixture = Fixture::new();
        for (stored, _) in SUBDIR_CITATIONS {
            fixture.write(stored, "a\n");
        }
        let issues = fixture.issues(&body(&format!("- 근거 `{cited}:1`\n"), ""), None, None, true);
        assert_eq!(kinds(&issues), ["citation-unresolved"], "{cited}");
    }
}

#[test]
fn subdirectory_citation_with_several_copies_is_counted_not_judged() {
    let fixture = Fixture::new();
    let slot = fixture.register_slot();
    fixture.write(".opencode/lib/guard.cjs", "a\n");
    write(&slot, "templates/opencode/.opencode/lib/guard.cjs", "a\n");
    assert_eq!(kinds(&fixture.issues(&body("- 근거 `lib/guard.cjs:60`\n", ""), None, None, true)), ["content-unverifiable"]);
}

#[test]
fn overlapping_roots_do_not_double_count_the_same_file() {
    let fixture = Fixture::new();
    let slot = fixture.register_slot();
    write(&slot, "docs/wiki/only-here.md", "a\nb\n");
    assert!(fixture.issues(&body("- 근거 `wiki/only-here.md:2`\n", ""), None, None, true).is_empty());
    assert_eq!(kinds(&fixture.issues(&body("- 근거 `wiki/only-here.md:9`\n", ""), None, None, true)), ["citation-unresolved"]);
}

#[test]
fn files_inside_pruned_directories_do_not_resolve_a_citation() {
    let fixture = Fixture::new();
    fixture.write(".git/wiki/vendored.md", "a\n");
    assert_eq!(kinds(&fixture.issues(&body("- 근거 `wiki/vendored.md:1`\n", ""), None, None, true)), ["citation-unresolved"]);
}

#[test]
fn citation_inside_a_code_fence_is_not_judged() {
    let fixture = Fixture::new();
    assert!(fixture.issues(&body("\n```\n`.project_manager/tools/absent.py:12` 는 예시다\n```\n", ""), None, None, true).is_empty());
}

#[test]
fn same_citation_twice_is_judged_once() {
    let fixture = Fixture::new();
    fixture.write(".project_manager/tools/board.py", "a\n");
    let text = body("- 근거 `.project_manager/tools/board.py:7`\n- 같은 근거 `.project_manager/tools/board.py:7`\n", "");
    assert_eq!(kinds(&fixture.issues(&text, None, None, true)), ["citation-unresolved"]);
}

#[test]
fn off_tree_citation_is_counted_not_judged() {
    let fixture = Fixture::new();
    let issues = fixture.issues(&body("- 런북 `/opt/vm/run.sh:3` · `~/vm/win11/README.md:12`\n", ""), None, None, true);
    assert_eq!(kinds(&issues), ["content-unverifiable"]);
    assert!(issues[0].1.contains("인용 2건"));
}

#[test]
fn unverifiable_advisory_reports_only_nonzero_counts() {
    let fixture = Fixture::new();
    fixture.write(".project_manager/tools/board.py", "a\n");
    let citation_only = fixture.issues(&body("- 근거 `board.py:9999`\n", ""), Some(&[".project_manager/tools/board.py"]), None, true);
    assert_eq!(kinds(&citation_only), ["content-unverifiable"]);
    assert!(citation_only[0].1.contains("인용 1건") && !citation_only[0].1.contains("touches 좌표"), "{}", citation_only[0].1);
    let touches_only = fixture.issues(&plain(), Some(&["work/demo_1/tools/engine.py"]), None, true);
    assert_eq!(kinds(&touches_only), ["content-unverifiable"]);
    assert!(touches_only[0].1.contains("touches 좌표 1건") && !touches_only[0].1.contains("인용"), "{}", touches_only[0].1);
    assert!(fixture.issues(&body("- 근거 `.project_manager/tools/board.py:1`\n", ""), Some(&[".project_manager/tools/board.py"]), None, true).is_empty());
}

/// Python 은 스킬 카드 §4 문구도 본다(카드는 Python 판 출하 문서라 Rust 시험 밖, 대응표 T4). 인식 문법(백틱만 인용)은 여기서 본다.
#[test]
fn pm_ticket_card_states_the_citation_syntax() {
    let fixture = Fixture::new();
    assert!(fixture.issues(&body("- 근거 .project_manager/tools/absent.py:12 (백틱 없음)\n", ""), None, None, true).is_empty());
    assert_eq!(kinds(&fixture.issues(&body("- 근거 `.project_manager/tools/absent.py:12`\n", ""), None, None, true)), ["citation-unresolved"]);
}

#[test]
fn citation_index_excludes_tracked_but_working_tree_missing_paths() {
    let fixture = Fixture::new();
    fixture.write(".project_manager/wiki/real.md", "a\nb\nc\n");
    let missing = fixture.write(".project_manager/wiki/evidence.md", "x\n");
    fixture.git(&["add", "-A"]);
    fixture.git(&["commit", "-qm", "seed"]);
    std::fs::remove_file(missing).unwrap();
    fixture.write(".project_manager/wiki/fresh.md", "y\n");
    let text = body("인용 `wiki/real.md:2` · 인용 `wiki/evidence.md:1` · 인용 `wiki/fresh.md:1`\n", "");
    let issues = fixture.issues(&text, None, None, true);
    assert_eq!(kinds(&issues), ["citation-unresolved"], "{issues:?}");
    assert!(issues[0].1.contains("wiki/evidence.md:1"));
}

// ── 점검 라운드 ─────────────────────────────────────────────────────────

#[test]
fn design_done_without_architect_round_is_blocking() {
    let fixture = Fixture::new();
    assert_eq!(kinds(&fixture.issues(&body("", DESIGN_FILLED), None, Some("done"), true)), ["architect-review-pending"]);
    assert!(!PROMOTE_ADVISORY_KINDS.contains(&"architect-review-pending"));
}

#[test]
fn seed_only_architect_round_is_blocking() {
    let fixture = Fixture::new();
    fixture.seed_round("architect", false);
    let issues = fixture.issues(&body("", DESIGN_FILLED), None, Some("done"), true);
    assert_eq!(kinds(&issues), ["architect-review-pending"]);
    assert!(issues[0].1.contains("빈 양식 그대로"), "{}", issues[0].1);
}

#[test]
fn collected_architect_round_passes() {
    let fixture = Fixture::new();
    fixture.seed_round("architect", true);
    assert!(fixture.issues(&body("", DESIGN_FILLED), None, Some("done"), true).is_empty());
}

#[test]
fn developer_round_does_not_satisfy_the_review_check() {
    let fixture = Fixture::new();
    fixture.seed_round("developer", true);
    assert_eq!(kinds(&fixture.issues(&body("", DESIGN_FILLED), None, Some("done"), true)), ["architect-review-pending"]);
}

#[test]
fn non_design_tickets_are_not_asked_for_a_review_round() {
    let fixture = Fixture::new();
    for design in [None, Some("n/a")] {
        assert!(fixture.issues(&plain(), None, design, true).is_empty(), "{design:?}");
    }
}

#[test]
fn design_required_reports_the_review_check_too() {
    let fixture = Fixture::new();
    assert_eq!(kinds(&fixture.issues(&body("", DESIGN_FILLED), None, Some("required"), true)), ["architect-review-pending"]);
}

#[test]
fn content_facts_off_yields_no_new_kinds() {
    let fixture = Fixture::new();
    fixture.write(".project_manager/tools/board.py", "a\n");
    let text = body("- 근거 `.project_manager/tools/absent.py:10`\n", DESIGN_FILLED);
    assert!(fixture.issues(&text, Some(&["tools/absent.py"]), Some("done"), false).is_empty());
}

// ── `_body_lint_issues` 설계 판정(test_ticket_design_stage.py) ───────────

/// 출하 템플릿의 설계 절(뼈대).
fn design_skeleton() -> String {
    let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.project_manager/wiki/tickets/_template.md")).unwrap();
    let rest = text.strip_prefix("---\n").unwrap();
    let body = &rest[rest.find("\n---\n").unwrap() + 5..];
    let start = body.find("## 설계").unwrap();
    let end = body[start + 1..].find("\n## ").map_or(body.len(), |i| start + 1 + i + 1);
    body[start..end].to_string()
}

fn design_body(section: &str) -> String {
    format!(
        "# T-0001 — 실 제목\n\n## 목표\n티켓 라이프사이클에 설계 단계를 신설한다.\n\n## 인터페이스\n`design:` frontmatter 필드 + claim 검사.\n\n## 결정\nestimate=large 만 자동 required · 그 외 n/a.\n\n{section}## 완료 조건 (Definition of Done)\n- [ ] 검사 + 단위 테스트\n\n## 참고\n- 근거 사례 T-0587 부검\n\n## 메모\n"
    )
}

#[test]
fn body_lint_issues_without_design_arg_is_legacy_clean() {
    let fixture = Fixture::new();
    assert!(fixture.all(&design_body(&design_skeleton()), None, None, false, false).is_empty());
}

#[test]
fn body_lint_issues_folds_design_verdict() {
    let fixture = Fixture::new();
    let issues = fixture.all(&design_body(&design_skeleton()), None, Some("required"), false, true);
    assert_eq!(kinds(&issues), ["design-pending"]);
}

/// 인용한 파일을 읽지 못하면 판정불능으로 세지 않고 엔진 오류다(설계 표 13-1). 권한으로 읽기를 막을 수 있는 Unix 에서만 돈다.
#[cfg(unix)]
#[test]
fn unreadable_cited_file_is_engine_error() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let cited = fixture.write(".project_manager/tools/board.py", "a\nb\nc\n");
    std::fs::set_permissions(&cited, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&cited).is_ok() {
        return; // 권한을 무시하는 계정(root)에서는 읽기를 막을 수 없다.
    }
    let home = home_at(&fixture.root, None, None).unwrap();
    let git = RealGit::new(&fixture.env).unwrap();
    let out = null_out();
    let leases = read_lease_rows_once(&home).unwrap();
    let sources = FactSources { git: &git, home: &home, leases: &leases, out: &out };
    let opts = LintOptions { strict_sections: false, design: None, touches: None, content_facts: true };
    let error = body_lint_issues(&sources, "T-0001", &body("- 근거 `.project_manager/tools/board.py:3`\n", ""), &opts).unwrap_err();
    std::fs::set_permissions(&cited, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(error.kind == "OS 오류" && error.detail.contains("board.py"), "{error:?}");
}

/// 부른 git 을 센다.
struct CountingGit<'a> {
    inner: RealGit<'a>,
    calls: std::cell::Cell<usize>,
}

impl GitRunner for CountingGit<'_> {
    fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<std::time::Duration>)
        -> Result<pm_infra::git::GitOutput, pm_infra::git::GitError> {
        self.calls.set(self.calls.get() + 1);
        self.inner.run(cwd, args, env_add, timeout)
    }
}

/// 대여 기록에 있는 슬롯 폴더에 `.git` 이 없으면 사실 검사는 git 을 한 번도 부르지 않고 엔진 오류로 끝난다(F-005). 그 폴더에서
/// git 을 부르면 git 이 위 폴더(PM 홈)의 저장소를 슬롯 저장소로 읽는다. 인용 색인(검색 뿌리)과 touches 좌표 두 길을 다 본다.
#[test]
fn slot_folder_without_git_stops_before_any_git_call() {
    let fixture = Fixture::new();
    fixture.write(".project_manager/tools/board.py", "a\n");
    fixture.git(&["add", "-A"]);
    fixture.git(&["commit", "-qm", "seed"]);
    fixture.register_slot_folder();
    // 엔진이 보이는 경로는 OS 구분자다(Windows 에서 `work/demo_1` 의 `/` 가 섞이지 않는다).
    let slot = fixture.root.join("work").join("demo_1");
    let head = |fixture: &Fixture| {
        RealGit::new(&fixture.env).unwrap().run(&fixture.root, &["status", "--porcelain", "--ignored"], &[], None).unwrap().stdout
    };
    let before = head(&fixture);
    let home = home_at(&fixture.root, None, None).unwrap();
    let git = CountingGit { inner: RealGit::new(&fixture.env).unwrap(), calls: std::cell::Cell::new(0) };
    let out = null_out();
    let leases = read_lease_rows_once(&home).unwrap();
    let sources = FactSources { git: &git, home: &home, leases: &leases, out: &out };
    let touches = Value::Seq(vec![Value::Str("work/demo_1/src/a.rs".into())]);
    for (body_text, touches) in [(body("- 근거 `src/missing.rs:3`\n", ""), None), (plain(), Some(&touches))] {
        let opts = LintOptions { strict_sections: false, design: None, touches, content_facts: true };
        let error = body_lint_issues(&sources, "T-0001", &body_text, &opts).unwrap_err();
        assert_eq!(error.kind, "실행 오류", "{error:?}");
        assert_eq!(error.detail, pm_infra::repo_coordinates::slot_without_git_detail("work/demo_1", &slot), "{error:?}");
    }
    assert_eq!(git.calls.get(), 0, "git 을 불렀다");
    assert_eq!(head(&fixture), before, "홈 저장소가 바뀌었다");
}
