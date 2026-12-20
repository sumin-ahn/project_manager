//! board 루트 파일(`.gitattributes`·`.gitignore`) 보강과 그 되돌리기 (Python `infra/board_git.py` 의 루트 파일 부분).
//!
//! 보강은 없을 때만 블록을 덧붙이고(사용자 규칙 보존), 사용자 WIP(미추적·미커밋 변경·삭제 중)나 링크·비정규 파일이면 경고만
//! 내고 쓰지 않는다. Python 과 다른 곳: 확인·읽기·쓰기의 OS 오류는 엔진 오류이고(다른 동작 4·7), UTF-8 이 아닌 파일은 경고 한
//! 줄 뒤 건너뛴다(다른 동작 6).

use crate::board_git::{path_exists, IndexState};
use crate::fs::{append_atomic, force_unlink, is_absent, read_bytes, write_atomic, FsError};
use crate::git::GitRunner;
use crate::git_scope::{step_run, StepError};
use crate::out::Out;
use crate::paths::{areas_file, display};
use crate::stores::ROUNDS_DIRNAME;
use pm_core::board_git_rules::{
    board_gitattributes_declared, board_text_attr_targets, drafts_ignore_declared, expected_backfill_state,
    gitattributes_block, RootFileState, GITIGNORE_BLOCK, ROOT_FILES,
};
use pm_core::exit::EngineError;
use pm_core::home::Home;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// `ls-files --error-unmatch` 의 종료 코드 — 0 추적, 1 미추적.
const LS_FILES_TRACKED: i32 = 0;
const LS_FILES_UNTRACKED: i32 = 1;

/// claim 되돌리기의 루트 파일 소유 경계(`_BoardGitRootFilesSnapshot`) — 보강 전 상태, 이번에 보강한 파일, stage 직후 index.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RootFilesRecord {
    pub states: BTreeMap<&'static str, RootFileState>,
    pub backfilled: Vec<&'static str>,
    pub staged_index: Option<IndexState>,
}

/// 링크를 따라가지 않는 파일 종류. 없음은 None.
fn lstat(path: &Path) -> Result<Option<std::fs::Metadata>, FsError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if is_absent(&error) => Ok(None),
        Err(error) => Err(FsError::io(error, path)),
    }
}

/// 현재 워킹트리 상태 — 없음, 정규 파일 아님(바이트 없음), 정규 파일 바이트.
fn current_state(path: &Path) -> Result<RootFileState, FsError> {
    Ok(match lstat(path)? {
        None => RootFileState { existed: false, contents: None },
        Some(metadata) if !metadata.file_type().is_file() => RootFileState { existed: true, contents: None },
        Some(_) => RootFileState { existed: true, contents: Some(read_bytes(path)?) },
    })
}

/// Python 범용 개행 읽기(`\r\n`·`\r` → `\n`).
fn universal_newlines(text: String) -> String {
    if text.contains('\r') { text.replace("\r\n", "\n").replace('\r', "\n") } else { text }
}

