//! 핸드오프의 git 상태 읽기 (Python `infra/handoff_git.py`): 판정 트리의 커밋 안 한 변경, submodule 목록, 미push 기준 ref, 출하
//! 변경, 미push 커밋 수, `status -s` 줄.
//!
//! git 은 표준 출력만 읽는다(Python 은 표준 오류를 섞어 경고 글을 경로로 읽는다, 설계 D9). 종료 코드는 함수마다 정한 것만 뜻으로
//! 받고 나머지와 띄우기 실패는 엔진 오류다. Python 이 "판정 불가"·"분류 불명" 으로 접던 git 실패 자리(설계 표 12-1)는 모두 엔진
//! 오류다(D8). 기준 ref 가 없는 것(`rev-parse --verify --quiet` 종료 코드 1)만 정상 상태다.

use crate::git::{called_process_error, GitOutput, GitRunner};
use pm_core::exit::EngineError;
use pm_core::handoff_text::{path_is_shipping, PENDING_PUSH_BASELINE_REFS};
use pm_core::platform::Os;
use crate::submodule_git::submodule_entries;
use pm_pycompat::pyfmt::{py_splitlines, py_strip};
use std::collections::BTreeSet;
use std::path::Path;

/// `rev-parse --verify --quiet <ref>` 가 "그 ref 가 없다" 로 알리는 종료 코드(설계 표 5-2).
const REF_ABSENT_RC: i32 = 1;
/// `symbolic-ref -q HEAD` 가 분리 HEAD 로 알리는 종료 코드.
const HEAD_DETACHED_RC: i32 = 1;
/// 미push 기준 후보 가운데 지금 가지의 upstream. `rev-parse --verify --quiet @{upstream}` 은 upstream 이 없을 때 git 2.25 가 128,
/// 2.43 이 1 이라 그 종료 코드로 읽지 않고, 가지 ref → 그 가지의 upstream ref → ref 확인 차례로 푼다.
const UPSTREAM_BASELINE: &str = PENDING_PUSH_BASELINE_REFS[0];
const HEAD_SYMREF: [&str; 3] = ["symbolic-ref", "-q", "HEAD"];
const REFNAME_UPSTREAM_FORMAT: &str = "--format=%(refname) %(upstream)";
/// submodule 표시 글자 가운데 초기화되지 않은 것(작업 트리가 없다).
const SUBMODULE_UNINITIALIZED: char = '-';
const TRACKED_DIFF: [&str; 4] = ["diff", "--name-only", "--ignore-submodules=none", "HEAD"];
const UNTRACKED_FILES: [&str; 3] = ["ls-files", "--others", "--exclude-standard"];
const STAGED_DIFF: [&str; 3] = ["diff", "--cached", "--name-only"];
const SUBMODULE_STATUS: [&str; 3] = ["submodule", "status", "--recursive"];

fn run(git: &dyn GitRunner, tree: &Path, args: &[&str]) -> Result<GitOutput, EngineError> {
    Ok(git.run(tree, args, &[], None)?)
}

/// 종료 코드 0 이어야 하는 호출.
fn run_checked(git: &dyn GitRunner, tree: &Path, args: &[&str]) -> Result<GitOutput, EngineError> {
    let output = run(git, tree, args)?;
    if output.code != 0 {
        return Err(called_process_error(tree, args, &output));
    }
    Ok(output)
}

/// 줄마다 앞뒤 공백을 지우고 빈 줄을 버린다(Python `line.strip() for line in out.splitlines() if line.strip()`).
fn stripped_lines(stdout: &str) -> Vec<String> {
    py_splitlines(stdout, false).into_iter().map(py_strip).filter(|line| !line.is_empty()).map(str::to_string).collect()
}

/// 처음 나온 차례를 지킨 중복 제거.
fn dedup_keep_order(paths: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    paths.into_iter().filter(|path| seen.insert(path.clone())).collect()
}

/// `_dirty_paths_in_tree` — 트리의 커밋 안 한 변경(추적 파일 변경과 gitlink 차이) ∪ 추적하지 않는 파일(ignore 제외). tracked diff 가
/// 실패하면 `rev-parse --verify --quiet HEAD` 로 커밋 유무를 본다: 커밋이 없으면(1) staged ∪ untracked(중복 제거), 커밋이 있는데
/// diff 가 실패했거나(0) 그 밖이면 엔진 오류다. 정상 경로는 중복을 지우지 않는다(Python 과 같다).
pub fn tree_dirty_paths(git: &dyn GitRunner, tree: &Path) -> Result<Vec<String>, EngineError> {
    let tracked = run(git, tree, &TRACKED_DIFF)?;
    if tracked.code == 0 {
        let untracked = run_checked(git, tree, &UNTRACKED_FILES)?;
        let mut paths = stripped_lines(&tracked.stdout);
        paths.extend(stripped_lines(&untracked.stdout));
        return Ok(paths);
    }
    let head_args = ["rev-parse", "--verify", "--quiet", "HEAD"];
    let head = run(git, tree, &head_args)?;
    match head.code {
        0 => Err(called_process_error(tree, &TRACKED_DIFF, &tracked)),
        REF_ABSENT_RC => {
            let staged = run_checked(git, tree, &STAGED_DIFF)?;
            let untracked = run_checked(git, tree, &UNTRACKED_FILES)?;
            let mut paths = stripped_lines(&staged.stdout);
            paths.extend(stripped_lines(&untracked.stdout));
            Ok(dedup_keep_order(paths))
        }
        _ => Err(called_process_error(tree, &head_args, &head)),
    }
}

