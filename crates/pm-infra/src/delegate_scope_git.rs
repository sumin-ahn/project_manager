//! 위임 범위 감시의 git 상태와 티켓 입력 (Python `infra/delegate_scope_git.py`).
//!
//! 작업 폴더 뿌리 풀이, 전후 상태 잡기(`status` v1·v2, 바뀐 파일의 내용 해시, HEAD), 커밋 경로, 티켓 touches 읽기, 허용 집합을 만든다.
//! 판정 입력을 만들지 못한 실패는 모두 `DelegateScopeError`(엔진 오류)다. Python 판과 다르게 가는 곳: `status --porcelain=v2`·HEAD
//! 조회·`diff-tree` 의 실패를 빈 값으로 낮추지 않는다(D6), 해시 실패 파일을 버리지 않고 사라진 파일만 건너뛴다(D7), touches 목록 안의
//! 글 아닌 값은 버리지 않고 오류다(D15). HEAD 는 기억하지 않는 조회로 읽는다(하네스가 커밋하면 HEAD 가 바뀐다).

use crate::fs::FsError;
use crate::git::{GitError, GitOutput, GitRunner};
use crate::out::Out;
use crate::paths::{display, resolve_lenient};
use crate::repo_coordinates::{canonicalize_path_notation, normalize_repo_path_in, RepoCoordError};
use crate::ticket_store::{find_ticket, load_ticket, FindTicketError};
use pm_core::delegate_run_rules::WRITE_ROLES;
use pm_core::delegate_scope_rules::{
    covered, head_moved, parse_porcelain_v2_modes, parse_porcelain_z, DelegateScopeError, WorktreeState, HASH_BATCH_SIZE,
    HASH_MAX_FILE_BYTES,
};
use pm_core::exit::EngineError;
use pm_core::finish_rules::clean_touches;
use pm_core::home::Home;
use pm_pycompat::pyfmt::{py_repr_str, py_str, py_strip};
use pm_pycompat::pyyaml::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// `rev-parse -q --verify HEAD` 의 "커밋 없음" 종료 코드.
const HEAD_ABSENT_RC: i32 = 1;
const RECORD_SEPARATOR: char = '\0';

fn scope_error(message: impl Into<String>) -> EngineError {
    DelegateScopeError::new(message).into()
}

/// git 을 부르지 못한 실패(띄우기·시간 초과·파이프) — Python 은 잡아서 `DelegateScopeError` 로 감싼 자리와 그대로 올린 자리가 섞였다.
/// 판정 입력을 못 만든 것은 같으므로 모두 그 이름의 엔진 오류로 올린다.
fn run_error(what: &str, error: GitError) -> EngineError {
    scope_error(format!("{what} 실행 실패: {error}"))
}

fn run_git(git: &dyn GitRunner, cwd: &Path, args: &[&str], what: &str) -> Result<GitOutput, EngineError> {
    git.run(cwd, args, &[], None).map_err(|error| run_error(what, error))
}

/// `resolve_workspace_root(cwd)` — `--cwd` 가 저장소 아래 폴더여도 판정 기준을 git 최상위로 맞춘다.
pub fn resolve_workspace_root(git: &dyn GitRunner, cwd: &Path) -> Result<PathBuf, EngineError> {
    let cwd = resolve_lenient(cwd)?;
    let output = run_git(git, &cwd, &["rev-parse", "--show-toplevel"], "git toplevel 해소")?;
    let root = py_strip(&output.stdout);
    if output.code != 0 || root.is_empty() {
        return Err(scope_error(format!("git toplevel 해소 실패(rc={}): {}", output.code, display(&cwd))));
    }
    resolve_lenient(Path::new(root))
}

/// `_capture_modes` — porcelain v2 지문. 실패는 오류다(D6).
fn capture_modes(git: &dyn GitRunner, cwd: &Path) -> Result<Vec<(String, String)>, EngineError> {
    let output = run_git(git, cwd, &["status", "--porcelain=v2", "-z", "--untracked-files=all"], "git status --porcelain=v2")?;
    if output.code != 0 {
        return Err(scope_error(format!("git status --porcelain=v2 실패(rc={}): {}", output.code, display(cwd))));
    }
    Ok(parse_porcelain_v2_modes(&output.stdout))
}

/// `_capture_head` — HEAD sha. 커밋 없는 저장소(종료 1)는 빈 글이고 그 밖의 실패는 오류다(D6). 기억한 답을 쓰지 않는다.
fn capture_head(git: &dyn GitRunner, cwd: &Path) -> Result<String, EngineError> {
    let args = ["rev-parse", "-q", "--verify", "HEAD"];
    let output = git.run_fresh(cwd, &args, &[], None).map_err(|error| run_error("git rev-parse HEAD", error))?;
    match output.code {
        0 => Ok(py_strip(&output.stdout).to_string()),
        HEAD_ABSENT_RC => Ok(String::new()),
        code => Err(scope_error(format!("git rev-parse HEAD 실패(rc={code}): {}", display(cwd)))),
    }
}

