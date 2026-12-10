//! 현재-진실 문서 freshness 검사와 소유 저장소 해소 (Python `app/freshness_lint.py`).
//!
//! `verified_at` 고정 커밋을 판정하고(`DocGit::pin`) 유효하면 그 뒤에 엔진 코드 트리(`.project_manager/tools`)에 커밋이
//! 있는지 본다. 문서의 `repo:` 는 `self`(홈 뿌리)와 `upstream`(local.conf `upstream.path` 의 경로형 checkout)만 받는다.
//! 문서 없음·머리말 없음·`verified_at` 없음은 건너뛰고, 읽기 실패와 깨진 머리말·환경 실패는 엔진 오류다(T-1111 다른 동작
//! 8~10).

use crate::doc_git::{DocGit, Identity, Pin};
use crate::doc_page_store::{attribute_error, load_error, Owner, OWNER_SELF};
use crate::env::Env;
use crate::fs::{is_dir, FsError};
use crate::git::GitRunner;
use crate::out::Out;
use crate::paths::{architecture_file, display, resolve_lenient, status_file};
use crate::stores::local_config;
use crate::ticket_store::{load_ticket, LoadError};
use crate::user_home::{expanded_user_path, UserPathError};
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_core::ticket_rules::TicketParseError;
use pm_pycompat::pyfmt::{py_repr, py_str, py_strip};
use pm_pycompat::pyyaml::Value;
use regex::Regex;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// 현재-진실 문서의 매핑 경로(`_CURRENT_TRUTH_ENGINE_PATHS`).
pub const CURRENT_TRUTH_ENGINE_PATHS: [&str; 1] = [".project_manager/tools"];
pub const OWNER_UPSTREAM: &str = "upstream";
const UPSTREAM_PATH_KEY: &str = "upstream.path";
/// `load_ticket` 의 머리말 없음 글 머리(`ValueError("missing frontmatter: …")`).
const MISSING_FRONTMATTER: &str = "missing frontmatter:";
/// 표시용 sha 앞 글자 수(`sha[:12]`).
const SHORT_SHA_CHARS: usize = 12;
const STALE_SUFFIX: &str = "-stale";
const UNVERIFIABLE_SUFFIX: &str = "-unverifiable";

/// lint finding 하나 — board 순서 (라벨, 종류, 글).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LintFinding {
    pub label: String,
    pub kind: String,
    pub detail: String,
}

impl LintFinding {
    pub fn new(label: impl Into<String>, kind: impl Into<String>, detail: impl Into<String>) -> LintFinding {
        LintFinding { label: label.into(), kind: kind.into(), detail: detail.into() }
    }
}

/// 명령 하나의 문서 검사 맥락. local.conf 는 처음 쓸 때 한 번 읽고 소유 저장소 해소는 `repo:` 값마다 기억한다.
pub struct DocCtx<'a> {
    pub home: &'a Home,
    pub env: &'a Env,
    pub out: &'a Out,
    pub git: DocGit<'a>,
    local_conf: RefCell<Option<Vec<(String, String)>>>,
    owners: RefCell<Vec<(Owner, Result<PathBuf, String>)>>,
    /// 폴더 touch 전개 결과((checkout, norm) → 파일들).
    pub(crate) expansions: RefCell<Vec<((PathBuf, String), Vec<String>)>>,
}

impl<'a> DocCtx<'a> {
    pub fn new(home: &'a Home, env: &'a Env, out: &'a Out, runner: &'a dyn GitRunner) -> DocCtx<'a> {
        DocCtx::with_git(home, env, out, DocGit::new(runner))
    }

    pub fn with_git(home: &'a Home, env: &'a Env, out: &'a Out, git: DocGit<'a>) -> DocCtx<'a> {
        DocCtx {
            home,
            env,
            out,
            git,
            local_conf: RefCell::new(None),
            owners: RefCell::new(Vec::new()),
            expansions: RefCell::new(Vec::new()),
        }
    }

    fn upstream_value(&self) -> Result<String, EngineError> {
        if self.local_conf.borrow().is_none() {
            let conf = local_config(self.home)?;
            *self.local_conf.borrow_mut() = Some(conf);
        }
        let conf = self.local_conf.borrow();
        let value = conf.as_ref().expect("방금 읽었다").iter().find(|(key, _)| key == UPSTREAM_PATH_KEY).map(|(_, v)| v.clone());
        Ok(py_strip(&value.unwrap_or_default()).to_string())
    }
}

fn scp_style() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A(?:[^/\\:]+@[^/\\:]+:.+|[A-Za-z][A-Za-z0-9_.-]*:.+)\n?\z").expect("고정 정규식"))
}