/// `_submodule_paths_in_tree` — `submodule status --recursive` 의 경로(superproject 상대) 가운데 초기화된 것, 중복 제거. 출력이 있는데
/// 해석한 항목이 0 이면 `ValueError` 엔진 오류(첫 줄이 원인).
pub fn tree_submodule_paths(git: &dyn GitRunner, tree: &Path) -> Result<Vec<String>, EngineError> {
    let output = run_checked(git, tree, &SUBMODULE_STATUS)?;
    let entries = submodule_entries(tree, &output.stdout)?;
    if entries.is_empty() && !py_strip(&output.stdout).is_empty() {
        let first = py_splitlines(&output.stdout, false).into_iter().find(|line| !py_strip(line).is_empty()).unwrap_or_default();
        return Err(EngineError::new(
            "ValueError",
            format!("submodule status --recursive 출력을 해석하지 못했다: {}", crate::paths::display(tree)),
        )
        .caused_by(first));
    }
    let paths = entries.into_iter().filter(|(flag, _)| *flag != SUBMODULE_UNINITIALIZED).map(|(_, path)| path).collect();
    Ok(dedup_keep_order(paths))
}

/// 지금 가지의 upstream ref 이름(`refs/remotes/origin/main` 꼴). 분리 HEAD, upstream 없는 가지, 커밋 없는 가지(ref 가 없어 목록에
/// 없다)는 None. `for-each-ref <가지 ref>` 는 `<가지 ref>/…` 도 맞추므로 refname 이 가지 ref 와 같은 줄만 본다. `symbolic-ref` 의
/// 0·1 밖과 `for-each-ref` 의 0 아닌 종료는 엔진 오류다.
fn head_upstream_ref(git: &dyn GitRunner, tree: &Path) -> Result<Option<String>, EngineError> {
    let head = run(git, tree, &HEAD_SYMREF)?;
    let branch = match head.code {
        0 => py_strip(&head.stdout).to_string(),
        HEAD_DETACHED_RC => return Ok(None),
        _ => return Err(called_process_error(tree, &HEAD_SYMREF, &head)),
    };
    let listed = run_checked(git, tree, &["for-each-ref", REFNAME_UPSTREAM_FORMAT, &branch])?;
    let upstream = py_splitlines(&listed.stdout, false)
        .into_iter()
        .filter_map(|line| line.split_once(' '))
        .find(|(refname, _)| *refname == branch)
        .map(|(_, upstream)| py_strip(upstream).to_string());
    Ok(upstream.filter(|name| !name.is_empty()))
}

/// `_resolve_pending_baseline` — 미push 기준 후보(`@{upstream}`, `origin/main`) 가운데 있는 첫 ref. 둘 다 없으면 None. `@{upstream}`
/// 후보는 `head_upstream_ref` 가 푼 ref 를 확인한다(풀리지 않으면 다음 후보). `rev-parse` 의 0·1 밖 종료 코드(저장소 문제)는 엔진
/// 오류다. 돌려주는 이름은 후보 이름 그대로다(뒤의 `<기준>..HEAD` 는 풀린다는 것을 확인한 뒤라 git 판과 상관없이 돈다).
pub fn pending_baseline(git: &dyn GitRunner, tree: &Path) -> Result<Option<&'static str>, EngineError> {
    for reference in PENDING_PUSH_BASELINE_REFS {
        let target = if reference == UPSTREAM_BASELINE {
            match head_upstream_ref(git, tree)? {
                Some(upstream) => upstream,
                None => continue,
            }
        } else {
            reference.to_string()
        };
        let args = ["rev-parse", "--verify", "--quiet", target.as_str()];
        let output = run(git, tree, &args)?;
        match output.code {
            0 => return Ok(Some(reference)),
            REF_ABSENT_RC => {}
            _ => return Err(called_process_error(tree, &args, &output)),
        }
    }
    Ok(None)
}

/// 출하 변경 판정 — 출하 경로 목록(정렬, 중복 없음)과 기준 ref 를 못 찾아 커밋된 미push 분을 보지 못했는가(출하 경로가 있으면 거짓).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShippingJudgement {
    pub hits: Vec<String>,
    pub baseline_unresolved: bool,
}

/// `_shipping_paths_in_pending_push` — "지금 push 하면 올라갈 변경"(커밋 안 한 변경 ∪ 추적하지 않는 파일 ∪ 기준이 있으면
/// `diff --name-only <기준>..HEAD`) 가운데 출하 경로. 커밋 없는 트리는 staged ∪ untracked 로 본다(D8).
pub fn shipping_paths(git: &dyn GitRunner, tree: &Path) -> Result<ShippingJudgement, EngineError> {
    let mut all: BTreeSet<String> = tree_dirty_paths(git, tree)?.into_iter().collect();
    let baseline = pending_baseline(git, tree)?;
    if let Some(reference) = baseline {
        let range = format!("{reference}..HEAD");
        let committed = run_checked(git, tree, &["diff", "--name-only", &range])?;
        all.extend(stripped_lines(&committed.stdout));
    }
    let hits: Vec<String> = all.into_iter().filter(|path| path_is_shipping(path, Os::CURRENT)).collect();
    let baseline_unresolved = hits.is_empty() && baseline.is_none();
    Ok(ShippingJudgement { hits, baseline_unresolved })
}

