//! 저장소가 가진 파일을 git 으로 열거한다 (Python `infra/repo_files.py` 의 열거 함수).
//!
//! `TrackedOnly` 는 추적분만(`ls-files --stage --cached`), `Owned` 는 추적분과 무시되지 않은 미추적 파일이다.
//! git 이 실패하면(없음·저장소 아님 포함) 파일 시스템 순회로 대신하지 않고 `RepoFilesGitError` 엔진 오류로 끝낸다
//! (Python 판은 경고 뒤 전수 순회로 낮춘다).

use crate::fs::{is_dir, FsError};
use crate::git::{run_captured, Captured, GitRunner, OutputMode};
use crate::out::Out;
use crate::paths::display;
use crate::ticket_store::name_order;
use pm_core::exit::EngineError;
use pm_core::git_pathspec::LiteralSpec;
use pm_core::platform::Os;
use pm_pycompat::pyfmt::{py_isspace, py_repr_str, py_strip};
use std::path::Path;
use std::time::Duration;

/// `_GIT_BINARY_MISSING_RC`.
const GIT_BINARY_MISSING_RC: i32 = 127;
/// `GIT_TIMEOUT_SECONDS`.
const GIT_TIMEOUT: Duration = Duration::from_secs(120);
/// 열거 실패의 엔진 오류 이름(Python `RepoFilesGitError`).
const REPO_FILES_GIT_ERROR: &str = "RepoFilesGitError";
/// 빈 결과 경고의 이름(Python `RepoFilesEmptyWarning`).
const EMPTY_WARNING: &str = "RepoFilesEmptyWarning";
/// `ls-files --stage` 기록의 앞 칸 수(mode, 객체 id, stage).
const STAGE_FIELDS: usize = 3;
/// 병합이 끝난 index 항목의 stage.
const MERGED_STAGE: &str = "0";
/// gitlink 의 index mode.
const GITLINK_INDEX_MODE: &str = "160000";

/// `_real_git_runner` — git 없음 127, 120초, 성공이면 표준 출력·실패면 표준 오류, C 로캘.
pub const REPO_FILES_GIT: Captured =
    Captured { missing_rc: GIT_BINARY_MISSING_RC, timeout: GIT_TIMEOUT, output: OutputMode::StdoutOrError, c_locale: true };

/// `RepoFileMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoFileMode {
    TrackedOnly,
    Owned,
}

impl RepoFileMode {
    /// Python 모드 이름(`TRACKED_ONLY`, `OWNED`).
    fn name(self) -> &'static str {
        match self {
            RepoFileMode::TrackedOnly => "tracked_only",
            RepoFileMode::Owned => "owned",
        }
    }

    /// `_MODE_GIT_ARGS`.
    fn git_args(self) -> &'static [&'static str] {
        match self {
            RepoFileMode::TrackedOnly => &["--stage", "--cached"],
            RepoFileMode::Owned => &["--cached", "--others", "--exclude-standard"],
        }
    }
}

/// `RepoOwnedEntry` — 저장소 기준 경로(git 출력 그대로, POSIX 구분자)와 index mode(`TrackedOnly` 만).
/// Python 은 `Path` 로 돌려주므로 Windows 표시(역슬래시)는 받는 쪽이 정한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoOwnedEntry {
    pub path: String,
    pub index_mode: Option<String>,
}

fn git_error(text: String) -> EngineError {
    EngineError::new(REPO_FILES_GIT_ERROR, text)
}

/// `meta.split()` — 파이썬 공백 규칙으로 나눈다.
fn py_split(text: &str) -> Vec<&str> {
    text.split(py_isspace).filter(|part| !part.is_empty()).collect()
}

/// `sorted(set(Path))` 의 열쇠 — 경로 마디 단위 비교, 마디마다 이름 순서 열쇠(`ticket_store::name_order`)다.
fn path_order(os: Os, path: &str) -> Vec<String> {
    path.split('/').map(|part| name_order(os, part)).collect()
}

/// unmerged 경로 목록의 Python 순서.
fn sorted_unmerged(os: Os, mut paths: Vec<String>) -> Vec<String> {
    paths.sort_by_key(|path| path_order(os, path));
    paths
}