fn windows_drive_path() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[A-Za-z]:[\\/]").expect("고정 정규식"))
}

/// upstream 값이 로컬 경로가 아닌가(드라이브 경로를 빼고 `://` 가 있거나 scp 꼴).
pub fn upstream_is_url(upstream: &str) -> bool {
    !windows_drive_path().is_match(upstream) && (upstream.contains("://") || scp_style().is_match(upstream))
}

/// `repo:` 값 가운데 저장소를 찾지 않고 정해지는 갈래 — `Some(Ok(()))` 은 `self`, `Some(Err(사유))` 는 미지원 값, None 은
/// `upstream`(local.conf 로 해소).
pub fn owner_value_reason(owner: &Owner) -> Option<Result<(), String>> {
    match owner {
        Owner::Other(Value::Null) => Some(Err("repo(null) 미지원 — 키 부재 또는 self/upstream 이어야 함".into())),
        Owner::Other(value) => Some(Err(format!("repo({}) 미지원 — self 또는 upstream 이어야 함", py_repr(value)))),
        Owner::Text(text) => {
            let value = py_strip(text);
            if value == OWNER_SELF {
                Some(Ok(()))
            } else if value != OWNER_UPSTREAM {
                let shown = if value.is_empty() { "<empty>" } else { value };
                Some(Err(format!("repo({shown}) 미지원 — self 또는 upstream 이어야 함")))
            } else {
                None
            }
        }
    }
}

/// 엄격한 `Path.exists()` — 없음·중간이 폴더 아님만 거짓.
fn exists(path: &Path) -> Result<bool, FsError> {
    match std::fs::metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if crate::fs::is_absent(&error) => Ok(false),
        Err(error) => Err(FsError::io(error, path)),
    }
}

/// `_freshness_owner_repo(home, owner)` — 바깥 Err 는 엔진 오류, 안쪽 Err 는 사유 글(Python 과 바이트로 같음).
pub fn freshness_owner_repo(ctx: &DocCtx, owner: &Owner) -> Result<Result<PathBuf, String>, EngineError> {
    if let Some((_, known)) = ctx.owners.borrow().iter().find(|(seen, _)| seen == owner) {
        return Ok(known.clone());
    }
    let resolved = resolve_owner(ctx, owner)?;
    ctx.owners.borrow_mut().push((owner.clone(), resolved.clone()));
    Ok(resolved)
}

fn resolve_owner(ctx: &DocCtx, owner: &Owner) -> Result<Result<PathBuf, String>, EngineError> {
    match owner_value_reason(owner) {
        Some(Ok(())) => return Ok(Ok(ctx.home.root.clone())),
        Some(Err(reason)) => return Ok(Err(reason)),
        None => {}
    }
    let upstream = ctx.upstream_value()?;
    if upstream.is_empty() {
        return Ok(Err("local.conf upstream.path 미설정으로 소유 repo 미해소".into()));
    }
    if upstream_is_url(&upstream) {
        return Ok(Err("local.conf upstream.path 이 URL이라 로컬 소유 repo 미해소".into()));
    }
    let failed = || Ok(Err(format!("upstream 경로 해소 실패({upstream})")));
    let mut candidate = match expanded_user_path(ctx.env, &upstream) {
        Ok(path) => path,
        Err(UserPathError::NoHome | UserPathError::MissingUserHome { .. }) => return failed(),
        Err(UserPathError::Engine(error)) => return Err(error),
    };
    if !candidate.is_absolute() {
        candidate = ctx.home.root.join(candidate);
    }
    if !candidate.is_absolute() {
        // Windows 드라이브 상대 경로(`C:x`)는 드라이브의 현재 폴더를 읽어야 풀린다 — 엔진은 현재 폴더를 읽지 않는다.
        return failed();
    }
    let candidate = resolve_lenient(&candidate)?;
    if !is_dir(&candidate)? {
        return Ok(Err(format!("upstream 경로 부재/이동({})", display(&candidate))));
    }
    if !exists(&candidate.join(".git"))? {
        return Ok(Err(format!("upstream 경로가 git checkout 아님({})", display(&candidate))));
    }
    match ctx.git.identity(&candidate)? {
        Identity::Repo { inside: true, .. } => Ok(Ok(candidate)),
        _ => Ok(Err(format!("upstream 경로 git checkout 검증 실패({})", display(&candidate)))),
    }
}

fn first_chars(text: &str, count: usize) -> &str {
    match text.char_indices().nth(count) {
        Some((index, _)) => &text[..index],
        None => text,
    }
}