/// 상태 확인의 "없음"(사라진 파일·중간이 폴더 아님)인가.
fn is_gone(error: &std::io::Error) -> bool {
    crate::fs::is_absent(error)
}

/// `_hashable` — 있는 파일이고 상한 이하인가. 사라진 파일은 거짓, 그 밖의 상태 확인 실패는 오류다(D7).
fn hashable(target: &Path) -> Result<bool, EngineError> {
    match std::fs::metadata(target) {
        Ok(meta) => Ok(meta.is_file() && meta.len() <= HASH_MAX_FILE_BYTES),
        Err(error) if is_gone(&error) => Ok(false),
        Err(error) => Err(FsError::io(error, target).into()),
    }
}

/// `_hash_object` — `git hash-object -- <경로들>` 한 번. 실패나 줄 수 불일치는 None.
fn hash_object(git: &dyn GitRunner, cwd: &Path, batch: &[&str]) -> Result<Option<Vec<(String, String)>>, EngineError> {
    if batch.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let mut args = vec!["hash-object", "--"];
    args.extend_from_slice(batch);
    let output = run_git(git, cwd, &args, "git hash-object")?;
    let lines: Vec<&str> = output.stdout.lines().map(py_strip).filter(|line| !line.is_empty()).collect();
    if output.code != 0 || lines.len() != batch.len() {
        return Ok(None);
    }
    Ok(Some(batch.iter().zip(lines).map(|(path, digest)| (path.to_string(), digest.to_string())).collect()))
}

/// `_hash_dirty_paths` — 바뀐 경로의 blob 해시. 묶음이 실패하면 파일마다 다시 재고, 그사이 사라진 파일만 건너뛴다(D7).
fn hash_dirty_paths(git: &dyn GitRunner, cwd: &Path, paths: &[String]) -> Result<Vec<(String, String)>, EngineError> {
    let mut targets: Vec<&str> = Vec::new();
    for path in paths {
        if hashable(&cwd.join(path))? {
            targets.push(path);
        }
    }
    let mut digests = Vec::new();
    for batch in targets.chunks(HASH_BATCH_SIZE) {
        if let Some(hashed) = hash_object(git, cwd, batch)? {
            digests.extend(hashed);
            continue;
        }
        for single in batch {
            match hash_object(git, cwd, &[single])? {
                Some(one) => digests.extend(one),
                None if !hashable(&cwd.join(single))? => {}
                None => return Err(scope_error(format!("git hash-object 실패: {}", display(&cwd.join(single))))),
            }
        }
    }
    Ok(digests)
}

/// `capture_worktree_state(workspace)` — 미추적 파일까지 펼친 상태, 바뀐 경로의 내용 해시, mode 지문, HEAD.
pub fn capture_worktree_state(git: &dyn GitRunner, workspace: &Path) -> Result<WorktreeState, EngineError> {
    let cwd = resolve_lenient(workspace)?;
    let output = run_git(git, &cwd, &["status", "--porcelain=v1", "-z", "--untracked-files=all"], "git status")?;
    if output.code != 0 {
        return Err(scope_error(format!("git status 실패(rc={}): {}", output.code, display(&cwd))));
    }
    let entries = parse_porcelain_z(&output.stdout);
    let paths: Vec<String> = entries.iter().map(|entry| entry.path.clone()).collect();
    let digests = hash_dirty_paths(git, &cwd, &paths)?;
    let modes = capture_modes(git, &cwd)?;
    let head = capture_head(git, &cwd)?;
    Ok(WorktreeState { entries, digests, modes, head })
}

/// `committed_paths(before, after, workspace)` — 위임 중 HEAD 가 움직였으면 그 커밋 범위에서 바뀐 경로(정렬, 겹침 없음). `diff-tree`
/// 실패는 오류다(D6).
pub fn committed_paths(git: &dyn GitRunner, before: &WorktreeState, after: &WorktreeState, workspace: &Path)
    -> Result<Vec<String>, EngineError> {
    if !head_moved(before, after) || after.head.is_empty() {
        return Ok(Vec::new());
    }
    let mut args = vec!["diff-tree", "-r", "--no-commit-id", "--name-only", "-z"];
    if before.head.is_empty() {
        args.extend(["--root", after.head.as_str()]);
    } else {
        args.extend([before.head.as_str(), after.head.as_str()]);
    }
    let output = run_git(git, workspace, &args, "git diff-tree")?;
    if output.code != 0 {
        return Err(scope_error(format!("git diff-tree 실패(rc={}): {}", output.code, display(workspace))));
    }
    let tokens: BTreeSet<&str> = output.stdout.split(RECORD_SEPARATOR).filter(|token| !token.is_empty()).collect();
    Ok(tokens.into_iter().map(str::to_string).collect())
}