/// `_ahead_commit_count` — 기준 ref 와 `rev-list --count <기준>..HEAD` 의 수. 기준이 없으면 None. `rev-list` 실패와 첫 줄이 10진
/// 숫자가 아닌 것은 엔진 오류다.
pub fn ahead_commit_count(git: &dyn GitRunner, tree: &Path) -> Result<Option<(u64, &'static str)>, EngineError> {
    let Some(reference) = pending_baseline(git, tree)? else { return Ok(None) };
    let range = format!("{reference}..HEAD");
    let output = run_checked(git, tree, &["rev-list", "--count", &range])?;
    let first = py_splitlines(&output.stdout, false).into_iter().map(py_strip).find(|line| !line.is_empty()).unwrap_or_default();
    let count = if !first.is_empty() && first.bytes().all(|byte| byte.is_ascii_digit()) { first.parse::<u64>().ok() } else { None };
    match count {
        Some(count) => Ok(Some((count, reference))),
        None => Err(EngineError::new("ValueError", format!("rev-list --count {range} 의 출력이 수가 아니다: {first:?}"))),
    }
}

/// `[6/7]` 의 `status -s` — 공백만이 아닌 줄(줄 글은 그대로).
pub fn status_short_lines(git: &dyn GitRunner, tree: &Path) -> Result<Vec<String>, EngineError> {
    let output = run_checked(git, tree, &["status", "-s"])?;
    Ok(py_splitlines(&output.stdout, false).into_iter().filter(|line| !py_strip(line).is_empty()).map(str::to_string).collect())
}

#[cfg(test)]
pub(crate) mod testgit {
    //! 핸드오프 시험의 실제 git 저장소 — 격리 git 설정(`board_git::testhome`)에 하네스 세션 변수를 뺀 환경. 임시 폴더는 시험이
    //! 실패해도 지운다.
    use crate::board_git::testhome::{hermetic_env, sh, PlainDir};
    use crate::env::Env;
    use std::path::{Path, PathBuf};

    /// 하네스·엔진 세션 변수(`CODEX_*`·`CLAUDE*`·`OPENCODE*`·`PM_*`·`AI_AGENT`)를 뺀 격리 환경.
    pub fn quiet_env(dir: &Path) -> Env {
        let session = ["CODEX_", "CLAUDE", "OPENCODE", "PM_", "AI_AGENT"];
        let pairs: Vec<(std::ffi::OsString, std::ffi::OsString)> = hermetic_env(dir)
            .iter()
            .filter(|(name, _)| !session.iter().any(|prefix| name.to_string_lossy().to_ascii_uppercase().starts_with(prefix)))
            .map(|(name, value)| (name.to_os_string(), value.to_os_string()))
            .collect();
        Env::from_pairs(pairs)
    }

    /// 임시 폴더 안 저장소 하나.
    pub struct Repo {
        pub dir: PlainDir,
        pub env: Env,
        pub path: PathBuf,
    }

    impl Repo {
        /// 커밋 없는 저장소(`main`).
        pub fn unborn() -> Repo {
            let dir = PlainDir::new();
            let env = quiet_env(dir.path());
            let path = dir.path().join("repo 한글");
            std::fs::create_dir_all(&path).unwrap();
            sh(&env, &path, &["init", "-q"]);
            sh(&env, &path, &["symbolic-ref", "HEAD", "refs/heads/main"]);
            Repo { dir, env, path }
        }

        /// 첫 커밋(`a.txt`)이 있는 저장소.
        pub fn committed() -> Repo {
            let repo = Repo::unborn();
            repo.write("a.txt", "a\n");
            repo.git(&["add", "-A"]);
            repo.git(&["commit", "-q", "-m", "init"]);
            repo
        }

        pub fn git(&self, args: &[&str]) -> String {
            sh(&self.env, &self.path, args)
        }

        pub fn write(&self, relative: &str, text: &str) {
            let path = self.path.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    //! Python 시험 31함수(설계 18.2절: `test_board_draft_gitignore` 1, `test_pm_handoff` 2, `test_pm_handoff_dirty_check` 15,
    //! `test_pm_handoff_shipping` 13)와 새 시험 둘(D9 표준 오류 경고, I3 기준 확인 128).
    use super::testgit::Repo;
    use super::*;
    use crate::git::scripted::{ok, ScriptedGit};
    use crate::git::{GitError, RealGit};
    use crate::paths::display;

    const TREE: &str = "/wt";
    /// 지금 가지 `main` 의 upstream 풀기: 가지 ref, 그 가지의 upstream ref, 그 ref 확인.
    const FOR_EACH_MAIN: [&str; 3] = ["for-each-ref", REFNAME_UPSTREAM_FORMAT, "refs/heads/main"];
    const MAIN_UPSTREAM_LINE: &str = "refs/heads/main refs/remotes/origin/main\n";
    const RP_UPSTREAM: [&str; 4] = ["rev-parse", "--verify", "--quiet", "refs/remotes/origin/main"];
    const RP_ORIGIN: [&str; 4] = ["rev-parse", "--verify", "--quiet", "origin/main"];
    const RP_HEAD: [&str; 4] = ["rev-parse", "--verify", "--quiet", "HEAD"];
    const DIFF_UPSTREAM: [&str; 3] = ["diff", "--name-only", "@{upstream}..HEAD"];

    fn tree() -> &'static Path {
        Path::new(TREE)
    }

    fn lines(paths: &[&str]) -> String {
        paths.iter().map(|path| format!("{path}\n")).collect()
    }

