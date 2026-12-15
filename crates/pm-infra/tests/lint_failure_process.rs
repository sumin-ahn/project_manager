//! lint 의 실패 자리(설계 10장 다른 동작 6~13, 15)와 Windows 대소문자 무시 glob 을 실제 파일로 본다.
//!
//! - unix: 권한 000 인 파일·폴더를 두고 그 자리를 읽는 검사가 엔진 오류(`PermissionError`)로 끝나는지 본다. Python 은 이 자리들을
//!   건너뛰거나 권고 finding 으로 바꾼다(다른 동작 6~9, 11~13, 15). root 로 돌면 권한이 막지 않아 실패로 드러난다.
//! - Windows: 대문자 확장자 `X.MD` 문서의 dangling wikilink 가 잡힌다(Python `Path.rglob("*.md")` 와 같이 대소문자 무시).
//! - unix: 라운드 폴더 이름 `CON` 의 라운드 규칙 오류는 그 티켓만 `round-unreadable` 이고 다른 티켓 판정은 이어 간다.
//! - 두 OS 공통: ADR 머리말이 참인 비매핑 값이면 수명·작성자 검사가 그 파일을 건너뛴다(다른 동작 10, Python 은 `AttributeError`).

use pm_core::exit::{EngineError, PmError};
use pm_core::lint_report::LintFinding;
use pm_infra::env::Env;
use pm_infra::git::{GitError, GitOutput, GitRunner};
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::home_at;
use pm_infra::ticket_lint::LintCtx;
use pm_infra::wiki_lint::{lint_adr_author, lint_adr_lifecycle};
use pm_infra::wikilink_lint::lint_wikilinks;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct NoGit;

impl GitRunner for NoGit {
    fn run(&self, cwd: &Path, args: &[&str], _env: &[(&str, &str)], _timeout: Option<Duration>) -> Result<GitOutput, GitError> {
        panic!("lint 가 git 을 불렀다: {} {args:?}", cwd.display())
    }
}

/// 시험 폴더. 지울 때 권한을 되돌려 실패 뒤에도 남지 않게 한다.
struct Scratch(PathBuf);

impl Scratch {
    fn new(files: &[(&str, &str)]) -> Scratch {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("lint-failure-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        for (rel, content) in files {
            let file = path.join(rel);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, content).unwrap();
        }
        std::fs::create_dir_all(path.join(".project_manager/wiki/tickets/open")).unwrap();
        // `lint_adapter_drift` 는 판 고정을 읽는다(R6-07) — 출하 파일이 판 고정 커밋으로 맞춰진 판 고정.
        const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
        let pin = pm_core::engine_pin::EnginePin { version: "v2.0.0".into(), commit: COMMIT.into(), release: String::new(), shipped: COMMIT.into() };
        std::fs::write(path.join(".project_manager/engine.pin"), pm_core::engine_pin::render_pin(&pin)).unwrap();
        Scratch(path)
    }

    #[cfg(unix)]
    fn deny(&self, rel: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(self.0.join(rel), std::fs::Permissions::from_mode(0o000)).unwrap();
    }

    fn run<T>(&self, check: impl FnOnce(&LintCtx) -> Result<T, PmError>) -> Result<T, PmError> {
        let home = home_at(&self.0, None, None).unwrap();
        let env = Env::from_pairs(Vec::<(String, String)>::new());
        let sink = || Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: Encoding::Utf8 };
        let out = Out::new(sink(), sink());
        let ctx = LintCtx::new(&home, &env, &out, &NoGit);
        check(&ctx)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        #[cfg(unix)]
        restore_permissions(&self.0);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
fn restore_permissions(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755));
    if let Ok(listing) = std::fs::read_dir(dir) {
        for entry in listing.flatten() {
            let path = entry.path();
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755));
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                restore_permissions(&path);
            }
        }
    }
}

fn engine<T>(result: Result<T, EngineError>) -> Result<T, PmError> {
    result.map_err(PmError::Engine)
}

fn kinds(findings: &[LintFinding]) -> Vec<(String, String)> {
    findings.iter().map(|f| (f.label.clone(), f.kind.clone())).collect()
}

#[cfg(unix)]
fn assert_permission_error<T: std::fmt::Debug>(case: &str, result: Result<T, PmError>) {
    match result {
        Err(PmError::Engine(error)) => assert_eq!(error.kind, "PermissionError", "{case}: {error:?}"),
        other => panic!("{case}: 엔진 오류여야 한다 — {other:?}"),
    }
}

