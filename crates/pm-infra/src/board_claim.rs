//! claim 의 board git 단계 — 미리 받기·확인·되돌리기 (Python `app/board_claim.py`).
//!
//! 조립(R2-09 의 `claim` 명령)은 `board_git_lock` → `board_lock` → `claim_prefetch` → 티켓 쓰기 → `claim_confirm` 순서다.
//! 원격 없는 board git(설정에 `remote.<이름>.url` 이 하나도 없음)은 로컬 claim 이다: 받기·원격 비교·끌어오기·올리기를 건너뛰고
//! 커밋까지만 한다(Python 판은 upstream 없음 차단, 다른 동작 1).

use crate::board_git::{
    self, behind, classify_pull_failure, dirty_entries, fetch, head, head_branch, head_detached, index_state, is_race_lost_status,
    pull_rebase, push, rebase_in_progress, refresh_after_rollback, remote_has_commit, remote_ticket_status, restore_index,
    root_indexes_safe_to_restore, scope_pathspec, stage_and_commit, BoardGitConfig, IndexState, Net, Upstream,
};
use crate::board_root_files::{restore_root_files, root_files_record, RootFilesRecord};
use crate::env::Env;
use crate::fs::{atomic_replace, write_atomic, FsError};
use crate::git::{called_process_error, GitRunner};
use crate::git_scope::{self, StepError};
use crate::out::Out;
use pm_core::board_git_rules::{ClaimBlock, ClaimBlocked, ROOT_FILES};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use std::path::PathBuf;

/// 진행해도 되는 claim — 되돌릴 기준 HEAD, 원격과의 차이, 조율할 원격(None 이면 로컬 claim).
#[derive(Debug, Clone, PartialEq)]
pub struct ClaimReady {
    pub orig_head: String,
    pub behind: Option<i64>,
    pub upstream: Option<Upstream>,
}

/// 미리 받기 결과. `Disabled` 면 부르는 쪽은 확인을 부르지 않는다(board git 아님).
#[derive(Debug, Clone, PartialEq)]
pub enum Prefetch {
    Disabled,
    Ready(ClaimReady),
    Blocked(ClaimBlocked),
}

/// claim 이 만진 두 경로와 이동 전 원본 바이트.
#[derive(Debug, Clone, PartialEq)]
pub struct ClaimFiles {
    pub old: PathBuf,
    pub new: PathBuf,
    pub original: Vec<u8>,
}

/// `_board_git_claim_prefetch` — 읽기 전용으로 원격이 먼저 차지했는지 보고, 원격이 앞섰을 때만 통합한다.
pub fn claim_prefetch(runner: &dyn GitRunner, home: &Home, env: &Env, ticket_id: &str) -> Result<Prefetch, PmError> {
    if !board_git::enabled(home, env)? {
        return Ok(Prefetch::Disabled);
    }
    let blocked = |block| Ok(Prefetch::Blocked(ClaimBlocked::bare(block)));
    if rebase_in_progress(runner, home)? {
        return blocked(ClaimBlock::Rebase);
    }
    if head_detached(runner, home)? {
        return blocked(ClaimBlock::Detached);
    }
    let Some(branch) = head_branch(runner, home)? else { return blocked(ClaimBlock::NoUpstream) };
    let config = BoardGitConfig::read(runner, home)?;
    let Some(upstream) = config.upstream(&branch) else {
        if config.has_remote() {
            return blocked(ClaimBlock::NoUpstream);
        }
        // 원격 없는 홈 — 로컬 claim(받기·원격 비교·끌어오기를 건너뛴다).
        return ready(runner, home, None, None);
    };
    if !fetch(runner, home, &upstream.remote)? {
        return blocked(ClaimBlock::Offline);
    }
    let tracking = upstream.tracking();
    if let Some(status) = remote_ticket_status(runner, home, &tracking, ticket_id)? {
        if is_race_lost_status(&status) {
            let behind = behind(runner, home, &tracking)?;
            return Ok(Prefetch::Blocked(ClaimBlocked { block: ClaimBlock::RaceLost, behind, dirty: Vec::new(), detail: status }));
        }
    }
    let behind = behind(runner, home, &tracking)?;
    if let Some(count) = behind.filter(|count| *count > 0) {
        match pull_rebase(runner, home)? {
            Net::TimedOut(_) => {
                let dirty = dirty_entries(runner, home)?;
                return Ok(Prefetch::Blocked(ClaimBlocked { block: ClaimBlock::Offline, behind, dirty, detail: String::new() }));
            }
            Net::Done(pull) if pull.code != 0 => {
                return Ok(Prefetch::Blocked(classify_pull_failure(runner, home, &upstream, &pull, count)?));
            }
            Net::Done(_) => {}
        }
    }
    ready(runner, home, behind, Some(upstream))
}

/// 되돌릴 기준 HEAD 를 정한다. HEAD 가 없으면 no-head 차단.
fn ready(runner: &dyn GitRunner, home: &Home, behind: Option<i64>, upstream: Option<Upstream>) -> Result<Prefetch, PmError> {
    match head(runner, home)?.filter(|sha| !sha.is_empty()) {
        Some(orig_head) => Ok(Prefetch::Ready(ClaimReady { orig_head, behind, upstream })),
        None => Ok(Prefetch::Blocked(ClaimBlocked::bare(ClaimBlock::NoHead))),
    }
}

/// `_board_git_restore_claim_files` — 새 자리가 있으면 옛 자리로 원자 교체하고 원본 바이트를 다시 쓴다.
fn restore_claim_files(files: &ClaimFiles) -> Result<(), EngineError> {
    if let Some(parent) = files.old.parent() {
        std::fs::create_dir_all(parent).map_err(|error| FsError::io(error, parent))?;
    }
    if board_git::path_exists(&files.new)? {
        atomic_replace(&files.new, &files.old)?;
    }
    write_atomic(&files.old, &files.original)?;
    Ok(())
}

/// `_board_git_restore_claim_index` — 기록한 index 로 되돌리고, 기록이 없거나 실패하면 경고 뒤 `add -A -- <경로>`.
fn restore_claim_index(
    runner: &dyn GitRunner,
    home: &Home,
    out: &Out,
    paths: &[PathBuf],
    state: Option<&IndexState>,
    root_files: &[&'static str],
) -> Result<(), EngineError> {
    if let Some(state) = state {
        if restore_index(runner, home, paths, state, root_files)? {
            return Ok(());
        }
    }
    out.err_line("  ⚠ board index 상태를 claim 직전으로 정확히 되돌리지 못했다 — 티켓/루트 경로가 staged 로 남을 수 있다(내용은 보존됨). `git -C .project_manager/board status` 로 확인하고 필요하면 `git -C .project_manager/board reset -- <경로>` 로 unstage 하라.");
    let pathspec = git_scope::stageable(runner, &home.board_root, &scope_pathspec(home, paths, &[])?)
        .map_err(StepError::into_engine)?;
    if !pathspec.is_empty() {
        let mut args = vec!["add", "-A", "--"];
        args.extend(pathspec.iter().map(String::as_str));
        // Python 과 같이 종료 코드는 보지 않는다(워킹트리와 맞추는 최선의 시도이고 위 경고가 이미 나갔다).
        git_scope::step_run(runner, &home.board_root, &args).map_err(StepError::into_engine)?;
    }
    Ok(())
}

/// 되돌리기 단계 실패 모음 — 첫 실패를 올리고 뒤 실패는 원인 줄.
#[derive(Default)]
struct Failures(Option<EngineError>);

impl Failures {
    fn note<T>(&mut self, result: Result<T, EngineError>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                self.0 = Some(match self.0.take() {
                    None => error,
                    Some(first) => first.caused_by(format!("{}: {}", error.kind, error.detail)),
                });
                None
            }
        }
    }

    fn finish(self) -> Result<(), EngineError> {
        self.0.map_or(Ok(()), Err)
    }
}