    /// HEAD 가 `main` 이고 그 upstream 이 `refs/remotes/origin/main` 이라고 답하는 가짜 git(그 ref 확인의 답은 부르는 쪽이 더한다).
    fn on_main_with_upstream() -> ScriptedGit {
        ScriptedGit::new()
            .answer(&HEAD_SYMREF, || ok(0, "refs/heads/main\n", ""))
            .answer(&FOR_EACH_MAIN, || ok(0, MAIN_UPSTREAM_LINE, ""))
    }

    /// Python `_git_stub` — 작업 트리(diff HEAD·ls-files), 기준 확인, 커밋된 미push diff.
    struct Stub {
        baseline: bool,
        committed: Vec<&'static str>,
        committed_rc: i32,
        uncommitted: Vec<&'static str>,
        uncommitted_rc: i32,
        untracked: Vec<&'static str>,
        untracked_rc: i32,
        head_rc: i32,
    }

    impl Default for Stub {
        fn default() -> Stub {
            Stub {
                baseline: true,
                committed: Vec::new(),
                committed_rc: 0,
                uncommitted: Vec::new(),
                uncommitted_rc: 0,
                untracked: Vec::new(),
                untracked_rc: 0,
                head_rc: 0,
            }
        }
    }

    impl Stub {
        fn git(self) -> ScriptedGit {
            let baseline_rc = if self.baseline { 0 } else { 1 };
            let committed = lines(&self.committed);
            let uncommitted = lines(&self.uncommitted);
            let untracked = lines(&self.untracked);
            let (committed_rc, uncommitted_rc, untracked_rc, head_rc) = (self.committed_rc, self.uncommitted_rc, self.untracked_rc, self.head_rc);
            on_main_with_upstream()
                .answer(&TRACKED_DIFF, move || ok(uncommitted_rc, &uncommitted, "fatal: x\n"))
                .answer(&UNTRACKED_FILES, move || ok(untracked_rc, &untracked, ""))
                .answer(&RP_HEAD, move || ok(head_rc, "", ""))
                .answer(&RP_UPSTREAM, move || ok(baseline_rc, "abc123\n", ""))
                .answer(&RP_ORIGIN, move || ok(baseline_rc, "abc123\n", ""))
                .answer(&DIFF_UPSTREAM, move || ok(committed_rc, &committed, ""))
        }
    }

    fn judged(stub: Stub) -> ShippingJudgement {
        shipping_paths(&stub.git(), tree()).unwrap()
    }

    fn judgement(hits: &[&str], baseline_unresolved: bool) -> ShippingJudgement {
        ShippingJudgement { hits: hits.iter().map(|hit| hit.to_string()).collect(), baseline_unresolved }
    }

    fn type_name<T: std::fmt::Debug>(result: Result<T, EngineError>) -> String {
        result.unwrap_err().kind
    }

    // ── 출하 변경 (test_pm_handoff_shipping) ──

    #[test]
    fn shipping_paths_fires_on_engine_change() {
        let got = judged(Stub { committed: vec![".project_manager/tools/board.py", "tests/test_x.py"], ..Stub::default() });
        assert_eq!(got, judgement(&[".project_manager/tools/board.py"], false));
    }

    #[test]
    fn shipping_paths_skips_non_shipping() {
        let committed = vec![
            "tests/test_pm_handoff.py",
            ".project_manager/wiki/raw/spikes/some-spike.md",
            ".project_manager/wiki/decisions/ADR-0099.md",
            ".project_manager/wiki/status.md",
            ".project_manager/wiki/log/current.md",
            ".project_manager/wiki/board.md",
            ".project_manager/wiki/tickets/open/T-9999-some.md",
        ];
        assert_eq!(judged(Stub { committed, ..Stub::default() }), judgement(&[], false));
    }

    #[test]
    fn shipping_paths_empty_diff_skips() {
        assert_eq!(judged(Stub::default()), judgement(&[], false));
    }

    #[test]
    fn shipping_paths_unknown_when_baseline_unresolved() {
        assert_eq!(judged(Stub { baseline: false, ..Stub::default() }), judgement(&[], true));
    }

    #[test]
    fn shipping_paths_unknown_when_diff_fails() {
        // 기준이 있는데 커밋된 미push diff 가 실패하면 엔진 오류(Python 은 분류 불명).
        let git = Stub { committed_rc: 128, ..Stub::default() }.git();
        assert_eq!(type_name(shipping_paths(&git, tree())), "CalledProcessError");
    }

    #[test]
    fn shipping_paths_failsoft_on_exception() {
        // git 띄우기 실패는 엔진 오류로 올라간다.
        let git = ScriptedGit::new().answer(&TRACKED_DIFF, || Err(GitError::Missing));
        assert_eq!(type_name(shipping_paths(&git, tree())), "FileNotFoundError");
    }

    #[test]
    fn shipping_paths_fires_on_uncommitted_tracked() {
        let got = judged(Stub { uncommitted: vec![".project_manager/tools/pm_handoff.py", "tests/x.py"], ..Stub::default() });
        assert_eq!(got, judgement(&[".project_manager/tools/pm_handoff.py"], false));
    }

    #[test]
    fn shipping_paths_fires_on_untracked_new_file() {
        let got = judged(Stub { untracked: vec!["templates/codex/AGENTS.md"], ..Stub::default() });
        assert_eq!(got, judgement(&["templates/codex/AGENTS.md"], false));
    }

    #[test]
    fn shipping_paths_fires_on_uncommitted_even_when_baseline_unresolved() {
        let got = judged(Stub { baseline: false, uncommitted: vec!["CLAUDE.md"], ..Stub::default() });
        assert_eq!(got, judgement(&["CLAUDE.md"], false));
    }

