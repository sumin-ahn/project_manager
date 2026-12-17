//! 파이썬 대조: `tools/twoway/gen_lint_home_cases.py` 가 Python 판 lint 검사 22개(R6-07 뒤 `lint_adapter_drift` 는 판 고정을 읽어 Python 과 원천이 달라 빠졌다)와 `lint_tickets` 전체를 홈마다 돌려 적은 결과와
//! Rust 결과가 같은가.
//!
//! 자료 한 줄은 `검사 이름<TAB>홈 JSON hex<TAB>결과 JSON hex` 다. 홈의 파일 목록은 그 홈의 첫 줄에만 있고, 줄마다 같은 파일로 새
//! 시험 폴더를 만들어 검사 하나를 돌린다. 결과는 finding 목록과 표준 오류 줄(홈 절대 경로는 `{홈}`) 또는 Python 예외 이름이다.
//! lint 경로는 git 을 부르지 않으므로 git 실행기는 불리면 실패한다. 알려진 차이 하나를 맞춰 비교한다: Rust 키 표에는
//! `runtime.py` 가 없어 모르는 키 finding 의 목록에 들어간다(다른 동작 3, 두 판 대조 규칙 '옮기지 않는 키'). YAML 오류 경고의
//! 괄호 안은 생성기와 같은 자리 표시로 바꾼다(규칙 'YAML 오류 문구'). 심볼릭 링크 항목이
//! 든 홈은 링크를 만들 수 있는 unix 에서만 돈다.

use pm_core::exit::{EngineError, PmError};
use pm_core::lint_report::LintFinding;
use pm_infra::areas_lint::{lint_areas_duplicate_repo, lint_areas_merge_union, lint_areas_repo_unregistered};
use pm_infra::conf_lint::{
    lint_delegate, lint_local_conf, lint_local_conf_keys, lint_local_conf_readable,
};
use pm_infra::env::Env;
use pm_infra::git::{GitError, GitOutput, GitRunner};
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::home_at;
use pm_infra::render_lint::lint_render_leak;
use pm_infra::ticket_lint::{
    lint_bodies, lint_claim_identity, lint_clusters, lint_codex_delegate_observations, lint_dependencies, lint_ideas,
    lint_legacy_growth_sections, lint_rounds, lint_tickets, LintCtx,
};
use pm_infra::wiki_lint::{lint_adr_author, lint_adr_lifecycle, lint_scopes, lint_status};
use pm_infra::wikilink_lint::{lint_unstable_refs, lint_wikilinks};
use pm_pycompat::pyjson::{loads, JValue};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const FIXTURE: &str = include_str!("fixtures/lint_home_cases.hex");
const HOME_MARK: &str = "{홈}";
const UNKNOWN_KEY_KIND: &str = "local-conf-unknown-key";
const UNPORTED_KEY: &str = "`runtime.py`";
const UNKNOWN_KEY_HEAD: &str = "엔진이 모르는 local.conf 키: ";
const UNKNOWN_KEY_TAIL: &str = " (오타 또는 폐기 키";
/// 생성기와 같은 YAML 오류 경고 자리 표시(두 판 대조 규칙 'YAML 오류 문구').
const YAML_WARNING_PATTERN: &str = r"(?s)( — \S+ \()(?:Scanner|Parser|Composer|Constructor|Reader)Error: .*?\)(\n  · frontmatter)";
const YAML_WARNING_MARK: &str = "${1}YAML 오류)${2}";

static COUNTER: AtomicUsize = AtomicUsize::new(0);

type Check = fn(&LintCtx) -> Result<Vec<LintFinding>, PmError>;

fn engine<T>(result: Result<T, EngineError>) -> Result<T, PmError> {
    result.map_err(PmError::Engine)
}

