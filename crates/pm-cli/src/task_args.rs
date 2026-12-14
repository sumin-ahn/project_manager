//! 실행 명령의 `--task`·`--repo`·`--slot` 정체성 확인과 task 작업 폴더 해소 (Python `cli/task_args.py`).
//!
//! 잘못된 입력은 `[중단]` 글(`PmError::Reject`)과 종료 코드 1 이다. Python 은 claim 에서 정체성 확인을 세 번 부르지만 같은 입력에
//! 같은 결과라 여기서는 한 번 확인한 값을 넘긴다.

use pm_core::exit::{EngineError, PmError};
use pm_core::identity_args::{parse_identity, Identity, IdentityKind};
use pm_infra::bootstrap_slots::fix_branch_command;
use pm_infra::ctx::Ctx;
use pm_infra::fs::{is_dir, is_file};
use pm_infra::git::{cluster_current_branch, git_head_at};
use pm_infra::lease_store::{resolve_task_workspace, WorkspaceLookupError};
use pm_infra::paths::{display, leases_file};
use pm_infra::ticket_access::validate_actor_task;
use pm_pycompat::pyyaml::Value;
use std::path::PathBuf;

/// `SLOT_SELECTOR_WITHOUT_TASK` — `{retry}` 는 입력값을 채운 다시 칠 인자.
const SLOT_SELECTOR_WITHOUT_TASK: &str =
    "[중단] `--repo`/`--slot` 은 task 가 보유한 폴더를 고르는 위치 인자다(정체성 아님). `{retry}` 로 다시 실행하라.";

/// `TASK_REQUIRED` — 귀속 쓰기에 `--task` 가 없을 때.
pub(crate) fn task_required(action: &str, command: &str) -> String {
    format!(
        "[중단] {action}: 귀속 쓰기는 `--task <task>` 가 필요하다 — 정체성은 task 하나다. `{command} --task <task>` 로 다시 실행하라(task 의 폴더가 2개 이상이면 `--repo <repo> --slot <N>` 을 함께 준다). task 폴더는 `pm-config alloc <repo> --task <task>` 로 빌린다."
    )
}

/// `_slot_selector_retry`.
fn slot_selector_retry(identity: &Identity) -> String {
    let mut retry = format!("--task <task> --repo {}", identity.repo.as_deref().unwrap_or(""));
    if let Some(slot) = identity.slot {
        retry.push_str(&format!(" --slot {slot}"));
    }
    retry
}

/// `_execution_actor_session_override` — 확인한 정체성(task 가 있을 때), task 가 없으면 None. task 없이 위치 인자만 오면 거절.
pub(crate) fn execution_actor(
    ctx: &Ctx,
    repo: Option<&str>,
    slot: Option<i64>,
    task: Option<&str>,
) -> Result<Option<Identity>, PmError> {
    let identity = parse_identity(repo, slot, task).map_err(|error| PmError::Reject(format!("[중단] {error}")))?;
    if let Some(task) = identity.task.as_deref().filter(|task| !task.is_empty()) {
        validate_actor_task(&ctx.home, task)?;
        return Ok(Some(identity));
    }
    if identity.kind != IdentityKind::None {
        return Err(PmError::Reject(SLOT_SELECTOR_WITHOUT_TASK.replace("{retry}", &slot_selector_retry(&identity))));
    }
    Ok(None)
}

/// `_actor_session_override` — 비실행 명령의 정체성(확인한 `--task`, 없으면 None).
pub(crate) fn actor_session_override(ctx: &Ctx, task: Option<&str>) -> Result<Option<String>, PmError> {
    let Some(task) = task.filter(|task| !task.is_empty()) else { return Ok(None) };
    validate_actor_task(&ctx.home, task)?;
    Ok(Some(task.to_string()))
}

fn reject(text: String) -> PmError {
    PmError::Reject(text)
}

/// 슬롯 상대 경로(`work/<repo>_<N>`, `/` 구분)를 홈 뿌리에 마디마다 붙인다(Windows 표기가 `\` 로 같게).
fn slot_tree(ctx: &Ctx, slot: &str) -> PathBuf {
    slot.split('/').filter(|part| !part.is_empty()).fold(ctx.home.root.clone(), |path, part| path.join(part))
}