    #[test]
    fn shipping_paths_unions_committed_uncommitted_untracked() {
        let got = judged(Stub {
            committed: vec![".project_manager/tools/board.py", "CLAUDE.md"],
            uncommitted: vec!["CLAUDE.md", "engine.manifest"],
            untracked: vec!["pm-import.sh", "notes.txt"],
            ..Stub::default()
        });
        assert_eq!(got, judgement(&[".project_manager/tools/board.py", "CLAUDE.md", "engine.manifest", "pm-import.sh"], false));
    }

    #[test]
    fn shipping_paths_skips_when_only_uncommitted_non_shipping() {
        let got = judged(Stub { uncommitted: vec!["tests/x.py"], untracked: vec!["notes.md"], ..Stub::default() });
        assert_eq!(got, judgement(&[], false));
    }

    #[test]
    fn shipping_paths_unknown_when_uncommitted_diff_fails() {
        // 커밋이 있는데 tracked diff 가 실패하면 엔진 오류(Python 은 분류 불명).
        let git = Stub { uncommitted_rc: 128, head_rc: 0, ..Stub::default() }.git();
        assert_eq!(type_name(shipping_paths(&git, tree())), "CalledProcessError");
    }

    #[test]
    fn shipping_paths_unknown_when_ls_files_fails() {
        let git = Stub { untracked_rc: 128, ..Stub::default() }.git();
        assert_eq!(type_name(shipping_paths(&git, tree())), "CalledProcessError");
    }

    // ── 미push 수 (test_pm_handoff) ──

    #[test]
    fn ahead_count_falls_through_to_second_baseline_on_exception() {
        // `@{upstream}` 의 추적 ref 없음(1) 뒤 `origin/main`. rev-list 는 고른 기준으로 한 번.
        let git = on_main_with_upstream()
            .answer(&RP_UPSTREAM, || ok(1, "", ""))
            .answer(&RP_ORIGIN, || ok(0, "abc\n", ""))
            .answer(&["rev-list", "--count", "origin/main..HEAD"], || ok(0, "3\n", ""));
        assert_eq!(ahead_commit_count(&git, tree()).unwrap(), Some((3, "origin/main")));
        assert_eq!(git.count(&["rev-list", "--count", "@{upstream}..HEAD"]), 0);
    }

    #[test]
    fn handoff_ahead_count_unresolved_is_failsoft() {
        // 둘 다 없음(1)은 미해소(None). 숫자 아닌 출력과 rev-list 실패는 엔진 오류.
        let none = on_main_with_upstream().answer(&RP_UPSTREAM, || ok(1, "", "")).answer(&RP_ORIGIN, || ok(1, "", ""));
        assert_eq!(ahead_commit_count(&none, tree()).unwrap(), None);
        for (code, stdout) in [(0, "abc\n"), (0, ""), (128, "")] {
            let git = on_main_with_upstream()
                .answer(&RP_UPSTREAM, || ok(0, "x\n", ""))
                .answer(&["rev-list", "--count", "@{upstream}..HEAD"], move || ok(code, stdout, "fatal: x\n"));
            let kind = type_name(ahead_commit_count(&git, tree()));
            assert_eq!(kind, if code == 0 { "ValueError" } else { "CalledProcessError" }, "{code} {stdout:?}");
        }
    }

    #[test]
    fn baseline_probe_other_codes_are_engine_errors() {
        // I3: 기준 확인의 128(저장소 문제)은 기준 없음이 아니라 엔진 오류다. 첫 후보가 0 이면 둘째를 묻지 않는다.
        let broken = on_main_with_upstream().answer(&RP_UPSTREAM, || ok(128, "", "fatal: not a git repository\n"));
        let error = pending_baseline(&broken, tree()).unwrap_err();
        assert_eq!(error.kind, "CalledProcessError");
        assert_eq!(error.causes, ["fatal: not a git repository"]);
        let first = on_main_with_upstream().answer(&RP_UPSTREAM, || ok(0, "x\n", ""));
        assert_eq!(pending_baseline(&first, tree()).unwrap(), Some("@{upstream}"));
        assert_eq!(first.count(&RP_ORIGIN), 0);
        let second = on_main_with_upstream().answer(&RP_UPSTREAM, || ok(1, "", "")).answer(&RP_ORIGIN, || ok(129, "", ""));
        assert_eq!(pending_baseline(&second, tree()).unwrap_err().kind, "CalledProcessError");
    }