/// 검사 이름과 Rust 검사(Python `CHECKS` 순서).
fn checks() -> Vec<(&'static str, Check)> {
    vec![
        ("lint_dependencies", |c| engine(lint_dependencies(c))),
        ("lint_bodies", |c| engine(lint_bodies(c))),
        ("lint_ideas", |c| engine(lint_ideas(c))),
        ("lint_status", |c| engine(lint_status(c))),
        ("lint_wikilinks", |c| engine(lint_wikilinks(c))),
        ("lint_unstable_refs", |c| engine(lint_unstable_refs(c))),
        ("lint_scopes", |c| engine(lint_scopes(c))),
        ("lint_adr_lifecycle", |c| engine(lint_adr_lifecycle(c))),
        ("lint_adr_author", |c| engine(lint_adr_author(c))),
        ("lint_render_leak", |c| engine(lint_render_leak(c))),
        ("lint_areas_repo_unregistered", |c| engine(lint_areas_repo_unregistered(c))),
        ("lint_areas_duplicate_repo", |c| engine(lint_areas_duplicate_repo(c))),
        ("lint_areas_merge_union", |c| engine(lint_areas_merge_union(c))),
        ("lint_delegate", |c| engine(lint_delegate(c))),
        ("lint_local_conf", |c| engine(lint_local_conf(c))),
        ("lint_local_conf_keys", |c| engine(lint_local_conf_keys(c))),
        ("lint_local_conf_readable", |c| engine(lint_local_conf_readable(c))),
        ("lint_rounds", |c| engine(lint_rounds(c))),
        ("lint_clusters", |c| engine(lint_clusters(c))),
        ("lint_legacy_growth_sections", |c| engine(lint_legacy_growth_sections(c))),
        ("lint_codex_delegate_observations", lint_codex_delegate_observations),
        ("lint_claim_identity", |c| engine(lint_claim_identity(c))),
        ("lint_tickets", lint_tickets),
    ]
}

/// lint 경로는 git 을 부르지 않는다.
struct NoGit;

impl GitRunner for NoGit {
    fn run(&self, cwd: &Path, args: &[&str], _env: &[(&str, &str)], _timeout: Option<Duration>) -> Result<GitOutput, GitError> {
        panic!("lint 가 git 을 불렀다: {} {args:?}", cwd.display())
    }
}

#[derive(Clone, Default)]
struct Memory(Rc<RefCell<Vec<u8>>>);