/// `_board_git_claim_rollback` 의 입력.
struct Rollback<'a> {
    orig_head: &'a str,
    files: &'a ClaimFiles,
    claim_commit: Option<&'a str>,
    index: Option<&'a IndexState>,
    record: &'a RootFilesRecord,
    upstream: Option<&'a Upstream>,
}

/// `_board_git_claim_rollback` — 이 claim 이 만든 것만 되돌린다. 단계마다 앞 단계가 실패해도 모두 시도하고 끝에 첫 실패를 올린다.
fn claim_rollback(runner: &dyn GitRunner, home: &Home, out: &Out, rollback: &Rollback) -> Result<(), EngineError> {
    let mut failures = Failures::default();
    failures.note((|| {
        let current = head(runner, home)?;
        if let Some(commit) = rollback.claim_commit {
            if current.as_deref() == Some(commit) && commit != rollback.orig_head {
                let args = ["reset", "--soft", rollback.orig_head];
                let output = runner.run(&home.board_root, &args, &[], Some(crate::git::BOARD_GIT_TIMEOUT))?;
                if output.code != 0 {
                    return Err(called_process_error(&home.board_root, &args, &output));
                }
            }
        }
        Ok(())
    })());
    failures.note(restore_claim_files(rollback.files));
    let restored = failures.note(restore_root_files(home, out, rollback.record)).unwrap_or_default();
    let safe = failures
        .note(root_indexes_safe_to_restore(runner, home, out, rollback.index, rollback.record, &restored))
        .unwrap_or_default();
    let paths = [rollback.files.old.clone(), rollback.files.new.clone()];
    failures.note(restore_claim_index(runner, home, out, &paths, rollback.index, &safe));
    failures.note(refresh_after_rollback(runner, home, out, rollback.upstream));
    failures.finish()
}

/// 오류에 되돌리기 실패를 원인 줄로 붙인다.
fn with_rollback_failure(error: EngineError, rollback: Result<(), EngineError>) -> EngineError {
    match rollback {
        Ok(()) => error,
        Err(failure) => {
            let mut error = error.caused_by(format!("되돌리기 실패 — {}: {}", failure.kind, failure.detail));
            error.causes.extend(failure.causes);
            error
        }
    }
}