/// `_board_git_root_file_backfill_target` — 덧붙여도 되는 루트 파일이면 (경로, 지금 글).
fn backfill_target(
    runner: &dyn GitRunner,
    home: &Home,
    out: &Out,
    name: &'static str,
    declared: &dyn Fn(&str) -> bool,
) -> Result<Option<(PathBuf, String)>, StepError> {
    assert!(ROOT_FILES.contains(&name), "board 루트 배포 파일 공용 목록 밖의 이름: {name}");
    let path = home.board_root.join(name);
    let info = lstat(&path)?;
    if let Some(metadata) = &info {
        if !metadata.file_type().is_file() {
            let kind = if metadata.file_type().is_symlink() { "symlink" } else { "비정규 파일" };
            out.err_line(&format!(
                "  ⚠ board {name} backfill 거부 — {kind} 이므로 안전하게 append 할 수 없다: {}",
                display(&path)
            ));
            return Ok(None);
        }
    }
    let text = match info {
        None => String::new(),
        Some(_) => match String::from_utf8(read_bytes(&path)?) {
            Ok(text) => universal_newlines(text),
            Err(_) => {
                out.err_line(&format!(
                    "  ⚠ board {name} backfill 거부 — UTF-8 이 아니라 규칙 선언 여부를 판정할 수 없다: {}",
                    display(&path)
                ));
                return Ok(None);
            }
        },
    };
    if declared(&text) {
        return Ok(None);
    }
    let tracked = step_run(runner, &home.board_root, &["ls-files", "--error-unmatch", "--", name])?;
    let dirty = step_run(runner, &home.board_root, &["status", "--porcelain", "-z", "-uall", "--", name])?;
    if !matches!(tracked.code, LS_FILES_TRACKED | LS_FILES_UNTRACKED) || dirty.code != 0 {
        out.err_line(&format!(
            "  ⚠ board {name} backfill 보류 — git 상태 확인 실패. 사용자 WIP를 mutation 커밋에 쓸어 담지 않도록 쓰지 않는다."
        ));
        return Ok(None);
    }
    let has_status = !dirty.stdout.is_empty();
    if info.is_none() {
        if tracked.code == LS_FILES_TRACKED || has_status {
            out.err_line(&format!(
                "  ⚠ board {name} backfill 보류 — 추적 파일의 삭제 WIP가 감지됐다. 사용자 삭제를 되돌리거나 mutation 커밋에 포함하지 않도록 파일을 만들지 않는다. {name} 변경을 직접 커밋하면 다음 mutation 이 필요한 규칙을 보강한다."
            ));
            return Ok(None);
        }
    } else if tracked.code != LS_FILES_TRACKED || has_status {
        let state = if tracked.code != LS_FILES_TRACKED { "git 미추적" } else { "미커밋 변경 있음" };
        out.err_line(&format!(
            "  ⚠ board {name} backfill 보류 — 기존 파일이 {state}. 사용자 WIP를 mutation 커밋에 쓸어 담지 않도록 쓰지 않는다. {name} 변경을 직접 커밋하면 다음 mutation 이 필요한 규칙을 보강한다."
        ));
        return Ok(None);
    }
    Ok(Some((path, text)))
}

/// 빈 줄 하나를 띄워 블록을 덧붙인다(줄바꿈 없이 끝난 파일도 붙지 않게).
fn append_block(path: &Path, text: &str, block: &str) -> Result<(), FsError> {
    let separator = if text.is_empty() {
        ""
    } else if text.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    };
    append_atomic(path, &format!("{separator}{block}"))
}

/// `_ensure_board_gitattributes` — board git 이고 areas.md 가 board 루트에 있을 때만.
fn ensure_gitattributes(runner: &dyn GitRunner, home: &Home, out: &Out) -> Result<bool, StepError> {
    let root = &home.board_root;
    if !path_exists(&root.join(".git"))? || areas_file(home)?.parent() != Some(root.as_path()) {
        return Ok(false);
    }
    let targets = board_text_attr_targets(ROUNDS_DIRNAME);
    let declared = |text: &str| board_gitattributes_declared(text, &targets);
    let Some((path, text)) = backfill_target(runner, home, out, ".gitattributes", &declared)? else { return Ok(false) };
    append_block(&path, &text, &gitattributes_block())?;
    Ok(true)
}

/// `_ensure_board_gitignore` — board git 일 때만.
fn ensure_gitignore(runner: &dyn GitRunner, home: &Home, out: &Out) -> Result<bool, StepError> {
    if !path_exists(&home.board_root.join(".git"))? {
        return Ok(false);
    }
    let Some((path, text)) = backfill_target(runner, home, out, ".gitignore", &drafts_ignore_declared)? else {
        return Ok(false);
    };
    append_block(&path, &text, GITIGNORE_BLOCK)?;
    Ok(true)
}

/// `_ensure_board_root_files` — 멱등 보강, 이번 호출이 실제로 쓴 이름만.
pub fn ensure_root_files(runner: &dyn GitRunner, home: &Home, out: &Out) -> Result<Vec<&'static str>, StepError> {
    let mut written = Vec::new();
    if ensure_gitattributes(runner, home, out)? {
        written.push(ROOT_FILES[0]);
    }
    if ensure_gitignore(runner, home, out)? {
        written.push(ROOT_FILES[1]);
    }
    Ok(written)
}

/// `_board_git_root_files_snapshot` — 보강 전 루트 파일 상태. OS 오류는 엔진 오류(다른 동작 8).
pub fn root_files_record(home: &Home) -> Result<RootFilesRecord, EngineError> {
    let mut states = BTreeMap::new();
    for name in ROOT_FILES {
        states.insert(name, current_state(&home.board_root.join(name))?);
    }
    Ok(RootFilesRecord { states, backfilled: Vec::new(), staged_index: None })
}