impl Write for Memory {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("lint-home-parity-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn unhex_bytes(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn items(value: &JValue) -> &[JValue] {
    match value {
        JValue::Arr(items) => items,
        other => panic!("목록이 아니다: {other:?}"),
    }
}

fn text(value: &JValue) -> &str {
    value.as_str().unwrap_or_else(|| panic!("글이 아니다: {value:?}"))
}

fn has_link(files: &JValue) -> bool {
    items(files).iter().any(|entry| items(entry)[1] == JValue::Null)
}

#[cfg(unix)]
fn symlink(target: &str, path: &Path) {
    std::os::unix::fs::symlink(target, path).unwrap();
}

#[cfg(not(unix))]
fn symlink(_target: &str, _path: &Path) {
    unreachable!("링크가 든 홈은 unix 에서만 만든다");
}

fn build(root: &Path, files: &JValue) {
    for entry in items(files) {
        let entry = items(entry);
        let path = root.join(text(&entry[0]));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        match &entry[1] {
            JValue::Null => symlink(text(&entry[2]), &path),
            bytes => std::fs::write(&path, unhex_bytes(text(bytes))).unwrap(),
        }
    }
}

/// 모르는 키 finding 에서 `runtime.py` 를 뺀다(목록이 비면 finding 을 뺀다).
fn without_unported_key(findings: Vec<LintFinding>) -> Vec<LintFinding> {
    findings
        .into_iter()
        .filter_map(|mut finding| {
            if finding.kind != UNKNOWN_KEY_KIND {
                return Some(finding);
            }
            let (head, rest) = finding.detail.split_once(UNKNOWN_KEY_HEAD).map(|(h, r)| (h.to_string(), r.to_string())).unwrap();
            let (keys, tail) = rest.split_once(UNKNOWN_KEY_TAIL).unwrap();
            let kept: Vec<&str> = keys.split(", ").filter(|key| *key != UNPORTED_KEY).collect();
            if kept.is_empty() {
                return None;
            }
            finding.detail = format!("{head}{UNKNOWN_KEY_HEAD}{}{UNKNOWN_KEY_TAIL}{tail}", kept.join(", "));
            Some(finding)
        })
        .collect()
}

fn findings_json(findings: &[LintFinding], root: &str) -> JValue {
    let mark = |s: &str| JValue::Str(s.replace(root, HOME_MARK).replace('\\', "/"));
    JValue::Arr(findings.iter().map(|f| JValue::Arr(vec![mark(&f.label), mark(&f.kind), mark(&f.detail)])).collect())
}

/// 출하 파일이 판 고정 커밋으로 맞춰진 판 고정 — `lint_tickets` 안의 `lint_adapter_drift`(R6-07, 판 고정 비교)가 0건이다. 생성기는 Python
/// `lint_tickets` 의 어댑터 어긋남을 0건으로 바꿔 끼운다(Python 은 local.conf `upstream.rev` 를 읽어 원천이 다르다, D14).
fn write_synced_pin(root: &Path) {
    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
    let pin = pm_core::engine_pin::EnginePin { version: "v2.0.0".into(), commit: COMMIT.into(), release: String::new(), shipped: COMMIT.into() };
    std::fs::create_dir_all(root.join(".project_manager")).unwrap();
    std::fs::write(root.join(".project_manager").join("engine.pin"), pm_core::engine_pin::render_pin(&pin)).unwrap();
}

/// 검사 하나를 새 홈에서 돌린 결과(Python 결과와 같은 꼴).
fn run_check(check: Check, files: &JValue) -> JValue {
    let scratch = Scratch::new();
    build(&scratch.0, files);
    write_synced_pin(&scratch.0);
    let home = home_at(&scratch.0, None, None).unwrap();
    let env = Env::from_pairs(Vec::<(String, String)>::new());
    let errors = Memory::default();
    let out = Out::new(
        Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: Encoding::Utf8 },
        Sink { writer: Box::new(errors.clone()), terminal: false, encoding: Encoding::Utf8 },
    );
    let ctx = LintCtx::new(&home, &env, &out, &NoGit);
    let result = check(&ctx);
    out.flush();
    let root = scratch.0.to_string_lossy().into_owned();
    let stderr = String::from_utf8(errors.0.borrow().clone()).unwrap().replace(&root, HOME_MARK).replace('\\', "/");
    let stderr: Vec<JValue> = regex::Regex::new(YAML_WARNING_PATTERN)
        .unwrap()
        .replace_all(&stderr, YAML_WARNING_MARK)
        .lines()
        .map(|line| JValue::Str(line.to_string()))
        .collect();
    let head = match result {
        Ok(found) => ("findings".to_string(), findings_json(&without_unported_key(found), &root)),
        Err(PmError::Engine(error)) => ("raise".to_string(), JValue::Str(error.kind)),
        Err(PmError::Reject(message)) => panic!("거절은 lint 결과에 없다: {message}"),
    };
    JValue::Obj(vec![head, ("stderr".to_string(), JValue::Arr(stderr))])
}

#[test]
fn lint_checks_match_python_per_home() {
    let table: BTreeMap<&str, Check> = checks().into_iter().collect();
    let mut homes: BTreeMap<String, JValue> = BTreeMap::new();
    let (mut compared, mut skipped) = (0, 0);
    let mut failures = Vec::new();
    for (index, line) in FIXTURE.lines().enumerate() {
        let parts: Vec<&str> = line.split('\t').collect();
        let (name, given, want) =
            (parts[0], loads(&String::from_utf8(unhex_bytes(parts[1])).unwrap()).unwrap(), loads(&String::from_utf8(unhex_bytes(parts[2])).unwrap()).unwrap());
        let label = text(given.get("home").unwrap()).to_string();
        if let Some(files) = given.get("files") {
            homes.insert(label.clone(), files.clone());
        }
        let files = &homes[&label];
        if cfg!(not(unix)) && has_link(files) {
            skipped += 1;
            continue;
        }
        let check = *table.get(name).unwrap_or_else(|| panic!("모르는 검사: {name}"));
        let got = run_check(check, files);
        compared += 1;
        if got != want {
            failures.push(format!("줄 {} [{label}] {name}\nwant {want:?}\ngot  {got:?}", index + 1));
        }
    }
    assert_eq!(homes.len() * table.len(), compared + skipped, "홈마다 검사 23개");
    assert!(compared > 0);
    assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.join("\n----\n"));
}
