//! 문서 검사의 git 일괄 조회 (Python `app/freshness_lint.py`·`app/doc_staleness.py` 의 git 판정을 바꾼 꼴).
//!
//! 소유 저장소마다 정체 확인 1번, 이력 조각(`log -m --raw`, 첫 조각 256 커밋, 다음 조각은 두 배), HEAD 잎 목록 1번을
//! 받고 관찰·범위·날짜 질문은 메모리에서 푼다(`pm_core::git_history`, `pm_core::git_pathspec`). 고정 커밋 판정은 (저장소,
//! 고정 커밋 글)마다 Python 과 같은 argv 로 한 번이다. git 이 실패하면 답 대신 엔진 오류이고, 답이 None 인 것은 HEAD 에
//! 커밋이 없는 저장소뿐이다(T-1111 "git 일괄 조회", 동작 규칙 3·4).

use crate::git::{GitOutput, GitRunner, BOARD_GIT_TIMEOUT};
use crate::paths::display;
use pm_core::exit::EngineError;
use pm_core::git_history::{first_shown, limited_nonempty, unquote_c, History, WalkError, BATCH_LOG_FORMAT};
use pm_core::git_pathspec::{GlobSpec, LiteralSpec};
use pm_pycompat::pyfmt::py_strip;
use regex::Regex;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

/// 정체·잎·이력 조각의 시간 제한(고정 커밋 판정은 `BOARD_GIT_TIMEOUT` 30초).
pub const DOC_GIT_TIMEOUT: Duration = Duration::from_secs(120);
/// 첫 이력 조각의 커밋 수.
pub const FIRST_CHUNK_COMMITS: usize = 256;
/// 엔진 오류 이름.
pub const DOC_GIT_ERROR: &str = "DocGitError";
/// 모호한 축약 sha 를 알리는 표준 오류 낱말(소문자 부분 일치, `_AMBIGUOUS_STDERR_SIGNALS`).
const AMBIGUOUS_SIGNALS: [&str; 2] = ["ambiguous", "short object id"];
/// 모호 판정 호출만 붙이는 환경(로캘과 무관한 판정, 다른 동작 7).
const C_LOCALE: [(&str, &str); 2] = [("LC_ALL", "C"), ("LANGUAGE", "")];
/// 이력 조각의 앞 인자(차례 2). `--skip`·`--max-count`·REV 가 뒤에 붙는다. 설계의 `--name-only` 대신 `--raw` 다: 끝 `/`
/// 조건이 gitlink 바뀜을 맞추므로(`match_entry`) 이력의 바뀐 경로마다 gitlink 였는지가 필요하다.
const HISTORY_ARGS: [&str; 14] = [
    "-c",
    "core.quotePath=true",
    "-c",
    "log.diffMerges=separate",
    "log",
    "--no-color",
    "--no-renames",
    "--no-relative",
    "--no-show-signature",
    "--ignore-submodules=none",
    "--root",
    "-m",
    "--raw",
    BATCH_LOG_FORMAT,
];
const IDENTITY_ARGS: [&str; 4] = ["rev-parse", "--is-inside-work-tree", "--show-prefix", "--git-common-dir"];
const IDENTITY_LINES: usize = 3;
const HEAD_COMMIT_ARGS: [&str; 4] = ["rev-parse", "--verify", "--quiet", "HEAD^{commit}"];
/// git 의 "그런 커밋 없음" 종료 코드.
const RC_NOT_FOUND: i32 = 1;
const GITLINK_MODE: &str = "160000";

/// 고정 16진 sha 꼴(`_HEX_SHA_RE` 의 fullmatch: 7~64 자).
fn hex_sha() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[0-9a-fA-F]{7,64}\z").expect("고정 정규식"))
}

/// `_is_hex_sha(value)` — 앞뒤 공백을 뗀 값이 7~64 자 16진인가.
pub fn is_hex_sha(value: &str) -> bool {
    hex_sha().is_match(py_strip(value))
}

/// 고정 커밋 판정(`_sha_pin_status`). 빈 글은 부르는 쪽이 먼저 건너뛴다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pin {
    /// 유효한 고정 커밋 — 해소한 full OID.
    Ok(String),
    NonSha,
    Unresolved,
    NonAncestor,
    Ambiguous,
}

/// 정체 확인(`rev-parse --is-inside-work-tree --show-prefix --git-common-dir`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Identity {
    /// 종료 코드 ≠ 0(저장소 아님 등).
    Failed,
    Repo { inside: bool, prefix: String, common_dir: String },
}