/// `_unverifiable_sha_reason(status, sha)` — `Pin::Ok` 는 부르지 않는다.
pub fn unverifiable_sha_reason(pin: &Pin, sha: &str) -> String {
    match pin {
        Pin::NonSha => format!("verified_at({sha}) 이 고정 sha 아님(HEAD/브랜치/태그?)"),
        Pin::NonAncestor => format!("verified_at({}) 이 HEAD 선조 아님(딴 브랜치/앞선 checkout?)", first_chars(sha, SHORT_SHA_CHARS)),
        Pin::Ambiguous => format!("verified_at({sha}) 축약 sha 가 모호(repo 성장으로 다중 매칭) — full OID 로 재핀"),
        Pin::Unresolved | Pin::Ok(_) => {
            format!("verified_at({}) 이 이 저장소 commit 으로 해소 안 됨(타 git SHA?)", first_chars(sha, SHORT_SHA_CHARS))
        }
    }
}

/// `sha[:12]`.
pub fn short_sha(sha: &str) -> &str {
    first_chars(sha, SHORT_SHA_CHARS)
}

/// 현재-진실 문서의 머리말 — 문서 없음·머리말 없음은 None, 그 밖의 읽기·해석 실패는 엔진 오류.
fn current_truth_frontmatter(doc_file: &Path) -> Result<Option<Value>, EngineError> {
    if !exists(doc_file)? {
        return Ok(None);
    }
    match load_ticket(doc_file) {
        Ok((fm, _)) => Ok(Some(fm)),
        Err(LoadError::Parse(TicketParseError::Value(message))) if message.starts_with(MISSING_FRONTMATTER) => Ok(None),
        Err(error) => Err(load_error(error)),
    }
}

/// `_verified_at_finding(home, doc_file, pathspecs, label, kind)`.
fn verified_at_finding(ctx: &DocCtx, doc_file: &Path, label: &str, kind: &str) -> Result<Vec<LintFinding>, EngineError> {
    let Some(fm) = current_truth_frontmatter(doc_file)? else { return Ok(Vec::new()) };
    if !matches!(fm, Value::Map(_)) {
        return Err(attribute_error(&fm, "get"));
    }
    let sha = match fm.get("verified_at") {
        Some(value) if value.truthy() => py_strip(&py_str(value)).to_string(),
        _ => String::new(),
    };
    if sha.is_empty() {
        return Ok(Vec::new());
    }
    let owner = match fm.get("repo") {
        None => Owner::Text(OWNER_SELF.into()),
        Some(Value::Str(text)) => Owner::Text(text.clone()),
        Some(other) => Owner::Other(other.clone()),
    };
    let unverifiable = kind.replace(STALE_SUFFIX, UNVERIFIABLE_SUFFIX);
    let repo = match freshness_owner_repo(ctx, &owner)? {
        Ok(repo) => repo,
        Err(reason) => {
            return Ok(vec![LintFinding::new(label, unverifiable, format!("소유 repo freshness 검증 불가 — {reason} · architect 재검증 필요"))]);
        }
    };
    let full = match ctx.git.pin(&repo, &sha)? {
        Pin::Ok(full) => full,
        other => {
            let detail = format!("{} — freshness 검증 불가·architect 재검증 필요", unverifiable_sha_reason(&other, &sha));
            return Ok(vec![LintFinding::new(label, unverifiable, detail)]);
        }
    };
    if ctx.git.commits_between_literal(&repo, &full, &CURRENT_TRUTH_ENGINE_PATHS)? != Some(true) {
        return Ok(Vec::new());
    }
    Ok(vec![LintFinding::new(label, kind, format!("verified_at({}) 이후 매핑 경로에 커밋 있음 — architect 재검증 필요", short_sha(&sha)))])
}

/// `lint_architecture_freshness(home)`.
pub fn lint_architecture_freshness(ctx: &DocCtx) -> Result<Vec<LintFinding>, EngineError> {
    verified_at_finding(ctx, &architecture_file(ctx.home), "architecture.md", "architecture-stale")
}

/// `lint_status_freshness(home)`.
pub fn lint_status_freshness(ctx: &DocCtx) -> Result<Vec<LintFinding>, EngineError> {
    verified_at_finding(ctx, &status_file(ctx.home), "status.md", "status-stale")
}

/// 문서 검사 시험의 공용 도구 — 격리 git 환경의 임시 홈, 페이지 쓰기, 날짜를 정한 커밋, 표준 오류 받기.
#[cfg(test)]
pub(crate) mod testkit {
    use super::*;
    use crate::board_git::testhome::{captured, hermetic_env, Memory, PlainDir};
    use crate::git::{GitOutput, RealGit};
    use crate::paths::{domain_dir, home_at};
    use std::cell::Cell;

