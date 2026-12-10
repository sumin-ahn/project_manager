//! Rust 판 슬롯 git 조작 구동기 (Python 쪽은 `tools/twoway/slot_git_drive.py`, 출력이 같다. T-1114 설계 13장).
//!
//! 사용: slot_git_drive --home <홈 뿌리> --repo <이름> --out <결과 파일>
//!
//! 홈에는 `.repos/<이름>.git`(원본의 bare clone, `refs/remotes/origin/*` 받기 끝남)이 있어야 한다. 단계를 차례로 돌리고 단계마다
//! 결과를 JSON 한 줄(`{"step", "value"}` 또는 `{"step", "raise", "text"}`, 엔진이 표준 오류에 쓴 글이 있으면 `"stderr"`)로 결과
//! 파일에 쓴다. 단계 사이의 준비 git 은 엔진 밖에서 같은 명령으로 돈다. 시각은 2026-12-10T00:00:00Z·현지 +09:00 로 고정한다.
//! 거부(`SlotFoldersRefused`)와 `BranchParentError` 밖의 엔진 오류는 `[엔진 오류] …` 줄과 종료 코드 1 이다.

use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::slot_git_rules::branch_stash_count;
use pm_core::worktree_records::{GitWorktree, Lease, SubmoduleStatus};
use pm_infra::branch_store::{
    branch_checked_out_elsewhere, branch_children, branch_df_conflict, branch_protected_upstream,
    clear_preserved_branch, delete_branch_by_rule, local_branch_exists, non_branch_ref_kind, origin_or_local_base_ref,
    parent_ref, preserved_branches, read_branch_parent, record_branch_parent, record_preserved_branch, resolve_base_commit,
    slot_parent_status, stash_subjects, BranchDeletion, SharedLookups,
};
use pm_infra::clock::{Clock, UtcInstant};
use pm_infra::ctx::Ctx;
use pm_infra::env::Env;
use pm_infra::git::{env_git_timeout, GIT_TIMEOUT_VAR, SUBMODULE_GIT_TIMEOUT_DEFAULT, SUBMODULE_TIMEOUT_VAR, WORKTREE_GIT_TIMEOUT_DEFAULT, GitRunner, RealGit, CLONE_GIT_TIMEOUT};
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::{bare_repo_path, display, home_at, slot_path};
use pm_infra::pool_store::{with_lease_lock, write_leases};
use pm_infra::slot_snapshot::record_git_snapshot;
use pm_infra::sparse_checkout::{
    checkout_folders, index_gitlink_tags, require_clean_for_folders, require_sparse_git, require_tree_folders,
    run_sparse_checkout, slot_folders,
};
use pm_infra::submodule_git::{checkout, resync_submodules_selective, submodule_statuses};
use pm_infra::worktree_git::{
    current_branch, git_slot_numbers, is_dirty, is_valid_bare, list_git_worktrees, rollback_worktree, worktree_registered,
    SlotGit, SlotGitError,
};
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;

/// 2026-12-10T00:00:00Z 와 현지 +09:00.
const FIXED_SECONDS: i64 = 1_796_860_800;
const FIXED_OFFSET_SECONDS: i32 = 9 * 3600;
const FOLDERS: [&str; 3] = ["a", "한글 폴더", "sp ace"];
const REFUSED_FOLDERS: [&str; 3] = ["top.txt", "vendor/sub", "nope"];

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> UtcInstant {
        UtcInstant { secs: FIXED_SECONDS, micros: 0 }
    }

    fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
        Ok(FIXED_OFFSET_SECONDS)
    }
}

/// 엔진이 표준 오류에 쓴 글을 단계마다 모은다.
#[derive(Clone, Default)]
struct Buffer(Rc<RefCell<Vec<u8>>>);

impl Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Buffer {
    fn take(&self) -> String {
        String::from_utf8(std::mem::take(&mut *self.0.borrow_mut())).expect("엔진 글은 UTF-8")
    }
}

fn sink(buffer: &Buffer) -> Sink {
    Sink { writer: Box::new(buffer.clone()), terminal: false, encoding: Encoding::Utf8 }
}

struct Drive {
    lines: Vec<String>,
    stderr: Buffer,
}