/// `_parse_staged_entries(out)` — `ls-files -z --stage` 출력의 stage 0 항목(처음 나온 순서). 손상·unmerged·mode 불일치는
/// 오류 글이다. 경로 비교는 글자 그대로다(Windows 에서 대소문자만 다른 index 경로를 하나로 합치지 않는다).
pub fn parse_staged_entries(out: &str) -> Result<Vec<RepoOwnedEntry>, String> {
    let mut entries: Vec<RepoOwnedEntry> = Vec::new();
    let mut unmerged: Vec<String> = Vec::new();
    for record in out.split('\0').filter(|record| !record.is_empty()) {
        let damaged = || format!("git ls-files --stage 출력이 손상됨: {}", py_repr_str(record));
        let Some((meta, candidate)) = record.split_once('\t') else { return Err(damaged()) };
        let fields = py_split(meta);
        if candidate.is_empty() || fields.len() != STAGE_FIELDS {
            return Err(damaged());
        }
        let (index_mode, stage) = (fields[0], fields[2]);
        if stage != MERGED_STAGE {
            if !unmerged.iter().any(|path| path == candidate) {
                unmerged.push(candidate.to_string());
            }
            continue;
        }
        match entries.iter().find(|entry| entry.path == candidate) {
            Some(prior) if prior.index_mode.as_deref() != Some(index_mode) => {
                return Err(format!(
                    "git ls-files --stage stage-0 mode가 중복·불일치함: {} ({}, {index_mode})",
                    py_repr_str(candidate),
                    prior.index_mode.as_deref().expect("tracked-only 항목은 mode 가 있다")
                ));
            }
            Some(_) => {}
            None => entries.push(RepoOwnedEntry { path: candidate.to_string(), index_mode: Some(index_mode.to_string()) }),
        }
    }
    if !unmerged.is_empty() {
        return Err(format!(
            "git index에 unmerged 경로가 있어 tracked-only 출하를 중단함: {}",
            sorted_unmerged(Os::CURRENT, unmerged).join(", ")
        ));
    }
    Ok(entries)
}

/// TrackedOnly 가 비었는데 디스크 하위 폴더에 항목이 있으면 경고 한 줄(Python `warnings.warn` 의 글).
fn warn_if_disk_subtree_is_nonempty(directory: &Path, place: &str, out: &Out) -> Result<(), FsError> {
    if !is_dir(directory)? {
        return Ok(());
    }
    let mut listing = std::fs::read_dir(directory).map_err(|error| FsError::io(error, directory))?;
    if let Some(first) = listing.next() {
        first.map_err(|error| FsError::io(error, directory))?;
        out.err_line(&format!(
            "{EMPTY_WARNING}: repo-owned tracked_only 열거가 빈 결과지만 디스크 subtree는 비어 있지 않음 ({place}); \
             git add/ignore 상태와 checkout 루트가 일치하는지 확인하라"
        ));
    }
    Ok(())
}

/// subtree 표기 — 역사선을 `/` 로, 끝 `/` 를 떼고, 빈 글은 `.`.
fn subtree_norm(subtree: &str) -> String {
    match subtree.replace('\\', "/").trim_end_matches('/') {
        "" => ".".to_string(),
        trimmed => trimmed.to_string(),
    }
}

fn place_text(checkout: &Path, norm: &str) -> String {
    format!("checkout={}, subtree={}", display(checkout), py_repr_str(norm))
}

/// TrackedOnly 열거가 빈 결과일 때의 경고(`list_repo_owned_entries` 의 빈 결과 안내). 디스크 하위 폴더가 비었거나 없으면 내지 않는다.
pub fn warn_empty_tracked_subtree(checkout: &Path, subtree: &str, out: &Out) -> Result<(), EngineError> {
    let norm = subtree_norm(subtree);
    Ok(warn_if_disk_subtree_is_nonempty(&checkout.join(&norm), &place_text(checkout, &norm), out)?)
}

/// `ls-files` 한 번으로 여러 `:(literal)` 조건을 열거한다(정렬·중복 제거 전). `norms` 의 첫 항목이 오류 글의 이름이다.
fn ls_files(git: &dyn GitRunner, checkout: &Path, norms: &[String], mode: RepoFileMode) -> Result<Vec<RepoOwnedEntry>, EngineError> {
    let pathspecs: Vec<String> = norms.iter().map(|norm| format!(":(literal){norm}")).collect();
    let mut argv = vec!["ls-files", "-z"];
    argv.extend_from_slice(mode.git_args());
    argv.push("--");
    argv.extend(pathspecs.iter().map(String::as_str));
    let place = place_text(checkout, &norms[0]);
    let (rc, text) = run_captured(git, checkout, &argv, &REPO_FILES_GIT).map_err(|error| {
        git_error(format!("repo-owned git ls-files 호출 실패 ({place}, mode={})", mode.name()))
            .caused_by(format!("{}: {error}", error.type_name()))
    })?;
    if rc != 0 {
        let detail = py_strip(&text);
        let suffix = if detail.is_empty() { String::new() } else { format!(": {detail}") };
        return Err(git_error(format!("repo-owned {} git ls-files 실패 ({place}, rc={rc}){suffix}", mode.name())));
    }
    Ok(match mode {
        RepoFileMode::TrackedOnly => parse_staged_entries(&text).map_err(git_error)?,
        RepoFileMode::Owned => text
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(|path| RepoOwnedEntry { path: path.to_string(), index_mode: None })
            .collect(),
    })
}