    /// 커밋 시각의 시작(2026-01-01T00:00:00Z)과 커밋마다 늘리는 초.
    pub const EPOCH: i64 = 1_767_225_600;
    const STEP: i64 = 60;

    /// 시험 홈 하나(`dir/home`, 기본은 git 저장소).
    pub struct Kit {
        pub dir: PlainDir,
        pub env: Env,
        pub home: Home,
        pub out: Out,
        err: Memory,
        clock: Cell<i64>,
    }

    impl Kit {
        /// 뿌리가 git 저장소(브랜치 main, 커밋 없음)인 홈.
        pub fn new() -> Kit {
            let kit = Kit::bare();
            kit.init(&kit.home.root);
            kit
        }

        /// 뿌리가 git 저장소가 아닌 홈.
        pub fn bare() -> Kit {
            let dir = PlainDir::new();
            let env = hermetic_env(dir.path());
            let root = dir.path().join("home");
            std::fs::create_dir_all(root.join(".project_manager")).unwrap();
            let home = home_at(&root, None, None).unwrap();
            let (out, err) = captured();
            Kit { dir, env, home, out, err, clock: Cell::new(EPOCH) }
        }

        pub fn root(&self) -> &Path {
            &self.home.root
        }

        pub fn domain(&self) -> PathBuf {
            domain_dir(&self.home)
        }

        /// 홈 뿌리 기준 파일 쓰기(폴더를 만든다).
        pub fn write(&self, rel: &str, text: &str) -> PathBuf {
            write_file(&self.root().join(rel), text)
        }

        /// domain 페이지(`---\n<머리말>\n---\n<본문>`).
        pub fn page(&self, name: &str, frontmatter: &str, body: &str) -> PathBuf {
            write_file(&self.domain().join(name), &format!("---\n{frontmatter}\n---\n{body}"))
        }

        pub fn git(&self) -> RealGit<'_> {
            RealGit::new(&self.env).unwrap()
        }

        pub fn run(&self, repo: &Path, args: &[&str], env_add: &[(&str, &str)]) -> GitOutput {
            self.git().run(repo, args, env_add, None).unwrap()
        }

        /// 실패하면 시험 실패인 git. 표준 출력을 돌려준다.
        pub fn sh(&self, repo: &Path, args: &[&str]) -> String {
            let output = self.run(repo, args, &[]);
            assert_eq!(output.code, 0, "git {args:?}: {}", output.stderr);
            output.stdout
        }

        pub fn init(&self, repo: &Path) {
            std::fs::create_dir_all(repo).unwrap();
            self.sh(repo, &["init", "-q", "-b", "main"]);
        }

        /// 모두 더해 커밋하고 HEAD 를 돌려준다(시각은 커밋마다 1분씩).
        pub fn commit(&self, repo: &Path, message: &str) -> String {
            self.clock.set(self.clock.get() + STEP);
            self.commit_with_date(repo, message, &format!("{} +0000", self.clock.get()))
        }

        /// 날짜를 정한 커밋(`date` 는 git 날짜 글).
        pub fn commit_with_date(&self, repo: &Path, message: &str, date: &str) -> String {
            self.sh(repo, &["add", "-A"]);
            let env = [("GIT_AUTHOR_DATE", date), ("GIT_COMMITTER_DATE", date)];
            let output = self.run(repo, &["commit", "-q", "--allow-empty", "-m", message], &env);
            assert_eq!(output.code, 0, "commit: {}", output.stderr);
            py_strip(&self.sh(repo, &["rev-parse", "HEAD"])).to_string()
        }

        /// `local.conf` 에 `upstream.path=<값>`.
        pub fn upstream(&self, value: &str) {
            write_file(&self.home.local_conf, &format!("upstream.path={value}\n"));
        }