impl Drive {
    /// 단계 하나 — 값, 또는 거부·`BranchParentError` 의 이름과 글. 그 밖의 엔진 오류는 구동기를 끝낸다.
    fn step(&mut self, name: &str, result: Result<JValue, SlotGitError>) -> Result<(), PmError> {
        let mut row = vec![("step".to_string(), s(name))];
        match result {
            Ok(value) => row.push(("value".to_string(), value)),
            Err(error @ (SlotGitError::Refused(_) | SlotGitError::BranchParent(_))) => {
                row.push(("raise".to_string(), s(error.type_name())));
                row.push(("text".to_string(), JValue::Str(error.to_string())));
            }
            Err(error) => return Err(error.into()),
        }
        let stderr = self.stderr.take();
        if !stderr.is_empty() {
            row.push(("stderr".to_string(), JValue::Str(stderr)));
        }
        self.lines.push(dumps(&JValue::Obj(row), JsonLayout::OneLine));
        Ok(())
    }
}

fn s(text: &str) -> JValue {
    JValue::Str(text.to_string())
}

fn opt(text: Option<String>) -> JValue {
    text.map_or(JValue::Null, JValue::Str)
}

fn strings<S: AsRef<str>>(items: &[S]) -> JValue {
    JValue::Arr(items.iter().map(|item| s(item.as_ref())).collect())
}

fn int(value: u64) -> JValue {
    JValue::Int(i128::from(value))
}

fn worktrees(entries: Vec<GitWorktree>) -> JValue {
    JValue::Arr(
        entries
            .into_iter()
            .map(|entry| {
                JValue::Arr(vec![JValue::Str(entry.path), opt(entry.slot), opt(entry.branch), JValue::Bool(entry.detached), JValue::Bool(entry.bare)])
            })
            .collect(),
    )
}

fn statuses(items: Vec<SubmoduleStatus>) -> JValue {
    JValue::Arr(
        items
            .into_iter()
            .map(|item| JValue::Arr(vec![JValue::Str(item.path), JValue::Str(item.kind), JValue::Bool(item.warning), JValue::Bool(item.dirty)]))
            .collect(),
    )
}

fn deletion(result: BranchDeletion) -> JValue {
    JValue::Obj(vec![
        ("branch".to_string(), JValue::Str(result.branch)),
        ("action".to_string(), JValue::Str(result.action)),
        ("reason".to_string(), JValue::Str(result.reason)),
        ("parent".to_string(), opt(result.parent)),
        ("parent_ref".to_string(), opt(result.parent_ref)),
        ("children".to_string(), strings(&result.children)),
        ("unmerged_commits".to_string(), strings(&result.unmerged_commits)),
        ("origin".to_string(), opt(result.origin)),
        ("detail".to_string(), opt(result.detail)),
    ])
}

fn nothing(result: Result<(), SlotGitError>) -> Result<JValue, SlotGitError> {
    result.map(|()| JValue::Null)
}

/// 준비 git(엔진 밖). 실패하면 그 자리에서 끝난다.
fn setup_git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git").arg("-C").arg(cwd).args(args).stdin(Stdio::null()).output().expect("git 실행");
    assert!(output.status.success(), "준비 git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).expect("UTF-8")
}