    /// `@{upstream}` 후보는 git 의 종료 코드(2.25 는 128, 2.43 은 1)가 아니라 가지 ref → upstream ref → ref 확인으로 푼다. 풀리지 않는
    /// 상태(분리 HEAD, upstream 없는 가지, 추적 ref 사라짐, 커밋 없는 가지)는 다음 후보로 가고, 가지 조회의 0·1 밖과 목록 조회의 0 아닌
    /// 종료는 엔진 오류다.
    #[test]
    fn upstream_candidate_resolves_branch_then_upstream_ref() {
        let falls_to_origin = |git: ScriptedGit| {
            let git = git.answer(&RP_ORIGIN, || ok(0, "abc\n", ""));
            assert_eq!(pending_baseline(&git, tree()).unwrap(), Some("origin/main"));
            git
        };
        // 분리 HEAD: 목록을 묻지 않는다.
        let detached = falls_to_origin(ScriptedGit::new().answer(&HEAD_SYMREF, || ok(1, "", "")));
        assert_eq!(detached.count(&FOR_EACH_MAIN), 0);
        // upstream 없는 가지(빈 upstream 칸): ref 를 확인하지 않는다.
        let no_upstream = falls_to_origin(
            ScriptedGit::new().answer(&HEAD_SYMREF, || ok(0, "refs/heads/main\n", "")).answer(&FOR_EACH_MAIN, || ok(0, "refs/heads/main \n", "")),
        );
        assert_eq!(no_upstream.calls.borrow().iter().filter(|(_, args, _, _)| args[0] == "rev-parse").count(), 1);
        // 추적 ref 사라짐(ref 확인 1).
        falls_to_origin(on_main_with_upstream().answer(&RP_UPSTREAM, || ok(1, "", "")));
        // 커밋 없는 가지 `main`: 목록에 `main` 줄이 없고 그 아래 가지 `main/x` 만 upstream 을 가진다.
        let unborn = falls_to_origin(
            ScriptedGit::new()
                .answer(&HEAD_SYMREF, || ok(0, "refs/heads/main\n", ""))
                .answer(&FOR_EACH_MAIN, || ok(0, "refs/heads/main/x refs/remotes/origin/x\n", "")),
        );
        assert_eq!(unborn.count(&["rev-parse", "--verify", "--quiet", "refs/remotes/origin/x"]), 0);
        // 가지 조회 128, 목록 조회 0 아님은 엔진 오류.
        let symref_broken = ScriptedGit::new().answer(&HEAD_SYMREF, || ok(128, "", "fatal: bad config line 1\n"));
        let error = pending_baseline(&symref_broken, tree()).unwrap_err();
        assert_eq!((error.kind.as_str(), error.causes.as_slice()), ("CalledProcessError", ["fatal: bad config line 1".to_string()].as_slice()));
        let listing_broken =
            ScriptedGit::new().answer(&HEAD_SYMREF, || ok(0, "refs/heads/main\n", "")).answer(&FOR_EACH_MAIN, || ok(129, "", "fatal: x\n"));
        assert_eq!(pending_baseline(&listing_broken, tree()).unwrap_err().kind, "CalledProcessError");
    }

    // ── 커밋 안 한 변경 (test_pm_handoff_dirty_check 의 git 몫) ──

    #[test]
    fn dirty_paths_in_tree_unions_tracked_and_untracked() {
        let git = Stub { uncommitted: vec!["a.py"], untracked: vec!["new.txt", "a.py"], ..Stub::default() }.git();
        assert_eq!(tree_dirty_paths(&git, tree()).unwrap(), ["a.py", "new.txt", "a.py"]);
    }

    #[test]
    fn unborn_head_tree_is_judged_by_untracked() {
        let git = Stub { uncommitted_rc: 128, head_rc: 1, untracked: vec!["new.txt"], ..Stub::default() }
            .git()
            .answer(&STAGED_DIFF, || ok(0, "", ""));
        assert_eq!(tree_dirty_paths(&git, tree()).unwrap(), ["new.txt"]);
    }

    #[test]
    fn unborn_head_all_staged_is_dirty() {
        let git = Stub { uncommitted_rc: 128, head_rc: 1, ..Stub::default() }.git().answer(&STAGED_DIFF, || ok(0, "a.txt\nb.txt\n", ""));
        assert_eq!(tree_dirty_paths(&git, tree()).unwrap(), ["a.txt", "b.txt"]);
    }

    #[test]
    fn unborn_head_unions_staged_and_untracked() {
        let git = Stub { uncommitted_rc: 128, head_rc: 1, untracked: vec!["b.txt", "c.txt"], ..Stub::default() }
            .git()
            .answer(&STAGED_DIFF, || ok(0, "a.txt\nb.txt\n", ""));
        assert_eq!(tree_dirty_paths(&git, tree()).unwrap(), ["a.txt", "b.txt", "c.txt"]);
    }

    #[test]
    fn unborn_head_staged_query_failure_is_unjudgeable() {
        // 커밋 없는 트리의 `diff --cached` 실패는 엔진 오류(Python 은 판정 불가 경고).
        let git = Stub { uncommitted_rc: 128, head_rc: 1, ..Stub::default() }.git().answer(&STAGED_DIFF, || ok(129, "", ""));
        assert_eq!(type_name(tree_dirty_paths(&git, tree())), "CalledProcessError");
    }

    #[test]
    fn dirty_paths_in_tree_failsoft_on_exception() {
        let git = ScriptedGit::new().answer(&TRACKED_DIFF, || Err(GitError::Missing));
        assert_eq!(type_name(tree_dirty_paths(&git, tree())), "FileNotFoundError");
    }

    #[test]
    fn dirty_paths_in_tree_none_when_commits_exist_but_diff_fails() {
        // 커밋이 있는데 tracked diff 가 실패하면 diff 의 엔진 오류(원인 줄은 diff 의 표준 오류).
        let git = Stub { uncommitted_rc: 128, head_rc: 0, ..Stub::default() }.git();
        let error = tree_dirty_paths(&git, tree()).unwrap_err();
        assert!(error.detail.contains("'diff', '--name-only', '--ignore-submodules=none', 'HEAD'"), "{}", error.detail);
        assert_eq!(error.causes, ["fatal: x"]);
    }