/// 저장소 하나의 받은 상태.
#[derive(Default)]
struct RepoState {
    identity: Option<Identity>,
    /// None = 아직 받지 않음, Some(None) = HEAD 에 커밋이 없는 저장소, Some(Some((커밋, 트리))).
    head: Option<Option<(String, String)>>,
    history: History,
    /// 다음 조각의 건너뛸 수와 받을 수.
    next_skip: usize,
    next_count: usize,
    leaves: Option<Vec<(Vec<u8>, bool)>>,
    pins: HashMap<String, Pin>,
}

/// 명령 하나의 git 일괄 조회.
pub struct DocGit<'a> {
    runner: &'a dyn GitRunner,
    first_chunk: usize,
    repos: RefCell<HashMap<PathBuf, RepoState>>,
}

fn doc_git_error(detail: String) -> EngineError {
    EngineError::new(DOC_GIT_ERROR, detail)
}

/// `git <하위 명령> 실패 (<저장소>, rc=<n>): <표준 오류>`.
fn failed(subcommand: &str, repo: &Path, output: &GitOutput) -> EngineError {
    doc_git_error(format!("git {subcommand} 실패 ({}, rc={}): {}", display(repo), output.code, py_strip(&output.stderr)))
}

/// `git <하위 명령> 출력 해석 실패: <까닭> (<저장소>)`.
fn unparsable(subcommand: &str, reason: &str, repo: &Path) -> EngineError {
    doc_git_error(format!("git {subcommand} 출력 해석 실패: {reason} ({})", display(repo)))
}