fn option_value(args: &[String], name: &str) -> String {
    let at = args.iter().position(|arg| arg == name).unwrap_or_else(|| panic!("{name} 가 없다"));
    args[at + 1].clone()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root = PathBuf::from(option_value(&args, "--home")).canonicalize().expect("홈 뿌리");
    let root = PathBuf::from(display(&root).trim_start_matches(r"\\?\"));
    let repo = option_value(&args, "--repo");
    let out_file = PathBuf::from(option_value(&args, "--out"));
    match run(&root, &repo) {
        Ok(lines) => std::fs::write(out_file, lines.iter().map(|line| format!("{line}\n")).collect::<String>()).expect("결과 파일"),
        Err(PmError::Engine(error)) => {
            for line in error.lines() {
                eprintln!("{line}");
            }
            std::process::exit(1);
        }
        Err(PmError::Reject(message)) => {
            eprintln!("{message}");
            std::process::exit(1);
        }
    }
}

fn run(root: &Path, repo: &str) -> Result<Vec<String>, PmError> {
    let env = Env::capture();
    let git = RealGit::new(&env)?;
    let home: Home = home_at(root, None, None)?;
    let stderr = Buffer::default();
    let stdout = Buffer::default();
    let out = Out::new(sink(&stdout), sink(&stderr));
    let cwd = std::env::current_dir().map_err(|error| EngineError::new("OSError", error.to_string()))?;
    let ctx = Ctx { home: home.clone(), cwd: &cwd, env: &env, git: &git, out: &out, clock: &FixedClock };
    let mut drive = Drive { lines: Vec::new(), stderr };
    let bare = bare_repo_path(&home, repo);
    let slot = format!("work/{repo}_1");
    let slot_dir = slot_path(&home, &slot);
    let sparse_slot = format!("work/{repo}_2");
    let sparse_dir = slot_path(&home, &sparse_slot);
    let bare_git = SlotGit::new(&git, &env, &bare)?;
    let worktree_timeout = env_git_timeout(&env, GIT_TIMEOUT_VAR, WORKTREE_GIT_TIMEOUT_DEFAULT)?;

    drive.step("is_valid_bare", is_valid_bare(&git, &bare, &bare, bare_git.timeout).map(JValue::Bool))?;
    drive.step("is_valid_bare(clone)", is_valid_bare(&git, &cwd, &bare, CLONE_GIT_TIMEOUT).map(JValue::Bool))?;
    let missing = pm_infra::worktree_git::bare_missing_branches(&ctx, repo, &["main".to_string(), "nope".to_string()]);
    drive.step("bare_missing_branches", missing.map(|missing| strings(&missing)))?;
    let slot_text = display(&slot_dir);
    let add = git.run_interactive(&bare, &["worktree", "add", "--detach", &slot_text, "origin/main"], out.child_streams()?, worktree_timeout);
    drive.step("worktree add", add.map(|code| JValue::Int(code.into())).map_err(SlotGitError::from))?;
    let update =
        git.run_interactive(&slot_dir, &["submodule", "update", "--init", "--recursive", "--force"], out.child_streams()?, env_git_timeout(&env, SUBMODULE_TIMEOUT_VAR, SUBMODULE_GIT_TIMEOUT_DEFAULT)?);
    drive.step("submodule update", update.map(|code| JValue::Int(code.into())).map_err(SlotGitError::from))?;
    drive.step("list_git_worktrees(repo)", list_git_worktrees(&ctx, Some(repo)).map(worktrees))?;
    drive.step("list_git_worktrees", list_git_worktrees(&ctx, None).map(worktrees))?;
    let numbers = git_slot_numbers(&ctx, repo).map(|numbers: BTreeSet<u64>| JValue::Arr(numbers.into_iter().map(int).collect()));
    drive.step("git_slot_numbers", numbers)?;
    drive.step("worktree_registered", worktree_registered(&home, &bare_git, &slot_dir).map(JValue::Bool))?;
    drive.step("current_branch(분리)", current_branch(&ctx, &slot).map(opt))?;
    let slot_git = SlotGit::new(&git, &env, &slot_dir)?;
    drive.step("is_dirty(깨끗함)", is_dirty(&slot_git).map(JValue::Bool))?;
    drive.step("submodule_statuses", submodule_statuses(&slot_git, &slot_text).map(statuses))?;
    let lease = Lease {
        slot: slot.clone(),
        repo: repo.to_string(),
        session: "t".into(),
        started: "x".into(),
        state: "leased".into(),
        git: None,
        role: "work".into(),
        bound: false,
        verify: None,
        extra: Vec::new(),
    };
    with_lease_lock(&home, || Ok(write_leases(&home, std::slice::from_ref(&lease))?))?;
    let snapshot = record_git_snapshot(&ctx, &slot, None)?.expect("기록에 있는 슬롯");
    drive.step("record_git_snapshot", Ok(snapshot.git.unwrap_or(JValue::Null)))?;
    let none = record_git_snapshot(&ctx, "work/none_1", None)?;
    assert!(none.is_none());
    drive.step("record_git_snapshot(없는 슬롯)", Ok(JValue::Null))?;

    let received = |output: pm_infra::git::GitOutput| JValue::Arr(vec![JValue::Int(output.code.into()), JValue::Str(output.stdout + &output.stderr)]);
    drive.step("checkout(없는 브랜치)", checkout(&slot_git, "t1").map(received))?;
    setup_git(&slot_dir, &["checkout", "-q", "-b", "t1", "origin/main"]);
    let fork = setup_git(&slot_dir, &["rev-parse", "HEAD"]).trim().to_string();
    drive.step("record_branch_parent", nothing(record_branch_parent(&slot_git, "t1", "main", &fork)))?;
    let parent = read_branch_parent(&slot_git, "t1").map(|record| {
        record.map_or(JValue::Null, |record| JValue::Obj(vec![("name".to_string(), JValue::Str(record.name)), ("fork".to_string(), opt(record.fork))]))
    });
    drive.step("read_branch_parent", parent)?;
    drive.step("branch_children", branch_children(&slot_git, "main").map(|children| strings(&children)))?;
    drive.step("parent_ref", parent_ref(&slot_git, "main").map(opt))?;
    drive.step("origin_or_local_base_ref", origin_or_local_base_ref(&ctx, &slot_git, "main", &slot).map(JValue::Str))?;
    drive.step("resolve_base_commit", resolve_base_commit(&ctx, &slot, "origin/main").map(opt))?;
    let status = slot_parent_status(&slot_git, Some("t1"), None, &mut SharedLookups::default()).map(|status| {
        status.map_or(JValue::Null, |status| {
            JValue::Obj(vec![
                ("name".to_string(), JValue::Str(status.name)),
                ("fork".to_string(), status.fork),
                ("ref".to_string(), opt(status.reference)),
                ("ahead".to_string(), status.ahead.map_or(JValue::Null, int)),
                ("behind".to_string(), status.behind.map_or(JValue::Null, int)),
            ])
        })
    });
    drive.step("slot_parent_status", status)?;
    drive.step("branch_stash_count", stash_subjects(&slot_git).map(|subjects| int(branch_stash_count(&subjects, "t1") as u64)))?;
    drive.step("local_branch_exists", local_branch_exists(&slot_git, "t1").map(JValue::Bool))?;
    drive.step("branch_protected_upstream", branch_protected_upstream(&slot_git, "t1", &["main".to_string()]).map(opt))?;
    drive.step("non_branch_ref_kind", non_branch_ref_kind(&slot_git, "origin/main").map(|kind| kind.map_or(JValue::Null, s)))?;
    drive.step("branch_df_conflict", branch_df_conflict(&slot_git, "t1/x").map(opt))?;
    let holder = branch_checked_out_elsewhere(&home, &slot_git, "t1", &format!("work/{repo}_9")).map(opt);
    drive.step("branch_checked_out_elsewhere", holder)?;
    drive.step("current_branch(브랜치)", current_branch(&ctx, &slot).map(opt))?;
    std::fs::write(slot_dir.join("a").join("x.txt"), "changed\n").expect("쓰기");
    drive.step("is_dirty(바뀜)", is_dirty(&slot_git).map(JValue::Bool))?;
    setup_git(&slot_dir, &["checkout", "-q", "--", "a/x.txt"]);

    let delete = |drive: &mut Drive, name: &str, branch: &str, acked: &[&str]| -> Result<(), PmError> {
        let acked: BTreeSet<String> = acked.iter().map(|branch| branch.to_string()).collect();
        drive.step(name, delete_branch_by_rule(&home, &bare_git, branch, repo, &acked).map(deletion))
    };
    setup_git(&slot_dir, &["checkout", "-q", "--detach"]);
    delete(&mut drive, "delete(합쳐짐)", "t1", &[])?;
    setup_git(&slot_dir, &["checkout", "-q", "-b", "t2", "origin/main"]);
    std::fs::write(slot_dir.join("new.txt"), "n\n").expect("쓰기");
    setup_git(&slot_dir, &["add", "-A"]);
    setup_git(&slot_dir, &["commit", "-q", "-m", "t2 커밋"]);
    record_branch_parent(&slot_git, "t2", "main", &fork)?;
    setup_git(&slot_dir, &["checkout", "-q", "--detach"]);
    delete(&mut drive, "delete(합쳐지지 않음)", "t2", &[])?;
    delete(&mut drive, "delete(승인)", "t2", &["t2"])?;
    delete(&mut drive, "delete(보호)", "develop", &[])?;
    setup_git(&bare, &["symbolic-ref", "HEAD", "refs/heads/release"]);
    delete(&mut drive, "delete(공용 기본)", "release", &[])?;
    setup_git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    setup_git(&slot_dir, &["checkout", "-q", "-b", "t3", "origin/main"]);
    record_branch_parent(&slot_git, "t3", "main", &fork)?;
    setup_git(&slot_dir, &["branch", "t4"]);
    record_branch_parent(&slot_git, "t4", "t3", &fork)?;
    delete(&mut drive, "delete(자식)", "t3", &[])?;
    setup_git(&slot_dir, &["branch", "t5"]);
    delete(&mut drive, "delete(부모 기록 없음)", "t5", &[])?;
    record_branch_parent(&slot_git, "t5", "gone", &fork)?;
    delete(&mut drive, "delete(부모 사라짐)", "t5", &[])?;
    record_branch_parent(&slot_git, "t4", "main", &fork)?;
    setup_git(&slot_dir, &["checkout", "-q", "t4"]);
    delete(&mut drive, "delete(다른 작업 폴더가 쥠)", "t4", &[])?;
    setup_git(&slot_dir, &["checkout", "-q", "--detach"]);

    drive.step("record_preserved_branch", nothing(record_preserved_branch(&bare_git, &FixedClock, "t5", &slot, "unmerged")))?;
    let preserved = |ctx: &Ctx| {
        preserved_branches(ctx).map(|rows| {
            JValue::Arr(
                rows.into_iter()
                    .map(|row| {
                        JValue::Obj(vec![
                            ("repo".to_string(), JValue::Str(row.repo)),
                            ("name".to_string(), JValue::Str(row.name)),
                            ("slot".to_string(), JValue::Str(row.slot)),
                            ("preserved_at".to_string(), JValue::Str(row.preserved_at)),
                            ("reason".to_string(), JValue::Str(row.reason)),
                            ("parent".to_string(), opt(row.parent)),
                            ("unmerged".to_string(), row.unmerged.map_or(JValue::Null, int)),
                        ])
                    })
                    .collect(),
            )
        })
    };
    drive.step("preserved_branches", preserved(&ctx))?;
    drive.step("clear_preserved_branch", nothing(clear_preserved_branch(&bare_git, "t5")))?;
    drive.step("preserved_branches(지운 뒤)", preserved(&ctx))?;

    setup_git(&slot_dir, &["checkout", "-q", "t5"]);
    drive.step("checkout(있는 브랜치)", checkout(&slot_git, "t3").map(received))?;
    drive.step("resync(깨끗함)", nothing(resync_submodules_selective(&ctx, &slot_git)))?;
    std::fs::write(slot_dir.join("vendor").join("sub").join("s.txt"), "dirty\n").expect("쓰기");
    setup_git(&slot_dir.join("libs").join("한 글"), &["checkout", "-q", "-b", "dev"]);
    drive.step("resync(dirty·브랜치)", nothing(resync_submodules_selective(&ctx, &slot_git)))?;
    drive.step("submodule_statuses(dirty·브랜치)", submodule_statuses(&slot_git, &slot_text).map(statuses))?;

    let sparse_text = display(&sparse_dir);
    let add = git.run_interactive(
        &bare,
        &["worktree", "add", "--no-checkout", "--detach", &sparse_text, "origin/main"],
        out.child_streams()?,
        worktree_timeout,
    );
    drive.step("worktree add(폴더 제한)", add.map(|code| JValue::Int(code.into())).map_err(SlotGitError::from))?;
    drive.step("require_sparse_git", nothing(require_sparse_git(&bare_git, &sparse_slot)))?;
    let folders: Vec<String> = FOLDERS.iter().map(|folder| folder.to_string()).collect();
    drive.step("require_tree_folders", nothing(require_tree_folders(&bare_git, &folders, "origin/main", &sparse_slot)))?;
    for folder in REFUSED_FOLDERS {
        let result = require_tree_folders(&bare_git, &[folder.to_string()], "origin/main", &sparse_slot);
        drive.step(&format!("require_tree_folders({folder})"), nothing(result))?;
    }
    drive.step("checkout_folders", nothing(checkout_folders(&ctx, &sparse_slot, &sparse_dir, &folders)))?;
    let sparse_git = SlotGit::new(&git, &env, &sparse_dir)?;
    let tags = index_gitlink_tags(&sparse_git, &sparse_slot, None).map(|tags| JValue::Arr(tags.iter().map(|(path, tag)| strings(&[path, tag])).collect()));
    drive.step("index_gitlink_tags", tags)?;
    let listed = |slot: &str| slot_folders(&ctx, slot).map(|folders| folders.map_or(JValue::Null, |folders| strings(&folders)));
    drive.step("slot_folders", listed(&sparse_slot))?;
    drive.step("require_clean_for_folders", nothing(require_clean_for_folders(&sparse_git, &sparse_slot)))?;
    drive.step("run_sparse_checkout", nothing(run_sparse_checkout(&sparse_git, &["set", "--cone", "--", "b"], &sparse_slot)))?;
    drive.step("submodule_statuses(폴더 제한)", submodule_statuses(&sparse_git, &sparse_slot).map(statuses))?;
    drive.step("slot_folders(제한 없음)", listed(&slot))?;
    std::fs::write(sparse_dir.join("b").join("y.txt"), "changed\n").expect("쓰기");
    drive.step("require_clean_for_folders(바뀜)", nothing(require_clean_for_folders(&sparse_git, &sparse_slot)))?;

    drive.step("rollback_worktree", nothing(rollback_worktree(&ctx, repo, &sparse_dir)))?;
    std::fs::remove_dir_all(&slot_dir).map_err(|error| EngineError::new("OSError", error.to_string()))?;
    drive.step("rollback_worktree(prune)", nothing(rollback_worktree(&ctx, repo, &slot_dir)))?;
    drive.step("list_git_worktrees(정리 뒤)", list_git_worktrees(&ctx, Some(repo)).map(worktrees))?;
    out.finish()?;
    Ok(drive.lines)
}