        pub fn stderr(&self) -> String {
            self.err.text()
        }
    }

    pub fn write_file(path: &Path, text: &str) -> PathBuf {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        path.to_path_buf()
    }

    /// 시험 홈의 맥락.
    pub fn ctx<'a>(kit: &'a Kit, runner: &'a dyn GitRunner) -> DocCtx<'a> {
        DocCtx::new(&kit.home, &kit.env, &kit.out, runner)
    }

    /// finding 의 (라벨, 종류).
    pub fn kinds(findings: &[LintFinding]) -> Vec<(String, String)> {
        findings.iter().map(|f| (f.label.clone(), f.kind.clone())).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::testkit::{ctx, write_file, Kit};
    use super::*;
    use crate::doc_lint::lint_domain_freshness;
    use crate::git::scripted::ScriptedGit;
    use crate::user_home::{expanded_user_path_for, expanduser_text, Expansion, PasswdLookup};
    use pm_core::platform::Os;
    use pm_pycompat::pyjson::{dumps_str, loads, JValue};
    use pm_pycompat::pyyaml::safe_load;
    use std::ffi::{OsStr, OsString};

    // ── 비교 자료 `doc_rules_cases.hex` 의 pm-infra 묶음 ──

    const DOC_RULES_FIXTURE: &str = include_str!("../../pm-core/tests/fixtures/doc_rules_cases.hex");
    const INFRA_GROUPS: [&str; 5] = ["is_hex_sha", "unverifiable_sha_reason", "owner_reason", "upstream_kind", "expanduser"];

    fn unhex(s: &str) -> String {
        String::from_utf8((0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()).unwrap()
    }

    fn text(value: &JValue) -> &str {
        value.as_str().unwrap_or_else(|| panic!("글이 아님: {value:?}"))
    }

    /// 표로 된 passwd.
    struct TablePasswd(Vec<(String, String)>, Option<String>);

    impl PasswdLookup for TablePasswd {
        fn home_by_name(&self, name: &OsStr) -> std::io::Result<Option<OsString>> {
            Ok(self.0.iter().find(|(n, _)| OsStr::new(n) == name).map(|(_, h)| OsString::from(h)))
        }
        fn home_of_current_user(&self) -> std::io::Result<Option<OsString>> {
            Ok(self.1.clone().map(OsString::from))
        }
    }

    fn infra_row(group: &str, a: &[JValue]) -> String {
        match group {
            "is_hex_sha" => (if crate::doc_git::is_hex_sha(text(&a[0])) { "true" } else { "false" }).into(),
            "unverifiable_sha_reason" => {
                let pin = match text(&a[0]) {
                    "non-sha" => Pin::NonSha,
                    "non-ancestor" => Pin::NonAncestor,
                    "ambiguous" => Pin::Ambiguous,
                    "unresolved" => Pin::Unresolved,
                    other => panic!("모르는 판정 {other}"),
                };
                dumps_str(&unverifiable_sha_reason(&pin, text(&a[1])))
            }
            "owner_reason" => {
                let document = safe_load(text(&a[0])).unwrap();
                let owner = match document.get("repo") {
                    None => Owner::Text(OWNER_SELF.into()),
                    Some(Value::Str(value)) => Owner::Text(value.clone()),
                    Some(other) => Owner::Other(other.clone()),
                };
                dumps_str(&match owner_value_reason(&owner) {
                    Some(Ok(())) => OWNER_SELF.to_string(),
                    Some(Err(reason)) => reason,
                    None => OWNER_UPSTREAM.to_string(),
                })
            }
            "upstream_kind" => {
                let value = py_strip(text(&a[0]));
                dumps_str(if value.is_empty() { "unset" } else if upstream_is_url(value) { "url" } else { "local" })
            }
            "expanduser" => {
                let os = if text(&a[0]) == "windows" { Os::Windows } else { Os::Other };
                let JValue::Arr(pairs) = &a[1] else { panic!("환경") };
                let env = Env::from_pairs(pairs.iter().map(|pair| {
                    let JValue::Arr(pair) = pair else { panic!("쌍") };
                    (text(&pair[0]).to_string(), text(&pair[1]).to_string())
                }));
                let JValue::Obj(table) = &a[2] else { panic!("passwd 표") };
                let passwd = TablePasswd(
                    table.iter().map(|(name, home)| (name.clone(), text(home).to_string())).collect(),
                    a[3].as_str().map(str::to_string),
                );
                dumps_str(&match expanduser_text(os, &env, &passwd, text(&a[4])).unwrap() {
                    Expansion::Path(path) => path,
                    Expansion::NoHome => "NoHome".into(),
                })
            }
            other => panic!("모르는 묶음 {other}"),
        }
    }

    /// pm-infra 몫 묶음 다섯의 모든 줄이 Python 결과와 같다(나머지 묶음은 pm-core `doc_rules_parity` 가 본다).
    #[test]
    fn doc_rules_fixture_infra_groups() {
        let mut failures = Vec::new();
        let mut counts = [0usize; INFRA_GROUPS.len()];
        for (index, line) in DOC_RULES_FIXTURE.lines().enumerate() {
            let mut fields = line.split('\t');
            let group = fields.next().unwrap();
            let Some(slot) = INFRA_GROUPS.iter().position(|known| *known == group) else { continue };
            counts[slot] += 1;
            let JValue::Arr(args) = loads(&unhex(fields.next().unwrap())).unwrap() else { panic!("입력") };
            let want = unhex(fields.next().unwrap());
            let got = infra_row(group, &args);
            if got != want {
                failures.push(format!("{}번 줄 {group} {args:?}: Rust {got} / Python {want}", index + 1));
            }
        }
        assert!(counts.iter().all(|count| *count > 0), "0행 묶음: {counts:?}");
        assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.join("\n"));
    }

    // ── test_domain_freshness.py: 소유 저장소 해소 ──

    /// 어떤 git 호출도 받지 않는 실행기(부르면 시험 실패).
    fn no_git() -> ScriptedGit {
        ScriptedGit::new()
    }

    fn page_with_owner(kit: &Kit, owner_line: &str) {
        kit.page("p.md", &format!("title: 외부소유\ntype: concept\ncovers:\n  - \"src/**\"\nverified_at: cafe0001\n{owner_line}"), "\nbody\n");
    }

    fn single_unverifiable(kit: &Kit, runner: &dyn GitRunner) -> String {
        let findings = lint_domain_freshness(&ctx(kit, runner)).unwrap();
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].kind, "domain-unverifiable");
        findings[0].detail.clone()
    }

    #[test]
    fn upstream_owner_unresolved_stays_advisory() {
        let kit = Kit::bare();
        page_with_owner(&kit, "repo: upstream");
        let detail = single_unverifiable(&kit, &no_git());
        assert!(detail.contains("upstream.path 미설정") && detail.contains("소유 repo"), "{detail}");
    }

    #[test]
    fn explicit_null_owner_is_unverifiable_not_self() {
        let kit = Kit::bare();
        page_with_owner(&kit, "repo: null");
        assert!(single_unverifiable(&kit, &no_git()).contains("repo(null) 미지원"));
    }

    #[test]
    fn unsupported_repo_values_including_falsy_stay_advisory() {
        for literal in ["\"\"", "false", "0", "[]", "unsupported"] {
            let kit = Kit::bare();
            page_with_owner(&kit, &format!("repo: {literal}"));
            let detail = single_unverifiable(&kit, &no_git());
            assert!(detail.contains("repo(") && detail.contains("미지원"), "{literal}: {detail}");
        }
    }

    #[test]
    fn unusable_upstream_paths_stay_advisory() {
        for (case, fragment) in [("url", "URL"), ("moved", "부재/이동"), ("non_git", "git checkout 아님"), ("damaged_git_marker", "git checkout 검증 실패")] {
            let kit = Kit::bare();
            page_with_owner(&kit, "repo: upstream");
            let candidate = kit.dir.path().join("owner");
            let upstream = match case {
                "url" => "https://example.invalid/owner.git".to_string(),
                "moved" => display(&candidate),
                _ => {
                    std::fs::create_dir_all(&candidate).unwrap();
                    if case == "damaged_git_marker" {
                        std::fs::create_dir(candidate.join(".git")).unwrap();
                    }
                    display(&candidate)
                }
            };
            kit.upstream(&upstream);
            let git = kit.git();
            let detail = single_unverifiable(&kit, &git);
            assert!(detail.contains(fragment), "{case}: {detail}");
        }
        // 경로 꼴이어도 `://` 가 들면 URL 로 남기고 확장·git 확인 전에 끝난다(git 을 부르지 않는다).
        for path_shaped in ["./a://b", "dir/name://rest"] {
            let kit = Kit::bare();
            page_with_owner(&kit, "repo: upstream");
            kit.upstream(path_shaped);
            assert!(single_unverifiable(&kit, &no_git()).contains("URL"), "{path_shaped}");
        }
    }

    /// 없는 `~user` 는 두 OS 꼴 모두 해소 실패 사유다(이 OS 는 lint 로, 다른 OS 꼴은 확장 함수의 실패 갈래로).
    #[test]
    fn unexpandable_upstream_user_stays_advisory() {
        let kit = Kit::bare();
        page_with_owner(&kit, "repo: upstream");
        kit.upstream("~codex_user_that_must_not_exist_0470/owner");
        assert!(single_unverifiable(&kit, &no_git()).contains("경로 해소 실패"));
        // 다른 OS 꼴: 확장 함수가 없는 사용자를 해소 실패(NoHome·MissingUserHome)로 내면 `resolve_owner` 가 같은 사유로 바꾼다.
        let profile = kit.dir.path().join("Users").join("me");
        std::fs::create_dir_all(&profile).unwrap();
        let env = Env::from_pairs([("USERPROFILE", display(&profile)), ("USERNAME", "me".into())]);
        let none = TablePasswd(Vec::new(), None);
        for os in [Os::Windows, Os::Other] {
            let error = expanded_user_path_for(os, &env, &none, "~codex_user_that_must_not_exist_0470/owner").unwrap_err();
            assert!(matches!(error, UserPathError::NoHome | UserPathError::MissingUserHome { .. }), "{os:?}: {error:?}");
        }
    }

    /// `~`(현재 사용자)는 있음을 보지 않고 다음 단계(경로 실재)의 사유로 내려간다.
    #[test]
    fn current_user_home_expansion_keeps_resolving() {
        let kit = Kit::bare();
        page_with_owner(&kit, "repo: upstream");
        kit.upstream("~/owner");
        let missing_home = display(&kit.dir.path().join("no-home"));
        let env = Env::from_pairs(
            kit.env
                .iter()
                .filter(|(name, _)| !["HOME", "USERPROFILE"].iter().any(|n| name.eq_ignore_ascii_case(n)))
                .map(|(n, v)| (n.to_os_string(), v.to_os_string()))
                .chain([("HOME".into(), missing_home.clone().into()), ("USERPROFILE".into(), missing_home.into())]),
        );
        let runner = no_git();
        let ctx = DocCtx::new(&kit.home, &env, &kit.out, &runner);
        let findings = lint_domain_freshness(&ctx).unwrap();
        assert_eq!(findings.len(), 1);
        assert!(!findings[0].detail.contains("경로 해소 실패") && findings[0].detail.contains("부재/이동"), "{findings:?}");
    }

    /// 2 저장소: 소유 저장소에서만 엔진 경로가 바뀌어도 세 문서가 소유 저장소 시계로 stale 이다(홈 사본은 그대로).
    #[test]
    fn two_repo_owner_change_closes_unsynced_copy_window() {
        let kit = Kit::bare();
        let owner = kit.dir.path().join("owner");
        kit.init(&owner);
        write_file(&owner.join(".project_manager/tools/engine.py"), "VERSION = 1\n");
        let pin = kit.commit(&owner, "owner initial");
        let pm_home = kit.dir.path().join("pm-home");
        kit.sh(kit.dir.path(), &["clone", "-q", &display(&owner), &display(&pm_home)]);
        let home = crate::paths::home_at(&pm_home, None, None).unwrap();
        let wiki = pm_home.join(".project_manager/wiki");
        write_file(
            &wiki.join("domain/engine.md"),
            &format!("---\ntitle: 엔진\ntype: concept\ncovers:\n  - \".project_manager/tools/**\"\nverified_at: {pin}\nrepo: upstream\n---\n\nbody\n"),
        );
        for (name, doc_type) in [("architecture.md", "architecture"), ("status.md", "status")] {
            write_file(&wiki.join(name), &format!("---\ntitle: {name}\ntype: {doc_type}\nrepo: upstream\nverified_at: {pin}\n---\n\nbody\n"));
        }
        write_file(&home.local_conf, &format!("upstream.path={}\n", display(&owner)));
        kit.commit(&pm_home, "PM docs only");
        write_file(&owner.join(".project_manager/tools/engine.py"), "VERSION = 2\n");
        kit.commit(&owner, "owner engine change");
        assert_eq!(std::fs::read_to_string(pm_home.join(".project_manager/tools/engine.py")).unwrap(), "VERSION = 1\n");
        let git = kit.git();
        let ctx = DocCtx::new(&home, &kit.env, &kit.out, &git);
        // 홈 시계로는 사본 경로에 바뀜이 없다(대조군).
        let full = match ctx.git.pin(&pm_home, &pin).unwrap() {
            Pin::Ok(full) => full,
            other => panic!("{other:?}"),
        };
        assert_eq!(ctx.git.commits_between_literal(&pm_home, &full, &CURRENT_TRUTH_ENGINE_PATHS).unwrap(), Some(false));
        let kinds_of = |findings: Vec<LintFinding>| findings.into_iter().map(|f| f.kind).collect::<Vec<_>>();
        assert_eq!(kinds_of(lint_domain_freshness(&ctx).unwrap()), ["domain-stale"]);
        assert_eq!(kinds_of(lint_architecture_freshness(&ctx).unwrap()), ["architecture-stale"]);
        assert_eq!(kinds_of(lint_status_freshness(&ctx).unwrap()), ["status-stale"]);
    }

    // ── Rust 판 몫: 현재-진실 문서의 상태 갈래와 엔진 오류(다른 동작 8~10) ──

    fn architecture(kit: &Kit, text: &str) {
        kit.write(".project_manager/wiki/architecture.md", text);
    }

    /// 문서 없음·머리말 없음·`verified_at` 없음·빈 `verified_at` 은 finding 없이 건너뛴다(git 을 부르지 않는다).
    #[test]
    fn current_truth_states_that_skip() {
        for text in [None, Some("본문만\n"), Some("---\ntitle: a\n---\n"), Some("---\nverified_at: ''\n---\n"), Some("---\nverified_at:\n---\n")] {
            let kit = Kit::bare();
            if let Some(text) = text {
                architecture(&kit, text);
            }
            assert_eq!(lint_architecture_freshness(&ctx(&kit, &no_git())).unwrap(), [], "{text:?}");
        }
    }

    /// 깨진 머리말(닫힘 없음, YAML 오류, UTF-8 아님)과 읽기 OS 오류는 엔진 오류다(Python 은 조용히 건너뜀). 머리말이 목록이면
    /// Python 과 같은 `AttributeError`.
    #[test]
    fn current_truth_broken_documents_are_engine_errors() {
        for (text, kind) in [
            ("---\ntitle: x\n닫힘 없음\n", "ValueError"),
            ("---\n---\n", "ValueError"),
            ("---\ntitle: [\n---\n", "ScannerError"),
            ("---\n- a\n- b\n---\n", "AttributeError"),
        ] {
            let kit = Kit::bare();
            architecture(&kit, text);
            let error = lint_architecture_freshness(&ctx(&kit, &no_git())).unwrap_err();
            assert!(error.kind.contains(kind) || (kind == "ScannerError" && error.kind.ends_with("Error")), "{text:?}: {error:?}");
            if kind == "AttributeError" {
                assert_eq!(error.detail, "'list' object has no attribute 'get'");
            }
        }
        let kit = Kit::bare();
        write_file(&kit.root().join(".project_manager/wiki/status.md"), "");
        std::fs::write(kit.root().join(".project_manager/wiki/status.md"), b"---\ntitle: \xff\n---\n").unwrap();
        assert_eq!(lint_status_freshness(&ctx(&kit, &no_git())).unwrap_err().kind, "UnicodeDecodeError");
        // 폴더인 문서(읽기 OS 오류).
        let kit = Kit::bare();
        std::fs::create_dir_all(kit.root().join(".project_manager/wiki/status.md")).unwrap();
        assert!(lint_status_freshness(&ctx(&kit, &no_git())).is_err());
    }

    /// local.conf 읽기 실패(없음 밖 OS 오류)는 엔진 오류다(Python 은 advisory, 다른 동작 9). 폴더인 local.conf 로 읽기 실패를
    /// 만든다(권한과 달리 root 로 돌아도 실패한다).
    #[test]
    fn local_conf_read_failure_is_an_engine_error() {
        let kit = Kit::bare();
        page_with_owner(&kit, "repo: upstream");
        std::fs::create_dir_all(&kit.home.local_conf).unwrap();
        assert!(lint_domain_freshness(&ctx(&kit, &no_git())).is_err());
        // 같은 홈의 막는 구표기 키도 엔진 오류다.
        let kit = Kit::bare();
        page_with_owner(&kit, "repo: upstream");
        write_file(&kit.home.local_conf, "user=decoy\nupstream.path=x\n");
        assert!(lint_domain_freshness(&ctx(&kit, &no_git())).is_err());
    }

    /// 홈이 git 저장소가 아니면 `self` 소유 문서의 고정 커밋 판정이 엔진 오류다(Python 은 조용히 건너뜀, 다른 동작 8).
    #[test]
    fn self_owner_in_a_non_git_home_is_an_engine_error() {
        let kit = Kit::bare();
        architecture(&kit, "---\nverified_at: cafe0001\n---\n");
        let git = kit.git();
        let error = lint_architecture_freshness(&ctx(&kit, &git)).unwrap_err();
        assert_eq!(error.kind, "DocGitError", "{error:?}");
    }

    /// Windows 드라이브 상대 경로로 풀리는 upstream(`HOMEDRIVE` 만 있고 `HOMEPATH` 가 상대)은 해소 실패 사유다(현재 폴더를 읽지
    /// 않는다).
    #[cfg(windows)]
    #[test]
    fn drive_relative_upstream_is_a_resolution_failure() {
        let kit = Kit::bare();
        page_with_owner(&kit, "repo: upstream");
        kit.upstream("~/repo");
        let env = Env::from_pairs(
            kit.env
                .iter()
                .filter(|(name, _)| !["USERPROFILE", "HOMEDRIVE", "HOMEPATH"].iter().any(|n| name.eq_ignore_ascii_case(n)))
                .map(|(n, v)| (n.to_os_string(), v.to_os_string()))
                .chain([("HOMEDRIVE".into(), "C:".into()), ("HOMEPATH".into(), "x".into())]),
        );
        let runner = no_git();
        let ctx = DocCtx::new(&kit.home, &env, &kit.out, &runner);
        let findings = lint_domain_freshness(&ctx).unwrap();
        assert_eq!(findings.len(), 1);
        assert!(findings[0].detail.contains("upstream 경로 해소 실패(~/repo)"), "{findings:?}");
    }
}