fn sorted_unique(mut entries: Vec<RepoOwnedEntry>) -> Vec<RepoOwnedEntry> {
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    entries.dedup();
    entries
}

/// 여러 subtree 를 `ls-files` 한 번으로 받아 subtree 마다 `list_repo_owned_entries` 와 같은 목록(경로 글자 순, 중복 하나)으로
/// 나눈다. 나누기는 `ls-files` 출력(checkout 폴더 기준)에 `:(literal)` 조건 규칙(`LiteralSpec`)을 맞춘다. 정규화가 checkout
/// 위로 가는 subtree(`..`)는 합집합에 넣지 않고 그 자리에서 따로 부른다. 경고는 내지 않는다(`warn_empty_tracked_subtree`).
pub fn list_repo_owned_entries_many(
    git: &dyn GitRunner,
    checkout: &Path,
    subtrees: &[String],
    mode: RepoFileMode,
) -> Result<Vec<Vec<RepoOwnedEntry>>, EngineError> {
    let norms: Vec<String> = subtrees.iter().map(|subtree| subtree_norm(subtree)).collect();
    let specs: Vec<Option<LiteralSpec>> = norms.iter().map(|norm| LiteralSpec::new(norm, "")).collect();
    let union: Vec<String> = norms.iter().zip(&specs).filter(|(_, spec)| spec.is_some()).map(|(norm, _)| norm.clone()).collect();
    let listed = if union.is_empty() { Vec::new() } else { ls_files(git, checkout, &union, mode)? };
    let mut out = Vec::with_capacity(norms.len());
    for (norm, spec) in norms.iter().zip(&specs) {
        let entries = match spec {
            Some(spec) => listed
                .iter()
                .filter(|entry| spec.matches(entry.path.as_bytes(), entry.index_mode.as_deref() == Some(GITLINK_INDEX_MODE)))
                .cloned()
                .collect(),
            None => ls_files(git, checkout, std::slice::from_ref(norm), mode)?,
        };
        out.push(sorted_unique(entries));
    }
    Ok(out)
}

/// `list_repo_owned_entries(checkout, subtree, mode=)` — 경로 글자 순으로 정렬하고 같은 항목은 하나로 둔다.
pub fn list_repo_owned_entries(
    git: &dyn GitRunner,
    checkout: &Path,
    subtree: &str,
    mode: RepoFileMode,
    out: &Out,
) -> Result<Vec<RepoOwnedEntry>, EngineError> {
    let entries = list_repo_owned_entries_many(git, checkout, &[subtree.to_string()], mode)?.pop().expect("subtree 하나");
    if mode == RepoFileMode::TrackedOnly && entries.is_empty() {
        warn_empty_tracked_subtree(checkout, subtree, out)?;
    }
    Ok(entries)
}