/// `_resolve_task_workspace_cwd` — task 가 보유한 leased 작업 폴더(경로·git·HEAD·브랜치 확인).
pub(crate) fn resolve_task_workspace_cwd(ctx: &Ctx, identity: &Identity, task: &str) -> Result<PathBuf, PmError> {
    let workspace = match resolve_task_workspace(identity, &leases_file(&ctx.home), ctx.env) {
        Ok(workspace) => workspace,
        Err(WorkspaceLookupError::Resolution(error)) => return Err(reject(format!("[중단] {error}"))),
        Err(WorkspaceLookupError::Read(error)) => return Err(EngineError::from(error).into()),
        Err(WorkspaceLookupError::Engine(error)) => return Err(error.into()),
    };
    if workspace.readonly {
        return Err(reject(
            "[중단] readonly 슬롯은 task 실행 쓰기 대상이 아니다, 참조는 기존 --cwd 핀을 사용하라.".to_string(),
        ));
    }
    let tree = slot_tree(ctx, &workspace.slot);
    let git_dir = tree.join(".git");
    let has_git = is_dir(&git_dir).map_err(EngineError::from)? || is_file(&git_dir).map_err(EngineError::from)?;
    if !is_dir(&tree).map_err(EngineError::from)? || !has_git {
        return Err(reject(format!("[중단] task 코드 트리의 경로 또는 git 트리가 없다: {}", display(&tree))));
    }
    if git_head_at(ctx.git, &tree).map_err(EngineError::from)?.is_empty() {
        return Err(reject(format!("[중단] task 코드 트리의 git HEAD를 읽지 못했다: {}", display(&tree))));
    }
    if cluster_current_branch(ctx.git, &tree).map_err(EngineError::from)?.is_none() {
        let repo = workspace.repo.as_deref().unwrap_or("");
        let fix = fix_branch_command(&ctx.home, ctx.git, ctx.env, repo, &workspace.slot, task)?;
        return Err(reject(format!(
            "[중단] task 코드 트리 {} 가 브랜치 위에 있지 않다(새 슬롯은 브랜치 없이 만들어진다). 작업 브랜치를 먼저 만든다: {fix} · 이미 있는 브랜치로 옮기려면 worktree_pool.py switch {} <브랜치>",
            display(&tree),
            workspace.slot
        )));
    }
    Ok(tree)
}

/// `_claim_code_tree` — 실행 정체성이 있으면 task 가 보유한 작업 폴더(경로·git·HEAD·브랜치 확인, 실패는 거절), 없으면 None.
pub(crate) fn claim_code_tree(ctx: &Ctx, identity: Option<&Identity>) -> Result<Option<PathBuf>, PmError> {
    let Some(identity) = identity else { return Ok(None) };
    let task = identity.task.as_deref().expect("실행 정체성은 task 를 가진다");
    Ok(Some(resolve_task_workspace_cwd(ctx, identity, task)?))
}

/// `_claim_head_rev` — claim 시점 task 작업 폴더의 HEAD(읽지 못하면 거절).
pub(crate) fn claim_head_rev(ctx: &Ctx, identity: &Identity) -> Result<String, PmError> {
    let task = identity.task.as_deref().expect("실행 정체성은 task 를 가진다");
    let tree = resolve_task_workspace_cwd(ctx, identity, task)?;
    let rev = git_head_at(ctx.git, &tree).map_err(EngineError::from)?;
    if rev.is_empty() {
        return Err(reject(format!("[중단] task 작업 폴더의 claim 시점 HEAD를 읽지 못했다: {}", display(&tree))));
    }
    Ok(rev)
}

/// `_frontmatter_with_claimed_rev` — `claimed_at` 바로 뒤에 `claimed_rev`(기준 키가 없으면 끝). 있던 값은 그 자리를 옮겨 덮는다.
pub(crate) fn frontmatter_with_claimed_rev(fm: Value, claimed_rev: &str) -> Value {
    let Value::Map(entries) = fm else { return fm };
    let key = |name: &str| Value::Str(name.to_string());
    let rev = (key("claimed_rev"), Value::Str(claimed_rev.to_string()));
    if !entries.iter().any(|(name, _)| *name == key("claimed_at")) {
        let mut entries: Vec<(Value, Value)> = entries;
        match entries.iter_mut().find(|(name, _)| *name == key("claimed_rev")) {
            Some(slot) => *slot = rev,
            None => entries.push(rev),
        }
        return Value::Map(entries);
    }
    let mut rebuilt = Vec::with_capacity(entries.len() + 1);
    for (name, value) in entries {
        if name == key("claimed_rev") {
            continue;
        }
        let anchor = name == key("claimed_at");
        rebuilt.push((name, value));
        if anchor {
            rebuilt.push(rev.clone());
        }
    }
    Value::Map(rebuilt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(keys: &[&str]) -> Value {
        Value::Map(keys.iter().map(|k| (Value::Str(k.to_string()), Value::Str(format!("v-{k}")))).collect())
    }

    fn keys(fm: &Value) -> Vec<String> {
        let Value::Map(entries) = fm else { panic!() };
        entries.iter().map(|(k, _)| pm_pycompat::pyfmt::py_str(k)).collect()
    }

    #[test]
    fn claimed_rev_sits_right_after_claimed_at() {
        let fm = frontmatter_with_claimed_rev(map(&["id", "claimed_rev", "claimed_at", "tags"]), "abc");
        assert_eq!(keys(&fm), ["id", "claimed_at", "claimed_rev", "tags"]);
        assert_eq!(fm.get("claimed_rev"), Some(&Value::Str("abc".into())));
        let tail = frontmatter_with_claimed_rev(map(&["id", "tags"]), "abc");
        assert_eq!(keys(&tail), ["id", "tags", "claimed_rev"]);
    }
}