/// `ticket_touches(home, ticket)` — board 티켓 머리말의 `touches`. id 꼴 거부(glob 메타·경로 구분자), 조회·읽기 실패, 머리말 id
/// 불일치, 글·목록 밖의 꼴, 목록 안의 글 아닌 값(D15)은 `DelegateScopeError` 다.
pub fn ticket_touches(home: &Home, ticket: &str, out: &Out) -> Result<Vec<String>, EngineError> {
    if py_strip(ticket).is_empty() || pm_core::delegate_scope_rules::ticket_id_is_unsafe(ticket) {
        return Err(scope_error(format!("ticket id 형식 거부(glob 메타/경로 구분자 포함): {}", py_repr_str(ticket))));
    }
    let ticket = py_strip(ticket);
    let read_failure = |detail: String| scope_error(format!("ticket touches 읽기 실패({ticket}): {detail}"));
    let path = match find_ticket(home, ticket, out) {
        Ok((_, path)) => path,
        Err(FindTicketError::NotFound(text) | FindTicketError::Duplicate(text)) => return Err(read_failure(text)),
        Err(FindTicketError::Engine(error)) => return Err(error),
    };
    let (frontmatter, _body) = load_ticket(&path).map_err(|error| read_failure(error.to_string()))?;
    if !matches!(frontmatter, Value::Map(_)) {
        return Err(read_failure(format!("머리말이 매핑이 아닙니다 ({})", frontmatter.type_name())));
    }
    let found = frontmatter.get("id").filter(|value| value.truthy()).map(py_str).unwrap_or_default();
    let found = py_strip(&found);
    if found != ticket {
        return Err(scope_error(format!(
            "ticket id 불일치: 요청={} 조회={} ({})",
            py_repr_str(ticket),
            py_repr_str(found),
            display(&path)
        )));
    }
    match frontmatter.get("touches") {
        raw @ (None | Some(Value::Null | Value::Str(_) | Value::Seq(_))) => {
            clean_touches(raw).map_err(|error| scope_error(format!("ticket touches 형식 오류({ticket}): {error}")))
        }
        Some(_) => Err(scope_error(format!("ticket touches 형식이 문자열/목록이 아니다: {ticket}"))),
    }
}

/// `allowed_paths(touches, role=, pm_root=, workspace=, on_drop=)` — 쓰는 역할의 touches 를 저장소 상대 허용 경로로. 항목마다
/// 정규화하고, 이 workspace 좌표로 풀리지 않는 항목(다른 슬롯·홈 밖)은 `on_drop(항목, 사유)` 뒤 버린다. 쓰는 역할이 아니거나 touches 가
/// 비면 허용 0 이다. 대여 기록을 읽지 못한 실패는 오류다.
pub fn allowed_paths(touches: &[String], role: &str, pm_root: &Path, workspace: &Path, on_drop: &mut dyn FnMut(&str, &str))
    -> Result<Vec<String>, EngineError> {
    if !WRITE_ROLES.contains(&role) || touches.is_empty() {
        return Ok(Vec::new());
    }
    let mut canonical = BTreeSet::new();
    for item in touches {
        let normalized = match normalize_repo_path_in(item, pm_root, workspace) {
            Ok(normalized) => normalized,
            Err(RepoCoordError::Coordinate(reason)) => {
                on_drop(item, &reason);
                continue;
            }
            Err(RepoCoordError::Engine(error)) => return Err(error),
        };
        let value = canonicalize_path_notation(normalized.as_str()).trim_end_matches('/').to_string();
        if !value.is_empty() && value != "." {
            canonical.insert(value);
        }
    }
    Ok(canonical.into_iter().collect())
}

