//! `pm config`·`pm worktree` 분기와 거절 글 고르기 도우미 (Python `cli/config_cmd._main` 의 R3-05 갈래, `worktree_cmd.main` 의 분기).
//!
//! 처리 함수는 출력과 `Exit` 를 돌려준다. Python CLI 가 잡지 않던 거절은 `uncaught` 로 엔진 오류(`[엔진 오류] 형: 글`, Python
//! traceback 끝 줄과 같은 꼴)가 된다.

use crate::config_cli::{ConfigCommand, WorktreeCommand};
use crate::{config_adapter, config_init, config_repo, config_slots, config_status, config_tasks, config_verify, worktree_cmd};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_infra::ctx::Ctx;
use pm_infra::worktree_pool::{SlotOpError, SlotRefusal};

pub(crate) fn run_config(ctx: &Ctx, command: &ConfigCommand) -> Result<Exit, PmError> {
    match command {
        ConfigCommand::RepoAdd(args) => config_repo::repo_add(ctx, args),
        ConfigCommand::RepoProtected { name, value } => config_repo::repo_protected(ctx, name, value.as_deref()),
        ConfigCommand::RepoList => config_repo::repo_list(ctx),
        ConfigCommand::WorktreeAdd(args) => config_slots::worktree_add(ctx, args),
        ConfigCommand::WorktreePruneStale => config_slots::worktree_prune_stale(ctx),
        ConfigCommand::WorktreeRemove { slot, user_ack, force } => config_slots::worktree_remove(ctx, slot, user_ack, *force),
        ConfigCommand::Verify { target, ci: Some(command), .. } => config_verify::write_command(ctx, target, &config_verify::CI, command),
        ConfigCommand::Verify { target, release: Some(command), .. } => config_verify::write_command(ctx, target, &config_verify::RELEASE, command),
        ConfigCommand::Verify { target, ask: Some(asked), .. } => config_verify::write_ask(ctx, target, asked),
        ConfigCommand::Verify { target, value, .. } => config_verify::verify(ctx, target, value.as_deref()),
        ConfigCommand::Alloc { repo, task, folders, branch } => config_slots::alloc(ctx, repo, task, folders.as_deref(), branch.as_ref()),
        ConfigCommand::Release { slot, task, force } => config_slots::release(ctx, slot, task.as_deref(), *force),
        ConfigCommand::Status { json, with_remote, with_board, with_adapters } => {
            config_status::status(ctx, "status", *json, *with_remote, *with_board, *with_adapters)
        }
        ConfigCommand::Whoami => config_status::status(ctx, "whoami", false, false, false, false),
        ConfigCommand::SyncAdapterConfig(args) => config_adapter::run(ctx, args),
        ConfigCommand::DelegateModels { harness } => crate::config_models::delegate_models(ctx, harness),
        ConfigCommand::TaskNew { name } => config_tasks::task_new(ctx, name),
        ConfigCommand::TaskEnd { name } => config_tasks::task_end(ctx, name),
        ConfigCommand::TaskClose { name } => config_tasks::task_close(ctx, name),
        ConfigCommand::TaskRename { name, new_name, dry_run, json } => crate::rename_cmd::task_rename(ctx, name, new_name, *dry_run, *json),
        ConfigCommand::TaskReopen { name, archive } => config_tasks::task_reopen(ctx, name, archive.as_deref()),
        ConfigCommand::TaskPrefix { name, value, user_ack } => config_tasks::task_prefix(ctx, name, value, user_ack.as_deref()),
        ConfigCommand::TaskBranch { name, slot, branch, parent } => config_tasks::task_branch(ctx, name, slot, branch, parent),
        ConfigCommand::TodoAdd { name, text } => config_tasks::todo_add(ctx, name, text),
        ConfigCommand::TodoList { name } => config_tasks::todo_list(ctx, name),
        ConfigCommand::TodoDone { name, todo_id } => config_tasks::todo_done(ctx, name, *todo_id),
        ConfigCommand::Init(args) => config_init::config_init(ctx, args, false),
        ConfigCommand::Update(options) => crate::update::run(ctx, options),
        ConfigCommand::AddHarness { harness, dry_run } => crate::add_harness_cmd::run(ctx, harness, *dry_run),
        ConfigCommand::Apply { sets, json } => crate::apply_cmd::run(ctx, sets, *json),
        ConfigCommand::UpstreamShow => crate::config_upstream::show(ctx),
        ConfigCommand::UpstreamSet { value } => crate::config_upstream::set(ctx, value),
    }
}