/// 권한 000 자리마다 (설명, 홈 파일, 막을 경로).
#[cfg(unix)]
const DENIED: [(&str, &[(&str, &str)], &str); 8] = [
    ("6 wikilink 대상 문서", &[(".project_manager/wiki/x.md", "[[ADR-0001]]")], ".project_manager/wiki/x.md"),
    ("7 수집 폴더 아래 하위 폴더", &[(".project_manager/wiki/sub/y.md", "")], ".project_manager/wiki/sub"),
    ("8 local.conf", &[(".project_manager/local.conf", "upstream.path=/u\n")], ".project_manager/local.conf"),
    ("9 ADR 머리말", &[(".project_manager/wiki/decisions/0001-x.md", "---\nstatus: x\n---\n")], ".project_manager/wiki/decisions/0001-x.md"),
    (
        "11 render 대상 파일",
        &[(".project_manager/local.conf", ""), (".project_manager/engine.manifest", ".claude/agents @render\n"), (".claude/agents/a.md", "{{A}}")],
        ".claude/agents/a.md",
    ),
    ("12 라운드 파일", &[(".project_manager/wiki/tickets/rounds/T-0001/01-architect.md", "# x\n")], ".project_manager/wiki/tickets/rounds/T-0001/01-architect.md"),
    (
        "13 Codex 관측 파일",
        &[(".project_manager/.local/delegate-channel/codex-observations.jsonl", "{}\n")],
        ".project_manager/.local/delegate-channel/codex-observations.jsonl",
    ),
    ("15 areas union 의 .gitattributes", &[(".project_manager/areas.md", "| repo |\n|---|\n"), (".gitattributes", "")], ".gitattributes"),
];

#[cfg(unix)]
fn check_denied() {
    // root 는 권한 000 을 읽을 수 있어 아래 단언이 실패로 드러난다(R2-11 과 같음).
    for (case, files, denied) in DENIED {
        let scratch = Scratch::new(files);
        scratch.deny(denied);
        assert_permission_error(case, scratch.run(pm_infra::ticket_lint::lint_tickets));
    }
    // local.conf 는 판독 검사 자신이 엔진 오류를 낸다(Python 은 `local-conf-unreadable` 권고, 다른 동작 8).
    let scratch = Scratch::new(&[(".project_manager/local.conf", "upstream.path=/u\n")]);
    scratch.deny(".project_manager/local.conf");
    assert_permission_error("8 local.conf 판독 검사", scratch.run(|ctx| engine(pm_infra::conf_lint::lint_local_conf_readable(ctx))));
}

/// 한 티켓의 라운드 판정 실패(라운드 규칙 오류)는 그 티켓만 `round-unreadable` 로 내고 다른 티켓 판정은 이어 간다
/// (Python `test_lint_rounds_fail_soft_boundary_is_one_ticket`). 플랫폼 예약 장치 이름 `CON` 은 Windows 에서 폴더로 만들 수 없다.
#[cfg(unix)]
fn check_round_rule_error_is_one_ticket() {
    // Python 시험은 developer 빈 양식이다. 빈 양식이면 역할과 무관하게 같은 판정이라 머리말 없이 만드는 architect 양식을 쓴다.
    let architect = pm_core::round_form::render_plain_role_form("architect").unwrap();
    let scratch = Scratch::new(&[
        (".project_manager/wiki/tickets/claimed/T-3013-x.md", "---\nid: T-3013\ntitle: x\nstatus: claimed\n---\n# T-3013\n"),
        (".project_manager/wiki/tickets/rounds/T-3013/01-architect.md", &format!("## 설계 (architect · 2026-01-02)\n\n{architect}")),
    ]);
    std::fs::create_dir_all(scratch.0.join(".project_manager/wiki/tickets/rounds/CON")).unwrap();
    let found = scratch.run(|ctx| engine(pm_infra::ticket_lint::lint_rounds(ctx))).unwrap();
    assert_eq!(
        kinds(&found),
        [("CON".to_string(), "round-unreadable".to_string()), ("T-3013".to_string(), pm_core::round_rules::PROBLEM_PENDING.to_string())]
    );
}

#[cfg(windows)]
fn check_upper_case_extension() {
    let scratch = Scratch::new(&[(".project_manager/wiki/X.MD", "[[ADR-0999]]")]);
    let found = scratch.run(|ctx| engine(lint_wikilinks(ctx))).unwrap();
    assert_eq!(kinds(&found), [("ADR-0999".to_string(), "dangling-wikilink".to_string())]);
}

fn check_non_mapping_adr_is_skipped() {
    let scratch = Scratch::new(&[
        (".project_manager/wiki/decisions/0001-x.md", "---\n- a\n---\n"),
        (".project_manager/wiki/decisions/0002-y.md", "---\nstatus: amended\nauthor: nope\n---\n"),
    ]);
    let lifecycle = scratch.run(|ctx| engine(lint_adr_lifecycle(ctx))).unwrap();
    assert_eq!(kinds(&lifecycle), [("ADR-0002".to_string(), "adr-lifecycle".to_string())]);
    let author = scratch.run(|ctx| engine(lint_adr_author(ctx))).unwrap();
    assert_eq!(kinds(&author), [("ADR-0002".to_string(), "adr-author".to_string())]);
    let links = scratch.run(|ctx| engine(lint_wikilinks(ctx))).unwrap();
    assert!(links.is_empty(), "{links:?}");
}

#[test]
fn lint_failure_places_are_engine_errors() {
    #[cfg(unix)]
    check_denied();
    #[cfg(unix)]
    check_round_rule_error_is_one_ticket();
    #[cfg(windows)]
    check_upper_case_extension();
    check_non_mapping_adr_is_skipped();
}