impl<'a> DocGit<'a> {
    pub fn new(runner: &'a dyn GitRunner) -> DocGit<'a> {
        DocGit::with_first_chunk(runner, FIRST_CHUNK_COMMITS)
    }

    /// 첫 조각 크기를 정한다(시험용 작은 조각).
    pub fn with_first_chunk(runner: &'a dyn GitRunner, commits: usize) -> DocGit<'a> {
        assert!(commits > 0, "조각 크기는 1 이상");
        DocGit { runner, first_chunk: commits, repos: RefCell::new(HashMap::new()) }
    }

    /// 실행기(합집합 열거 같은 다른 git 호출이 같은 실행기를 쓴다).
    pub fn runner(&self) -> &'a dyn GitRunner {
        self.runner
    }

    fn run(&self, repo: &Path, args: &[&str], env: &[(&str, &str)], timeout: Duration) -> Result<GitOutput, EngineError> {
        Ok(self.runner.run(repo, args, env, Some(timeout))?)
    }

    fn with_state<T>(&self, repo: &Path, body: impl FnOnce(&mut RepoState) -> T) -> T {
        let mut repos = self.repos.borrow_mut();
        body(repos.entry(repo.to_path_buf()).or_default())
    }

    /// 정체 확인(저장소마다 한 번).
    pub fn identity(&self, repo: &Path) -> Result<Identity, EngineError> {
        if let Some(known) = self.with_state(repo, |state| state.identity.clone()) {
            return Ok(known);
        }
        let output = self.run(repo, &IDENTITY_ARGS, &[], DOC_GIT_TIMEOUT)?;
        let identity = if output.code != 0 {
            Identity::Failed
        } else {
            let mut lines: Vec<&str> = output.stdout.split('\n').collect();
            if lines.last() == Some(&"") {
                lines.pop();
            }
            if lines.len() != IDENTITY_LINES {
                return Err(unparsable("rev-parse", &format!("줄 수 {} 가 3 이 아님", lines.len()), repo));
            }
            Identity::Repo {
                inside: py_strip(lines[0]).to_lowercase() == "true",
                prefix: lines[1].to_string(),
                common_dir: lines[2].to_string(),
            }
        };
        self.with_state(repo, |state| state.identity = Some(identity.clone()));
        Ok(identity)
    }

    /// 질문에 쓰는 하위 폴더 접두. 정체 확인이 실패한 저장소는 DocGitError 다.
    fn prefix(&self, repo: &Path) -> Result<String, EngineError> {
        match self.identity(repo)? {
            Identity::Repo { prefix, .. } => Ok(prefix),
            Identity::Failed => Err(doc_git_error(format!("git rev-parse 실패: 저장소가 아님 ({})", display(repo)))),
        }
    }

    /// 이력 조각 하나를 받아 더한다.
    fn fetch_chunk(&self, repo: &Path, skip: usize, count: usize, revision: &str) -> Result<GitOutput, EngineError> {
        let skip_arg = format!("--skip={skip}");
        let count_arg = format!("--max-count={count}");
        let mut args: Vec<&str> = HISTORY_ARGS.to_vec();
        args.extend([skip_arg.as_str(), count_arg.as_str(), revision]);
        self.run(repo, &args, &[], DOC_GIT_TIMEOUT)
    }

    fn add_chunk(&self, repo: &Path, output: &GitOutput, count: usize) -> Result<(), EngineError> {
        self.with_state(repo, |state| {
            let added = state.history.extend(&output.stdout).map_err(|reason| unparsable("log", &reason, repo))?;
            state.next_skip += added;
            state.next_count = count * 2;
            if added < count {
                state.history.finish();
            }
            Ok(())
        })
    }

    /// HEAD 커밋과 트리(첫 조각). None 은 HEAD 에 커밋이 없는 저장소다.
    fn head(&self, repo: &Path) -> Result<Option<(String, String)>, EngineError> {
        if let Some(known) = self.with_state(repo, |state| state.head.clone()) {
            return Ok(known);
        }
        let output = self.fetch_chunk(repo, 0, self.first_chunk, "HEAD")?;
        if output.code != 0 {
            let probe = self.run(repo, &HEAD_COMMIT_ARGS, &[], BOARD_GIT_TIMEOUT)?;
            return match probe.code {
                RC_NOT_FOUND => {
                    self.with_state(repo, |state| state.head = Some(None));
                    Ok(None)
                }
                0 => Err(failed("log", repo, &output)),
                _ => Err(failed("rev-parse", repo, &probe)),
            };
        }
        self.add_chunk(repo, &output, self.first_chunk)?;
        let head = self.with_state(repo, |state| state.history.head().map(|(c, t)| (c.to_string(), t.to_string())));
        let Some(head) = head else { return Err(unparsable("log", "HEAD 이력이 비었음", repo)) };
        self.with_state(repo, |state| state.head = Some(Some(head.clone())));
        Ok(Some(head))
    }

    /// 다음 이력 조각.
    fn fetch_more(&self, repo: &Path, head: &str) -> Result<(), EngineError> {
        let (skip, count) = self.with_state(repo, |state| (state.next_skip, state.next_count));
        let output = self.fetch_chunk(repo, skip, count, head)?;
        if output.code != 0 {
            return Err(failed("log", repo, &output));
        }
        self.add_chunk(repo, &output, count)
    }

    /// 걷기를 받은 이력으로 돌리고 받지 않은 커밋이 필요하면 다음 조각을 받아 처음부터 다시 돈다.
    fn walk<T>(&self, repo: &Path, head: &str, question: impl Fn(&History) -> Result<T, WalkError>) -> Result<T, EngineError> {
        loop {
            let answer = {
                let repos = self.repos.borrow();
                question(&repos[repo].history)
            };
            match answer {
                Ok(value) => return Ok(value),
                Err(WalkError::Need(_)) => self.fetch_more(repo, head)?,
                Err(WalkError::Broken(reason)) => return Err(unparsable("log", &reason, repo)),
            }
        }
    }

    /// HEAD 트리의 잎(경로 바이트, gitlink 인가).
    fn leaves(&self, repo: &Path, tree: &str) -> Result<Vec<(Vec<u8>, bool)>, EngineError> {
        if let Some(known) = self.with_state(repo, |state| state.leaves.clone()) {
            return Ok(known);
        }
        let output = self.run(repo, &["-c", "core.quotePath=true", "ls-tree", "--full-tree", "-r", tree], &[], DOC_GIT_TIMEOUT)?;
        if output.code != 0 {
            return Err(failed("ls-tree", repo, &output));
        }
        let mut leaves = Vec::new();
        for line in output.stdout.split('\n').filter(|line| !line.is_empty()) {
            let Some((meta, name)) = line.split_once('\t') else { return Err(unparsable("ls-tree", &format!("줄 꼴이 아님: {line:?}"), repo)) };
            let fields: Vec<&str> = meta.split(' ').collect();
            if fields.len() != 3 {
                return Err(unparsable("ls-tree", &format!("줄 꼴이 아님: {line:?}"), repo));
            }
            let name = unquote_c(name).map_err(|reason| unparsable("ls-tree", &reason, repo))?;
            leaves.push((name, fields[0] == GITLINK_MODE));
        }
        self.with_state(repo, |state| state.leaves = Some(leaves.clone()));
        Ok(leaves)
    }

    /// `_sha_pin_status(sha)` — (저장소, 고정 커밋 글)마다 한 번. 16진 꼴이 아니면 git 을 부르지 않는다.
    pub fn pin(&self, repo: &Path, sha: &str) -> Result<Pin, EngineError> {
        if let Some(known) = self.with_state(repo, |state| state.pins.get(sha).cloned()) {
            return Ok(known);
        }
        let pin = self.judge_pin(repo, sha)?;
        self.with_state(repo, |state| state.pins.insert(sha.to_string(), pin.clone()));
        Ok(pin)
    }

    fn judge_pin(&self, repo: &Path, sha: &str) -> Result<Pin, EngineError> {
        let sha = py_strip(sha);
        if !is_hex_sha(sha) {
            return Ok(Pin::NonSha);
        }
        let target = format!("{sha}^{{commit}}");
        let quiet = self.run(repo, &["rev-parse", "--verify", "--quiet", &target], &[], BOARD_GIT_TIMEOUT)?;
        if quiet.code != 0 {
            let loud = self.run(repo, &["rev-parse", "--verify", &target], &C_LOCALE, BOARD_GIT_TIMEOUT)?;
            let low = loud.stderr.to_lowercase();
            if AMBIGUOUS_SIGNALS.iter().any(|signal| low.contains(signal)) {
                return Ok(Pin::Ambiguous);
            }
            if quiet.code == RC_NOT_FOUND {
                return Ok(Pin::Unresolved);
            }
            return Err(failed("rev-parse", repo, &GitOutput { code: quiet.code, stdout: quiet.stdout, stderr: loud.stderr }));
        }
        let full = py_strip(&quiet.stdout).to_string();
        if !full.to_lowercase().starts_with(&sha.to_lowercase()) {
            return Ok(Pin::NonSha);
        }
        let Some((head, _)) = self.head(repo)? else { return Ok(Pin::NonAncestor) };
        let ancestor = self.run(repo, &["merge-base", "--is-ancestor", &full, &head], &[], BOARD_GIT_TIMEOUT)?;
        match ancestor.code {
            0 => Ok(Pin::Ok(full)),
            RC_NOT_FOUND => Ok(Pin::NonAncestor),
            _ => Err(failed("merge-base", repo, &ancestor)),
        }
    }

    /// 관찰 질문 — 조건이 HEAD 트리에 있거나 고정 커밋 뒤 바뀐 적이 있는가. `glob` 은 covers 글롭이고 지원 꼴이어야 한다.
    /// None 은 HEAD 에 커밋이 없는 저장소다.
    pub fn observable(&self, repo: &Path, full_oid: &str, glob: &str) -> Result<Option<bool>, EngineError> {
        let Some((head, tree)) = self.head(repo)? else { return Ok(None) };
        let spec = self.glob_spec(repo, glob)?;
        if self.leaves(repo, &tree)?.iter().any(|(leaf, gitlink)| spec.matches(leaf, *gitlink)) {
            return Ok(Some(true));
        }
        let matcher = |leaf: &[u8], gitlink: bool| spec.matches(leaf, gitlink);
        self.walk(repo, &head, |history| limited_nonempty(history, &head, full_oid, &matcher)).map(Some)
    }

    fn glob_spec(&self, repo: &Path, glob: &str) -> Result<GlobSpec, EngineError> {
        let prefix = self.prefix(repo)?;
        GlobSpec::from_covers(glob, &prefix)
            .ok_or_else(|| doc_git_error(format!("지원 밖 covers 글롭을 git 질문에 넘김: {glob:?} ({})", display(repo))))
    }

    /// 범위 질문 — `<full_oid>..HEAD -- <글롭들>` 이 커밋을 하나라도 내는가. None 은 HEAD 에 커밋이 없는 저장소다.
    pub fn commits_between(&self, repo: &Path, full_oid: &str, globs: &[String]) -> Result<Option<bool>, EngineError> {
        let Some((head, _)) = self.head(repo)? else { return Ok(None) };
        let specs = globs.iter().map(|glob| self.glob_spec(repo, glob)).collect::<Result<Vec<_>, _>>()?;
        let matcher = |leaf: &[u8], gitlink: bool| specs.iter().any(|spec| spec.matches(leaf, gitlink));
        self.walk(repo, &head, |history| limited_nonempty(history, &head, full_oid, &matcher)).map(Some)
    }

    /// 범위 질문(글자 그대로 조건). 정규화가 기준 폴더 위로 가는 경로는 DocGitError 다(git 도 실패한다).
    pub fn commits_between_literal(&self, repo: &Path, full_oid: &str, paths: &[&str]) -> Result<Option<bool>, EngineError> {
        let Some((head, _)) = self.head(repo)? else { return Ok(None) };
        let prefix = self.prefix(repo)?;
        let specs = paths
            .iter()
            .map(|path| {
                LiteralSpec::new(path, &prefix)
                    .ok_or_else(|| doc_git_error(format!("경로 조건이 저장소 밖: {path:?} ({})", display(repo))))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let matcher = |leaf: &[u8], gitlink: bool| specs.iter().any(|spec| spec.matches(leaf, gitlink));
        self.walk(repo, &head, |history| limited_nonempty(history, &head, full_oid, &matcher)).map(Some)
    }

    /// 날짜 질문 — `log -1 --format=%cI -- <글롭들>` 의 출력(고른 커밋이 없으면 빈 글). None 은 HEAD 에 커밋이 없는 저장소다.
    pub fn last_commit_date(&self, repo: &Path, globs: &[String]) -> Result<Option<String>, EngineError> {
        let Some((head, _)) = self.head(repo)? else { return Ok(None) };
        let specs = globs.iter().map(|glob| self.glob_spec(repo, glob)).collect::<Result<Vec<_>, _>>()?;
        let matcher = |leaf: &[u8], gitlink: bool| specs.iter().any(|spec| spec.matches(leaf, gitlink));
        let shown = self.walk(repo, &head, |history| first_shown(history, &head, &matcher))?;
        Ok(Some(shown.unwrap_or_default()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::scripted::{ok, timed_out, ScriptedGit};
    use crate::git::GitError;

    const REPO: &str = "/repo";
    const HEAD: &str = "ffffffffffffffffffffffffffffffffffffffff";
    const TREE: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    /// 실제 git 2.43 의 모호 축약 표준 오류(번역 없는 로캘).
    const REAL_AMBIGUOUS_STDERR: &str = "error: short object ID 25b0 is ambiguous\nhint: The candidates are:\n\
        hint:   25b02cb commit ...\nhint:   25b0950 commit ...\nfatal: Needed a single revision";

    fn repo() -> &'static Path {
        Path::new(REPO)
    }

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    /// 이력 조각 argv(`--skip`·`--max-count`·REV).
    fn history_argv(skip: usize, count: usize, revision: &str) -> Vec<String> {
        let mut out = argv(&HISTORY_ARGS);
        out.extend([format!("--skip={skip}"), format!("--max-count={count}"), revision.to_string()]);
        out
    }

    fn refs(owned: &[String]) -> Vec<&str> {
        owned.iter().map(String::as_str).collect()
    }

    /// 일직선 이력의 머리 줄들(커밋 `c<n>`, 가장 새것이 먼저). 커밋마다 `f<n>` 을 바꾼다.
    fn linear(count: usize) -> Vec<String> {
        (0..count)
            .rev()
            .map(|n| {
                let parent = if n == 0 { String::new() } else { format!("c{}", n - 1) };
                format!("\x01c{n} t{n} {} 2026-01-0{}T00:00:00Z\x01{parent}\n\n:100644 100644 a b M\tf{n}\n", 100 + n, n + 1)
            })
            .collect()
    }

    fn quiet(sha: &str) -> Vec<String> {
        argv(&["rev-parse", "--verify", "--quiet", &format!("{sha}^{{commit}}")])
    }

    fn loud(sha: &str) -> Vec<String> {
        argv(&["rev-parse", "--verify", &format!("{sha}^{{commit}}")])
    }

    fn head_chunk() -> Vec<String> {
        history_argv(0, FIRST_CHUNK_COMMITS, "HEAD")
    }

    fn head_log() -> String {
        format!("\x01{HEAD} {TREE} 100 2026-01-01T00:00:00Z\x01\n")
    }

    /// 고정 커밋 판정 실행기: rev-parse(조용한 판의 종료 코드와 해소 OID), 시끄러운 판의 표준 오류, merge-base 종료 코드.
    fn pin_git(rev: i32, merge_base: i32, oid: Option<&'static str>, ambiguous: bool, sha: &'static str) -> ScriptedGit {
        let resolved = oid.map_or_else(|| format!("{sha:0<40}"), str::to_string);
        let merge = argv(&["merge-base", "--is-ancestor", &resolved, HEAD]);
        let quiet_out = resolved.clone();
        ScriptedGit::new()
            .answer(&refs(&quiet(sha)), move || if rev == 0 { ok(0, &format!("{quiet_out}\n"), "") } else { ok(rev, "", "") })
            .answer(&refs(&loud(sha)), move || ok(128, "", if ambiguous { REAL_AMBIGUOUS_STDERR } else { "fatal: Needed a single revision" }))
            .answer(&refs(&head_chunk()), || ok(0, &head_log(), ""))
            .answer(&refs(&merge), move || ok(merge_base, "", ""))
    }

    // ── test_domain_freshness.py: 고정 커밋 판정 ──

    #[test]
    fn is_hex_sha_accepts_and_rejects() {
        assert!(is_hex_sha("fa1c398") && is_hex_sha("3cf0f731b11b3a0adc739116cd767cd6fee14558") && is_hex_sha("DEADBEEF"));
        for reference in ["HEAD", "main", "master", "v1.4.2", "origin/main", "abc", ""] {
            assert!(!is_hex_sha(reference), "{reference}");
        }
    }

    #[test]
    fn sha_pin_status_ok_returns_full_oid() {
        let git = pin_git(0, 0, None, false, "cafe0001");
        assert_eq!(DocGit::new(&git).pin(repo(), "cafe0001").unwrap(), Pin::Ok(format!("{:0<40}", "cafe0001")));
    }

    #[test]
    fn sha_pin_status_unresolved() {
        let git = pin_git(1, 0, None, false, "deadbeef");
        assert_eq!(DocGit::new(&git).pin(repo(), "deadbeef").unwrap(), Pin::Unresolved);
    }

    #[test]
    fn sha_pin_status_non_ancestor() {
        let git = pin_git(0, 1, None, false, "beef0042");
        assert_eq!(DocGit::new(&git).pin(repo(), "beef0042").unwrap(), Pin::NonAncestor);
    }

    /// 16진 꼴이 아니면 git 을 부르지 않는다.
    #[test]
    fn sha_pin_status_non_sha() {
        let git = ScriptedGit::new();
        assert_eq!(DocGit::new(&git).pin(repo(), "HEAD").unwrap(), Pin::NonSha);
        assert!(git.calls.borrow().is_empty());
    }

    #[test]
    fn sha_pin_status_hex_named_ref_is_non_sha() {
        let git = pin_git(0, 0, Some("1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b"), false, "deadbeef");
        assert_eq!(DocGit::new(&git).pin(repo(), "deadbeef").unwrap(), Pin::NonSha);
        let git = pin_git(0, 0, Some("deadbeef00000000000000000000000000000000"), false, "deadbeef");
        assert!(matches!(DocGit::new(&git).pin(repo(), "deadbeef").unwrap(), Pin::Ok(_)));
    }

    /// 바꿔 옮김(`sha_pin_status_unknown_env_error`): 정해지지 않은 종료 코드(128)는 판정 불가로 접지 않고 DocGitError 다.
    #[test]
    fn sha_pin_status_unknown_env_error_is_doc_git_error() {
        let git = pin_git(128, 0, None, false, "deadbeef");
        let error = DocGit::new(&git).pin(repo(), "deadbeef").unwrap_err();
        assert_eq!((error.kind.as_str(), error.detail.starts_with("git rev-parse 실패 (/repo, rc=128)")), (DOC_GIT_ERROR, true), "{error:?}");
        let git = pin_git(0, 128, None, false, "deadbeef");
        let error = DocGit::new(&git).pin(repo(), "deadbeef").unwrap_err();
        assert!(error.kind == DOC_GIT_ERROR && error.detail.starts_with("git merge-base 실패"), "{error:?}");
    }

    #[test]
    fn sha_pin_status_ambiguous() {
        for rev in [1, 128] {
            let git = pin_git(rev, 0, None, true, "25b0abc");
            assert_eq!(DocGit::new(&git).pin(repo(), "25b0abc").unwrap(), Pin::Ambiguous, "rc {rev}");
        }
    }

    /// 모호 신호는 시끄러운 판 표준 오류의 소문자 부분 일치다. 신호가 없으면 조용한 판의 종료 코드(1)로 미해소, 실행기 오류는
    /// 그대로 엔진 오류다.
    #[test]
    fn rev_parse_ambiguous_signal() {
        let git = pin_git(128, 0, None, true, "25b0abc");
        assert_eq!(DocGit::new(&git).pin(repo(), "25b0abc").unwrap(), Pin::Ambiguous);
        let git = pin_git(1, 0, None, false, "25b0abc");
        assert_eq!(DocGit::new(&git).pin(repo(), "25b0abc").unwrap(), Pin::Unresolved);
        let git = ScriptedGit::new()
            .answer(&refs(&quiet("25b0abc")), || ok(1, "", ""))
            .answer(&refs(&loud("25b0abc")), || Err(GitError::Missing));
        assert_eq!(DocGit::new(&git).pin(repo(), "25b0abc").unwrap_err().kind, "FileNotFoundError");
    }

    /// 바꿔 옮김(`sha_pin_status_unknown_empty_or_raise`): 빈 글은 부르는 쪽이 건너뛰고(여기서는 16진 아님), 실행기의 git 없음은
    /// 엔진 오류다.
    #[test]
    fn sha_pin_status_unknown_empty_or_raise() {
        let git = ScriptedGit::new();
        assert_eq!(DocGit::new(&git).pin(repo(), "").unwrap(), Pin::NonSha);
        let missing = ScriptedGit::new().answer(&refs(&quiet("cafe0001")), || Err(GitError::Missing));
        assert_eq!(DocGit::new(&missing).pin(repo(), "cafe0001").unwrap_err().kind, "FileNotFoundError");
    }

    /// 바꿔 옮김(`real_git_path_timeout_propagates`, 둘): 범위 질문의 이력 조각과 모호 판정의 시간 초과는 엔진 오류다.
    #[test]
    fn real_git_path_timeout_propagates() {
        let git = ScriptedGit::new().answer(&refs(&head_chunk()), || timed_out(Path::new(REPO), &["log"], DOC_GIT_TIMEOUT));
        let error = DocGit::new(&git).commits_between_literal(repo(), HEAD, &["a"]).unwrap_err();
        assert_eq!(error.kind, "TimeoutExpired");
        let git = ScriptedGit::new()
            .answer(&refs(&quiet("cafe0001")), || ok(1, "", ""))
            .answer(&refs(&loud("cafe0001")), || timed_out(Path::new(REPO), &["rev-parse"], BOARD_GIT_TIMEOUT));
        assert_eq!(DocGit::new(&git).pin(repo(), "cafe0001").unwrap_err().kind, "TimeoutExpired");
    }

    /// 옮김(`domain_real_git_runner_wires_stdout_only_shared_policy`의 정책): 정체·잎·이력은 120초, 고정 커밋은 30초 제한이고
    /// 시끄러운 rev-parse 만 C 로캘 환경을 붙인다.
    #[test]
    fn timeouts_and_locale_follow_the_policy() {
        let identity = ScriptedGit::new().answer(&IDENTITY_ARGS, || ok(0, "true\n\n.git\n", ""));
        DocGit::new(&identity).identity(repo()).unwrap();
        assert_eq!(identity.calls.borrow()[0].3, Some(DOC_GIT_TIMEOUT));
        let git = pin_git(1, 0, None, false, "deadbeef");
        DocGit::new(&git).pin(repo(), "deadbeef").unwrap();
        let calls = git.calls.borrow();
        assert_eq!(calls.iter().map(|call| call.3).collect::<Vec<_>>(), [Some(BOARD_GIT_TIMEOUT), Some(BOARD_GIT_TIMEOUT)]);
        assert!(calls[0].2.is_empty());
        assert_eq!(calls[1].2, [("LC_ALL".to_string(), "C".to_string()), ("LANGUAGE".to_string(), String::new())]);
    }

    // ── Rust 판 몫: 일괄 조회의 호출 목록과 실패 갈래 ──

    /// 같은 (저장소, 고정 커밋) 은 문서 15장이 물어도 한 번만 판정한다(rev-parse 1, merge-base 1, 첫 조각 1).
    #[test]
    fn pin_is_judged_once_per_repository_and_sha() {
        let git = pin_git(0, 0, None, false, "cafe0001");
        let doc_git = DocGit::new(&git);
        for _ in 0..15 {
            assert!(matches!(doc_git.pin(repo(), "cafe0001").unwrap(), Pin::Ok(_)));
        }
        let calls: Vec<String> = git.calls.borrow().iter().map(|call| call.1[0].clone()).collect();
        assert_eq!(calls, ["rev-parse", "-c", "merge-base"]);
    }

    /// 첫 조각 크기 1·2·3: 받지 않은 커밋이 필요하면 `--skip` 을 받은 수로, `--max-count` 를 두 배로 이어 받고 답은 한 번에 받은
    /// 것과 같다(조각 이음이 한 커밋이라도 어긋나면 표에 없는 argv 로 실패한다).
    #[test]
    fn chunks_continue_with_skip_and_doubling() {
        let lines = linear(6);
        let all = lines.concat();
        let bottom = "c0";
        let globs = vec!["f*".to_string()];
        for first in [1usize, 2, 3] {
            let mut git = ScriptedGit::new().answer(&IDENTITY_ARGS, || ok(0, "true\n\n.git\n", ""));
            let (mut skip, mut count, mut rev) = (0usize, first, "HEAD".to_string());
            let mut expected_calls = 1usize;
            while skip < lines.len() {
                let chunk: String = lines.iter().skip(skip).take(count).cloned().collect();
                git = git.answer(&refs(&history_argv(skip, count, &rev)), move || ok(0, &chunk, ""));
                skip += count;
                count *= 2;
                rev = "c5".to_string();
                expected_calls += 1;
            }
            let doc_git = DocGit::with_first_chunk(&git, first);
            assert_eq!(doc_git.commits_between(repo(), bottom, &globs).unwrap(), Some(true), "조각 {first}");
            assert_eq!(doc_git.last_commit_date(repo(), &globs).unwrap(), Some("2026-01-06T00:00:00Z".to_string()));
            assert_eq!(git.calls.borrow().len(), expected_calls, "조각 {first}: {:?}", git.calls.borrow());
            // 한 번에 받은 이력과 같은 답.
            let whole = ScriptedGit::new()
                .answer(&IDENTITY_ARGS, || ok(0, "true\n\n.git\n", ""))
                .answer(&refs(&head_chunk()), {
                    let all = all.clone();
                    move || ok(0, &all, "")
                });
            assert_eq!(DocGit::new(&whole).commits_between(repo(), bottom, &globs).unwrap(), Some(true));
        }
    }

    /// 첫 조각이 실패하면 커밋 없는 저장소인지 한 번 묻는다: 종료 코드 1 이면 모든 질문이 None, 0 이면 첫 조각의 실패가
    /// DocGitError, 그 밖은 rev-parse 의 DocGitError.
    #[test]
    fn first_chunk_failure_distinguishes_an_unborn_head() {
        let make = |probe: i32| {
            ScriptedGit::new()
                .answer(&refs(&head_chunk()), || ok(128, "", "fatal: your current branch 'main' does not have any commits yet"))
                .answer(&HEAD_COMMIT_ARGS, move || ok(probe, "", ""))
        };
        let unborn = make(1);
        let doc_git = DocGit::new(&unborn);
        assert_eq!(doc_git.commits_between_literal(repo(), HEAD, &["a"]).unwrap(), None);
        assert_eq!(doc_git.last_commit_date(repo(), &["a".into()]).unwrap(), None);
        assert_eq!(unborn.calls.borrow().len(), 2, "한 번 정한 답을 기억한다");
        let born = make(0);
        let error = DocGit::new(&born).commits_between_literal(repo(), HEAD, &["a"]).unwrap_err();
        assert!(error.kind == DOC_GIT_ERROR && error.detail.starts_with("git log 실패 (/repo, rc=128)"), "{error:?}");
        let broken = make(128);
        assert!(DocGit::new(&broken).commits_between_literal(repo(), HEAD, &["a"]).unwrap_err().detail.starts_with("git rev-parse 실패"));
    }

    /// 정체 확인 출력이 세 줄이 아니거나 이력·잎 목록을 해석하지 못하면 DocGitError 다(값으로 접지 않는다).
    #[test]
    fn unparsable_outputs_are_doc_git_errors() {
        let two_lines = ScriptedGit::new().answer(&IDENTITY_ARGS, || ok(0, "true\n.git\n", ""));
        let error = DocGit::new(&two_lines).identity(repo()).unwrap_err();
        assert!(error.detail.contains("출력 해석 실패: 줄 수 2"), "{error:?}");
        let failed = ScriptedGit::new().answer(&IDENTITY_ARGS, || ok(128, "", "fatal: not a git repository"));
        assert_eq!(DocGit::new(&failed).identity(repo()).unwrap(), Identity::Failed);
        let garbage = ScriptedGit::new().answer(&refs(&head_chunk()), || ok(0, "not a header\n", ""));
        assert!(DocGit::new(&garbage).last_commit_date(repo(), &["a".into()]).unwrap_err().detail.contains("git log 출력 해석 실패"));
        let leaves = ScriptedGit::new()
            .answer(&IDENTITY_ARGS, || ok(0, "true\n\n.git\n", ""))
            .answer(&refs(&head_chunk()), || ok(0, &head_log(), ""))
            .answer(&["-c", "core.quotePath=true", "ls-tree", "--full-tree", "-r", TREE], || ok(0, "100644 blob x\n", ""));
        let error = DocGit::new(&leaves).observable(repo(), HEAD, "a").unwrap_err();
        assert!(error.detail.contains("git ls-tree 출력 해석 실패"), "{error:?}");
        // 이력 끝까지 받았는데 아래끝 커밋이 없다.
        let short = ScriptedGit::new()
            .answer(&IDENTITY_ARGS, || ok(0, "true\n\n.git\n", ""))
            .answer(&refs(&head_chunk()), || ok(0, &head_log(), ""));
        let error = DocGit::new(&short).commits_between(repo(), "0000000", &["a".into()]).unwrap_err();
        assert!(error.detail.contains("이력 끝까지 받았는데 커밋이 없음"), "{error:?}");
    }

    /// 범위 질문의 아래끝은 해소한 full OID 다(옮김 `downstream_commands_use_full_oid_not_input` 의 merge-base 쪽).
    #[test]
    fn merge_base_uses_the_resolved_full_oid() {
        let full = format!("cafe0001{}", "f".repeat(32));
        let resolved = full.clone();
        let merge = argv(&["merge-base", "--is-ancestor", &full, HEAD]);
        let git = ScriptedGit::new()
            .answer(&refs(&quiet("cafe0001")), move || ok(0, &format!("{resolved}\n"), ""))
            .answer(&refs(&head_chunk()), || ok(0, &head_log(), ""))
            .answer(&refs(&merge), || ok(0, "", ""));
        assert_eq!(DocGit::new(&git).pin(repo(), "cafe0001").unwrap(), Pin::Ok(full.clone()));
        assert!(git.calls.borrow().iter().all(|call| !call.1.iter().any(|arg| arg == "cafe0001")));
    }

    /// git 없음은 `FileNotFoundError` 엔진 오류다(옮김 `git_unavailable_is_silent_skip` 의 바뀐 꼴, 정체 확인 쪽).
    #[test]
    fn missing_git_is_an_engine_error() {
        let git = ScriptedGit::new().answer(&IDENTITY_ARGS, || Err(GitError::Missing));
        assert_eq!(DocGit::new(&git).identity(repo()).unwrap_err().kind, "FileNotFoundError");
    }
}