/// `_board_git_restore_root_files` — 이번에 보강한 파일만 원본으로. 원본·보강 결과 어느 쪽도 아니면 제3자 변경으로 보존한다.
/// 한 파일의 OS 오류는 남은 파일을 다 본 뒤 엔진 오류로 올린다(다른 동작 9, 뒤 오류는 원인 줄).
pub fn restore_root_files(home: &Home, out: &Out, record: &RootFilesRecord) -> Result<Vec<&'static str>, EngineError> {
    let mut restored = Vec::new();
    let mut failure: Option<EngineError> = None;
    for name in &record.backfilled {
        let path = home.board_root.join(name);
        let before = record.states.get(name);
        let expected = before.and_then(|before| expected_backfill_state(name, before));
        let (Some(before), Some(expected)) = (before, expected) else {
            out.err_line(&format!("  ⚠ board rollback 이 {name} backfill 원본을 확인하지 못해 덮어쓰지 않았다: {}", display(&path)));
            continue;
        };
        match restore_one(&path, before, &expected) {
            Ok(true) => restored.push(*name),
            Ok(false) => out.err_line(&format!(
                "  ⚠ board rollback 이 복사본을 뜬 뒤의 제3자 변경을 보존했다: {} (engine backfill/원본 어느 쪽과도 달라 덮어쓰지 않음).",
                display(&path)
            )),
            Err(error) => {
                let error = EngineError::from(error);
                failure = Some(match failure {
                    None => error,
                    Some(first) => first.caused_by(format!("{}: {}", error.kind, error.detail)),
                });
            }
        }
    }
    match failure {
        None => Ok(restored),
        Some(error) => Err(error),
    }
}

/// 한 파일 되돌리기 — 원본이면 그대로 참, 보강 결과면 원본으로 되돌리고 참, 그 밖이면 거짓(보존).
fn restore_one(path: &Path, before: &RootFileState, expected: &RootFileState) -> Result<bool, FsError> {
    let current = current_state(path)?;
    if current == *before {
        return Ok(true);
    }
    if current != *expected {
        return Ok(false);
    }
    match &before.contents {
        Some(contents) if before.existed => write_atomic(path, contents)?,
        _ => force_unlink(path, true)?,
    }
    Ok(true)
}