    #[test]
    fn submodule_discovery_reuses_shared_parser_requests_recursive_and_skips_uninit() {
        let stdout = " 1111111111111111111111111111111111111111 vendor/a (heads/main)\n-2222222222222222222222222222222222222222 vendor/b\n\
+3333333333333333333333333333333333333333 libs/한 글 (v1)\n 1111111111111111111111111111111111111111 vendor/a (heads/main)\n\
\x204444444444444444444444444444444444444444 vendor/empty\n";
        // 꺼내진 것(` `·`+`)으로 두는 항목은 작업 트리에 `.git` 표지가 있다. `vendor/empty` 는 옛 git(2.25.1)이 빈 활성 submodule
        // 폴더를 ` ` 로 적는 꼴이다: 폴더만 있고 `.git` 표지가 없으니 초기화 안 된 것으로 빠진다.
        let dir = crate::tempdir::TempDir::new();
        for sub in ["vendor/a", "libs/한 글"] {
            std::fs::create_dir_all(dir.path().join(sub)).unwrap();
            std::fs::write(dir.path().join(sub).join(".git"), "gitdir: x\n").unwrap();
        }
        std::fs::create_dir_all(dir.path().join("vendor").join("empty")).unwrap();
        let git = ScriptedGit::new().answer(&SUBMODULE_STATUS, move || ok(0, stdout, ""));
        assert_eq!(tree_submodule_paths(&git, dir.path()).unwrap(), ["vendor/a", "libs/한 글"]);
        let empty = ScriptedGit::new().answer(&SUBMODULE_STATUS, || ok(0, "", ""));
        assert!(tree_submodule_paths(&empty, tree()).unwrap().is_empty());
        let garbage = ScriptedGit::new().answer(&SUBMODULE_STATUS, || ok(0, "\nnonsense\n", ""));
        let error = tree_submodule_paths(&garbage, tree()).unwrap_err();
        assert_eq!((error.kind.as_str(), error.causes.as_slice()), ("ValueError", ["nonsense".to_string()].as_slice()));
        let failing = ScriptedGit::new().answer(&SUBMODULE_STATUS, || ok(128, "", ""));
        assert_eq!(type_name(tree_submodule_paths(&failing, tree())), "CalledProcessError");
    }

    // ── 실제 git ──

    fn real(repo: &Repo) -> RealGit<'_> {
        RealGit::new(&repo.env).unwrap()
    }

    #[test]
    fn real_git_clean_tree_reports_empty() {
        let repo = Repo::committed();
        assert!(tree_dirty_paths(&real(&repo), &repo.path).unwrap().is_empty());
        assert!(tree_submodule_paths(&real(&repo), &repo.path).unwrap().is_empty());
        assert!(status_short_lines(&real(&repo), &repo.path).unwrap().is_empty());
    }

    #[test]
    fn real_git_dirty_paths_respect_exclude_standard() {
        let repo = Repo::committed();
        repo.write(".gitignore", "ignored.log\n");
        repo.write("ignored.log", "x\n");
        repo.write("a.txt", "changed\n");
        repo.write("새 파일.txt", "n\n");
        let mut paths = tree_dirty_paths(&real(&repo), &repo.path).unwrap();
        paths.sort();
        assert_eq!(paths, ["\"\\354\\203\\210 \\355\\214\\214\\354\\235\\274.txt\"", ".gitignore", "a.txt"]);
        assert_eq!(status_short_lines(&real(&repo), &repo.path).unwrap().len(), 3);
    }

    #[test]
    fn real_git_unborn_head_reports_untracked() {
        let repo = Repo::unborn();
        repo.write("new.txt", "n\n");
        assert_eq!(tree_dirty_paths(&real(&repo), &repo.path).unwrap(), ["new.txt"]);
        assert_eq!(pending_baseline(&real(&repo), &repo.path).unwrap(), None);
    }

    #[test]
    fn real_git_unborn_all_staged_is_dirty() {
        let repo = Repo::unborn();
        repo.write("a.txt", "a\n");
        repo.git(&["add", "-A"]);
        assert_eq!(tree_dirty_paths(&real(&repo), &repo.path).unwrap(), ["a.txt"]);
        // 커밋 없는 트리의 출하 판정은 staged ∪ untracked 로 한다(D8, Python 은 분류 불명).
        repo.write("CLAUDE.md", "c\n");
        assert_eq!(shipping_paths(&real(&repo), &repo.path).unwrap(), judgement(&["CLAUDE.md"], false));
    }

    #[test]
    fn real_git_non_repo_is_unjudgeable() {
        let repo = Repo::committed();
        let plain = repo.dir.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(type_name(tree_dirty_paths(&real(&repo), &plain)), "CalledProcessError");
        assert_eq!(type_name(tree_submodule_paths(&real(&repo), &plain)), "CalledProcessError");
        assert_eq!(type_name(pending_baseline(&real(&repo), &plain)), "CalledProcessError");
    }

    /// submodule 하나(`vendor/sub`)와 그 안의 submodule 하나(`inner/deep`)를 가진 저장소.
    fn nested_submodules() -> Repo {
        let repo = Repo::committed();
        let base = repo.dir.path();
        let make = |name: &str| {
            let path = base.join(name);
            std::fs::create_dir_all(&path).unwrap();
            crate::board_git::testhome::sh(&repo.env, &path, &["init", "-q"]);
            crate::board_git::testhome::sh(&repo.env, &path, &["symbolic-ref", "HEAD", "refs/heads/main"]);
            std::fs::write(path.join("f.txt"), "f\n").unwrap();
            crate::board_git::testhome::sh(&repo.env, &path, &["add", "-A"]);
            crate::board_git::testhome::sh(&repo.env, &path, &["commit", "-q", "-m", "init"]);
            path
        };
        let deep = make("deep-src");
        let sub = make("sub-src");
        let file_protocol = ["-c", "protocol.file.allow=always"];
        let in_sub = |args: &[&str]| crate::board_git::testhome::sh(&repo.env, &sub, &[&file_protocol[..], args].concat());
        in_sub(&["submodule", "add", "-q", &display(&deep), "inner/deep"]);
        in_sub(&["commit", "-q", "-m", "deep"]);
        repo.git(&[&file_protocol[..], &["submodule", "add", "-q", &display(&sub), "vendor/sub"]].concat());
        repo.git(&["commit", "-q", "-m", "sub"]);
        repo.git(&[&file_protocol[..], &["submodule", "update", "-q", "--init", "--recursive"]].concat());
        repo
    }

