//! 슬롯마다의 시험 사본 — 커밋할 내용만 꺼낸 폴더 (ADR-0116).
//!
//! 사본은 슬롯마다 하나이고 자리가 정해져 있다(`.local/test-copies/<슬롯 끝 이름>`). 끊긴 것은 다음 준비가 이어받아 맞추므로 쌓이지 않는다. 커밋의
//! 내용은 슬롯의 git 저장소에서 빌려 쓰고(`clone --shared`), 무시되는 파일(빌드 산출)은 다음 시험이 다시 쓰게 남긴다. 슬롯의 파일, index, 브랜치는
//! 읽기만 한다. 부르는 쪽이 슬롯 잠금을 쥔다.

use crate::submodule_git::tree_submodule_paths;
use crate::ctx::Ctx;
use crate::fs::{force_rmtree, is_dir};
use crate::git::called_process_error;
use crate::paths::{display, test_copies_dir};
use crate::session_commit::Content;
use crate::sparse_checkout::{run_sparse_checkout, slot_folders};
use crate::worktree_git::SlotGit;
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use std::path::{Path, PathBuf};

/// 사본에서 사용자의 전역 훅이 돌지 않게 하는 없는 폴더.
const NO_HOOKS: &str = "core.hooksPath=.git/pm-no-hooks";
const QUIET_DETACH: &str = "advice.detachedHead=false";

/// 슬롯의 사본 자리.
pub fn copy_path(home: &Home, slot: &str) -> PathBuf {
    test_copies_dir(home).join(slot.rsplit('/').next().unwrap_or(slot))
}

/// 사본을 지운다. 없었으면 거짓이다.
pub fn remove(home: &Home, slot: &str) -> Result<bool, PmError> {
    let copy = copy_path(home, slot);
    let there = is_dir(&copy).map_err(EngineError::from)?;
    force_rmtree(&copy).map_err(EngineError::from)?;
    Ok(there)
}

/// 사본을 그 내용으로 맞추고 뿌리를 돌려준다. 맞추지 못하면(끊긴 앞 시도의 잠금, 반쯤 만든 폴더) 지우고 처음부터 한 번 더 한다.
pub fn prepare(ctx: &Ctx, slot: &str, tree: &Path, content: &Content) -> Result<PathBuf, PmError> {
    let copy = copy_path(&ctx.home, slot);
    prepare_at(ctx, &copy, slot_folders(ctx, slot)?.as_deref(), tree, content)?;
    Ok(copy)
}

/// 정해 준 자리에 그 내용의 사본을 맞춘다. `folders` 가 None 이면 모든 폴더를 꺼낸다.
pub fn prepare_at(ctx: &Ctx, copy: &Path, folders: Option<&[String]>, tree: &Path, content: &Content) -> Result<(), PmError> {
    if arrange(ctx, folders, tree, copy, content).is_err() {
        force_rmtree(copy).map_err(EngineError::from)?;
        arrange(ctx, folders, tree, copy, content).map_err(|error| PmError::Reject(format!("멈춤: 시험 사본 {} 을 만들지 못했다. {}", display(copy), error.detail)))?;
    }
    Ok(())
}

fn git(ctx: &Ctx, cwd: &Path, args: &[&str]) -> Result<String, EngineError> {
    let args: Vec<&str> = ["-c", NO_HOOKS, "-c", QUIET_DETACH].iter().chain(args).copied().collect();
    let output = ctx.git.run(cwd, &args, &[], None)?;
    ctx.git.forget_remembered();
    if output.code != 0 {
        return Err(called_process_error(cwd, &args, &output));
    }
    Ok(output.stdout)
}

/// `from` 의 저장소를 빌려 쓰는 저장소를 `at` 에 둔다. 이미 있으면 그대로다.
fn borrow(ctx: &Ctx, from: &Path, at: &Path) -> Result<(), EngineError> {
    if crate::manifest_store::strict_exists(&at.join(".git"))? {
        return Ok(());
    }
    std::fs::create_dir_all(at).map_err(|error| crate::fs::FsError::io(error, at))?;
    git(ctx, at, &["clone", "-q", "--shared", "--no-checkout", "--", &display(from), "."]).map(drop)
}

/// 추적하는 파일을 그 커밋의 것으로 맞추고 추적하지 않는 파일을 지운다(무시되는 파일은 남긴다).
fn check_out(ctx: &Ctx, at: &Path, commit: &str) -> Result<(), EngineError> {
    git(ctx, at, &["checkout", "-q", "--force", "--detach", commit])?;
    git(ctx, at, &["clean", "-ffdq"]).map(drop)
}

fn arrange(ctx: &Ctx, folders: Option<&[String]>, tree: &Path, copy: &Path, content: &Content) -> Result<(), EngineError> {
    borrow(ctx, tree, copy)?;
    let copy_git = SlotGit::new(ctx.git, ctx.env, copy)?;
    let label = display(copy);
    match folders {
        Some(folders) => {
            let args: Vec<&str> = ["set", "--cone", "--"].into_iter().chain(folders.iter().map(String::as_str)).collect();
            run_sparse_checkout(&copy_git, &args, &label)?;
        }
        // 켠 적이 없으면 이 명령은 아무것도 바꾸지 않는다.
        None if crate::fs::is_file(&copy.join(".git/info/sparse-checkout"))? => run_sparse_checkout(&copy_git, &["disable"], &label)?,
        None => {}
    }
    check_out(ctx, copy, &content.commit)?;
    // (안쪽 경로, 맞춘 커밋). 바깥 것부터 나온다.
    let mut placed: Vec<(String, String)> = Vec::new();
    for path in tree_submodule_paths(ctx.git, tree)? {
        let commit = match content.inner.iter().find(|inner| inner.path == path) {
            Some(inner) => inner.commit.clone(),
            None => {
                let outer = placed.iter().rev().find(|(outer, _)| path.starts_with(&format!("{outer}/")));
                let (root, commit, name) = match outer {
                    Some((outer, commit)) => (copy.join(outer), commit.as_str(), &path[outer.len() + 1..]),
                    None => (copy.to_path_buf(), content.commit.as_str(), path.as_str()),
                };
                match pointer(ctx, &root, commit, name)? {
                    Some(commit) => commit,
                    // 이 커밋에서 뺀 안쪽 저장소다.
                    None => continue,
                }
            }
        };
        borrow(ctx, &tree.join(&path), &copy.join(&path))?;
        check_out(ctx, &copy.join(&path), &commit)?;
        placed.push((path, commit));
    }
    Ok(())
}

/// 커밋의 트리가 그 경로에서 가리키는 안쪽 커밋.
fn pointer(ctx: &Ctx, root: &Path, commit: &str, name: &str) -> Result<Option<String>, EngineError> {
    let line = git(ctx, root, &["--literal-pathspecs", "ls-tree", "-z", commit, "--", name])?;
    let mut fields = line.split(['\t', '\0']).next().unwrap_or_default().split(' ');
    Ok(match (fields.next(), fields.next(), fields.next()) {
        (_, Some("commit"), Some(id)) => Some(id.to_string()),
        _ => None,
    })
}