/// `out_of_scope_changes` — 바뀐 경로(상태 비교 ∪ 커밋 경로) 가운데 허용 밖 경로(정렬). 바뀐 경로는 부르는 쪽이 한 번 계산해 세
/// 판정이 함께 쓴다(설계 6.1절 끝 6). 허용 집합을 먼저 풀어(빠진 항목 안내가 먼저 나온다) 그다음 바뀐 경로를 계산한다.
pub fn out_of_scope_changes(
    touches: &[String],
    role: &str,
    pm_root: &Path,
    workspace: &Path,
    on_drop: &mut dyn FnMut(&str, &str),
    changed: &mut dyn FnMut() -> Result<Vec<String>, EngineError>,
) -> Result<Vec<String>, EngineError> {
    let allowed = allowed_paths(touches, role, pm_root, workspace, on_drop)?;
    Ok(changed()?.into_iter().filter(|path| !covered(path, &allowed)).collect())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::board_git::testhome::{captured, hermetic_env, sh, PlainDir};
    use crate::env::Env;
    use crate::git::RealGit;
    use pm_core::delegate_scope_rules::{changed_status_paths, format_warning, StatusEntry};
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::time::Duration;

    /// 실제 PM 홈 꼴의 `work/demo_1` git 작업 폴더.
    pub(crate) struct Repo {
        pub dir: PlainDir,
        pub env: Env,
    }

    impl Repo {
        pub fn new() -> Repo {
            let dir = PlainDir::new();
            let env = hermetic_env(dir.path());
            std::fs::create_dir_all(dir.path().join("work/demo_1")).unwrap();
            sh(&env, &dir.path().join("work/demo_1"), &["init", "-q"]);
            Repo { dir, env }
        }

        pub fn root(&self) -> &Path {
            self.dir.path()
        }

        pub fn workspace(&self) -> PathBuf {
            self.dir.path().join("work/demo_1")
        }

        pub fn git(&self) -> RealGit<'_> {
            RealGit::new(&self.env).unwrap()
        }

        pub fn write(&self, relative: &str, text: &str) -> PathBuf {
            let target = self.workspace().join(relative);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(&target, text).unwrap();
            target
        }

        pub fn commit(&self, relative: &str, text: &str) -> PathBuf {
            let target = self.write(relative, text);
            sh(&self.env, &self.workspace(), &["add", relative]);
            sh(&self.env, &self.workspace(), &["commit", "-qm", &format!("add {relative}")]);
            target
        }

        pub fn capture(&self) -> WorktreeState {
            capture_worktree_state(&self.git(), &self.workspace()).unwrap()
        }

        /// Python 시험의 `_audit` — 상태를 다시 잡아 범위 밖 경로를 낸다.
        pub fn audit(&self, before: &WorktreeState, touches: &[&str], role: &str) -> Vec<String> {
            let after = self.capture();
            let touches: Vec<String> = touches.iter().map(|t| t.to_string()).collect();
            let git = self.git();
            let workspace = self.workspace();
            let mut changed = || -> Result<Vec<String>, EngineError> {
                let mut all: BTreeSet<String> = changed_status_paths(before, &after).into_iter().collect();
                all.extend(committed_paths(&git, before, &after, &workspace)?);
                Ok(all.into_iter().collect())
            };
            out_of_scope_changes(&touches, role, self.root(), &workspace, &mut |_, _| {}, &mut changed).unwrap()
        }
    }

    /// 특정 git 호출만 정해 둔 답으로 바꾸는 감싸개(나머지는 실제 git). 부른 argv 를 기록한다.
    pub(crate) struct FaultyGit<'a> {
        pub inner: &'a dyn GitRunner,
        pub fail: &'a dyn Fn(&[&str]) -> Option<i32>,
        pub calls: RefCell<Vec<Vec<String>>>,
    }

    impl GitRunner for FaultyGit<'_> {
        fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
            self.calls.borrow_mut().push(args.iter().map(|arg| arg.to_string()).collect());
            match (self.fail)(args) {
                Some(code) => Ok(GitOutput { code, stdout: String::new(), stderr: "fatal: 주입한 실패\n".into() }),
                None => self.inner.run(cwd, args, env_add, timeout),
            }
        }
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    // ── test_delegate_scope.py (옮김) ──

    #[test]
    fn touches_inside_only_has_no_warning() {
        let repo = Repo::new();
        let before = repo.capture();
        repo.write("src/inside.py", "inside\n");
        let paths = repo.audit(&before, &["work/demo_1/src"], "developer");
        assert!(paths.is_empty());
        assert_eq!(format_warning(&paths), "");
    }

    #[test]
    fn new_file_outside_touches_emits_loud_nonblocking_warning() {
        let repo = Repo::new();
        let before = repo.capture();
        repo.write("render-output.html", "stray\n");
        let paths = repo.audit(&before, &["src/allowed.py"], "developer");
        assert_eq!(paths, ["render-output.html"]);
        let warning = format_warning(&paths);
        assert!(warning.contains("위임 범위 밖 변경") && warning.contains("render-output.html") && warning.contains("차단하지 않으며"));
    }

    #[test]
    fn untracked_files_are_expanded_and_detected() {
        let repo = Repo::new();
        let before = repo.capture();
        repo.write("stray-dir/untracked.txt", "untracked\n");
        let after = repo.capture();
        assert!(after.entries.contains(&StatusEntry { code: "??".into(), path: "stray-dir/untracked.txt".into() }));
        assert_eq!(repo.audit(&before, &["src"], "developer"), ["stray-dir/untracked.txt"]);
    }

    /// `test_read_only_role_allows_zero_changes_even_when_touches_exist`·`test_write_roles_injection_overrides_default_set`(쓰는 역할 밖은
    /// 허용 0).
    #[test]
    fn read_only_role_allows_zero_changes_even_when_touches_exist() {
        let repo = Repo::new();
        let before = repo.capture();
        repo.write("src/review-note.md", "must not be written\n");
        assert_eq!(repo.audit(&before, &["src"], "code-reviewer"), ["src/review-note.md"]);
        let touches = strings(&["work/demo_1/src"]);
        let allowed = |role: &str| allowed_paths(&touches, role, repo.root(), &repo.workspace(), &mut |_, _| {}).unwrap();
        assert_eq!(allowed("developer"), ["src"]);
        assert_eq!(allowed("architect"), ["src"]);
        assert!(allowed("future-role").is_empty());
    }

    #[test]
    fn empty_touches_allows_zero_changes() {
        let repo = Repo::new();
        let before = repo.capture();
        repo.write("unexpected.txt", "unexpected\n");
        assert_eq!(repo.audit(&before, &[], "developer"), ["unexpected.txt"]);
    }

    #[test]
    fn already_dirty_file_modified_again_is_detected() {
        let repo = Repo::new();
        let target = repo.commit("outside/wip.py", "original\n");
        std::fs::write(&target, "사람이 만든 WIP\n").unwrap();
        let before = repo.capture();
        assert!(before.entries.contains(&StatusEntry { code: " M".into(), path: "outside/wip.py".into() }));
        std::fs::write(&target, "위임이 덮어씀\n").unwrap();
        let after = repo.capture();
        assert!(after.entries.iter().all(|entry| entry.code == " M"));
        let digest = |state: &WorktreeState| state.digests.iter().find(|(p, _)| p == "outside/wip.py").unwrap().1.clone();
        assert_ne!(digest(&before), digest(&after));
        assert_eq!(repo.audit(&before, &["src"], "developer"), ["outside/wip.py"]);
    }

    #[test]
    fn dirty_file_untouched_by_delegation_is_not_reported() {
        let repo = Repo::new();
        let target = repo.commit("outside/wip.py", "original\n");
        std::fs::write(target, "사람이 만든 WIP\n").unwrap();
        let before = repo.capture();
        assert!(repo.audit(&before, &["src"], "developer").is_empty());
    }

    #[test]
    fn rename_reports_both_paths() {
        let repo = Repo::new();
        repo.commit("outside/origin.py", "payload\n");
        std::fs::create_dir_all(repo.workspace().join("src")).unwrap();
        let before = repo.capture();
        sh(&repo.env, &repo.workspace(), &["mv", "outside/origin.py", "src/moved.py"]);
        let after = repo.capture();
        let codes: BTreeMap<&str, &str> = after.entries.iter().map(|e| (e.path.as_str(), e.code.as_str())).collect();
        assert!(codes["src/moved.py"].starts_with('R') && codes.contains_key("outside/origin.py"));
        assert_eq!(repo.audit(&before, &["src"], "developer"), ["outside/origin.py"]);
    }

    #[test]
    fn covered_does_not_match_sibling_prefix() {
        let repo = Repo::new();
        let before = repo.capture();
        repo.write("src/ok.py", "in\n");
        repo.write("src_stray.py", "out\n");
        repo.write("srcbak/copy.py", "out\n");
        assert_eq!(repo.audit(&before, &["src"], "developer"), ["src_stray.py", "srcbak/copy.py"]);
    }

    #[test]
    fn resolve_workspace_root_from_subdirectory() {
        let repo = Repo::new();
        let nested = repo.workspace().join("src/deep");
        std::fs::create_dir_all(&nested).unwrap();
        assert_eq!(resolve_workspace_root(&repo.git(), &nested).unwrap(), resolve_lenient(&repo.workspace()).unwrap());
    }

    /// 저장소 밖은 엔진 오류(`DelegateScopeError`).
    #[test]
    fn resolve_workspace_root_outside_repo_is_loud() {
        let repo = Repo::new();
        let outside = repo.root().join("not-a-repo");
        std::fs::create_dir_all(&outside).unwrap();
        let error = resolve_workspace_root(&repo.git(), &outside).unwrap_err();
        assert_eq!(error.kind, "DelegateScopeError");
        assert!(error.detail.starts_with("git toplevel 해소 실패(rc=128): "), "{}", error.detail);
    }

    #[test]
    fn subdirectory_capture_uses_repo_relative_paths() {
        let repo = Repo::new();
        let nested = repo.workspace().join("src/deep");
        std::fs::create_dir_all(&nested).unwrap();
        let root = resolve_workspace_root(&repo.git(), &nested).unwrap();
        let before = capture_worktree_state(&repo.git(), &root).unwrap();
        repo.write("stray.txt", "out\n");
        assert_eq!(repo.audit(&before, &["work/demo_1/src"], "developer"), ["stray.txt"]);
    }

    /// `test_unresolvable_touch_item_is_dropped_not_fatal`·`test_all_touch_items_dropped_means_zero_allowed`.
    #[test]
    fn unresolvable_touch_items_are_dropped_and_all_dropped_means_zero_allowed() {
        let repo = Repo::new();
        let mut dropped: Vec<(String, String)> = Vec::new();
        let touches = strings(&["work/other_2/src", "work/demo_1/src"]);
        let allowed =
            allowed_paths(&touches, "developer", repo.root(), &repo.workspace(), &mut |item, reason| dropped.push((item.into(), reason.into())))
                .unwrap();
        assert_eq!(allowed, ["src"]);
        assert_eq!(dropped, [("work/other_2/src".to_string(), "touches slot 불일치: 선언='work/other_2', 검증 workspace='work/demo_1'".to_string())]);
        let before = repo.capture();
        repo.write("anything.txt", "x\n");
        assert_eq!(repo.audit(&before, &["work/other_2/src"], "developer"), ["anything.txt"]);
    }

    #[test]
    fn committed_out_of_scope_change_is_detected() {
        let repo = Repo::new();
        let target = repo.commit("outside/committed.py", "original\n");
        let before = repo.capture();
        assert!(!before.head.is_empty() && before.entries.is_empty());
        std::fs::write(&target, "위임이 고침\n").unwrap();
        sh(&repo.env, &repo.workspace(), &["add", "outside/committed.py"]);
        sh(&repo.env, &repo.workspace(), &["commit", "-qm", "delegate commit"]);
        let after = repo.capture();
        assert!(after.entries.is_empty() && head_moved(&before, &after));
        assert_eq!(committed_paths(&repo.git(), &before, &after, &repo.workspace()).unwrap(), ["outside/committed.py"]);
        assert_eq!(repo.audit(&before, &["src"], "developer"), ["outside/committed.py"]);
    }

    #[test]
    fn committed_in_scope_change_is_not_reported() {
        let repo = Repo::new();
        let target = repo.commit("src/impl.py", "original\n");
        let before = repo.capture();
        std::fs::write(&target, "범위 안 수정\n").unwrap();
        sh(&repo.env, &repo.workspace(), &["add", "src/impl.py"]);
        sh(&repo.env, &repo.workspace(), &["commit", "-qm", "in scope"]);
        let after = repo.capture();
        assert!(head_moved(&before, &after));
        assert!(repo.audit(&before, &["work/demo_1/src"], "developer").is_empty());
    }

    /// 첫 커밋(전 HEAD 없음)은 `--root` 로 본다. 커밋 없는 저장소의 상태 잡기는 오류가 아니다(HEAD 빈 글).
    #[test]
    fn first_commit_in_an_empty_repository_is_read_with_root() {
        let repo = Repo::new();
        let before = repo.capture();
        assert_eq!(before.head, "");
        repo.commit("first.py", "x\n");
        assert_eq!(repo.audit(&before, &["src"], "developer"), ["first.py"]);
    }

    #[test]
    fn head_unmoved_skips_commit_diff() {
        let repo = Repo::new();
        repo.commit("src/impl.py", "x\n");
        let before = repo.capture();
        let after = repo.capture();
        let real = repo.git();
        let spy = FaultyGit { inner: &real, fail: &|_| None, calls: RefCell::new(Vec::new()) };
        assert!(committed_paths(&spy, &before, &after, &repo.workspace()).unwrap().is_empty());
        assert!(spy.calls.borrow().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn mode_change_on_already_dirty_file_is_detected() {
        use std::os::unix::fs::PermissionsExt;
        let repo = Repo::new();
        let target = repo.commit("outside/tool.sh", "#!/bin/sh\n");
        std::fs::write(&target, "#!/bin/sh\necho wip\n").unwrap();
        let before = repo.capture();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
        let after = repo.capture();
        assert!(after.entries.iter().all(|entry| entry.code == " M"));
        let mode = |state: &WorktreeState| state.modes.iter().find(|(p, _)| p == "outside/tool.sh").unwrap().1.clone();
        assert_ne!(mode(&before), mode(&after));
        assert_eq!(repo.audit(&before, &["src"], "developer"), ["outside/tool.sh"]);
    }

    #[test]
    fn ticket_id_with_glob_metacharacter_is_rejected() {
        let dir = PlainDir::new();
        let home = crate::paths::home_at(dir.path(), None, None).unwrap();
        let (out, _err) = captured();
        for bad in ["T-*", "T-04?4", "T-[01]474", "../T-0001", "T-0474/x", "  "] {
            let error = ticket_touches(&home, bad, &out).unwrap_err();
            assert_eq!(error.kind, "DelegateScopeError");
            assert!(error.detail.starts_with("ticket id 형식 거부(glob 메타/경로 구분자 포함): '"), "{}", error.detail);
        }
    }

    fn ticket_home(tickets: &[(&str, &str)]) -> (PlainDir, Home) {
        let dir = PlainDir::new();
        let folder = dir.path().join(".project_manager/wiki/tickets/open");
        std::fs::create_dir_all(&folder).unwrap();
        for (name, text) in tickets {
            std::fs::write(folder.join(name), text).unwrap();
        }
        let home = crate::paths::home_at(dir.path(), None, None).unwrap();
        (dir, home)
    }

    #[test]
    fn ticket_id_mismatch_in_frontmatter_is_loud() {
        let (_dir, home) = ticket_home(&[("T-0474-x.md", "---\nid: T-0001\ntitle: 다른 티켓\nstatus: open\ntouches:\n- src\n---\n\n# 본문\n")]);
        let (out, _err) = captured();
        let error = ticket_touches(&home, "T-0474", &out).unwrap_err();
        assert!(error.detail.starts_with("ticket id 불일치: 요청='T-0474' 조회='T-0001' ("), "{}", error.detail);
    }

    #[test]
    fn ticket_touches_exact_match_reads_own_frontmatter() {
        let (_dir, home) = ticket_home(&[
            ("T-0474-t.md", "---\nid: T-0474\ntitle: t\nstatus: open\ntouches:\n- src/mine\n---\n\n# 본문\n"),
            ("T-0475-t.md", "---\nid: T-0475\ntitle: t\nstatus: open\ntouches:\n- src/other\n---\n\n# 본문\n"),
        ]);
        let (out, _err) = captured();
        assert_eq!(ticket_touches(&home, "T-0474", &out).unwrap(), ["src/mine"]);
    }

    /// touches 꼴: 글 하나는 그대로, 없음은 빈 목록, 글·목록 밖은 Python 글, 목록 안 글 아닌 값은 오류(D15), 없는 티켓은 읽기 실패.
    #[test]
    fn malformed_touches_is_an_error() {
        let (_dir, home) = ticket_home(&[
            ("T-0001-a.md", "---\nid: T-0001\ntouches: ' src/a '\n---\n"),
            ("T-0002-b.md", "---\nid: T-0002\n---\n"),
            ("T-0003-c.md", "---\nid: T-0003\ntouches: 5\n---\n"),
            ("T-0004-d.md", "---\nid: T-0004\ntouches:\n- src\n- 7\n---\n"),
        ]);
        let (out, _err) = captured();
        assert_eq!(ticket_touches(&home, "T-0001", &out).unwrap(), ["src/a"]);
        assert!(ticket_touches(&home, "T-0002", &out).unwrap().is_empty());
        assert_eq!(ticket_touches(&home, "T-0003", &out).unwrap_err().detail, "ticket touches 형식이 문자열/목록이 아니다: T-0003");
        assert_eq!(
            ticket_touches(&home, "T-0004", &out).unwrap_err().detail,
            "ticket touches 형식 오류(T-0004): touches 목록에 글이 아닌 값이 있다: int"
        );
        assert_eq!(ticket_touches(&home, "T-0099", &out).unwrap_err().detail, "ticket touches 읽기 실패(T-0099): ticket not found: T-0099");
    }

    /// `test_large_untracked_file_is_not_hashed` — 상한(5MiB)을 넘는 파일은 해시하지 않고 상태 코드로만 드러난다.
    #[test]
    fn large_untracked_file_is_not_hashed() {
        let repo = Repo::new();
        repo.write("small.txt", "tiny\n");
        let big = repo.workspace().join("big.bin");
        std::fs::write(&big, vec![b'x'; (HASH_MAX_FILE_BYTES + 1) as usize]).unwrap();
        let state = repo.capture();
        let hashed: Vec<&str> = state.digests.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(hashed, ["small.txt"]);
        let paths: BTreeSet<&str> = state.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, BTreeSet::from(["big.bin", "small.txt"]));
    }

    /// D6: `status --porcelain=v2`·HEAD 조회·`diff-tree`·`status` v1 의 실패는 빈 값이 아니라 오류다. 커밋 없는 저장소(HEAD 종료 1)는
    /// 오류가 아니다.
    #[test]
    fn git_failure_is_an_error() {
        let repo = Repo::new();
        repo.commit("a.py", "a\n");
        let real = repo.git();
        let expect = |fail: &dyn Fn(&[&str]) -> Option<i32>, text: &str| {
            let git = FaultyGit { inner: &real, fail, calls: RefCell::new(Vec::new()) };
            let error = capture_worktree_state(&git, &repo.workspace()).unwrap_err();
            assert_eq!(error.kind, "DelegateScopeError");
            assert!(error.detail.starts_with(text), "{}", error.detail);
        };
        expect(&|args| (args[0] == "status" && args[1] == "--porcelain=v1").then_some(128), "git status 실패(rc=128): ");
        expect(&|args| (args[0] == "status" && args[1] == "--porcelain=v2").then_some(128), "git status --porcelain=v2 실패(rc=128): ");
        expect(&|args| (args[0] == "rev-parse").then_some(128), "git rev-parse HEAD 실패(rc=128): ");
        let before = repo.capture();
        repo.commit("b.py", "b\n");
        let after = repo.capture();
        let git = FaultyGit { inner: &real, fail: &|args| (args[0] == "diff-tree").then_some(128), calls: RefCell::new(Vec::new()) };
        let error = committed_paths(&git, &before, &after, &repo.workspace()).unwrap_err();
        assert!(error.detail.starts_with("git diff-tree 실패(rc=128): "), "{}", error.detail);
    }

    /// D7(`test_content_signal_missing_flags_total_hash_loss`·`test_content_signal_degradation_is_announced` 를 바꿔 옮김): 읽을 수 없는
    /// 더러운 파일은 조용히 건너뛰지 않고 오류다. 묶음 실패 뒤 사라진 파일은 건너뛴다.
    #[cfg(unix)]
    #[test]
    fn hash_failure_is_an_error() {
        use std::os::unix::fs::PermissionsExt;
        let repo = Repo::new();
        let locked = repo.write("locked.txt", "x\n");
        repo.write("ok.txt", "y\n");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let outcome = capture_worktree_state(&repo.git(), &repo.workspace());
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).unwrap();
        let error = outcome.unwrap_err();
        assert_eq!(error.kind, "DelegateScopeError");
        assert!(error.detail.starts_with("git hash-object 실패: ") && error.detail.ends_with("locked.txt"), "{}", error.detail);
        // 묶음 실패 뒤 파일마다 다시 잴 때 사라진 파일은 건너뛴다(나머지 지문은 남는다).
        let gone = repo.write("gone.txt", "z\n");
        let real = repo.git();
        let fail = |args: &[&str]| {
            if args[0] == "hash-object" && args.len() > 3 {
                let _ = std::fs::remove_file(&gone);
                return Some(128);
            }
            None
        };
        let git = FaultyGit { inner: &real, fail: &fail, calls: RefCell::new(Vec::new()) };
        let state = capture_worktree_state(&git, &repo.workspace()).unwrap();
        let hashed: BTreeSet<&str> = state.digests.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(hashed, BTreeSet::from(["locked.txt", "ok.txt"]));
    }

    /// D7(리뷰 F-005): 작업 트리의 추적 밖 링크 고리(`loop -> loop`)는 해시 대상 판정의 상태 확인이 ELOOP 로 실패해 엔진 오류다(OSError,
    /// 위임은 하네스 앞에서 멈춘다). Python 판은 `is_file` 이 거짓이라 해시 대상에서 빼고 위임을 마친다. 오류 번호 글이 Linux 값이라 Linux 만.
    #[cfg(target_os = "linux")]
    #[test]
    fn symlink_loop_in_the_worktree_is_an_error() {
        let repo = Repo::new();
        let link = repo.workspace().join("loop");
        std::os::unix::fs::symlink(&link, &link).unwrap();
        let error = capture_worktree_state(&repo.git(), &repo.workspace()).unwrap_err();
        assert_eq!(error.kind, "OS 오류");
        assert!(error.detail.starts_with("Too many levels of symbolic links (os error 40): ") && error.detail.ends_with("loop'"), "{}", error.detail);
    }

    /// HEAD 는 기억한 답으로 읽지 않는다: 기억하는 실행기(`CachingGit`)에 같은 조회 답이 남아 있어도 하네스가 만든 커밋을 본다.
    #[test]
    fn head_is_read_without_the_remembered_answer() {
        let repo = Repo::new();
        repo.commit("a.py", "a\n");
        let real = repo.git();
        let caching = crate::git::CachingGit::new(&real);
        let workspace = resolve_lenient(&repo.workspace()).unwrap();
        let first = capture_head(&caching, &workspace).unwrap();
        caching.run(&workspace, &["rev-parse", "-q", "--verify", "HEAD"], &[], None).unwrap();
        repo.commit("b.py", "b\n");
        assert_ne!(capture_head(&caching, &workspace).unwrap(), first);
    }
}