/// `_board_git_root_files_need_backfill` — draft 만 쓴 명령이 동기를 열어 루트 파일을 보강해야 하는가. board git 이 아니면 거짓.
/// 없음·정규 파일 아님·UTF-8 아님·규칙 빠짐은 참(보강 쪽이 쓰거나 경고한다). 그 밖의 OS 오류는 엔진 오류다(Python 은 참으로
/// 접는다, 다른 동작 9).
pub fn root_files_need_backfill(home: &Home) -> Result<bool, EngineError> {
    let root = &home.board_root;
    if !path_exists(&root.join(".git"))? {
        return Ok(false);
    }
    let targets = board_text_attr_targets(ROUNDS_DIRNAME);
    for name in ROOT_FILES {
        let path = root.join(name);
        match lstat(&path)? {
            Some(metadata) if metadata.file_type().is_file() => {}
            _ => return Ok(true),
        }
        let bytes = match read_bytes(&path) {
            Ok(bytes) => bytes,
            Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(true),
            Err(error) => return Err(error.into()),
        };
        let Ok(text) = String::from_utf8(bytes) else { return Ok(true) };
        let text = universal_newlines(text);
        let declared = match name {
            ".gitattributes" => board_gitattributes_declared(&text, &targets),
            ".gitignore" => drafts_ignore_declared(&text),
            other => unreachable!("board 루트 파일 목록 밖의 이름: {other}"),
        };
        if !declared {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    //! `test_board_draft_gitignore.py` 와 `test_board_claim_strict.py` 의 루트 파일 시험.
    use super::*;
    use crate::board_git::stage_and_commit;
    use crate::board_git::testhome::GitHome;
    use crate::git::RealGit;
    use crate::board_git::testhome::captured;
    use crate::paths::home_at;
    use pm_core::board_git_rules::drafts_ignore_declared;
    use pm_core::board_git_rules::gitattributes_text_eol_attrs;

    fn run_ensure(h: &GitHome) -> (Vec<&'static str>, String) {
        let (out, err) = captured();
        let wrote = ensure_root_files(&RealGit::new(&h.env).unwrap(), &h.home, &out).map_err(StepError::into_engine).unwrap();
        (wrote, err.text())
    }

    fn ensure_gitignore_only(h: &GitHome) -> (bool, String) {
        let (out, err) = captured();
        let wrote = ensure_gitignore(&RealGit::new(&h.env).unwrap(), &h.home, &out).map_err(StepError::into_engine).unwrap();
        (wrote, err.text())
    }

    fn commit_ticket_edit(h: &GitHome) -> (bool, String) {
        let ticket = h.ticket("open", "T-0001-a.md");
        std::fs::write(&ticket, format!("{}\nedited\n", std::fs::read_to_string(&ticket).unwrap())).unwrap();
        let (out, err) = captured();
        let sc = stage_and_commit(&RealGit::new(&h.env).unwrap(), &h.home, &out, "mutation", &[ticket], &mut Vec::new(), None)
            .map_err(StepError::into_engine)
            .unwrap();
        (sc.committed, err.text())
    }

    fn head_files(h: &GitHome) -> Vec<String> {
        h.git(&["ls-tree", "-r", "--name-only", "HEAD"]).lines().map(str::to_string).collect()
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn ensure_noop_on_legacy_inline() {
        let dir = crate::tempdir::TempDir::new();
        std::fs::create_dir_all(dir.path().join(".project_manager/wiki/tickets/open")).unwrap();
        let home = home_at(dir.path(), None, None).unwrap();
        let git = crate::git::scripted::ScriptedGit::new();
        let (out, _) = captured();
        assert!(ensure_root_files(&git, &home, &out).map_err(StepError::into_engine).unwrap().is_empty());
        assert!(!dir.path().join(".project_manager/wiki/.gitignore").exists());
        assert!(git.calls.borrow().is_empty());
    }

    #[test]
    fn ensure_creates_gitignore_in_board_git() {
        let h = GitHome::with(false);
        assert!(ensure_gitignore_only(&h).0);
        let text = read(&h.board().join(".gitignore"));
        assert!(drafts_ignore_declared(&text) && text.contains("tickets/.drafts/"));
    }

    #[test]
    fn ensure_backfills_when_entry_missing() {
        let h = GitHome::with(false);
        let custom = "# 채택자 규칙\n*.local\nscratch/\n";
        std::fs::write(h.board().join(".gitignore"), custom).unwrap();
        h.git(&["add", "--", ".gitignore"]);
        h.git(&["commit", "-qm", "seed ignore"]);
        assert!(ensure_gitignore_only(&h).0);
        let text = read(&h.board().join(".gitignore"));
        assert!(text.starts_with(custom) && drafts_ignore_declared(&text));
    }

    #[test]
    fn ensure_is_idempotent_no_duplicate_line() {
        let h = GitHome::with(false);
        assert!(ensure_gitignore_only(&h).0);
        let first = read(&h.board().join(".gitignore"));
        assert!(!ensure_gitignore_only(&h).0);
        let second = read(&h.board().join(".gitignore"));
        assert_eq!(second, first);
        assert_eq!(second.matches("tickets/.drafts/\n").count(), 1);
    }

    #[test]
    fn ensure_respects_existing_custom_form() {
        let h = GitHome::with(false);
        std::fs::write(h.board().join(".gitignore"), ".drafts/\n").unwrap();
        assert!(!ensure_gitignore_only(&h).0);
        assert_eq!(read(&h.board().join(".gitignore")), ".drafts/\n");
    }

    #[test]
    fn ensure_respects_negated_declaration() {
        let h = GitHome::with(false);
        std::fs::write(h.board().join(".gitignore"), "*.tmp\n!tickets/.drafts/\n").unwrap();
        assert!(!ensure_gitignore_only(&h).0);
        assert_eq!(read(&h.board().join(".gitignore")), "*.tmp\n!tickets/.drafts/\n");
    }

    #[test]
    fn ensure_appends_cleanly_when_file_lacks_trailing_newline() {
        let h = GitHome::with(false);
        std::fs::write(h.board().join(".gitignore"), "*.local").unwrap();
        h.git(&["add", "--", ".gitignore"]);
        h.git(&["commit", "-qm", "seed ignore"]);
        assert!(ensure_gitignore_only(&h).0);
        let text = read(&h.board().join(".gitignore"));
        assert!(text.contains("*.local\n") && drafts_ignore_declared(&text));
    }

    #[test]
    fn ensure_root_files_reports_only_what_it_wrote() {
        let h = GitHome::with(false);
        assert_eq!(run_ensure(&h).0, [".gitattributes", ".gitignore"]);
        assert!(run_ensure(&h).0.is_empty());
    }

    #[test]
    fn missing_rule_in_dirty_gitignore_is_not_appended_or_committed() {
        let h = GitHome::with(false);
        let ignore = h.board().join(".gitignore");
        let committed = "# 채택자 기본 규칙\n*.local\n";
        std::fs::write(&ignore, committed).unwrap();
        h.git(&["add", "--", ".gitignore"]);
        h.git(&["commit", "-qm", "seed ignore"]);
        let wip = format!("{committed}# 아직 작업 중\n*.wip\n");
        std::fs::write(&ignore, &wip).unwrap();
        let (wrote, err) = ensure_gitignore_only(&h);
        assert!(!wrote);
        assert_eq!(read(&ignore), wip);
        assert!(err.contains("사용자 WIP"), "{err}");
        assert!(commit_ticket_edit(&h).0);
        assert_eq!(h.git(&["show", "HEAD:.gitignore"]), committed);
        assert_eq!(h.git(&["status", "--porcelain", "--", ".gitignore"]).trim_end(), " M .gitignore");
    }

    #[test]
    fn staged_gitignore_deletion_is_preserved_without_backfill() {
        let h = GitHome::with(false);
        let custom = "# 채택자 기본 규칙\n*.local\n";
        std::fs::write(h.board().join(".gitattributes"), gitattributes_block()).unwrap();
        std::fs::write(h.board().join(".gitignore"), custom).unwrap();
        h.git(&["add", "--", ".gitattributes", ".gitignore"]);
        h.git(&["commit", "-qm", "seed root files"]);
        h.git(&["rm", "-q", "--cached", "--", ".gitignore"]);
        let (committed, err) = commit_ticket_edit(&h);
        assert!(committed);
        assert_eq!(read(&h.board().join(".gitignore")), custom);
        assert_eq!(h.git(&["show", "HEAD:.gitignore"]), custom);
        assert!(!h.git(&["show", "--name-only", "--format=", "HEAD"]).lines().any(|l| l == ".gitignore"));
        assert!(err.contains("사용자 WIP"), "{err}");
    }

    #[test]
    fn worktree_gitignore_deletion_is_preserved_without_backfill() {
        let h = GitHome::with(false);
        let custom = "# 채택자 기본 규칙\n*.local\n";
        std::fs::write(h.board().join(".gitattributes"), gitattributes_block()).unwrap();
        std::fs::write(h.board().join(".gitignore"), custom).unwrap();
        h.git(&["add", "--", ".gitattributes", ".gitignore"]);
        h.git(&["commit", "-qm", "seed root files"]);
        std::fs::remove_file(h.board().join(".gitignore")).unwrap();
        let (committed, err) = commit_ticket_edit(&h);
        assert!(committed);
        assert!(!h.board().join(".gitignore").exists());
        assert_eq!(h.git(&["show", "HEAD:.gitignore"]), custom);
        assert!(!h.git(&["show", "--name-only", "--format=", "HEAD"]).lines().any(|l| l == ".gitignore"));
        assert!(err.contains("삭제 WIP") && err.contains(".gitignore"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn symlink_gitignore_is_rejected_without_following_target() {
        let h = GitHome::with(false);
        let outside = h.dir.path().join("outside-ignore");
        std::fs::write(&outside, "*.outside\n").unwrap();
        std::os::unix::fs::symlink(&outside, h.board().join(".gitignore")).unwrap();
        let (wrote, err) = ensure_gitignore_only(&h);
        assert!(!wrote);
        assert_eq!(read(&outside), "*.outside\n");
        assert!(err.contains("symlink"), "{err}");
    }

    #[test]
    fn non_regular_gitignore_is_rejected_loudly() {
        let h = GitHome::with(false);
        std::fs::create_dir(h.board().join(".gitignore")).unwrap();
        let (wrote, err) = ensure_gitignore_only(&h);
        assert!(!wrote);
        assert!(h.board().join(".gitignore").is_dir());
        assert!(err.contains("비정규 파일"), "{err}");
    }

    #[test]
    fn backfill_rides_scoped_mutation_commit() {
        let h = GitHome::with(false);
        assert!(commit_ticket_edit(&h).0);
        let tracked = head_files(&h);
        assert!(tracked.contains(&".gitignore".to_string()) && tracked.contains(&".gitattributes".to_string()));
        assert!(drafts_ignore_declared(&h.git(&["show", "HEAD:.gitignore"])));
        assert_eq!(h.git(&["status", "--porcelain"]).trim(), "");
    }

    #[test]
    fn user_edited_gitignore_is_not_swept_into_mutation() {
        let h = GitHome::new();
        std::fs::write(h.board().join(".gitignore"), format!("{GITIGNORE_BLOCK}# 작업 중인 내 규칙\n*.wip\n")).unwrap();
        assert!(commit_ticket_edit(&h).0);
        assert!(!h.git(&["show", "HEAD:.gitignore"]).contains("*.wip"));
        assert_eq!(h.git(&["status", "--porcelain", "--", ".gitignore"]).trim_end(), " M .gitignore");
    }

    #[test]
    fn backfill_commit_excludes_drafts() {
        let h = GitHome::with(false);
        let drafts = h.board().join("tickets/.drafts");
        std::fs::create_dir_all(&drafts).unwrap();
        std::fs::write(drafts.join("T-9999-draft.md"), "초안\n").unwrap();
        assert!(commit_ticket_edit(&h).0);
        let tracked = head_files(&h);
        assert!(tracked.contains(&".gitignore".to_string()));
        assert!(!tracked.iter().any(|t| t.starts_with("tickets/.drafts")), "{tracked:?}");
    }

    #[test]
    fn non_utf8_root_file_warns_and_skips() {
        // Python `ensure_fail_soft_on_non_utf8_gitignore` — Rust 는 경고 한 줄 뒤 건너뛴다(다른 동작 6).
        let h = GitHome::with(false);
        let raw = b"\xff\xfe tickets/.drafts/\n";
        std::fs::write(h.board().join(".gitignore"), raw).unwrap();
        let (wrote, err) = ensure_gitignore_only(&h);
        assert!(!wrote);
        assert_eq!(std::fs::read(h.board().join(".gitignore")).unwrap(), raw);
        let path = display(&h.board().join(".gitignore"));
        assert_eq!(err, format!("  ⚠ board .gitignore backfill 거부 — UTF-8 이 아니라 규칙 선언 여부를 판정할 수 없다: {path}\n"));
        assert!(commit_ticket_edit(&h).0, "커밋은 그대로 간다");
    }

    #[test]
    fn draft_disappears_from_untracked_observation() {
        let h = GitHome::with(false);
        let drafts = h.board().join("tickets/.drafts");
        std::fs::create_dir_all(&drafts).unwrap();
        std::fs::write(drafts.join("T-9999-draft.md"), "초안\n").unwrap();
        let before = h.git(&["ls-files", "--others", "--exclude-standard"]);
        assert!(before.lines().any(|p| p.starts_with("tickets/.drafts/")), "{before}");
        assert!(commit_ticket_edit(&h).0);
        assert_eq!(h.git(&["ls-files", "--others", "--exclude-standard"]), "");
        assert_eq!(h.git(&["status", "--porcelain"]).trim(), "");
        assert!(drafts.join("T-9999-draft.md").is_file());
    }

    #[test]
    fn handoff_dirty_check_sees_no_draft_residue() {
        // Python `pm_handoff_dirty_check_sees_no_draft_residue` 를 board git `status` 로(그 검사 함수는 그 단계 몫).
        let h = GitHome::with(false);
        let drafts = h.board().join("tickets/.drafts");
        std::fs::create_dir_all(&drafts).unwrap();
        std::fs::write(drafts.join("T-9999-draft.md"), "초안\n").unwrap();
        assert!(h.git(&["status", "--porcelain", "--untracked-files=all"]).contains("tickets/.drafts/"));
        assert!(commit_ticket_edit(&h).0);
        assert_eq!(h.git(&["status", "--porcelain", "--untracked-files=all"]), "");
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_root_file_is_engine_error() {
        // 다른 동작 4: 읽기 OS 오류는 엔진 오류(Python 은 조용히 보강하지 않는다).
        use std::os::unix::fs::PermissionsExt;
        let h = GitHome::with(false);
        let ignore = h.board().join(".gitignore");
        std::fs::write(&ignore, "*.local\n").unwrap();
        std::fs::set_permissions(&ignore, std::fs::Permissions::from_mode(0o000)).unwrap();
        let (out, _) = captured();
        let result = ensure_root_files(&RealGit::new(&h.env).unwrap(), &h.home, &out);
        std::fs::set_permissions(&ignore, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(result.unwrap_err().into_engine().kind, "PermissionError");
    }

    #[cfg(unix)]
    #[test]
    fn append_failure_is_engine_error() {
        // 다른 동작 7: 덧붙이기 쓰기 실패는 엔진 오류(Python 은 조용히 거짓).
        use std::os::unix::fs::PermissionsExt;
        let h = GitHome::with(false);
        std::fs::set_permissions(h.board(), std::fs::Permissions::from_mode(0o555)).unwrap();
        let (out, _) = captured();
        let result = ensure_gitignore(&RealGit::new(&h.env).unwrap(), &h.home, &out);
        std::fs::set_permissions(h.board(), std::fs::Permissions::from_mode(0o755)).unwrap();
        match result {
            Err(StepError::Failed(error)) => assert_eq!(error.kind, "PermissionError"),
            other => panic!("엔진 오류여야 한다: {other:?}"),
        }
    }

    #[test]
    fn restore_root_files_keeps_third_party_edit_and_restores_own() {
        let h = GitHome::with(false);
        let mut record = root_files_record(&h.home).unwrap();
        let wrote = run_ensure(&h).0;
        record.backfilled.extend(wrote);
        std::fs::write(h.board().join(".gitattributes"), "남이 고침\n").unwrap();
        let (out, err) = captured();
        let restored = restore_root_files(&h.home, &out, &record).unwrap();
        assert_eq!(restored, [".gitignore"]);
        assert!(!h.board().join(".gitignore").exists());
        assert_eq!(read(&h.board().join(".gitattributes")), "남이 고침\n");
        assert!(err.text().contains("제3자 변경을 보존"));
    }

    /// 엔진이 텍스트 LF 를 거는 확장자 — 배포 블록의 `*.<확장자> text eol=lf` 줄에서 뽑는다(손으로 다시 적지 않는다).
    fn lf_extensions() -> Vec<String> {
        pm_core::board_git_rules::gitattributes_block()
            .lines()
            .filter_map(|line| line.strip_prefix("*.").and_then(|rest| rest.strip_suffix(" text eol=lf")))
            .map(str::to_string)
            .collect()
    }

    fn lf_declaration(pattern: &str, attrs: &str) -> String {
        lf_extensions().iter().map(|extension| format!("{} {attrs}\n", pattern.replace("{extension}", extension))).collect()
    }

    /// `git check-attr text eol -- <대상>` 실측 → 대상마다 (text, eol).
    fn check_attr_text_eol(h: &GitHome, targets: &[String]) -> Vec<(String, String)> {
        let mut args = vec!["check-attr", "text", "eol", "--"];
        args.extend(targets.iter().map(String::as_str));
        let out = h.git(&args);
        targets
            .iter()
            .map(|target| {
                let value = |attr: &str| {
                    out.lines()
                        .find_map(|line| line.strip_prefix(&format!("{target}: {attr}: ")))
                        .unwrap_or_else(|| panic!("check-attr 줄 없음: {target} {attr}\n{out}"))
                        .to_string()
                };
                (value("text"), value("eol"))
            })
            .collect()
    }

    /// 상태 폴더 × 확장자와 board 뿌리 직계 대상(라운드 자리 뺌, Python `_BOARD_TEXT_ATTR_TARGETS`).
    fn status_and_root_targets() -> Vec<String> {
        let rounds = format!("tickets/{ROUNDS_DIRNAME}/");
        board_text_attr_targets(ROUNDS_DIRNAME).into_iter().filter(|target| !target.starts_with(&rounds)).collect()
    }

    /// 실제 git 판정도 보강 뒤 board 의 엔진 소유 텍스트 전부(라운드 자리 포함)를 text+LF 로 읽는다(Python
    /// `test_check_attr_resolves_engine_text_lf_after_backfill`).
    #[test]
    fn check_attr_resolves_engine_text_lf_after_backfill() {
        let h = GitHome::with(false);
        let targets = board_text_attr_targets(ROUNDS_DIRNAME);
        assert!(targets.len() > 4, "{targets:?}");
        let unspecified = ("unspecified".to_string(), "unspecified".to_string());
        assert!(check_attr_text_eol(&h, &targets).iter().all(|pair| *pair == unspecified));
        assert!(run_ensure(&h).0.contains(&".gitattributes"));
        let lf = ("set".to_string(), "lf".to_string());
        assert!(check_attr_text_eol(&h, &targets).iter().all(|pair| *pair == lf), "{:?}", check_attr_text_eol(&h, &targets));
    }

    /// 엔진의 내용 판정이 실제 git `check-attr` 와 같다. 부정 패턴이 든 선언은 엔진이 보수로 판정해, 배포됐다고 읽었으면
    /// git 도 LF 여야 한다(Python `test_engine_pattern_judgment_matches_check_attr_on_widened_targets`).
    #[test]
    fn engine_pattern_judgment_matches_check_attr_on_widened_targets() {
        let h = GitHome::with(false);
        let targets = status_and_root_targets();
        let both = lf_declaration("*.{extension}", "text eol=lf") + &lf_declaration("*.{extension}", "eol=crlf");
        let exact = [
            pm_core::board_git_rules::gitattributes_block(),
            lf_declaration("*.{extension}", "text eol=lf"),
            lf_declaration("tickets/**/*.{extension}", "text eol=lf"),
            lf_declaration("/tickets/open/*.{extension}", "text eol=lf"),
            "* text=auto eol=lf\n".to_string(),
            both,
        ];
        let conservative = [lf_declaration("*.{extension}", "text eol=lf") + "!tickets/done/*.md -text\n"];
        let as_git = |value: Option<String>| match value.as_deref() {
            None => "unspecified".to_string(),
            Some("") => "unset".to_string(),
            Some(other) => other.to_string(),
        };
        for (declaration, is_exact) in exact.iter().map(|d| (d, true)).chain(conservative.iter().map(|d| (d, false))) {
            std::fs::write(h.board().join(".gitattributes"), declaration).unwrap();
            let actual = check_attr_text_eol(&h, &targets);
            for (target, git) in targets.iter().zip(actual) {
                let (text, eol) = gitattributes_text_eol_attrs(declaration, &[target.as_str()]);
                let declared_lf = matches!(text.as_deref(), Some("set" | "auto")) && eol.as_deref() == Some("lf");
                if is_exact {
                    assert_eq!((as_git(text), as_git(eol)), git, "{target} · {declaration:?}");
                } else if declared_lf {
                    assert!(git.1 == "lf" && (git.0 == "set" || git.0 == "auto"), "거짓 정상: {target} · {declaration:?} · {git:?}");
                }
            }
        }
    }

    /// 상태 폴더와 board 뿌리 직계만 덮은 선언에서 git 자신도 라운드 자리를 미지정으로 읽는다(Python
    /// `test_git_agrees_the_rounds_path_is_not_covered_by_status_patterns`).
    #[test]
    fn git_agrees_the_rounds_path_is_not_covered_by_status_patterns() {
        let h = GitHome::with(false);
        let rounds = format!("tickets/{ROUNDS_DIRNAME}/");
        let probe = board_text_attr_targets(ROUNDS_DIRNAME).into_iter().find(|target| target.starts_with(&rounds)).expect("라운드 자리");
        let mut declaration = String::new();
        for status in pm_core::ticket_rules::STATUS_DIRS.iter().copied().chain([".drafts"]) {
            declaration.push_str(&lf_declaration(&format!("tickets/{status}/*.{{extension}}"), "text eol=lf"));
        }
        declaration.push_str(&lf_declaration("/*.{extension}", "text eol=lf"));
        std::fs::write(h.board().join(".gitattributes"), &declaration).unwrap();
        assert_eq!(h.git(&["check-attr", "eol", "--", &probe]).trim(), format!("{probe}: eol: unspecified"));
        let status_target = &status_and_root_targets()[0];
        assert_eq!(h.git(&["check-attr", "eol", "--", status_target]).trim(), format!("{status_target}: eol: lf"));
        // 엔진 판정도 같다: 라운드 자리에는 eol 이 걸리지 않는다.
        assert_eq!(gitattributes_text_eol_attrs(&declaration, &[probe.as_str()]), (None, None));
    }
}