pub(crate) fn run_worktree(ctx: &Ctx, command: &WorktreeCommand) -> Result<Exit, PmError> {
    match command {
        WorktreeCommand::Status { slot, task } => worktree_cmd::status(ctx, slot.as_deref(), task.as_deref()),
        WorktreeCommand::Rebase { slot: Some(slot), abort: true, .. } => worktree_cmd::call_off_rebase(ctx, slot),
        WorktreeCommand::Rebase { slot, task, onto, .. } => worktree_cmd::rebase(ctx, slot.as_deref(), task.as_deref(), onto.as_deref()),
        WorktreeCommand::Refresh { slot, onto } => worktree_cmd::refresh(ctx, slot, onto.as_deref()),
        WorktreeCommand::Record { slot, user_ack } => worktree_cmd::record(ctx, slot, user_ack.as_deref()),
        WorktreeCommand::Switch { slot, branch } => worktree_cmd::switch(ctx, slot, branch),
        WorktreeCommand::Dev { submodule, branch, identity } => worktree_cmd::dev(ctx, submodule, branch, identity),
        WorktreeCommand::Sync { identity, add_folders } => worktree_cmd::sync(ctx, identity, add_folders.as_deref()),
    }
}

/// Python 에서 `RuntimeError` 하위인 거절(명령이 `except RuntimeError` 로 잡는 것).
pub(crate) fn is_python_runtime_error(refusal: &SlotRefusal) -> bool {
    matches!(
        refusal,
        SlotRefusal::BareRepoMissing(_)
            | SlotRefusal::BranchParent(_)
            | SlotRefusal::Runtime(_)
            | SlotRefusal::ReadonlySlotMutation(_)
            | SlotRefusal::ReadonlySlotNotLeasable(_)
            | SlotRefusal::RefreshRefused(_)
            | SlotRefusal::SwitchRefused(_)
            | SlotRefusal::TaskBranchRefused(_)
            | SlotRefusal::SlotResolution(_)
            | SlotRefusal::Folders(_)
    )
}

/// Python CLI 가 잡지 않던 거절 → 엔진 오류(형 이름, 글).
pub(crate) fn uncaught(refusal: SlotRefusal) -> PmError {
    PmError::Engine(EngineError::new(refusal.type_name(), refusal.to_string()))
}

/// 거절은 잡지 않은 것으로(엔진 오류), 그 밖은 그대로.
pub(crate) fn unhandled(error: SlotOpError) -> PmError {
    match error {
        SlotOpError::Refused(refusal) => uncaught(refusal),
        SlotOpError::Pm(error) => error,
    }
}

/// `[중단] {글}` 을 표준 오류에 쓰고 종료 코드 1.
pub(crate) fn refuse(ctx: &Ctx, text: &str) -> Exit {
    ctx.out.err_line(&format!("[중단] {text}"));
    Exit::Rejected
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_core::worktree_records::{NeedsCreate, SlotResolutionError};

    /// `RuntimeError` 하위만 고르고, 잡지 않은 거절은 형 이름과 글의 엔진 오류다.
    #[test]
    fn runtime_error_family_and_uncaught_engine_line() {
        assert!(is_python_runtime_error(&SlotRefusal::Runtime("x".into())));
        assert!(is_python_runtime_error(&SlotRefusal::SlotResolution(SlotResolutionError("x".into()))));
        assert!(!is_python_runtime_error(&SlotRefusal::NeedsCreate(NeedsCreate { repo: "R".into() })));
        assert!(!is_python_runtime_error(&SlotRefusal::Value("x".into())));
        match uncaught(SlotRefusal::Value("값 오류".into())) {
            PmError::Engine(error) => assert_eq!(error.lines(), ["[엔진 오류] 값 오류: 값 오류"]),
            PmError::Reject(_) => panic!("엔진 오류여야 한다"),
        }
    }
}