/// `list_repo_owned_files` — 경로만.
pub fn list_repo_owned_files(
    git: &dyn GitRunner,
    checkout: &Path,
    subtree: &str,
    mode: RepoFileMode,
    out: &Out,
) -> Result<Vec<String>, EngineError> {
    Ok(list_repo_owned_entries(git, checkout, subtree, mode, out)?.into_iter().map(|entry| entry.path).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::Env;
    use crate::git::scripted::{ok, ScriptedGit};
    use crate::git::{GitError, RealGit};
    use crate::out::{Encoding, Sink};
    use crate::tempdir::TempDir;
    use std::cell::RefCell;
    use std::ffi::OsString;
    use std::io::Write;
    use std::path::PathBuf;
    use std::rc::Rc;

    const TRACKED_ARGV: [&str; 6] = ["ls-files", "-z", "--stage", "--cached", "--", ":(literal)ship"];
    const OWNED_ARGV: [&str; 7] = ["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", ":(literal)ship"];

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

    /// 표준 오류를 모아 두는 출력.
    fn capture() -> (Out, Memory) {
        let memory = Memory::default();
        let sink = |writer: Box<dyn Write>| Sink { writer, terminal: false, encoding: Encoding::Utf8 };
        (Out::new(sink(Box::new(std::io::sink())), sink(Box::new(memory.clone()))), memory)
    }

    fn text(memory: &Memory) -> String {
        String::from_utf8(memory.0.borrow().clone()).unwrap()
    }

    fn tracked(mode: &str, path: &str) -> RepoOwnedEntry {
        RepoOwnedEntry { path: path.into(), index_mode: Some(mode.into()) }
    }

    /// 실제 git — 시험 프로세스 환경에서 GIT_* 를 빼고 사용자·시스템 설정과 위쪽 저장소를 읽지 않게 한 환경 표.
    fn hermetic_env(dir: &Path) -> Env {
        let mut pairs: Vec<(OsString, OsString)> = std::env::vars_os()
            .filter(|(name, _)| {
                let upper = name.to_string_lossy().to_ascii_uppercase();
                !upper.starts_with("GIT_") && !["HOME", "XDG_CONFIG_HOME"].contains(&upper.as_str())
            })
            .collect();
        pairs.push(("HOME".into(), dir.join("no-gitconfig").into_os_string()));
        pairs.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
        pairs.push(("GIT_CEILING_DIRECTORIES".into(), dir.as_os_str().to_os_string()));
        Env::from_pairs(pairs)
    }

    /// 시험이 저장소를 꾸미는 git. 실패하면 시험 실패.
    fn setup_git(env: &Env, repo: &Path, args: &[&str]) -> crate::git::GitOutput {
        let git = RealGit::new(env).unwrap();
        let mut full = vec!["-c", "user.email=t@t", "-c", "user.name=t", "-c", "core.autocrlf=false"];
        full.extend(args);
        git.run(repo, &full, &[], None).unwrap()
    }

    fn checked(env: &Env, repo: &Path, args: &[&str]) {
        let output = setup_git(env, repo, args);
        assert_eq!(output.code, 0, "git {args:?}: {}", output.stderr);
    }

    /// 빈 저장소(브랜치 main).
    fn repository(dir: &Path, env: &Env) -> PathBuf {
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        checked(env, &repo, &["init", "-q"]);
        checked(env, &repo, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        repo
    }

    // ── test_repo_owned_files.py (옮김 11) ──

    #[test]
    fn modes_declare_exact_git_argv_and_literal_pathspec() {
        let d = TempDir::new();
        let tracked_argv = ["ls-files", "-z", "--stage", "--cached", "--", ":(literal)pkg*[x]"];
        let owned_argv = ["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", ":(literal)pkg*[x]"];
        // tracked 답이 비지 않게 둔다 — 빈 결과면 `pkg*[x]` 폴더 확인이 Windows 에서 WinError 123 엔진 오류다(다른 동작 21).
        let record = "100644 1111111111111111111111111111111111111111 0\tpkg*[x]/a\0";
        let git = ScriptedGit::new().answer(&tracked_argv, move || ok(0, record, "")).answer(&owned_argv, || ok(0, "", ""));
        let (out, _) = capture();
        list_repo_owned_files(&git, d.path(), "pkg*[x]", RepoFileMode::TrackedOnly, &out).unwrap();
        list_repo_owned_files(&git, d.path(), "pkg*[x]", RepoFileMode::Owned, &out).unwrap();
        let calls: Vec<Vec<String>> = git.calls.borrow().iter().map(|call| call.1.clone()).collect();
        assert_eq!(calls, [tracked_argv.map(String::from).to_vec(), owned_argv.map(String::from).to_vec()]);
    }

    #[test]
    fn tracked_only_works_with_pre_238_git_runner() {
        let d = TempDir::new();
        std::fs::create_dir_all(d.path().join("ship")).unwrap();
        std::fs::write(d.path().join("ship/tracked.txt"), "tracked\n").unwrap();
        std::fs::write(d.path().join("ship/machine.local"), "machine\n").unwrap();
        let record = "100644 1111111111111111111111111111111111111111 0\tship/tracked.txt\0";
        let git = ScriptedGit::new().answer(&TRACKED_ARGV, move || ok(0, record, ""));
        let (out, _) = capture();
        let entries = list_repo_owned_entries(&git, d.path(), "ship", RepoFileMode::TrackedOnly, &out).unwrap();
        assert_eq!(entries, [tracked("100644", "ship/tracked.txt")]);
        assert!(git.calls.borrow().iter().all(|call| call.1.contains(&"--stage".to_string())));
        assert!(!git.calls.borrow().iter().flat_map(|call| call.1.iter()).any(|arg| arg.starts_with("--format")));
    }

    #[test]
    fn damaged_stage_record_diagnostic_preserves_whole_record() {
        let d = TempDir::new();
        let git = ScriptedGit::new().answer(&TRACKED_ARGV, || ok(0, "100644 deadbeef\tship/broken.txt\0", ""));
        let (out, _) = capture();
        let error = list_repo_owned_entries(&git, d.path(), "ship", RepoFileMode::TrackedOnly, &out).unwrap_err();
        assert_eq!((error.kind.as_str(), error.detail.as_str()),
                   ("RepoFilesGitError", "git ls-files --stage 출력이 손상됨: '100644 deadbeef\\tship/broken.txt'"));
    }

    #[test]
    fn git_entries_are_nul_split_without_worktree_is_file_recheck() {
        let d = TempDir::new();
        let argv = ["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", ":(literal)entries"];
        let output = "entries/dangling\0entries/directory-link\0entries/submodule\0";
        let git = ScriptedGit::new().answer(&argv, move || ok(0, output, ""));
        let (out, _) = capture();
        let got = list_repo_owned_files(&git, d.path(), "entries", RepoFileMode::Owned, &out).unwrap();
        assert_eq!(got, ["entries/dangling", "entries/directory-link", "entries/submodule"]);
        assert!(got.iter().all(|path| !d.path().join(path).exists()));
    }

    #[test]
    fn successful_git_enumeration_uses_stdout_paths_and_isolates_stderr() {
        let d = TempDir::new();
        let noise = "trace: built-in: git ls-files ship/trace-noise.txt\n";
        for (mode, argv, stdout) in [
            (RepoFileMode::Owned, &OWNED_ARGV[..], "ship/real.txt\0"),
            (RepoFileMode::TrackedOnly, &TRACKED_ARGV[..], "100644 1111111111111111111111111111111111111111 0\tship/real.txt\0"),
        ] {
            let git = ScriptedGit::new().answer(argv, move || ok(0, stdout, noise));
            let (out, _) = capture();
            assert_eq!(list_repo_owned_files(&git, d.path(), "ship", mode, &out).unwrap(), ["ship/real.txt"]);
            let calls = git.calls.borrow();
            let added: Vec<(&str, &str)> = calls[0].2.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            assert_eq!(added, [("LC_ALL", "C"), ("LANGUAGE", "")]);
        }
    }

    #[test]
    fn tracked_only_real_git_excludes_untracked_and_ignored() {
        let d = TempDir::new();
        let env = hermetic_env(d.path());
        let repo = repository(d.path(), &env);
        std::fs::create_dir_all(repo.join("ship")).unwrap();
        std::fs::write(repo.join(".gitignore"), "*.derived\n").unwrap();
        std::fs::write(repo.join("ship/tracked.txt"), "tracked\n").unwrap();
        std::fs::write(repo.join("ship/machine.local"), "local\n").unwrap();
        std::fs::write(repo.join("ship/cache.derived"), "derived\n").unwrap();
        checked(&env, &repo, &["add", ".gitignore", "ship/tracked.txt"]);
        let (out, _) = capture();
        let git = RealGit::new(&env).unwrap();
        assert_eq!(list_repo_owned_files(&git, &repo, "ship", RepoFileMode::TrackedOnly, &out).unwrap(), ["ship/tracked.txt"]);
    }

    #[test]
    fn tracked_only_empty_is_loud_when_disk_subtree_is_nonempty() {
        let d = TempDir::new();
        let env = hermetic_env(d.path());
        let repo = repository(d.path(), &env);
        std::fs::create_dir_all(repo.join("ship")).unwrap();
        std::fs::write(repo.join("ship/untracked.txt"), "local\n").unwrap();
        let (out, memory) = capture();
        let git = RealGit::new(&env).unwrap();
        assert!(list_repo_owned_files(&git, &repo, "ship", RepoFileMode::TrackedOnly, &out).unwrap().is_empty());
        out.finish().unwrap();
        assert_eq!(
            text(&memory),
            format!(
                "RepoFilesEmptyWarning: repo-owned tracked_only 열거가 빈 결과지만 디스크 subtree는 비어 있지 않음 \
                 (checkout={}, subtree='ship'); git add/ignore 상태와 checkout 루트가 일치하는지 확인하라\n",
                display(&repo)
            )
        );
        // 하위 폴더가 비었거나 없으면 경고하지 않는다.
        std::fs::remove_file(repo.join("ship/untracked.txt")).unwrap();
        let (out, memory) = capture();
        list_repo_owned_files(&git, &repo, "ship", RepoFileMode::TrackedOnly, &out).unwrap();
        list_repo_owned_files(&git, &repo, "missing", RepoFileMode::TrackedOnly, &out).unwrap();
        out.finish().unwrap();
        assert_eq!(text(&memory), "");
    }

    #[test]
    fn owned_real_git_includes_nonignored_untracked_only() {
        let d = TempDir::new();
        let env = hermetic_env(d.path());
        let repo = repository(d.path(), &env);
        std::fs::create_dir_all(repo.join("scan")).unwrap();
        std::fs::write(repo.join(".gitignore"), "*.derived\n").unwrap();
        std::fs::write(repo.join("scan/tracked.txt"), "tracked\n").unwrap();
        std::fs::write(repo.join("scan/new.txt"), "new\n").unwrap();
        std::fs::write(repo.join("scan/cache.derived"), "derived\n").unwrap();
        checked(&env, &repo, &["add", ".gitignore", "scan/tracked.txt"]);
        let (out, _) = capture();
        let git = RealGit::new(&env).unwrap();
        assert_eq!(
            list_repo_owned_files(&git, &repo, "scan", RepoFileMode::Owned, &out).unwrap(),
            ["scan/new.txt", "scan/tracked.txt"]
        );
    }

    #[test]
    fn tracked_only_rc129_is_loud_without_filesystem_shipping() {
        let d = TempDir::new();
        std::fs::create_dir_all(d.path().join("src")).unwrap();
        std::fs::write(d.path().join("src/machine.local"), "machine\n").unwrap();
        let argv = ["ls-files", "-z", "--stage", "--cached", "--", ":(literal)src"];
        let git = ScriptedGit::new().answer(&argv, || ok(129, "", "unknown option"));
        let (out, _) = capture();
        let error = list_repo_owned_entries(&git, d.path(), "src", RepoFileMode::TrackedOnly, &out).unwrap_err();
        assert_eq!(
            error.detail,
            format!("repo-owned tracked_only git ls-files 실패 (checkout={}, subtree='src', rc=129): unknown option", display(d.path()))
        );
    }

    #[test]
    fn tracked_only_listing_preserves_special_index_modes() {
        let d = TempDir::new();
        for index_mode in ["120000", "160000"] {
            let record = format!("{index_mode} 1111111111111111111111111111111111111111 0\tship/mode-{index_mode}\0");
            let git = ScriptedGit::new().answer(&TRACKED_ARGV, move || ok(0, &record, ""));
            let (out, _) = capture();
            let got = list_repo_owned_entries(&git, d.path(), "ship", RepoFileMode::TrackedOnly, &out).unwrap();
            assert_eq!(got, [tracked(index_mode, &format!("ship/mode-{index_mode}"))]);
        }
        // 실제 git — 링크(120000)와 gitlink(160000)를 `update-index --cacheinfo` 로 넣어 작업 트리 없이 돌려받는다.
        let env = hermetic_env(d.path());
        let repo = repository(d.path(), &env);
        let blob = setup_git(&env, &repo, &["hash-object", "-w", "--stdin"]);
        assert_eq!(blob.code, 0);
        let blob = py_strip(&blob.stdout).to_string();
        let commit = "1111111111111111111111111111111111111111";
        checked(&env, &repo, &["update-index", "--add", "--cacheinfo", &format!("120000,{blob},ship/link")]);
        checked(&env, &repo, &["update-index", "--add", "--cacheinfo", &format!("160000,{commit},ship/submodule")]);
        checked(&env, &repo, &["update-index", "--add", "--cacheinfo", &format!("100644,{blob},ship/가 나.txt")]);
        let (out, _) = capture();
        let git = RealGit::new(&env).unwrap();
        let got = list_repo_owned_entries(&git, &repo, "ship", RepoFileMode::TrackedOnly, &out).unwrap();
        assert_eq!(got, [tracked("120000", "ship/link"), tracked("160000", "ship/submodule"), tracked("100644", "ship/가 나.txt")]);
    }

    #[test]
    fn unmerged_index_path_stops_shipping_loudly() {
        let d = TempDir::new();
        let env = hermetic_env(d.path());
        let repo = repository(d.path(), &env);
        std::fs::create_dir_all(repo.join("ship")).unwrap();
        let conflicted = repo.join("ship/f.txt");
        std::fs::write(&conflicted, "base\n").unwrap();
        checked(&env, &repo, &["add", "ship/f.txt"]);
        checked(&env, &repo, &["commit", "-qm", "base"]);
        checked(&env, &repo, &["checkout", "-qb", "other"]);
        std::fs::write(&conflicted, "other\n").unwrap();
        checked(&env, &repo, &["commit", "-qam", "other"]);
        checked(&env, &repo, &["checkout", "-q", "main"]);
        std::fs::write(&conflicted, "main\n").unwrap();
        checked(&env, &repo, &["commit", "-qam", "main"]);
        assert_ne!(setup_git(&env, &repo, &["merge", "--no-edit", "other"]).code, 0);
        let (out, _) = capture();
        let git = RealGit::new(&env).unwrap();
        let error = list_repo_owned_entries(&git, &repo, "ship", RepoFileMode::TrackedOnly, &out).unwrap_err();
        assert_eq!(error.detail, "git index에 unmerged 경로가 있어 tracked-only 출하를 중단함: ship/f.txt");
    }

    /// 대소문자만 다른 index 경로는 git 출력 그대로 둘 다 돌려준다(Windows Python 판은 하나로 합친다, 다른 동작 23).
    #[test]
    fn case_variant_index_paths_are_both_listed() {
        let d = TempDir::new();
        let env = hermetic_env(d.path());
        let repo = repository(d.path(), &env);
        let blob = py_strip(&setup_git(&env, &repo, &["hash-object", "-w", "--stdin"]).stdout).to_string();
        for path in ["ship/A.txt", "ship/a.txt"] {
            checked(&env, &repo, &["-c", "core.ignorecase=false", "update-index", "--add", "--cacheinfo", &format!("100644,{blob},{path}")]);
        }
        let (out, _) = capture();
        let git = RealGit::new(&env).unwrap();
        let got = list_repo_owned_entries(&git, &repo, "ship", RepoFileMode::TrackedOnly, &out).unwrap();
        assert_eq!(got, [tracked("100644", "ship/A.txt"), tracked("100644", "ship/a.txt")]);
    }

    // ── 바꿔 옮김 4: git 실패는 대신 열거하지 않고 오류다 ──

    #[test]
    fn owned_git_failure_is_an_error_without_filesystem_fallback() {
        let d = TempDir::new();
        std::fs::create_dir_all(d.path().join("src/pkg")).unwrap();
        std::fs::write(d.path().join("src/pkg/kept.py"), "kept\n").unwrap();
        let argv = ["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", ":(literal)src"];
        let git = ScriptedGit::new().answer(&argv, || ok(1, "", "not a repository"));
        let (out, memory) = capture();
        let error = list_repo_owned_files(&git, d.path(), "src", RepoFileMode::Owned, &out).unwrap_err();
        out.finish().unwrap();
        assert_eq!(
            (error.kind.as_str(), error.detail),
            ("RepoFilesGitError", format!("repo-owned owned git ls-files 실패 (checkout={}, subtree='src', rc=1): not a repository", display(d.path())))
        );
        assert_eq!(text(&memory), "", "경고 없이 오류");
    }

    #[test]
    fn tracked_only_non_repository_is_an_error_without_structural_probe() {
        let d = TempDir::new();
        std::fs::create_dir_all(d.path().join("src")).unwrap();
        std::fs::write(d.path().join("src/copied.txt"), "copied\n").unwrap();
        let argv = ["ls-files", "-z", "--stage", "--cached", "--", ":(literal)src"];
        // 표에 없는 호출(`rev-parse --git-dir`)은 가짜 실행기가 패닉한다.
        let git = ScriptedGit::new().answer(&argv, || ok(128, "", "fatal: 깃 저장소가 아닙니다"));
        let (out, _) = capture();
        let error = list_repo_owned_files(&git, d.path(), "src", RepoFileMode::TrackedOnly, &out).unwrap_err();
        assert!(error.detail.ends_with("rc=128): fatal: 깃 저장소가 아닙니다"), "{}", error.detail);
        assert_eq!(git.calls.borrow().len(), 1, "구조 확인 호출이 없다");
        assert_eq!(git.count(&["rev-parse", "--git-dir"]), 0);
    }

    #[test]
    fn tracked_only_rc128_corrupt_index_remains_loud() {
        let d = TempDir::new();
        let argv = ["ls-files", "-z", "--stage", "--cached", "--", ":(literal)src"];
        let git = ScriptedGit::new()
            .answer(&argv, || ok(128, "", "fatal: .git/index: index file smaller than expected\n"));
        let (out, _) = capture();
        let error = list_repo_owned_files(&git, d.path(), "src", RepoFileMode::TrackedOnly, &out).unwrap_err();
        assert_eq!(
            error.detail,
            format!(
                "repo-owned tracked_only git ls-files 실패 (checkout={}, subtree='src', rc=128): fatal: .git/index: index file smaller than expected",
                display(d.path())
            )
        );
        assert_eq!(git.calls.borrow().len(), 1, "구조 확인 호출이 없다");
    }

    #[test]
    fn tracked_only_missing_git_is_an_error() {
        let d = TempDir::new();
        std::fs::create_dir_all(d.path().join("src")).unwrap();
        std::fs::write(d.path().join("src/copied.txt"), "copied\n").unwrap();
        let env = Env::from_pairs([("PATH", d.path().join("empty-bin").into_os_string())]);
        let git = RealGit::new(&env).unwrap();
        let (out, _) = capture();
        for mode in [RepoFileMode::TrackedOnly, RepoFileMode::Owned] {
            let error = list_repo_owned_files(&git, d.path(), "src", mode, &out).unwrap_err();
            assert_eq!(
                error.detail,
                format!(
                    "repo-owned {} git ls-files 실패 (checkout={}, subtree='src', rc=127): git 바이너리를 찾을 수 없음 (PATH).",
                    mode.name(),
                    display(d.path())
                )
            );
        }
    }

    // ── Rust 판 몫 ──

    #[test]
    fn launch_failure_is_an_error_with_the_cause_line() {
        let d = TempDir::new();
        let git = ScriptedGit::new().answer(&TRACKED_ARGV, || {
            Err(GitError::Timeout { argv: vec!["git".into(), "ls-files".into()], after: GIT_TIMEOUT })
        });
        let (out, _) = capture();
        let error = list_repo_owned_entries(&git, d.path(), "ship\\", RepoFileMode::TrackedOnly, &out).unwrap_err();
        assert_eq!(error.kind, "RepoFilesGitError");
        assert_eq!(
            error.detail,
            format!("repo-owned git ls-files 호출 실패 (checkout={}, subtree='ship', mode=tracked_only)", display(d.path()))
        );
        assert_eq!(error.causes, ["TimeoutExpired: Command '['git', 'ls-files']' timed out after 120 seconds"]);
    }

    /// 빈 결과 확인의 폴더 확인·목록 읽기 실패는 엔진 오류다(Python 판은 거짓·"비었음" 으로 접는다, 다른 동작 21).
    #[cfg(unix)]
    #[test]
    fn empty_result_check_os_errors_are_engine_errors() {
        use std::os::unix::fs::PermissionsExt;
        let d = TempDir::new();
        let git = ScriptedGit::new().answer(&TRACKED_ARGV, || ok(0, "", ""));
        let (out, _) = capture();
        std::os::unix::fs::symlink("ship", d.path().join("ship")).unwrap();
        let error = list_repo_owned_entries(&git, d.path(), "ship", RepoFileMode::TrackedOnly, &out).unwrap_err();
        assert_eq!(error.kind, "OSError", "링크 고리: {}", error.detail);
        std::fs::remove_file(d.path().join("ship")).unwrap();
        std::fs::create_dir(d.path().join("ship")).unwrap();
        std::fs::set_permissions(d.path().join("ship"), std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = list_repo_owned_entries(&git, d.path(), "ship", RepoFileMode::TrackedOnly, &out);
        std::fs::set_permissions(d.path().join("ship"), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(result.unwrap_err().kind, "PermissionError");
    }

    #[test]
    fn repo_files_git_policy() {
        assert_eq!(
            REPO_FILES_GIT,
            Captured { missing_rc: 127, timeout: Duration::from_secs(120), output: OutputMode::StdoutOrError, c_locale: true }
        );
    }

    #[test]
    fn subtree_notation_and_sorting() {
        let d = TempDir::new();
        let argv = ["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", ":(literal)."];
        let git = ScriptedGit::new().answer(&argv, || ok(0, "b\0a/z\0a\0b\0", ""));
        let (out, _) = capture();
        for subtree in ["", "/", "\\"] {
            assert_eq!(list_repo_owned_files(&git, d.path(), subtree, RepoFileMode::Owned, &out).unwrap(), ["a", "a/z", "b"]);
        }
    }

    #[test]
    fn staged_entry_parsing_rules() {
        let blob = "1111111111111111111111111111111111111111";
        assert_eq!(
            parse_staged_entries(&format!("100644 {blob} 0\ta\0\0100755\u{3000}{blob}\u{a0}0\tb c\0")).unwrap(),
            [tracked("100644", "a"), tracked("100755", "b c")]
        );
        for damaged in [format!("100644 {blob} 0"), format!("100644 {blob} 0\t"), format!("100644 {blob}\ta"), "1 2 3 4\ta".to_string()] {
            assert!(parse_staged_entries(&format!("{damaged}\0")).unwrap_err().starts_with("git ls-files --stage 출력이 손상됨: "));
        }
        assert_eq!(
            parse_staged_entries(&format!("100644 {blob} 0\ta\0100755 {blob} 0\ta\0")).unwrap_err(),
            "git ls-files --stage stage-0 mode가 중복·불일치함: 'a' (100644, 100755)"
        );
        assert_eq!(parse_staged_entries(&format!("100644 {blob} 0\ta\0100644 {blob} 0\ta\0")).unwrap(), [tracked("100644", "a")]);
        assert_eq!(
            parse_staged_entries(&format!("100644 {blob} 1\tz\0100644 {blob} 2\tz\0100644 {blob} 3\ta/b\0100644 {blob} 0\tq\0"))
                .unwrap_err(),
            "git index에 unmerged 경로가 있어 tracked-only 출하를 중단함: a/b, z"
        );
    }

    /// unmerged 경로 순서는 Python `sorted(set(Path))` — 마디 단위, Windows 는 소문자로 비교한다.
    #[test]
    fn unmerged_order_follows_each_os_path_rule() {
        let paths = || ["b", "a-b/c", "a/b", "B/x", "A/c"].map(String::from).to_vec();
        assert_eq!(sorted_unmerged(Os::Other, paths()), ["A/c", "B/x", "a/b", "a-b/c", "b"]);
        assert_eq!(sorted_unmerged(Os::Windows, paths()), ["a/b", "A/c", "a-b/c", "b", "B/x"]);
    }
}