    /// 실제 git 의 미push 기준: upstream 있음, 추적 ref 사라짐, upstream 없는 가지, 분리 HEAD, upstream 설정만 있는 커밋 없는 가지.
    /// 어느 git 판에서도 같은 답이다(git 2.25 는 뒤 넷에서 `rev-parse --verify --quiet @{upstream}` 이 128 로 끝난다).
    #[test]
    fn real_git_pending_baseline_across_upstream_states() {
        let repo = Repo::committed();
        let bare = repo.dir.path().join("origin.git");
        repo.git(&["clone", "-q", "--bare", &display(&repo.path), &display(&bare)]);
        repo.git(&["remote", "add", "origin", &display(&bare)]);
        repo.git(&["fetch", "-q", "origin"]);
        repo.git(&["branch", "-q", "--set-upstream-to=origin/main", "main"]);
        assert_eq!(pending_baseline(&real(&repo), &repo.path).unwrap(), Some("@{upstream}"));
        repo.write("b.txt", "b\n");
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-q", "-m", "b"]);
        assert_eq!(ahead_commit_count(&real(&repo), &repo.path).unwrap(), Some((1, "@{upstream}")));
        // 추적 ref 사라짐: 두 후보 모두 없다.
        repo.git(&["update-ref", "-d", "refs/remotes/origin/main"]);
        assert_eq!(pending_baseline(&real(&repo), &repo.path).unwrap(), None);
        // upstream 없는 가지: origin/main 후보.
        repo.git(&["fetch", "-q", "origin"]);
        repo.git(&["branch", "-q", "--unset-upstream", "main"]);
        assert_eq!(pending_baseline(&real(&repo), &repo.path).unwrap(), Some("origin/main"));
        // 분리 HEAD: origin/main 후보.
        repo.git(&["branch", "-q", "--set-upstream-to=origin/main", "main"]);
        repo.git(&["checkout", "-q", "--detach"]);
        assert_eq!(pending_baseline(&real(&repo), &repo.path).unwrap(), Some("origin/main"));
        // 커밋 없는 가지에 upstream 설정만 있음: `@{upstream}` 후보 없이 origin/main 후보.
        repo.git(&["checkout", "-q", "--orphan", "fresh"]);
        repo.git(&["config", "branch.fresh.remote", "origin"]);
        repo.git(&["config", "branch.fresh.merge", "refs/heads/main"]);
        assert_eq!(pending_baseline(&real(&repo), &repo.path).unwrap(), Some("origin/main"));
    }

    #[test]
    fn real_git_recursive_submodule_paths_are_superproject_relative() {
        let repo = nested_submodules();
        assert_eq!(tree_submodule_paths(&real(&repo), &repo.path).unwrap(), ["vendor/sub", "vendor/sub/inner/deep"]);
    }

    #[test]
    fn real_git_ignore_all_is_overridden_for_gitlink_drift() {
        // `.gitmodules` 의 `ignore = all` 이어도 gitlink 차이와 submodule 안 변경을 본다.
        let repo = nested_submodules();
        repo.git(&["config", "-f", ".gitmodules", "submodule.vendor/sub.ignore", "all"]);
        repo.git(&["commit", "-q", "-am", "ignore all"]);
        assert!(tree_dirty_paths(&real(&repo), &repo.path).unwrap().is_empty());
        let sub = repo.path.join("vendor/sub");
        std::fs::write(sub.join("f.txt"), "changed\n").unwrap();
        crate::board_git::testhome::sh(&repo.env, &sub, &["commit", "-q", "-am", "drift"]);
        assert_eq!(tree_dirty_paths(&real(&repo), &repo.path).unwrap(), ["vendor/sub"]);
    }

    #[test]
    fn pm_handoff_dirty_check_sees_no_draft_residue() {
        // board 저장소의 draft 자리(`.gitignore` 로 뺀 폴더)의 파일은 남은 변경이 아니다.
        let repo = Repo::committed();
        repo.write(".gitignore", "tickets/drafts/\n");
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-q", "-m", "ignore drafts"]);
        repo.write("tickets/drafts/T-0001-draft.md", "---\nid: T-0001\n---\n");
        assert!(tree_dirty_paths(&real(&repo), &repo.path).unwrap().is_empty());
    }

    #[test]
    fn stderr_crlf_warning_is_not_a_dirty_path() {
        // D9: `core.autocrlf=true` 와 stat 만 바뀐 파일 — git 이 표준 오류에 CRLF 경고를 내도 변경 0건이다.
        let repo = Repo::committed();
        repo.git(&["config", "core.autocrlf", "true"]);
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        std::fs::File::options().write(true).open(repo.path.join("a.txt")).unwrap().set_modified(later).unwrap();
        let raw = real(&repo).run(&repo.path, &TRACKED_DIFF, &[], None).unwrap();
        assert!(raw.stderr.contains("CRLF"), "경고가 나는 상태를 만든다: {raw:?}");
        assert!(tree_dirty_paths(&real(&repo), &repo.path).unwrap().is_empty());
    }
}