/// `_board_git_claim_confirm` — 범위 커밋 뒤 올리기가 성공해야 소유 확정. 거짓이면 되돌렸다.
///
/// 로컬 claim(`ready.upstream` 없음)은 새 커밋이 생기면 확정한다. 올리기 시간 초과면 넘겨받은 upstream 으로 원격이 그 커밋을
/// 포함하는지 다시 본다. 커밋 오류는 되돌린 뒤 올리고, 올리기의 시간 초과 밖 오류는 되돌리지 않고 올린다.
pub fn claim_confirm(
    runner: &dyn GitRunner,
    home: &Home,
    out: &Out,
    ready: &ClaimReady,
    files: &ClaimFiles,
) -> Result<bool, PmError> {
    let paths = [files.old.clone(), files.new.clone()];
    let records = index_state(runner, home, &paths, &ROOT_FILES)
        .and_then(|index| Ok((index, root_files_record(home)?)));
    let (index, mut record) = match records {
        Ok(records) => records,
        Err(error) => {
            // 두 상태 기록이 실패하면 index 와 HEAD 는 아직 그대로다 — 티켓 파일만 되돌린다.
            return Err(with_rollback_failure(error, restore_claim_files(files)).into());
        }
    };
    let rollback = |record: &RootFilesRecord, claim_commit: Option<&str>| {
        let inputs = Rollback {
            orig_head: &ready.orig_head,
            files,
            claim_commit,
            index: index.as_ref(),
            record,
            upstream: ready.upstream.as_ref(),
        };
        claim_rollback(runner, home, out, &inputs)
    };
    let committed = match stage_and_commit(runner, home, out, "claim", &paths, &mut Vec::new(), Some(&mut record)) {
        Ok(committed) => committed,
        Err(error) => {
            let error = error.into_engine();
            return Err(with_rollback_failure(error, rollback(&record, None)).into());
        }
    };
    if !committed.committed {
        rollback(&record, None)?;
        return Ok(false);
    }
    let Some(upstream) = &ready.upstream else { return Ok(true) };
    let claim_commit = committed.head.as_deref();
    match push(runner, home)? {
        Net::Done(output) if output.code == 0 => Ok(true),
        Net::Done(_) => {
            rollback(&record, claim_commit)?;
            Ok(false)
        }
        Net::TimedOut(_) => {
            let confirmed = match claim_commit {
                Some(commit) => match remote_has_commit(runner, home, upstream, commit) {
                    Ok(confirmed) => confirmed,
                    Err(error) => return Err(with_rollback_failure(error, rollback(&record, claim_commit)).into()),
                },
                None => false,
            };
            if confirmed {
                out.err_line("  ⚠ board push 응답이 끊겼으나(timeout) 원격 브랜치가 이 claim 커밋을 이미 포함 — 소유 확정(롤백하지 않는다·고아 claim 방지).");
                return Ok(true);
            }
            rollback(&record, claim_commit)?;
            Ok(false)
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    //! `test_board_git_sync.py`·`test_board_claim_strict.py` 의 claim 시험. 명령(`cmd_claim`) 대신 "동작 규칙" 1 의 조립
    //! (`assemble`)으로 같은 git 상태·출력을 단언한다.
    use super::*;
    use crate::board_git::testhome::{advance_remote, captured, hermetic_env, sh, GitHome};
    use crate::git::scripted::{timed_out, Intercept};
    use crate::git::{GitError, GitOutput, RealGit, BOARD_GIT_TIMEOUT};
    use crate::ticket_store::{dump_ticket, find_ticket_for_mutation, load_ticket, move_ticket, FindTicketError};
    use pm_core::board_git_rules::claim_block_message;
    use pm_pycompat::pyyaml::Value;
    use std::path::Path;

    pub const CLAIMED_BY: &str = "me/t1";
    pub const CLAIMED_AT: &str = "2026-12-10T00:00:00+00:00";

    /// 머리말 매핑의 키 하나를 바꾸거나 더한다(Python `fm[key] = value`).
    fn set_key(fm: &mut Value, key: &str, value: &str) {
        let Value::Map(items) = fm else { panic!("머리말은 매핑") };
        match items.iter_mut().find(|(name, _)| *name == Value::Str(key.into())) {
            Some((_, slot)) => *slot = Value::Str(value.into()),
            None => items.push((Value::Str(key.into()), Value::Str(value.into()))),
        }
    }

    /// "동작 규칙" 1 의 조립(잠금 둘 안): 미리 받기 → 티켓 찾기·이동·머리말 쓰기 → 확인. 종료 코드를 돌려준다.
    pub fn assemble(runner: &dyn GitRunner, home: &Home, env: &Env, out: &Out, id: &str) -> Result<i32, PmError> {
        board_git::board_git_lock(home, env, || {
            crate::fs::board_lock(home, || {
                let ready = match claim_prefetch(runner, home, env, id)? {
                    Prefetch::Blocked(blocked) => {
                        out.err_line(&claim_block_message(id, &blocked));
                        return Ok(1);
                    }
                    Prefetch::Disabled => None,
                    Prefetch::Ready(ready) => Some(ready),
                };
                let (status, path) = match find_ticket_for_mutation(home, id) {
                    Ok(found) => found,
                    Err(FindTicketError::NotFound(message)) => {
                        out.err_line(&message);
                        return Ok(2);
                    }
                    Err(FindTicketError::Engine(error)) => return Err(error.into()),
                };
                if status != "open" {
                    out.err_line(&format!("cannot claim {id}: currently in {status}/"));
                    return Ok(1);
                }
                let (mut fm, body) = load_ticket(&path).map_err(|e| EngineError::new(e.type_name(), e.to_string()))?;
                let original = crate::fs::read_bytes(&path).map_err(EngineError::from)?;
                let new_path = move_ticket(home, &path, "claimed").map_err(EngineError::from)?;
                set_key(&mut fm, "status", "claimed");
                set_key(&mut fm, "claimed_by", CLAIMED_BY);
                set_key(&mut fm, "claimed_at", CLAIMED_AT);
                dump_ticket(&new_path, &fm, &body).map_err(EngineError::from)?;
                if let Some(ready) = ready {
                    let files = ClaimFiles { old: path, new: new_path, original };
                    if !claim_confirm(runner, home, out, &ready, &files)? {
                        out.err_line(&format!("claim race lost on {id} (board push 충돌·소유 미확정·롤백됨)"));
                        return Ok(1);
                    }
                }
                out.line(&format!("claimed {id} as {CLAIMED_BY}"));
                Ok(0)
            })
        })
    }

    /// 조립을 돌려 (종료 코드, 표준 오류).
    fn claim_with(runner: &dyn GitRunner, h: &GitHome, id: &str) -> (i32, String) {
        let (out, err) = captured();
        let code = assemble(runner, &h.home, &h.env, &out, id).unwrap_or_else(|e| panic!("엔진 오류: {e:?}"));
        (code, err.text())
    }

    fn claim(h: &GitHome) -> (i32, String) {
        claim_with(&RealGit::new(&h.env).unwrap(), h, "T-0001")
    }

    fn prefetch(h: &GitHome) -> Prefetch {
        claim_prefetch(&RealGit::new(&h.env).unwrap(), &h.home, &h.env, "T-0001").unwrap()
    }

    fn block_of(prefetch: Prefetch) -> ClaimBlock {
        match prefetch {
            Prefetch::Blocked(blocked) => blocked.block,
            other => panic!("막혀야 한다: {other:?}"),
        }
    }

    fn files_in(h: &GitHome, status: &str, prefix: &str) -> usize {
        std::fs::read_dir(h.board().join("tickets").join(status))
            .unwrap()
            .filter(|entry| entry.as_ref().unwrap().file_name().to_string_lossy().starts_with(prefix))
            .count()
    }

    fn remote_files(h: &GitHome) -> String {
        sh(&h.env, &h.remote, &["ls-tree", "-r", "--name-only", "main"])
    }

    /// claim 의 파일 쓰기만 흉내(open → claimed 이동, 원본 바이트).
    fn claim_move(h: &GitHome) -> ClaimFiles {
        let old = h.ticket("open", "T-0001-a.md");
        let new = h.ticket("claimed", "T-0001-a.md");
        let original = std::fs::read(&old).unwrap();
        std::fs::rename(&old, &new).unwrap();
        ClaimFiles { old, new, original }
    }

    fn porcelain(h: &GitHome) -> Vec<(String, String)> {
        pm_core::board_git_rules::parse_dirty_entries(&h.git(&["status", "--porcelain"]))
    }

    /// 무관한 미커밋 3종(staged, unstaged, untracked)과 기대 상태 코드.
    fn seed_dirty_three(h: &GitHome) -> Vec<(String, String)> {
        std::fs::write(h.ticket("open", "T-0003-staged.md"), "staged\n").unwrap();
        h.git(&["add", "--", "tickets/open/T-0003-staged.md"]);
        std::fs::write(h.board().join("notes.md"), "original\nunstaged edit\n").unwrap();
        std::fs::write(h.ticket("open", "T-0004-untracked.md"), "untracked\n").unwrap();
        vec![
            ("A ".into(), "tickets/open/T-0003-staged.md".into()),
            (" M".into(), "notes.md".into()),
            ("??".into(), "tickets/open/T-0004-untracked.md".into()),
        ]
    }

    fn head_files(h: &GitHome) -> Vec<String> {
        let out = h.git(&["show", "--no-renames", "--name-only", "--format=", "-z", "HEAD"]);
        let mut files: Vec<String> = out.split('\0').filter(|p| !p.is_empty()).map(str::to_string).collect();
        files.sort();
        files
    }

    /// 올리기 직전에 다른 clone 이 원격을 앞서게 하는 감싸개.
    fn racing_push<'a>(real: &'a RealGit<'a>, h: &GitHome, name: &'static str) -> Intercept<'a> {
        let (dir, remote) = (h.dir.path().to_path_buf(), h.remote.clone());
        Intercept::new(real).on(&["push"], move |inner, cwd, args| {
            advance_remote(&dir, &remote, name);
            inner.run(cwd, args, &[], Some(BOARD_GIT_TIMEOUT))
        })
    }

    fn real(h: &GitHome) -> RealGit<'_> {
        RealGit::new(&h.env).unwrap()
    }

    /// 다른 clone 에서 T-0001 을 claimed/ 로 옮긴다.
    fn other_claims(other: &Path) {
        std::fs::create_dir_all(other.join("tickets/claimed")).unwrap();
        std::fs::rename(other.join("tickets/open/T-0001-a.md"), other.join("tickets/claimed/T-0001-a.md")).unwrap();
    }

    // ── test_board_git_sync.py ─────────────────────────────────────────

    #[test]
    fn claim_strict_push_conflict_rolls_back_and_race_lost() {
        let h = GitHome::new();
        h.other_commit(other_claims, "other claims");
        let (code, err) = claim(&h);
        assert_eq!(code, 1, "{err}");
        assert!(err.contains("claim race lost on T-0001"), "{err}");
        assert_eq!(files_in(&h, "claimed", "T-0001"), 0, "우리 소유로 claimed/ 에 남으면 안 된다");
    }

    #[test]
    fn claim_strict_offline_fails_explicitly() {
        let h = GitHome::new();
        std::fs::remove_dir_all(&h.remote).unwrap();
        let (code, err) = claim(&h);
        assert_eq!(code, 1);
        assert!(err.starts_with("offline — board 도달 불가, T-0001 claim 불가"), "{err}");
        assert_eq!((files_in(&h, "open", "T-0001"), files_in(&h, "claimed", "T-0001")), (1, 0));
    }

    #[test]
    fn claim_confirm_push_nonff_rolls_back_scoped() {
        let h = GitHome::new();
        advance_remote(h.dir.path(), &h.remote, "other");
        let orig_head = h.head();
        let files = claim_move(&h);
        let up = board_git::upstream(&real(&h), &h.home).unwrap();
        let ready = ClaimReady { orig_head: orig_head.clone(), behind: Some(0), upstream: up };
        let (out, _) = captured();
        assert!(!claim_confirm(&real(&h), &h.home, &out, &ready, &files).unwrap());
        assert_eq!((files_in(&h, "open", "T-0001"), files_in(&h, "claimed", "T-0001")), (1, 0));
        assert_eq!(h.head(), h.remote_head(), "되돌린 뒤 원격 최신을 받아 와야 한다");
        assert_ne!(h.remote_head(), orig_head);
    }

    #[test]
    fn claim_strict_success_confirms_and_pushes() {
        let h = GitHome::new();
        let (code, err) = claim(&h);
        assert_eq!(code, 0, "{err}");
        let claimed = std::fs::read_to_string(h.ticket("claimed", "T-0001-a.md")).unwrap();
        assert!(claimed.contains(CLAIMED_BY));
        assert!(remote_files(&h).contains("tickets/claimed/T-0001-a.md"));
    }

    #[test]
    fn claim_confirm_commit_fail_rolls_back_despite_push_ok() {
        let h = GitHome::new();
        let orig_head = h.head();
        let files = claim_move(&h);
        let base = real(&h);
        let git = Intercept::new(&base).on(&["commit"], |_, _, _| {
            Ok(GitOutput { code: 1, stdout: String::new(), stderr: "simulated commit failure".into() })
        });
        let up = board_git::upstream(&base, &h.home).unwrap();
        let (out, _) = captured();
        let ready = ClaimReady { orig_head, behind: Some(0), upstream: up };
        assert!(!claim_confirm(&git, &h.home, &out, &ready, &files).unwrap());
        assert_eq!(git.count_prefix(&["push"]), 0, "커밋이 없으면 올리지 않는다");
        assert_eq!((files_in(&h, "open", "T-0001"), files_in(&h, "claimed", "T-0001")), (1, 0));
    }

    #[test]
    fn claim_confirm_commit_rc0_without_new_commit_rolls_back() {
        // 새 커밋은 종료 코드가 아니라 HEAD 전진으로 판정한다(민감도 9) — commit 이 0 을 내도 HEAD 가 그대로면 되돌린다.
        let h = GitHome::new();
        let orig_head = h.head();
        let files = claim_move(&h);
        let base = real(&h);
        let git = Intercept::new(&base).on(&["commit"], |_, _, _| Ok(GitOutput { code: 0, stdout: String::new(), stderr: String::new() }));
        let up = board_git::upstream(&base, &h.home).unwrap();
        let (out, _) = captured();
        let ready = ClaimReady { orig_head, behind: Some(0), upstream: up };
        assert!(!claim_confirm(&git, &h.home, &out, &ready, &files).unwrap());
        assert_eq!(git.count_prefix(&["push"]), 0);
        assert_eq!((files_in(&h, "open", "T-0001"), files_in(&h, "claimed", "T-0001")), (1, 0));
    }

    #[test]
    fn rollback_runs_every_step_after_failure() {
        // Python `claim_confirm_rollback_reset_throw_never_traceback` 앞 절반 — reset 실행 실패 뒤에도 모든 단계를 하고
        // 끝에 첫 실패를 엔진 오류로 올린다(다른 동작 10). update-index 실행 실패는 원인 줄로 붙는다.
        let h = GitHome::new();
        let orig_head = h.head();
        let files = claim_move(&h);
        let base = real(&h);
        let git = Intercept::new(&base)
            .on(&["push"], |_, _, _| Ok(GitOutput { code: 1, stdout: String::new(), stderr: "rejected".into() }))
            .on(&["reset"], |_, _, _| Err(GitError::Io(std::io::Error::other("simulated reset failure"))))
            .on(&["update-index"], |_, _, _| Err(GitError::Io(std::io::Error::other("simulated update-index failure"))));
        let up = board_git::upstream(&base, &h.home).unwrap();
        let (out, _) = captured();
        let ready = ClaimReady { orig_head: orig_head.clone(), behind: Some(0), upstream: up };
        let error = match claim_confirm(&git, &h.home, &out, &ready, &files) {
            Err(PmError::Engine(error)) => error,
            other => panic!("엔진 오류여야 한다: {other:?}"),
        };
        assert_eq!((error.kind.as_str(), error.detail.as_str()), ("OSError", "simulated reset failure"));
        assert_eq!(error.causes, ["OSError: simulated update-index failure"]);
        assert_eq!(files_in(&h, "open", "T-0001"), 1, "reset 실패 뒤에도 파일은 되돌린다");
        assert!(git.count_prefix(&["fetch"]) >= 1, "마지막 단계(받아 오기)까지 갔다");
        assert_ne!(h.head(), orig_head, "reset 은 실패했다");
    }

    #[test]
    fn claim_preserves_best_effort_backlog() {
        let h = GitHome::new();
        let ticket = h.ticket("open", "T-0005-t.md");
        std::fs::write(&ticket, "backlog\n").unwrap();
        let moved = h.dir.path().join("remote-moved");
        std::fs::rename(&h.remote, &moved).unwrap();
        let (out, _) = captured();
        crate::board_sync::sync_best_effort(&real(&h), &h.home, &h.env, &out, "new T-0005", &[ticket.clone()]).unwrap();
        std::fs::rename(&moved, &h.remote).unwrap();
        let (code, err) = claim(&h);
        assert_eq!(code, 0, "{err}");
        assert!(h.git(&["log", "--oneline"]).contains("new T-0005"));
        assert!(ticket.exists());
        let remote = remote_files(&h);
        assert!(remote.contains("tickets/open/T-0005-t.md") && remote.contains("tickets/claimed/T-0001-a.md"));
    }

    #[test]
    fn claim_prefetch_dirty_board_no_longer_blocks() {
        let h = GitHome::new();
        std::fs::write(h.ticket("open", "T-0001-a.md"), "edited\n").unwrap();
        match prefetch(&h) {
            Prefetch::Ready(ready) => assert_eq!(ready.orig_head, h.head()),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn claim_dirty_board_now_claims_and_leaves_dirty_untouched() {
        let h = GitHome::new();
        let other = h.ticket("open", "T-0002-other.md");
        std::fs::write(&other, "무관\n").unwrap();
        assert_eq!(claim(&h).0, 0);
        assert!(other.exists());
        let remote = remote_files(&h);
        assert!(remote.contains("tickets/claimed/T-0001-a.md") && !remote.contains("T-0002-other.md"));
    }

    #[test]
    fn claim_prefetch_fetch_failure_is_offline() {
        let h = GitHome::new();
        let base = real(&h);
        let git = Intercept::new(&base).on(&["fetch"], |_, _, _| Ok(GitOutput { code: 1, stdout: String::new(), stderr: String::new() }));
        let result = claim_prefetch(&git, &h.home, &h.env, "T-0001").unwrap();
        assert_eq!(block_of(result), ClaimBlock::Offline);
    }

    #[test]
    fn claim_prefetch_clean_success_returns_anchor() {
        let h = GitHome::new();
        let Prefetch::Ready(ready) = prefetch(&h) else { panic!("진행해야 한다") };
        assert_eq!(ready.orig_head, h.head());
        assert_eq!(ready.upstream.unwrap().merge_ref, "refs/heads/main");
    }

    #[test]
    fn pull_is_skipped_when_not_behind() {
        let h = GitHome::new();
        std::fs::write(h.ticket("open", "T-0001-a.md"), "edited\n").unwrap();
        let base = real(&h);
        let git = Intercept::new(&base).on(&["pull"], |_, _, _| panic!("behind 0 인데 pull --rebase 를 불렀다"));
        assert!(matches!(claim_prefetch(&git, &h.home, &h.env, "T-0001").unwrap(), Prefetch::Ready(_)));
    }

    #[test]
    fn claim_prefetch_detached_branches_not_offline() {
        let h = GitHome::new();
        h.git(&["checkout", "-q", "--detach"]);
        assert_eq!(block_of(prefetch(&h)), ClaimBlock::Detached);
    }

    #[test]
    fn claim_prefetch_detached_precedes_everything() {
        let h = GitHome::new();
        h.git(&["checkout", "-q", "--detach"]);
        std::fs::write(h.ticket("open", "T-0001-a.md"), "edited\n").unwrap();
        assert_eq!(block_of(prefetch(&h)), ClaimBlock::Detached);
    }

    #[test]
    fn claim_detached_prints_checkout_guidance_not_offline() {
        let h = GitHome::new();
        h.git(&["checkout", "-q", "--detach"]);
        let (code, err) = claim(&h);
        assert_eq!(code, 1);
        assert!(err.contains("detached HEAD") && err.contains("checkout"), "{err}");
        assert!(!err.contains("offline — board 도달 불가") && !err.contains("uncommitted"), "{err}");
        assert_eq!((files_in(&h, "open", "T-0001"), files_in(&h, "claimed", "T-0001")), (1, 0));
    }

    // ── test_board_claim_strict.py ─────────────────────────────────────

    #[test]
    fn claim_succeeds_with_unrelated_dirty_three_kinds() {
        let h = GitHome::new();
        let expected = seed_dirty_three(&h);
        assert_eq!(claim(&h).0, 0);
        let after = porcelain(&h);
        for entry in &expected {
            assert!(after.contains(entry), "{entry:?} → {after:?}");
        }
    }

    #[test]
    fn claim_commit_carries_only_the_ticket_paths() {
        let h = GitHome::new();
        seed_dirty_three(&h);
        assert_eq!(claim(&h).0, 0);
        assert_eq!(head_files(&h), ["tickets/claimed/T-0001-a.md", "tickets/open/T-0001-a.md"]);
        let remote = remote_files(&h);
        assert!(!remote.contains("T-0003-staged.md") && !remote.contains("T-0004-untracked.md"));
        assert!(!h.git(&["show", "HEAD:notes.md"]).contains("unstaged edit"));
    }

    #[test]
    fn gitattributes_backfill_rides_scoped_claim_commit() {
        let h = GitHome::with(false);
        assert_eq!(claim(&h).0, 0);
        assert!(head_files(&h).contains(&".gitattributes".to_string()));
        assert!(h.git(&["show", "HEAD:.gitattributes"]).contains("areas.md merge=union"));
    }

    #[test]
    fn user_edited_gitattributes_is_not_swept_into_mutation() {
        let h = GitHome::new();
        let attrs = h.board().join(".gitattributes");
        std::fs::write(&attrs, format!("{}*.md text eol=lf\n", std::fs::read_to_string(&attrs).unwrap())).unwrap();
        assert_eq!(claim(&h).0, 0);
        assert!(!head_files(&h).contains(&".gitattributes".to_string()));
        assert!(porcelain(&h).contains(&(" M".into(), ".gitattributes".into())));
    }

    #[test]
    fn rollback_preserves_unrelated_dirty_three_kinds() {
        let h = GitHome::new();
        let expected = seed_dirty_three(&h);
        let original = std::fs::read(h.ticket("open", "T-0001-a.md")).unwrap();
        let base = real(&h);
        let (code, err) = claim_with(&racing_push(&base, &h, "rb-other"), &h, "T-0001");
        assert_eq!(code, 1, "{err}");
        assert_eq!(err.lines().last().unwrap(), "claim race lost on T-0001 (board push 충돌·소유 미확정·롤백됨)");
        let after = porcelain(&h);
        for entry in &expected {
            assert!(after.contains(entry), "{entry:?} → {after:?}");
        }
        assert_eq!(std::fs::read_to_string(h.board().join("notes.md")).unwrap(), "original\nunstaged edit\n");
        assert_eq!(std::fs::read(h.ticket("open", "T-0001-a.md")).unwrap(), original);
        assert_eq!(files_in(&h, "claimed", "T-0001"), 0);
        let staged = h.git(&["diff", "--cached", "--name-only"]);
        assert!(!staged.contains("tickets/claimed/T-0001-a.md") && staged.contains("tickets/open/T-0003-staged.md"), "{staged}");
    }

    fn rollback_preserves_target_state(state: &str) {
        let h = GitHome::new();
        let (id, ticket) = if state == "untracked" {
            let ticket = h.ticket("open", "T-0010-t.md");
            std::fs::write(&ticket, crate::board_git::testhome::TICKET_TEXT.replace("T-0001", "T-0010")).unwrap();
            ("T-0010", ticket)
        } else {
            let ticket = h.ticket("open", "T-0001-a.md");
            std::fs::write(&ticket, format!("{}\n로컬 편집\n", std::fs::read_to_string(&ticket).unwrap())).unwrap();
            if state == "staged" {
                h.git(&["add", "--", "tickets/open/T-0001-a.md"]);
            }
            ("T-0001", ticket)
        };
        let before = h.status();
        let body_before = std::fs::read(&ticket).unwrap();
        let base = real(&h);
        let git = racing_push(&base, &h, "idx-other");
        assert_eq!(claim_with(&git, &h, id).0, 1);
        assert_eq!(h.status(), before, "{state}");
        assert_eq!(std::fs::read(&ticket).unwrap(), body_before);
    }

    #[test]
    fn rollback_preserves_claim_target_index_state() {
        for state in ["unstaged", "untracked", "staged"] {
            rollback_preserves_target_state(state);
        }
    }

    fn rollback_restores_absent_root_files(failure: &str) {
        let h = GitHome::with(false);
        let base = real(&h);
        let (dir, remote) = (h.dir.path().to_path_buf(), h.remote.clone());
        let git: Intercept = match failure {
            "commit" => {
                h.hook(&h.board_hooks(), "pre-commit", "exit 1");
                Intercept::new(&base)
            }
            "push-rejected" => Intercept::new(&base).on(&["push"], move |inner, cwd, args| {
                advance_remote(&dir, &remote, "root-rb-other");
                inner.run(cwd, args, &[], Some(BOARD_GIT_TIMEOUT))
            }),
            _ => Intercept::new(&base).on(&["push"], |_, cwd, args| timed_out(cwd, args, BOARD_GIT_TIMEOUT)),
        };
        assert_eq!(claim_with(&git, &h, "T-0001").0, 1, "{failure}");
        // 되돌리기의 호출(reset 포함)도 추가 환경 없이 돈다.
        assert_eq!(git.count_prefix(&["reset"]), usize::from(failure != "commit"), "{failure}");
        assert!(git.calls.borrow().iter().all(|(_, env)| env.is_empty()), "{failure}: {:?}", git.calls.borrow());
        for name in ROOT_FILES {
            assert!(!h.board().join(name).exists(), "{failure}: {name} 남음");
        }
        assert!(!porcelain(&h).iter().any(|(_, path)| ROOT_FILES.contains(&path.as_str())), "{failure}: {:?}", porcelain(&h));
        assert_eq!(files_in(&h, "open", "T-0001"), 1);
    }

    #[test]
    fn rollback_restores_absent_board_root_files() {
        for failure in ["commit", "push-rejected", "push-exception"] {
            rollback_restores_absent_root_files(failure);
        }
    }

    #[test]
    fn rollback_restores_preexisting_clean_gitattributes() {
        let h = GitHome::with(false);
        let attrs = h.board().join(".gitattributes");
        let original = b"*.md text eol=lf\n";
        std::fs::write(&attrs, original).unwrap();
        h.git(&["add", "--", ".gitattributes"]);
        h.git(&["commit", "-qm", "seed custom attributes"]);
        h.git(&["push", "-q", "origin", "main"]);
        let base = real(&h);
        assert_eq!(claim_with(&racing_push(&base, &h, "existing-other"), &h, "T-0001").0, 1);
        assert_eq!(std::fs::read(&attrs).unwrap(), original);
        assert!(!porcelain(&h).iter().any(|(_, path)| path == ".gitattributes"));
    }

    #[test]
    fn backfill_writes_exactly_the_bytes_rollback_expects() {
        for preexisting in [None, Some(b"*.md text eol=lf\n".as_slice())] {
            let h = GitHome::with(false);
            if let Some(bytes) = preexisting {
                std::fs::write(h.board().join(".gitattributes"), bytes).unwrap();
                h.git(&["add", "--", ".gitattributes"]);
                h.git(&["commit", "-qm", "seed custom attributes"]);
            }
            let record = root_files_record(&h.home).unwrap();
            let (out, _) = captured();
            let written = crate::board_root_files::ensure_root_files(&real(&h), &h.home, &out).map_err(StepError::into_engine).unwrap();
            assert_eq!(written, ROOT_FILES);
            for name in written {
                let expected = pm_core::board_git_rules::expected_backfill_state(name, &record.states[name]).unwrap();
                assert_eq!(std::fs::read(h.board().join(name)).unwrap(), expected.contents.unwrap(), "{name}");
            }
        }
    }

    #[test]
    fn rollback_removes_a_read_only_backfill_file() {
        let h = GitHome::with(false);
        let mut record = root_files_record(&h.home).unwrap();
        let attrs = h.board().join(".gitattributes");
        let expected = pm_core::board_git_rules::expected_backfill_state(".gitattributes", &record.states[".gitattributes"]).unwrap();
        std::fs::write(&attrs, expected.contents.unwrap()).unwrap();
        record.backfilled.push(".gitattributes");
        let mut permissions = std::fs::metadata(&attrs).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&attrs, permissions).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(h.board(), std::fs::Permissions::from_mode(0o500)).unwrap();
        }
        let (out, err) = captured();
        let restored = restore_root_files(&h.home, &out, &record);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(h.board(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        assert_eq!(restored.unwrap(), [".gitattributes"]);
        assert!(!attrs.exists());
        assert!(!err.text().contains("복원 실패"));
    }

    #[test]
    fn rollback_does_not_restore_root_file_without_backfill() {
        let h = GitHome::new();
        h.hook(&h.board_hooks(), "pre-commit", "printf '%s' '# hook-owned-after-snapshot' >> .gitattributes\ngit add -- .gitattributes\nexit 1");
        let (code, err) = claim(&h);
        assert_eq!(code, 1);
        assert!(std::fs::read_to_string(h.board().join(".gitattributes")).unwrap().contains("# hook-owned-after-snapshot"));
        assert!(porcelain(&h).iter().any(|(_, path)| path == ".gitattributes"));
        assert!(err.contains("claim race lost"), "{err}");
    }

    #[test]
    fn rollback_preserves_and_warns_on_post_backfill_root_edit() {
        let h = GitHome::with(false);
        std::fs::write(h.board().join(".gitignore"), pm_core::board_git_rules::GITIGNORE_BLOCK).unwrap();
        h.git(&["add", "--", ".gitignore"]);
        h.git(&["commit", "-qm", "ignore"]);
        h.hook(&h.board_hooks(), "pre-commit", "printf '%s' '# third-party-after-backfill' >> .gitattributes\ngit add -- .gitattributes\nexit 1");
        let (code, err) = claim(&h);
        assert_eq!(code, 1);
        let text = std::fs::read_to_string(h.board().join(".gitattributes")).unwrap();
        assert!(text.contains("areas.md merge=union") && text.contains("# third-party-after-backfill"));
        assert!(porcelain(&h).iter().any(|(_, path)| path == ".gitattributes"));
        assert!(err.contains("복사본을 뜬 뒤의 제3자 변경을 보존했다") && err.contains("덮어쓰지 않음"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn rollback_root_file_record_failure_is_engine_error() {
        // Python `rollback_warns_when_root_file_snapshot_capture_raises_oserror` — Rust 는 상태 기록 실패가 엔진 오류이고
        // 티켓 파일만 되돌린다(index 와 HEAD 는 그대로, 다른 동작 8).
        use std::os::unix::fs::PermissionsExt;
        let h = GitHome::new();
        let attrs = h.board().join(".gitattributes");
        std::fs::set_permissions(&attrs, std::fs::Permissions::from_mode(0o000)).unwrap();
        let head_before = h.head();
        let (out, _) = captured();
        let result = assemble(&real(&h), &h.home, &h.env, &out, "T-0001");
        std::fs::set_permissions(&attrs, std::fs::Permissions::from_mode(0o644)).unwrap();
        match result {
            Err(PmError::Engine(error)) => assert_eq!(error.kind, "PermissionError"),
            other => panic!("엔진 오류여야 한다: {other:?}"),
        }
        assert_eq!(h.head(), head_before);
        assert_eq!((files_in(&h, "open", "T-0001"), files_in(&h, "claimed", "T-0001")), (1, 0));
        assert_eq!(h.status(), "");
    }

    #[test]
    fn rollback_leaves_head_at_anchor_only_for_own_commit() {
        let h = GitHome::new();
        let orig_head = h.head();
        let files = claim_move(&h);
        std::fs::write(h.board().join("someone-else.md"), "theirs\n").unwrap();
        h.git(&["add", "-A", "--", "someone-else.md"]);
        h.git(&["commit", "-qm", "someone else's commit"]);
        let foreign = h.head();
        let record = root_files_record(&h.home).unwrap();
        let (out, _) = captured();
        let fake_commit = "0".repeat(40);
        let rollback = Rollback { orig_head: &orig_head, files: &files, claim_commit: Some(&fake_commit), index: None, record: &record, upstream: None };
        claim_rollback(&real(&h), &h.home, &out, &rollback).unwrap();
        assert_eq!(h.head(), foreign);
        assert!(h.board().join("someone-else.md").exists());
        assert!(files.old.exists() && !files.new.exists());
    }

    #[test]
    fn rollback_warns_when_refresh_pull_fails() {
        let h = GitHome::new();
        let collide = h.ticket("open", "T-0011-t.md");
        std::fs::write(&collide, "로컬 초안\n").unwrap();
        let base = real(&h);
        let (dir, remote) = (h.dir.path().to_path_buf(), h.remote.clone());
        let git = Intercept::new(&base).on(&["push"], move |inner, cwd, args| {
            let env = hermetic_env(&dir);
            let winner = dir.join("winner");
            sh(&env, &dir, &["clone", "-q", &crate::paths::display(&remote), &crate::paths::display(&winner)]);
            std::fs::create_dir_all(winner.join("tickets/open")).unwrap();
            std::fs::write(winner.join("tickets/open/T-0011-t.md"), "원격\n").unwrap();
            sh(&env, &winner, &["add", "-A"]);
            sh(&env, &winner, &["commit", "-qm", "winner adds T-0011"]);
            sh(&env, &winner, &["push", "-q", "origin", "main"]);
            inner.run(cwd, args, &[], Some(BOARD_GIT_TIMEOUT))
        });
        let (code, err) = claim_with(&git, &h, "T-0001");
        assert_eq!(code, 1);
        assert!(err.contains("로컬 board 뷰 stale") && err.contains("미커밋 파일이 통합을 막음") && err.contains("T-0011-t.md"), "{err}");
        assert_eq!(std::fs::read_to_string(&collide).unwrap(), "로컬 초안\n");
    }

    #[test]
    fn rollback_refreshes_local_view_to_winner() {
        let h = GitHome::new();
        let base = real(&h);
        let (dir, remote) = (h.dir.path().to_path_buf(), h.remote.clone());
        let git = Intercept::new(&base).on(&["push"], move |inner, cwd, args| {
            let env = hermetic_env(&dir);
            let winner = dir.join("winner");
            sh(&env, &dir, &["clone", "-q", &crate::paths::display(&remote), &crate::paths::display(&winner)]);
            std::fs::create_dir_all(winner.join("tickets/claimed")).unwrap();
            std::fs::rename(winner.join("tickets/open/T-0001-a.md"), winner.join("tickets/claimed/T-0001-a.md")).unwrap();
            sh(&env, &winner, &["add", "-A"]);
            sh(&env, &winner, &["commit", "-qm", "winner claims"]);
            sh(&env, &winner, &["push", "-q", "origin", "main"]);
            inner.run(cwd, args, &[], Some(BOARD_GIT_TIMEOUT))
        });
        let (code, err) = claim_with(&git, &h, "T-0001");
        assert_eq!(code, 1);
        assert_eq!((files_in(&h, "open", "T-0001"), files_in(&h, "claimed", "T-0001")), (0, 1));
        assert!(!err.contains("로컬 board 뷰 stale"), "{err}");
    }

    #[test]
    fn rollback_warns_loudly_when_view_cannot_refresh() {
        let h = GitHome::new();
        std::fs::write(h.board().join("notes.md"), "original\nmy edit\n").unwrap();
        let base = real(&h);
        let (code, err) = claim_with(&racing_push(&base, &h, "refresh2-other"), &h, "T-0001");
        assert_eq!(code, 1);
        assert!(err.contains(&pm_core::board_git_rules::stale_view_dirty_line(1)), "{err}");
        assert_eq!(std::fs::read_to_string(h.board().join("notes.md")).unwrap(), "original\nmy edit\n");
    }

    #[test]
    fn behind_plus_tracked_dirty_blocks_with_accurate_reason() {
        let h = GitHome::new();
        advance_remote(h.dir.path(), &h.remote, "other");
        std::fs::write(h.board().join("notes.md"), "original\nmy edit\n").unwrap();
        let (code, err) = claim(&h);
        assert_eq!(code, 1);
        assert!(err.contains("1 커밋") && err.contains("notes.md") && err.contains("offline 아님"), "{err}");
        assert!(!err.contains("offline — board 도달 불가"));
        assert_eq!(files_in(&h, "open", "T-0001"), 1);
    }

    #[test]
    fn dirty_diagnostics_lists_sample_and_total() {
        let h = GitHome::new();
        advance_remote(h.dir.path(), &h.remote, "other");
        std::fs::write(h.board().join("notes.md"), "original\nedit\n").unwrap();
        for n in 0..7 {
            std::fs::write(h.board().join(format!("scratch-{n}.md")), "x\n").unwrap();
        }
        let (code, err) = claim(&h);
        assert_eq!(code, 1);
        assert!(err.contains("미커밋 8건") && err.contains("외 3건"), "{err}");
    }

    #[test]
    fn untracked_path_conflict_is_dirty_not_offline() {
        let h = GitHome::new();
        h.other_commit(|other| std::fs::write(other.join("tickets/open/T-0008-t.md"), "원격\n").unwrap(), "other adds T-0008");
        let collide = h.ticket("open", "T-0008-t.md");
        std::fs::write(&collide, "내 로컬 초안\n").unwrap();
        assert_eq!(block_of(prefetch(&h)), ClaimBlock::Dirty);
        let (code, err) = claim(&h);
        assert_eq!(code, 1);
        assert!(!err.contains("offline — board 도달 불가") && err.contains("T-0008-t.md") && err.contains("옮겨라"), "{err}");
        assert_eq!(std::fs::read_to_string(&collide).unwrap(), "내 로컬 초안\n");
    }

    #[test]
    fn pull_failure_with_unreachable_remote_is_offline() {
        let h = GitHome::new();
        advance_remote(h.dir.path(), &h.remote, "realoff-other");
        let (remote, gone) = (h.remote.clone(), h.dir.path().join("gone"));
        let base = real(&h);
        let git = Intercept::new(&base).on(&["pull"], move |_, _, _| {
            std::fs::rename(&remote, &gone).unwrap();
            Ok(GitOutput { code: 1, stdout: String::new(), stderr: "could not read from remote repository".into() })
        });
        assert_eq!(block_of(claim_prefetch(&git, &h.home, &h.env, "T-0001").unwrap()), ClaimBlock::Offline);
        assert_eq!(files_in(&h, "open", "T-0001"), 1);
    }

    #[test]
    fn offline_wins_over_dirty_in_pull_failure_classification() {
        // 분류 순서(민감도 4): 원격에 닿지 않으면 미커밋이 있어도 offline 이다(받기 다시 시도가 미커밋 확인보다 앞).
        let h = GitHome::new();
        advance_remote(h.dir.path(), &h.remote, "order-other");
        std::fs::write(h.board().join("notes.md"), "original
my edit
").unwrap();
        let (remote, gone) = (h.remote.clone(), h.dir.path().join("gone"));
        let base = real(&h);
        let git = Intercept::new(&base).on(&["pull"], move |_, _, _| {
            std::fs::rename(&remote, &gone).unwrap();
            Ok(GitOutput { code: 1, stdout: String::new(), stderr: "could not read from remote repository".into() })
        });
        match claim_prefetch(&git, &h.home, &h.env, "T-0001").unwrap() {
            Prefetch::Blocked(blocked) => {
                assert_eq!(blocked.block, ClaimBlock::Offline);
                assert_eq!(blocked.dirty, [(" M".to_string(), "notes.md".to_string())], "미커밋 목록은 함께 실린다");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn unclassifiable_pull_failure_is_not_called_offline() {
        let h = GitHome::new();
        advance_remote(h.dir.path(), &h.remote, "unknown-other");
        let base = real(&h);
        let git = Intercept::new(&base).on(&["pull"], |_, _, _| {
            Ok(GitOutput { code: 1, stdout: String::new(), stderr: "fatal: refusing to merge unrelated histories".into() })
        });
        assert_eq!(block_of(claim_prefetch(&git, &h.home, &h.env, "T-0001").unwrap()), ClaimBlock::Integration);
        let (code, err) = claim_with(&git, &h, "T-0001");
        assert_eq!(code, 1);
        assert!(!err.contains("offline — board 도달 불가") && err.contains("네트워크는 정상") && err.contains("unrelated histories"), "{err}");
    }

    #[test]
    fn mid_rebase_is_first_check_and_advises_rebase() {
        let h = GitHome::new();
        h.git(&["checkout", "-q", "-b", "side"]);
        std::fs::write(h.board().join("notes.md"), "side\n").unwrap();
        h.git(&["commit", "-qam", "side edit"]);
        h.git(&["checkout", "-q", "main"]);
        std::fs::write(h.board().join("notes.md"), "main\n").unwrap();
        h.git(&["commit", "-qam", "main edit"]);
        let conflict = RealGit::new(&h.env).unwrap().run(h.board(), &["rebase", "side"], &[], None).unwrap();
        assert_ne!(conflict.code, 0);
        let head_before = h.head();
        let (code, err) = claim(&h);
        assert_eq!(code, 1);
        assert!(err.contains("rebase") && err.contains("--abort") && !err.contains("checkout <branch>"), "{err}");
        assert_eq!(h.head(), head_before);
    }

    #[test]
    fn missing_upstream_is_its_own_reason_not_offline() {
        // U 구성(원격은 있고 upstream 만 없음) — 로컬 claim 이 아니라 Python 과 같은 차단.
        let h = GitHome::new();
        h.git(&["branch", "--unset-upstream"]);
        assert_eq!(block_of(prefetch(&h)), ClaimBlock::NoUpstream);
        let (code, err) = claim(&h);
        assert_eq!(code, 1);
        assert!(err.contains("upstream") && err.contains("push -u") && !err.contains("offline — board 도달 불가"), "{err}");
    }

    #[test]
    fn remote_preemption_is_race_lost_without_local_change() {
        let h = GitHome::new();
        h.other_commit(other_claims, "other claims");
        let head_before = h.head();
        let (code, err) = claim(&h);
        assert_eq!(code, 1);
        assert!(err.contains("claim race lost") && err.contains("원격보다 1 커밋 뒤처진"), "{err}");
        assert_eq!(files_in(&h, "open", "T-0001"), 1);
        assert_eq!(h.head(), head_before);
    }

    #[test]
    fn push_timeout_after_remote_accepted_keeps_ownership() {
        let h = GitHome::new();
        let base = real(&h);
        let git = Intercept::new(&base).on(&["push"], |inner, cwd, args| {
            inner.run(cwd, args, &[], Some(BOARD_GIT_TIMEOUT))?;
            timed_out(cwd, args, BOARD_GIT_TIMEOUT)
        });
        let (code, err) = claim_with(&git, &h, "T-0001");
        assert_eq!(code, 0, "{err}");
        assert!(err.contains("board push 응답이 끊겼으나(timeout)"), "{err}");
        assert_eq!(files_in(&h, "claimed", "T-0001"), 1);
        assert!(remote_files(&h).contains("tickets/claimed/T-0001-a.md"));
    }

    #[test]
    fn push_timeout_then_unrelated_remote_commit_still_keeps_ownership() {
        let h = GitHome::new();
        let base = real(&h);
        let (dir, remote) = (h.dir.path().to_path_buf(), h.remote.clone());
        let git = Intercept::new(&base).on(&["push"], move |inner, cwd, args| {
            inner.run(cwd, args, &[], Some(BOARD_GIT_TIMEOUT))?;
            advance_remote(&dir, &remote, "d6c-other");
            timed_out(cwd, args, BOARD_GIT_TIMEOUT)
        });
        assert_eq!(claim_with(&git, &h, "T-0001").0, 0);
        assert_eq!(files_in(&h, "claimed", "T-0001"), 1);
    }

    #[test]
    fn push_timeout_without_remote_effect_rolls_back() {
        let h = GitHome::new();
        let base = real(&h);
        let git = Intercept::new(&base).on(&["push"], |_, cwd, args| timed_out(cwd, args, BOARD_GIT_TIMEOUT));
        assert_eq!(claim_with(&git, &h, "T-0001").0, 1);
        assert_eq!(files_in(&h, "open", "T-0001"), 1);
        assert!(!remote_files(&h).contains("tickets/claimed"));
    }

    #[test]
    fn board_git_lock_excludes_concurrent_holder() {
        let h = GitHome::new();
        let lock = board_git::lock_file(&h.home);
        board_git::board_git_lock(&h.home, &h.env, || {
            let other = std::fs::OpenOptions::new().read(true).write(true).open(&lock).unwrap();
            assert!(matches!(other.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
            Ok(())
        })
        .unwrap();
        let other = std::fs::OpenOptions::new().read(true).write(true).open(&lock).unwrap();
        other.try_lock().unwrap();
    }

    #[test]
    fn board_git_lock_is_noop_when_disabled() {
        let dir = crate::tempdir::TempDir::new();
        std::fs::create_dir_all(dir.path().join(".project_manager/wiki/tickets/open")).unwrap();
        let home = crate::paths::home_at(dir.path(), None, None).unwrap();
        let env = Env::capture();
        assert!(!board_git::enabled(&home, &env).unwrap());
        board_git::board_git_lock(&home, &env, || Ok(())).unwrap();
        assert!(!board_git::lock_file(&home).exists());
    }

    // ── 원격 없는 홈과 호출 목록 ──────────────────────────────────────

    #[test]
    fn no_remote_claim_commits_locally() {
        // 다른 동작 1: 원격 없는 board git 의 claim 은 커밋까지만 하고 성공한다(받기·올리기 없음).
        let h = GitHome::new();
        h.git(&["remote", "remove", "origin"]);
        let before = h.head();
        let base = real(&h);
        let git = Intercept::new(&base);
        let (code, err) = claim_with(&git, &h, "T-0001");
        assert_eq!((code, err.as_str()), (0, ""));
        assert_ne!(h.head(), before);
        assert_eq!(h.git(&["rev-list", "--count", &format!("{before}..HEAD")]).trim(), "1");
        assert_eq!(files_in(&h, "claimed", "T-0001"), 1);
        for network in ["fetch", "pull", "push", "ls-remote"] {
            assert_eq!(git.count_prefix(&[network]), 0, "로컬 claim 이 {network} 를 불렀다");
        }
        let calls: Vec<String> = git.calls.borrow().iter().map(|(args, _)| args[0].clone()).collect();
        assert_eq!(calls.len(), 13, "{calls:?}");
    }

    #[test]
    fn claim_success_calls_follow_design_order() {
        let h = GitHome::new();
        let base = real(&h);
        let git = Intercept::new(&base);
        assert_eq!(claim_with(&git, &h, "T-0001").0, 0);
        let calls: Vec<String> = git.calls.borrow().iter().map(|(args, _)| args[..args.len().min(2)].join(" ")).collect();
        assert_eq!(
            calls,
            [
                "rev-parse --git-path", "symbolic-ref -q", "rev-parse --abbrev-ref", "config --get-regexp", "fetch origin",
                "ls-tree -r", "rev-list --count", "rev-parse HEAD", "ls-files --stage", "rev-parse HEAD", "status --porcelain",
                "ls-files -z", "check-ignore --", "add -A", "commit -m", "rev-parse HEAD", "push",
            ]
        );
        // board git 호출에 표시 언어(`LC_ALL`)나 그 밖의 추가 환경을 정하지 않는다(PM 확인 5).
        assert!(git.calls.borrow().iter().all(|(_, env)| env.is_empty()), "{:?}", git.calls.borrow());
    }
}
