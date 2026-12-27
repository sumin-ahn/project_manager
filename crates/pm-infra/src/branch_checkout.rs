//! 슬롯 브랜치 전환·갱신·재배치·task 브랜치·submodule 작업 (Python `app/branch_checkout.py`).
//!
//! 잠금 밖에서 git 을 돌리고 대여 기록은 짧은 읽기와 상태 기록(`record_git_snapshot`, 스스로 잠금)만 잠금 안이다(설계 5.4절).
//! fetch 실패의 경고 뒤 계속은 `worktree_pool::fetch_origin_or_warn` 이 하고, 그 밖의 git 실패는 거절 형이나 엔진 오류다.

use crate::areas_store::repo_protected;
use crate::board_git::path_exists;
use crate::branch_name::normalize_branch_name;
use crate::branch_store::{
    branch_checked_out_elsewhere, branch_df_conflict, branch_protected_upstream, clear_preserved_branch, local_branch_exists,
    non_branch_ref_kind, origin_or_local_base_ref, parent_ref, read_branch_parent, record_branch_parent, resolve_base_commit,
};
use crate::cluster_store::{cluster_field, BRANCH_KEY};
use crate::ctx::Ctx;
use crate::git::{called_process_error, Captured};
use crate::halted::{halted, rebase_onto, Rebased};
use crate::lease_store::session_name;
use crate::paths::{display, slot_path};
use crate::pool_store::{read_lease, read_records, readonly_mutation};
use crate::session_board::TicketFacts;
use crate::session_commit::with_slot_lock;
use crate::process::os_interrupt_raised;
use crate::slot_snapshot::{record_git_snapshot, slot_head};
use crate::sparse_checkout::{require_clean_for_folders, run_sparse_checkout};
use crate::submodule_git::{checkout, classify_unset_submodules, needs_submodule_update, resync_submodules_selective, submodule_entries, submodule_status};
use crate::worktree_git::{current_branch_at, is_dirty, positional, received, SlotGit, SlotGitError, SHOW_REF_MISSING_RC};
use crate::worktree_pool::{fetch_origin_or_warn, received_excerpt, slot_worktree, FetchFallback, SlotOpError, SlotRefusal, STATE_LEASED};
use pm_core::exit::EngineError;
use pm_core::slot_git_rules::{config_bool, parse_submodule_paths};
use pm_core::worktree_records::{
    CheckoutFailed, Lease, RebaseSlotResult, RefreshRefused, SubmoduleNotInSlot, SwitchRefused, SwitchResult, TaskBranchRefused,
    LEASE_ROLE_READONLY, REBASE_CONFLICT, REBASE_REBASED, REBASE_SKIPPED, REMOTE_TRACKING_PREFIX,
};
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use pm_pycompat::pyjson::JValue;
use std::path::{Path, PathBuf};

/// 폴더 제한을 켰는지 읽는 git 설정 키.
const SPARSE_CHECKOUT_KEY: &str = "core.sparseCheckout";

/// `_apply_slot_folders(home, slot, folders)` — idle 대여가 슬롯의 폴더 상태를 그 대여대로 맞춘다. 목록이면 그 cone, 없으면 제한된
/// 슬롯만 푼다(`disable`, 커밋 안 한 변경이 있으면 거부). 맞춘 뒤 submodule 을 다시 맞춘다.
pub(crate) fn apply_slot_folders(ctx: &Ctx, slot: &str, folders: Option<&[String]>) -> Result<(), SlotOpError> {
    let git = SlotGit::new(ctx.git, ctx.env, &slot_path(&ctx.home, slot))?;
    match folders {
        None => {
            let output = git.run(&["config", "--type=bool", "--get", SPARSE_CHECKOUT_KEY])?;
            let enabled = config_bool(SPARSE_CHECKOUT_KEY, output.code, &output.stdout, &received(&output), slot)
                .map_err(crate::worktree_git::SlotGitError::from)?;
            if enabled != Some(true) {
                return Ok(());
            }
            require_clean_for_folders(&git, slot)?;
            run_sparse_checkout(&git, &["disable"], slot)?;
        }
        Some(folders) => {
            let mut args = vec!["set", "--cone", "--"];
            args.extend(folders.iter().map(String::as_str));
            run_sparse_checkout(&git, &args, slot)?;
        }
    }
    Ok(resync_submodules_selective(ctx, &git)?)
}

/// `rev-parse --git-path` 로 찾는 재배치 진행 표지.
const REBASE_MARKERS: [&str; 2] = ["rebase-merge", "rebase-apply"];
/// `dev` 가 브랜치를 지정하지 않는 submodule 분류.
const DEV_UNAVAILABLE_KINDS: [&str; 2] = ["outside", "uninitialized"];

/// 슬롯 폴더의 갇힌 git(폴더는 확인된 뒤).
fn slot_git<'a>(ctx: &'a Ctx, path: &Path) -> Result<SlotGit<'a>, SlotOpError> {
    Ok(SlotGit::new(ctx.git, ctx.env, path)?)
}

/// 행의 readonly 거절을 거절 형으로.
fn refuse_readonly(ctx: &Ctx, slot: &str, op: &str) -> Result<(), SlotOpError> {
    match readonly_mutation(&ctx.home, slot, op)? {
        Some(refused) => Err(SlotRefusal::ReadonlySlotMutation(refused).into()),
        None => Ok(()),
    }
}

// ── refresh ──────────────────────────────────────────────────────────────

fn refresh_refused(slot: &str, reason: &str, detail: String) -> SlotOpError {
    SlotRefusal::RefreshRefused(RefreshRefused { slot: slot.to_string(), reason: reason.to_string(), detail }).into()
}

/// 기록된 readonly 기준 브랜치(`git.base.branch`, 비지 않은 글).
fn recorded_base_branch(lease: &Lease) -> Option<String> {
    let base = lease.git.as_ref()?.get("base")?;
    match base.get("branch") {
        Some(JValue::Str(branch)) if !branch.is_empty() => Some(branch.clone()),
        _ => None,
    }
}

/// `refresh(home, slot, onto=)` — readonly 슬롯을 기준 브랜치의 최신으로 detach 이동하고 `(이동한 ref, 새 HEAD)` 를 돌려준다.
/// `onto` 를 주면 그 ref 그대로, 없으면 기록된 기준 브랜치를 origin·로컬 가운데 앞선 쪽으로 푼다.
pub fn refresh(ctx: &Ctx, slot: &str, onto: Option<&str>) -> Result<(String, String), SlotOpError> {
    let lease = read_lease(&ctx.home, slot)?.filter(|lease| lease.role == LEASE_ROLE_READONLY);
    let Some(lease) = lease else { return Err(refresh_refused(slot, "not-readonly", String::new())) };
    let base_branch = match onto {
        Some(onto) if !onto.is_empty() => onto.to_string(),
        Some(_) => return Err(refresh_refused(slot, "no-base", String::new())),
        None => recorded_base_branch(&lease).ok_or_else(|| refresh_refused(slot, "no-base", String::new()))?,
    };
    // 대여 기록의 기준 브랜치는 `checkout --detach <ref>` 로 간다(`--` 를 주면 git 이 경로로 읽는다).
    positional(&base_branch, "기준 브랜치")?;
    let Some(path) = slot_worktree(ctx, slot)? else {
        let path = slot_path(&ctx.home, slot);
        return Err(refresh_refused(slot, "git-error", format!("슬롯 worktree 경로 {} 가 없다", display(&path))));
    };
    let git = slot_git(ctx, &path)?;
    if is_dirty(&git)? {
        return Err(refresh_refused(slot, "dirty", String::new()));
    }
    let fetched = fetch_origin_or_warn(ctx, &git, FetchFallback::Refresh { slot, base: &base_branch })?;
    let mut git_ref = base_branch.clone();
    if fetched && onto.is_none() && !base_branch.starts_with(REMOTE_TRACKING_PREFIX) {
        git_ref = origin_or_local_base_ref(ctx, &git, &base_branch, slot)?;
    }
    let moved = git.run(&["checkout", "--detach", &git_ref])?;
    if moved.code != 0 {
        let hint = if onto.is_none() {
            ""
        } else {
            " — `--onto` 는 준 ref 를 그대로 해소한다(자동 대체 없음). 원격 기준을 원하면 `origin/<branch>` 로 명시하라"
        };
        let detail = format!("`git checkout --detach {git_ref}` 실패 (rc={}): {}{hint}", moved.code, received_excerpt(&moved));
        return Err(refresh_refused(slot, "git-error", detail));
    }
    if needs_submodule_update(&git)? {
        let updated = git.run(&["submodule", "update", "--init", "--recursive", "--force"])?;
        if updated.code != 0 {
            let detail = format!("submodule 재동기 실패 (rc={}): {}", updated.code, received_excerpt(&updated));
            return Err(refresh_refused(slot, "git-error", detail));
        }
    }
    record_git_snapshot(ctx, slot, Some(&base_branch))?;
    Ok((git_ref, slot_head(&git)?.unwrap_or_default()))
}

// ── rebase ───────────────────────────────────────────────────────────────

/// `_rebase_in_progress` — `rev-parse --git-path rebase-merge|rebase-apply` 가 가리키는 자리가 있으면 참. 조회의 0 아닌 종료는 엔진
/// 오류(설계 D8, Python 은 그 이름을 진행 중 아님으로 본다). 경로는 표준 출력에서만 읽는다.
fn rebase_in_progress(git: &SlotGit, path: &Path) -> Result<bool, SlotOpError> {
    for name in REBASE_MARKERS {
        let args = ["rev-parse", "--git-path", name];
        let output = git.run(&args)?;
        if output.code != 0 {
            return Err(SlotGitError::from(called_process_error(&git.cwd, &args, &output)).into());
        }
        let raw = py_strip(&output.stdout);
        if raw.is_empty() {
            continue;
        }
        let marker = PathBuf::from(raw);
        let marker = if marker.is_absolute() { marker } else { path.join(raw) };
        if path_exists(&marker)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn skipped(slot: &str, reason: String) -> RebaseSlotResult {
    RebaseSlotResult { slot: slot.to_string(), outcome: REBASE_SKIPPED, reason: Some(reason), base: None, new_head: None }
}

/// 그 슬롯에 맡은 일이 열린 세션과 대상.
fn open_work_in(ctx: &Ctx, slot: &str) -> Result<Option<String>, SlotOpError> {
    let records = read_records(&ctx.home).map_err(EngineError::from)?;
    let found: Vec<String> = records.sessions.iter().flat_map(|row| row.work.iter().filter(|work| work.slot.as_deref() == Some(slot)).map(|work| format!("{} ({})", row.name, work.target()))).collect();
    Ok((!found.is_empty()).then(|| found.join(", ")))
}

/// `_rebase_one` — 슬롯 하나 재배치. 앞 확인(readonly·명의·폴더·dirty·진행 중·브랜치)과 충돌은 결과로, 재배치 성공 뒤 기록 실패는
/// 오류로 올린다. `owner` 가 None(세션을 정하지 못함, 설계 D3)이면 어느 행과도 맞지 않는다.
fn rebase_one(ctx: &Ctx, slot: &str, onto: Option<&str>, owner: Option<&str>) -> Result<RebaseSlotResult, SlotOpError> {
    let lease = read_lease(&ctx.home, slot)?;
    if lease.as_ref().is_some_and(|lease| lease.role == LEASE_ROLE_READONLY) {
        return Ok(skipped(slot, "readonly".to_string()));
    }
    let owned = lease.as_ref().is_some_and(|lease| lease.state == STATE_LEASED && Some(lease.session.as_str()) == owner);
    if !owned {
        let holder = lease.as_ref().filter(|lease| lease.state == STATE_LEASED).map(|lease| lease.session.clone()).unwrap_or_default();
        return Ok(skipped(slot, if holder.is_empty() { "not-owner".to_string() } else { format!("not-owner:{holder}") }));
    }
    let Some(path) = slot_worktree(ctx, slot)? else { return Ok(skipped(slot, "no-worktree".to_string())) };
    let git = slot_git(ctx, &path)?;
    if rebase_in_progress(&git, &path)? || halted(&git).map_err(SlotOpError::Pm)?.is_some() {
        return Ok(skipped(slot, "in-progress".to_string()));
    }
    // 고치는 세션의 발밑에서 파일을 바꾸지 않는다.
    if let Some(open) = open_work_in(ctx, slot)? {
        return Ok(skipped(slot, format!("open-work:{open}")));
    }
    if is_dirty(&git)? {
        return Ok(skipped(slot, "dirty".to_string()));
    }
    let Some(branch) = current_branch_at(&git)? else { return Ok(skipped(slot, "no-branch".to_string())) };
    let parent = match onto {
        Some(onto) => {
            if resolve_base_commit(ctx, slot, onto)?.is_none() {
                return Ok(skipped(slot, "unresolvable-onto".to_string()));
            }
            onto.to_string()
        }
        None => match read_branch_parent(&git, &branch)? {
            Some(record) => record.name,
            None => return Ok(skipped(slot, "no-parent".to_string())),
        },
    };
    // 부모 기록(설정 값)은 `rebase <ref>` 로 간다.
    positional(&parent, "부모 브랜치")?;
    let fetched = fetch_origin_or_warn(ctx, &git, FetchFallback::Rebase { slot, parent: &parent })?;
    let target = if fetched && onto.is_none() { origin_or_local_base_ref(ctx, &git, &parent, slot)? } else { parent.clone() };
    let conflict = |reason: String| RebaseSlotResult { slot: slot.to_string(), outcome: REBASE_CONFLICT, reason: Some(reason), base: Some(parent.clone()), new_head: None };
    match rebase_onto(ctx, &git, &target, &os_interrupt_raised).map_err(SlotOpError::Pm)? {
        Rebased::Done => {}
        Rebased::Halted(_) => return Ok(conflict(String::new())),
        Rebased::Refused(text) => return Ok(conflict(text)),
        Rebased::Interrupted => return Ok(skipped(slot, "interrupted".to_string())),
    }
    let Some(fork) = resolve_base_commit(ctx, slot, &target)? else {
        return Err(SlotRefusal::BranchParent(format!(
            "슬롯 {slot} rebase 는 성공했으나 부모 `{target}` 커밋을 해소하지 못해 브랜치 {} 부모 기록을 갱신하지 못했다",
            py_repr_str(&branch)
        ))
        .into());
    };
    resync_submodules_selective(ctx, &git)?;
    record_branch_parent(&git, &branch, &parent, &fork)?;
    record_git_snapshot(ctx, slot, None)?;
    Ok(RebaseSlotResult { slot: slot.to_string(), outcome: REBASE_REBASED, reason: None, base: Some(parent), new_head: slot_head(&git)? })
}

/// 재배치가 끝난 뒤 맞출 것 — 안쪽 저장소의 폴더, 부모 기록의 갈라진 커밋(`onto`), 상태 기록. 제출이 이어 끝냈을 때와 종결이 부른다. 안쪽 저장소를
/// 그대로 두면 통합 브랜치가 올린 것이 고치던 변경으로 보인다.
pub fn after_rebase(ctx: &Ctx, slot: &str, git: &SlotGit, onto: &str) -> Result<(), SlotOpError> {
    resync_submodules_selective(ctx, git)?;
    if let Some(branch) = current_branch_at(git)? {
        if let Some(parent) = read_branch_parent(git, &branch)? {
            record_branch_parent(git, &branch, &parent.name, onto)?;
        }
    }
    record_git_snapshot(ctx, slot, None)?;
    Ok(())
}

/// `rebase(home, slots, onto=, owner_task=)` — 슬롯마다 그 잠금 안에서 따로 재배치한다. 명의는 `owner_task` > 기본 세션(R2-06 `session_name`).
pub fn rebase(ctx: &Ctx, slots: &[String], onto: Option<&str>, owner_task: Option<&str>) -> Result<Vec<RebaseSlotResult>, SlotOpError> {
    let owner = match owner_task {
        Some(owner) => Some(owner.to_string()),
        None => session_name(&ctx.home, ctx.env, None)?,
    };
    let mut results = Vec::new();
    for slot in slots {
        // `.git` 을 잃은 폴더면 잠그기 앞에서 멈춘다.
        slot_worktree(ctx, slot)?;
        // 대여하지 않은 이름에는 잠글 것이 없다.
        let one = || rebase_one(ctx, slot, onto, owner.as_deref());
        let done = if read_lease(&ctx.home, slot)?.is_none() { Some(one()) } else { with_slot_lock(ctx, slot, "재배치", &os_interrupt_raised, || Ok(one())).map_err(SlotOpError::Pm)? };
        results.push(done.unwrap_or_else(|| Ok(skipped(slot, "interrupted".to_string())))?);
    }
    Ok(results)
}

// ── switch·task branch ───────────────────────────────────────────────────

/// 거절 형 만들기(`switch`·`create_task_branch`).
type Refuse<'a> = &'a dyn Fn(&str, String) -> SlotOpError;

/// `_rerecord_branch_snapshot` — 브랜치를 바꾼 뒤 상태 기록을 다시 쓰고 그 기록을 돌려준다. 쓰기 실패·기록 없음·브랜치 불일치는
/// 모두 `record-failed` 거절이다(전환은 이미 일어났다).
fn rerecord_branch_snapshot(ctx: &Ctx, slot: &str, target: &str, refuse: Refuse) -> Result<JValue, SlotOpError> {
    let updated = match record_git_snapshot(ctx, slot, None) {
        Ok(updated) => updated,
        Err(error) => {
            let text = match &error {
                pm_core::exit::PmError::Engine(engine) => engine.detail.clone(),
                pm_core::exit::PmError::Reject(text) => text.clone(),
            };
            return Err(refuse("record-failed", format!("슬롯 대여 기록 쓰기 예외: {text}")));
        }
    };
    let recorded = updated.and_then(|lease| lease.git).filter(|git| matches!(git, JValue::Obj(_)));
    let branch = recorded.as_ref().and_then(|git| git.get("branch"));
    if branch != Some(&JValue::Str(target.to_string())) {
        let shown = match branch {
            Some(JValue::Str(text)) => text.clone(),
            Some(JValue::Null) | None => "None".to_string(),
            Some(other) => pm_pycompat::pyjson::dumps(other, pm_pycompat::pyjson::JsonLayout::OneLine),
        };
        return Err(refuse("record-failed", format!("기록된 branch=`{shown}`")));
    }
    Ok(recorded.expect("위에서 확인했다"))
}

/// 브랜치 이름 정규화(R2-09 `normalize_branch_name`). Python 은 슬롯 폴더에서 `check-ref-format --branch <b>` 를 돌린다. R2-09 는
/// 늘 `-C <폴더>` 를 붙이므로 실행 폴더도 슬롯으로 주어 `-C <슬롯>` 이 같은 곳을 가리키게 한다(다른 동작 D15: 인자 줄에 `-C <슬롯>`
/// 둘이 더 있다. 판정은 같다).
fn normalized_branch(ctx: &Ctx, path: &Path, branch: &str) -> Result<Option<String>, SlotOpError> {
    Ok(normalize_branch_name(ctx.git, path, &Captured::worktree(ctx.env)?, &display(path), branch)?)
}

/// `_checkout_required` — `checkout --no-recurse-submodules <b>`, 실패면 `CheckoutFailed`. 도착한 브랜치의 보존 기록을 지우고(실패는
/// `BranchParentError`) submodule 을 다시 맞춘다.
pub(crate) fn checkout_required(ctx: &Ctx, slot: &str, git: &SlotGit, branch: &str) -> Result<(), SlotOpError> {
    let output = checkout(git, branch)?;
    if output.code != 0 {
        return Err(SlotRefusal::CheckoutFailed(CheckoutFailed {
            slot: slot.to_string(),
            branch: branch.to_string(),
            output: received(&output),
        })
        .into());
    }
    if let Some(arrived) = current_branch_at(git)? {
        clear_preserved_branch(git, &arrived)?;
    }
    Ok(resync_submodules_selective(ctx, git)?)
}

/// 행의 저장소(빈 글이면 슬롯 이름의 `<repo>_<N>` 앞부분).
fn lease_repo(lease: &Lease, slot: &str) -> String {
    if !lease.repo.is_empty() {
        return lease.repo.clone();
    }
    let name = slot.rsplit('/').next().unwrap_or_default();
    name.rsplit_once('_').map_or(name, |(repo, _)| repo).to_string()
}

fn switch_refused(slot: &str, reason: &str, detail: String) -> SlotOpError {
    SlotRefusal::SwitchRefused(SwitchRefused { slot: slot.to_string(), reason: reason.to_string(), detail }).into()
}

/// 슬롯을 기존 브랜치로 바꿀 수 있는가. 아무것도 바꾸지 않는다.
pub fn plan_switch(ctx: &Ctx, slot: &str, branch: &str) -> Result<(), SlotOpError> {
    switch_target(ctx, slot, branch).map(drop)
}

/// 바꾸기 앞의 확인. 슬롯의 폴더와 다듬은 브랜치 이름이다.
fn switch_target(ctx: &Ctx, slot: &str, branch: &str) -> Result<(PathBuf, String), SlotOpError> {
    let refuse = |reason: &str, detail: String| switch_refused(slot, reason, detail);
    refuse_readonly(ctx, slot, "switch")?;
    let Some(lease) = read_lease(&ctx.home, slot)? else { return Err(refuse("unregistered", String::new())) };
    let repo = lease_repo(&lease, slot);
    let Some(path) = slot_worktree(ctx, slot)? else {
        return Err(refuse("no-worktree", display(&slot_path(&ctx.home, slot))));
    };
    let git = slot_git(ctx, &path)?;
    if rebase_in_progress(&git, &path)? {
        return Err(refuse("rebase-in-progress", String::new()));
    }
    let Some(target) = normalized_branch(ctx, &path, branch)? else { return Err(refuse("invalid-ref", format!("`{branch}`"))) };
    if is_dirty(&git)? && !is_working_branch(ctx, slot, &target)? {
        return Err(refuse("dirty", String::new()));
    }
    let expansion = if target == branch { String::new() } else { format!("입력 `{branch}` → `{target}` 로 해소됨(revspec 확장)") };
    if !expansion.is_empty() {
        ctx.out.err_line(&format!(
            "[알림] 슬롯 {slot} switch: {expansion} — 보호목록 검사·전환·대여 기록은 전부 `{target}` 기준으로 진행한다."
        ));
    }
    let protected = repo_protected(&ctx.home, &repo)?;
    if protected.contains(&target) {
        let tail = if expansion.is_empty() { String::new() } else { format!(" ({expansion})") };
        return Err(refuse("protected", format!("`{target}`{tail}")));
    }
    if !local_branch_exists(&git, &target)? {
        return Err(refuse("not-found", format!("`{target}`")));
    }
    if let Some(elsewhere) = branch_checked_out_elsewhere(&ctx.home, &git, &target, slot)? {
        return Err(refuse("checked-out-elsewhere", format!("`{target}` → {elsewhere}")));
    }
    if let Some(tracked) = branch_protected_upstream(&git, &target, &protected)? {
        return Err(refuse("protected-upstream", format!("`{target}` → `{tracked}` 추적")));
    }
    Ok((path, target))
}

/// `switch(home, slot, branch)` — 슬롯을 기존 브랜치로 바꾸고 같은 호출 안에서 상태 기록을 다시 쓴다. 앞 확인 거절은 아무것도
/// 바꾸지 않는다.
pub fn switch(ctx: &Ctx, slot: &str, branch: &str) -> Result<SwitchResult, SlotOpError> {
    let refuse = |reason: &str, detail: String| switch_refused(slot, reason, detail);
    let (path, target) = switch_target(ctx, slot, branch)?;
    let git = slot_git(ctx, &path)?;
    match checkout_required(ctx, slot, &git, &target) {
        Ok(()) => {}
        Err(SlotOpError::Refused(SlotRefusal::CheckoutFailed(failed))) => {
            let excerpt: String = py_strip(&failed.output).chars().take(crate::worktree_pool::RECEIVED_EXCERPT_CHARS).collect();
            return Err(refuse("git-error", format!("브랜치 전환 실패: {excerpt}")));
        }
        Err(SlotOpError::Refused(SlotRefusal::BranchParent(text))) => return Err(refuse("record-failed", text)),
        Err(other) => return Err(other),
    }
    let recorded = rerecord_branch_snapshot(ctx, slot, &target, &refuse)?;
    Ok(SwitchResult { slot: slot.to_string(), branch: target, head: head_of(&recorded), requested: branch.to_string() })
}

/// 기록의 head(글이면).
fn head_of(recorded: &JValue) -> Option<String> {
    recorded.get("head").and_then(JValue::as_str).map(str::to_string)
}

/// 만들 새 브랜치의 다듬은 이름과 부모의 커밋. 안쪽 Err 는 (거절의 종류, 자세한 것)이다. 아무것도 바꾸지 않는다.
fn new_branch(ctx: &Ctx, git: &SlotGit, repo: &str, branch: &str, parent: &str) -> Result<Result<(String, String), (&'static str, String)>, SlotOpError> {
    let Some(target) = normalized_branch(ctx, &git.cwd, branch)? else { return Ok(Err(("invalid-ref", format!("`{branch}`")))) };
    if repo_protected(&ctx.home, repo)?.contains(&target) {
        return Ok(Err(("protected", format!("`{target}`"))));
    }
    if local_branch_exists(git, &target)? {
        return Ok(Err(("exists", format!("`{target}`"))));
    }
    if let Some(kind) = non_branch_ref_kind(git, &target)? {
        return Ok(Err(("ambiguous-ref", format!("`{target}` = {kind}"))));
    }
    if let Some(conflict) = branch_df_conflict(git, &target)? {
        return Ok(Err(("df-conflict", format!("`{target}` vs 기존 브랜치 `{conflict}`"))));
    }
    let Some(compare_ref) = parent_ref(git, parent)? else { return Ok(Err(("parent-missing", format!("`{parent}`")))) };
    let resolved = git.run(&["rev-parse", "--verify", &format!("{compare_ref}^{{commit}}")])?;
    let fork = py_strip(&resolved.stdout).to_string();
    if resolved.code != 0 || fork.is_empty() {
        return Ok(Err(("git-error", format!("부모 `{compare_ref}` 커밋 해소 실패 (rc={}): {}", resolved.code, received_excerpt(&resolved)))));
    }
    Ok(Ok((target, fork)))
}

/// 저장소에 그 브랜치를 새로 만들 수 없는 까닭. 슬롯을 빌리기 전에 공용 저장소에서 본다.
pub fn new_branch_problem(ctx: &Ctx, repo: &str, branch: &str, parent: &str) -> Result<Option<String>, SlotOpError> {
    let git = SlotGit::new(ctx.git, ctx.env, &crate::paths::bare_repo_path(&ctx.home, repo))?;
    Ok(new_branch(ctx, &git, repo, branch, parent)?.err().map(|(reason, detail)| {
        TaskBranchRefused { slot: "(빌릴 작업 폴더)".to_string(), reason: reason.to_string(), detail }.to_string()
    }))
}

/// 그 슬롯에서 일하는 세션의 묶음 브랜치인가. 사용자가 바꾼 브랜치에서 고치던 것을 지니고 돌아갈 때다.
fn is_working_branch(ctx: &Ctx, slot: &str, branch: &str) -> Result<bool, SlotOpError> {
    let records = read_records(&ctx.home)?;
    for work in records.sessions.iter().flat_map(|row| &row.work).filter(|work| work.slot.as_deref() == Some(slot)) {
        let of_ticket = match (&work.cluster, &work.ticket) {
            (None, Some(ticket)) => TicketFacts::load(ctx, ticket)?.ok().map(|facts| facts.cluster),
            (cluster, _) => cluster.clone(),
        };
        let Some(cluster) = of_ticket else { continue };
        if cluster_field(&ctx.home, &cluster, BRANCH_KEY, ctx.out)?.as_deref() == Some(branch) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `create_task_branch(home, slot, branch, parent=, owner_task=)` — task 소유 슬롯에 부모 브랜치 끝 커밋에서 새 브랜치를 만들고
/// 부모를 기록한다. 앞 확인 거절은 아무것도 만들지 않는다.
pub fn create_task_branch(ctx: &Ctx, slot: &str, branch: &str, parent: &str, owner_task: &str) -> Result<SwitchResult, SlotOpError> {
    let refuse = |reason: &str, detail: String| -> SlotOpError {
        SlotRefusal::TaskBranchRefused(TaskBranchRefused { slot: slot.to_string(), reason: reason.to_string(), detail }).into()
    };
    refuse_readonly(ctx, slot, "task branch")?;
    let Some(lease) = read_lease(&ctx.home, slot)? else { return Err(refuse("unregistered", String::new())) };
    if lease.state != STATE_LEASED || lease.session != owner_task {
        return Err(refuse("not-owner", format!("task {} · 보유 명의 {}", py_repr_str(owner_task), py_repr_str(&lease.session))));
    }
    let Some(path) = slot_worktree(ctx, slot)? else {
        return Err(refuse("no-worktree", display(&slot_path(&ctx.home, slot))));
    };
    let git = slot_git(ctx, &path)?;
    // 브랜치가 없거나 보호 브랜치인 슬롯의 변경은 커밋할 수 없으므로 새 브랜치로 지니고 간다. 겹치면 git 이 거절하고 아무것도 바뀌지 않는다.
    let protected = repo_protected(&ctx.home, &lease.repo)?;
    if current_branch_at(&git)?.is_some_and(|current| !protected.contains(&current)) && is_dirty(&git)? {
        return Err(refuse("dirty", String::new()));
    }
    if rebase_in_progress(&git, &path)? {
        return Err(refuse("rebase-in-progress", String::new()));
    }
    let (target, fork) = match new_branch(ctx, &git, &lease.repo, branch, parent)? {
        Ok(made) => made,
        Err((reason, detail)) => return Err(refuse(reason, detail)),
    };
    let created = git.run(&["checkout", "--no-recurse-submodules", "-b", &target, &fork])?;
    if created.code != 0 {
        return Err(refuse("git-error", format!("`checkout -b {target}` 실패 (rc={}): {}", created.code, received_excerpt(&created))));
    }
    resync_submodules_selective(ctx, &git)?;
    match record_branch_parent(&git, &target, parent, &fork) {
        Ok(()) => {}
        Err(SlotGitError::BranchParent(text)) => return Err(refuse("record-failed", format!("`{target}` 부모 기록 실패: {text}"))),
        Err(other) => return Err(other.into()),
    }
    let recorded = rerecord_branch_snapshot(ctx, slot, &target, &refuse)?;
    Ok(SwitchResult { slot: slot.to_string(), branch: target, head: head_of(&recorded), requested: branch.to_string() })
}

// ── dev·sync ─────────────────────────────────────────────────────────────

/// `dev(home, slot, sub, branch)` — 슬롯 submodule 을 dev 브랜치에 올린다(`-C <sub> checkout -b`, 이미 있으면 `checkout`). `(종료 코드,
/// 받은 글)`. `submodule status` 실패와 `show-ref` 의 2 이상 종료는 엔진 오류다(설계 D9). 슬롯 폴더가 없으면 submodule 목록이 빈
/// `SubmoduleNotInSlot` 이다(Python 의 결과와 같고 git 을 부르지 않는다).
pub fn dev(ctx: &Ctx, slot: &str, sub: &str, branch: &str) -> Result<(i32, String), SlotOpError> {
    refuse_readonly(ctx, slot, "dev")?;
    let not_in_slot = |known: Vec<String>| -> SlotOpError {
        SlotRefusal::SubmoduleNotInSlot(SubmoduleNotInSlot { slot: slot.to_string(), sub: sub.to_string(), known }).into()
    };
    let Some(path) = slot_worktree(ctx, slot)? else { return Err(not_in_slot(Vec::new())) };
    let git = slot_git(ctx, &path)?;
    let status = submodule_status(&git)?;
    let known = parse_submodule_paths(&status);
    if !known.iter().any(|known| known == sub) {
        return Err(not_in_slot(known));
    }
    let classified = classify_unset_submodules(&git, &submodule_entries(&git.cwd, &status)?, slot)?;
    if classified.iter().any(|(path, kind)| path == sub && DEV_UNAVAILABLE_KINDS.contains(kind)) {
        return Ok((1, format!("submodule {} 은 폴더 밖이거나 초기화 안 됨, sync 후 dev를 지정한다", py_repr_str(sub))));
    }
    let created = git.run(&["-C", sub, "checkout", "-b", branch])?;
    if created.code == 0 {
        return Ok((0, received(&created)));
    }
    let reference = format!("refs/heads/{branch}");
    let args = ["-C", sub, "show-ref", "--verify", "--quiet", reference.as_str()];
    let exists = git.run(&args)?;
    match exists.code {
        0 => {
            let switched = git.run(&["-C", sub, "checkout", branch])?;
            Ok((switched.code, received(&switched)))
        }
        SHOW_REF_MISSING_RC => Ok((created.code, received(&created))),
        _ => Err(SlotGitError::from(called_process_error(&git.cwd, &args, &exists)).into()),
    }
}

/// `sync(home, slot)` — 브랜치를 바꾸지 않고 submodule 을 pin 에 다시 맞춘다(readonly 거절). 슬롯 폴더가 없으면 엔진 오류다.
pub fn sync(ctx: &Ctx, slot: &str) -> Result<(), SlotOpError> {
    refuse_readonly(ctx, slot, "sync")?;
    let Some(path) = slot_worktree(ctx, slot)? else {
        return Err(SlotOpError::engine(
            "실행 오류",
            format!("슬롯 {} 의 폴더 {} 가 없다 — submodule 을 맞출 작업 폴더가 없다", py_repr_str(slot), display(&slot_path(&ctx.home, slot))),
        ));
    };
    Ok(resync_submodules_selective(ctx, &slot_git(ctx, &path)?)?)
}

#[cfg(test)]
mod tests {
    //! Python `test_worktree_pool.py` 의 이 모듈 몫(설계 시험 대응표 `branch_checkout::tests`)과 설계 D3·D8·D9·D12, G2·G3·G10·G13·G14,
    //! 민감도 S9.
    use super::*;
    use crate::worktree_pool::fake::*;
    use pm_core::exit::PmError;
    use pm_pycompat::pyjson::loads;

    fn refusal(error: SlotOpError) -> SlotRefusal {
        match error {
            SlotOpError::Refused(refusal) => refusal,
            other => panic!("거절이 아니다: {other}"),
        }
    }

    fn engine_kind(error: SlotOpError) -> String {
        match error {
            SlotOpError::Pm(PmError::Engine(error)) => error.kind,
            other => panic!("엔진 오류가 아니다: {other}"),
        }
    }

    fn reason(error: SlotOpError) -> String {
        match refusal(error) {
            SlotRefusal::SwitchRefused(e) => e.reason,
            SlotRefusal::TaskBranchRefused(e) => e.reason,
            SlotRefusal::RefreshRefused(e) => e.reason,
            other => panic!("사유 있는 거절이 아니다: {other}"),
        }
    }

    fn readonly(slot: &str, git: Option<&str>) -> Lease {
        Lease { role: LEASE_ROLE_READONLY.into(), git: git.map(|text| loads(text).unwrap()), ..lease(slot, "R", "", "leased") }
    }

    // ── refresh ──

    #[test]
    fn refresh_refuses_non_readonly_and_missing_base() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.make_slot("work/R_2");
        home.seed(&[lease("work/R_1", "R", "t1", "leased"), readonly("work/R_2", None)]);
        let git = FakeGit::new();
        assert_eq!(reason(refresh(&home.ctx(&git), "work/R_1", None).unwrap_err()), "not-readonly");
        assert_eq!(reason(refresh(&home.ctx(&git), "work/R_9", None).unwrap_err()), "not-readonly");
        assert_eq!(reason(refresh(&home.ctx(&git), "work/R_2", None).unwrap_err()), "no-base");
        assert!(git.calls.borrow().is_empty());
    }

    #[test]
    fn refresh_dirty_refused_without_reset() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[readonly("work/R_1", Some(r#"{"base": {"branch": "main", "commit": "c"}}"#))]);
        let git = FakeGit::new();
        git.dirty.set(true);
        assert_eq!(reason(refresh(&home.ctx(&git), "work/R_1", None).unwrap_err()), "dirty");
        assert!(!git.did(&["fetch"]) && !git.did(&["checkout"]));
    }

    /// 기록된 기준(무인자)은 origin·로컬 비교 ref 로 풀고, 이동 뒤 submodule 재동기·상태 기록(base.commit 갱신)·새 HEAD 를 돌려준다.
    #[test]
    fn refresh_moves_to_recorded_base_and_rerecords() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[readonly("work/R_1", Some(r#"{"base": {"branch": "main", "commit": "old"}}"#))]);
        let git = submodule_git("vendor/sub", false);
        let (git_ref, head) = refresh(&home.ctx(&git), "work/R_1", None).unwrap();
        assert_eq!((git_ref.as_str(), head.as_str()), ("origin/main", HEAD_SHA));
        assert!(git.did(&["checkout", "--detach", "origin/main"]));
        assert!(git.did(&["submodule", "update", "--init", "--recursive", "--force"]));
        let recorded = home.lease("work/R_1").unwrap().git.unwrap();
        assert_eq!(recorded.get("base").unwrap().get("commit"), Some(&JValue::Str(HEAD_SHA.into())));
    }

    /// `--onto` 는 준 ref 그대로(origin 대체 없음). 7장 G2: fetch 실패는 경고 뒤 계속.
    #[test]
    fn refresh_onto_is_literal_and_fetch_failure_warns() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[readonly("work/R_1", None)]);
        let git = FakeGit { fetch_rc: 1, ..FakeGit::new() };
        let (git_ref, _) = refresh(&home.ctx(&git), "work/R_1", Some("develop")).unwrap();
        assert_eq!(git_ref, "develop");
        assert_eq!(
            home.stderr(),
            "[경고] 슬롯 work/R_1 `git fetch origin` 실패 (rc=1): fatal: could not fetch\n  로컬 `develop`(동결 head)로 detach 이동한다 — \
             네트워크 복구 후 재-refresh 하라 (fail-soft).\n"
        );
    }

    #[test]
    fn refresh_checkout_or_submodule_failure_is_git_error() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[readonly("work/R_1", None)]);
        let git = FakeGit::new().on(|args| args.starts_with(&["checkout", "--detach"]).then(|| ok(1, "error: pathspec\n")));
        let error = refusal(refresh(&home.ctx(&git), "work/R_1", Some("nope")).unwrap_err());
        assert!(error.to_string().ends_with("— `git checkout --detach nope` 실패 (rc=1): error: pathspec — `--onto` 는 준 ref 를 그대로 해소한다(자동 대체 없음). 원격 기준을 원하면 `origin/<branch>` 로 명시하라"), "{error}");
        let git = submodule_git("vendor/sub", false).on(|args| args.starts_with(&["submodule", "update"]).then(|| ok(1, "x\n")));
        assert_eq!(reason(refresh(&home.ctx(&git), "work/R_1", Some("main")).unwrap_err()), "git-error");
        assert_eq!(home.lease("work/R_1").unwrap().git, None, "실패하면 기록을 바꾸지 않는다");
    }

    /// 다른 동작 D12: 이동 뒤 HEAD 조회의 2 이상 종료는 빈 글이 아니라 엔진 오류.
    #[test]
    fn refresh_head_lookup_failure_is_engine_error() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[readonly("work/R_1", None)]);
        let calls = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = calls.clone();
        let git = FakeGit::new().on(move |args| {
            (args == ["rev-parse", "-q", "--verify", "HEAD"]).then(|| {
                seen.set(seen.get() + 1);
                if seen.get() > 1 { ok(128, "fatal\n") } else { ok(0, &format!("{HEAD_SHA}\n")) }
            })
        });
        assert_eq!(engine_kind(refresh(&home.ctx(&git), "work/R_1", Some("main")).unwrap_err()), "명령 실패");
        assert_eq!(calls.get(), 2);
    }

    // ── rebase ──

    fn owned(slot: &str) -> Lease {
        lease(slot, "R", "t1", "leased")
    }

    fn rebase_one_slot(home: &PoolHome, git: &FakeGit, onto: Option<&str>, owner: Option<&str>) -> RebaseSlotResult {
        rebase(&home.ctx(git), &["work/R_1".to_string()], onto, owner).unwrap().remove(0)
    }

    #[test]
    fn rebase_skip_reasons() {
        let home = PoolHome::new();
        home.seed(&[readonly("work/R_1", None)]);
        let git = FakeGit::new();
        assert_eq!(rebase_one_slot(&home, &git, None, Some("t1")).reason.as_deref(), Some("readonly"));
        home.seed(&[lease("work/R_1", "R", "t2", "leased")]);
        assert_eq!(rebase_one_slot(&home, &git, None, Some("t1")).reason.as_deref(), Some("not-owner:t2"));
        home.seed(&[lease("work/R_1", "R", "", "idle")]);
        assert_eq!(rebase_one_slot(&home, &git, None, Some("t1")).reason.as_deref(), Some("not-owner"));
        home.seed(&[owned("work/R_1")]);
        assert_eq!(rebase_one_slot(&home, &git, None, Some("t1")).reason.as_deref(), Some("no-worktree"));
        home.make_slot("work/R_1");
        git.dirty.set(true);
        assert_eq!(rebase_one_slot(&home, &git, None, Some("t1")).reason.as_deref(), Some("dirty"));
        git.dirty.set(false);
        assert_eq!(rebase_one_slot(&home, &git, None, Some("t1")).reason.as_deref(), Some("no-branch"));
        let git = FakeGit::new().with_head("feat");
        assert_eq!(rebase_one_slot(&home, &git, None, Some("t1")).reason.as_deref(), Some("no-parent"));
        let missing = FakeGit::new().with_head("feat").on(|args| args.starts_with(&["rev-parse", "--verify"]).then(|| ok(128, "")));
        assert_eq!(rebase_one_slot(&home, &missing, Some("nope"), Some("t1")).reason.as_deref(), Some("unresolvable-onto"));
        assert!(!git.did(&["rebase"]) && !missing.did(&["rebase"]));
    }

    /// 다른 동작 D3: 세션을 정하지 못하면 어느 행도 내 것이 아니다(Python 의 호스트-pid 와 같은 결과).
    #[test]
    fn rebase_without_session_is_not_owner() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[owned("work/R_1"), lease("work/R_2", "R", "t2", "leased")]);
        let git = FakeGit::new().with_head("feat");
        let result = rebase(&home.ctx(&git), &["work/R_1".to_string()], None, None).unwrap().remove(0);
        assert_eq!(result.reason.as_deref(), Some("not-owner:t1"));
        assert!(git.calls.borrow().is_empty());
    }

    /// 다른 동작 D8(G10): `rev-parse --git-path` 의 0 아닌 종료는 진행 중 아님이 아니라 엔진 오류.
    #[test]
    fn rebase_in_progress_lookup_failure_is_engine_error() {
        let home = PoolHome::new();
        let path = home.make_slot("work/R_1");
        home.seed(&[owned("work/R_1")]);
        let git = FakeGit::new().with_head("feat").on(|args| args.starts_with(&["rev-parse", "--git-path"]).then(|| ok(128, "fatal\n")));
        let error = rebase(&home.ctx(&git), &["work/R_1".to_string()], None, Some("t1")).unwrap_err();
        assert_eq!(engine_kind(error), "명령 실패");
        std::fs::create_dir_all(path.join("gitdir/rebase-merge")).unwrap();
        let marker = path.join("gitdir/rebase-merge");
        let git = FakeGit::new().with_head("feat").on(move |args| {
            (args == ["rev-parse", "--git-path", "rebase-merge"]).then(|| ok(0, &format!("{}\n", display(&marker))))
        });
        assert_eq!(rebase_one_slot(&home, &git, None, Some("t1")).reason.as_deref(), Some("in-progress"));
    }

    /// 민감도 S9: 충돌이면 그 상태 그대로(rebase --abort 없음), 부모 기록·대여 기록을 바꾸지 않는다.
    #[test]
    fn rebase_conflict_leaves_state() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[owned("work/R_1")]);
        let git = FakeGit::new().with_head("feat").on(|args| (args.first() == Some(&"rebase")).then(|| ok(1, "CONFLICT (content): a/x.txt\n")));
        git.config.borrow_mut().push(("branch.feat.pm-parent".into(), "main".into()));
        git.config.borrow_mut().push(("branch.feat.pm-fork".into(), "f0".into()));
        let before = std::fs::read(crate::paths::leases_file(&home.home)).unwrap();
        let result = rebase_one_slot(&home, &git, None, Some("t1"));
        assert_eq!((result.outcome, result.reason.as_deref(), result.base.as_deref()), ("conflict", Some("CONFLICT (content): a/x.txt"), Some("main")));
        assert!(!git.argvs().iter().any(|args| args.contains(&"--abort".to_string())));
        assert!(git.config.borrow().iter().any(|(key, value)| key == "branch.feat.pm-fork" && value == "f0"), "부모 기록 그대로");
        assert_eq!(std::fs::read(crate::paths::leases_file(&home.home)).unwrap(), before);
    }

    /// 성공: 부모 기록(fork=대상 끝) 다시 쓰기, 상태 기록, 새 HEAD. 7장 G3: fetch 실패면 경고 뒤 로컬 부모 위로.
    #[test]
    fn rebase_success_records_parent_and_snapshot() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[owned("work/R_1")]);
        let git = FakeGit { fetch_rc: 1, ..FakeGit::new() }.with_head("feat");
        git.config.borrow_mut().push(("branch.feat.pm-parent".into(), "develop".into()));
        git.config.borrow_mut().push(("branch.feat.pm-fork".into(), "f0".into()));
        let result = rebase_one_slot(&home, &git, None, Some("t1"));
        assert_eq!((result.outcome, result.base.as_deref(), result.new_head.as_deref()), ("rebased", Some("develop"), Some(HEAD_SHA)));
        assert!(git.did(&["rebase", "--merge", "develop"]));
        assert!(git.config.borrow().iter().any(|(key, value)| key == "branch.feat.pm-fork" && value == HEAD_SHA));
        assert!(home.stderr().contains("로컬 `develop`(동결 head)로 rebase 를 시도한다"), "{}", home.stderr());
        assert_eq!(home.lease("work/R_1").unwrap().git.unwrap().get("branch"), Some(&JValue::Str("feat".into())));
    }

    // ── switch ──

    #[test]
    fn switch_pre_checks_have_no_side_effects() {
        let home = PoolHome::new();
        home.seed(&[readonly("work/R_9", None)]);
        let git = FakeGit::new();
        assert_eq!(refusal(switch(&home.ctx(&git), "work/R_9", "feat").unwrap_err()).type_name(), "ReadonlySlotMutation");
        assert_eq!(reason(switch(&home.ctx(&git), "work/R_1", "feat").unwrap_err()), "unregistered");
        home.seed(&[owned("work/R_1")]);
        assert_eq!(reason(switch(&home.ctx(&git), "work/R_1", "feat").unwrap_err()), "no-worktree");
        home.make_slot("work/R_1");
        git.dirty.set(true);
        assert_eq!(reason(switch(&home.ctx(&git), "work/R_1", "feat").unwrap_err()), "dirty");
        git.dirty.set(false);
        let invalid = FakeGit::new().on(|args| args.contains(&"check-ref-format").then(|| ok(128, "")));
        assert_eq!(reason(switch(&home.ctx(&invalid), "work/R_1", "a..b").unwrap_err()), "invalid-ref");
        assert_eq!(reason(switch(&home.ctx(&git), "work/R_1", "main").unwrap_err()), "protected");
        let absent = FakeGit::new().on(|args| args.starts_with(&["show-ref"]).then(|| ok(1, "")));
        assert_eq!(reason(switch(&home.ctx(&absent), "work/R_1", "feat").unwrap_err()), "not-found");
        let elsewhere_list = home.porcelain("R", &[]) + &format!("worktree {}\nHEAD {HEAD_SHA}\nbranch refs/heads/feat\n\n", display(&home.root().join("work/R_2")));
        let elsewhere = FakeGit::new();
        *elsewhere.worktree_list.borrow_mut() = elsewhere_list;
        assert_eq!(reason(switch(&home.ctx(&elsewhere), "work/R_1", "feat").unwrap_err()), "checked-out-elsewhere");
        let upstream = FakeGit::new().on(|args| args.starts_with(&["rev-parse", "--abbrev-ref"]).then(|| ok(0, "origin/main\n")));
        assert_eq!(reason(switch(&home.ctx(&upstream), "work/R_1", "feat").unwrap_err()), "protected-upstream");
        for fake in [&git, &invalid, &absent, &elsewhere, &upstream] {
            assert!(!fake.did(&["checkout"]));
        }
        assert_eq!(home.lease("work/R_1").unwrap().git, None);
    }

    /// 성공: 전환, 보존 기록 지우기, 상태 기록. 원문이 펼쳐지면(`@{-1}`) 알림 한 줄.
    #[test]
    fn switch_records_snapshot_and_clears_preserved_records() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[owned("work/R_1")]);
        let git = FakeGit::new().with_head("main").on(|args| {
            (args.contains(&"check-ref-format") && args.last() == Some(&"@{-1}")).then(|| ok(0, "feat\n"))
        });
        git.config.borrow_mut().push(("branch.feat.pm-slot".into(), "work/R_3".into()));
        let result = switch(&home.ctx(&git), "work/R_1", "@{-1}").unwrap();
        assert_eq!((result.branch.as_str(), result.requested.as_str(), result.head.as_deref()), ("feat", "@{-1}", Some(HEAD_SHA)));
        assert!(result.expanded());
        assert!(git.did(&["checkout", "--no-recurse-submodules", "feat"]));
        assert!(git.config.borrow().is_empty(), "보존 기록을 지웠다");
        assert!(home.stderr().starts_with("[알림] 슬롯 work/R_1 switch: 입력 `@{-1}` → `feat` 로 해소됨(revspec 확장)"), "{}", home.stderr());
        assert_eq!(home.lease("work/R_1").unwrap().git.unwrap().get("branch"), Some(&JValue::Str("feat".into())));
    }

    /// 다른 동작 D15: 브랜치 이름 정규화는 슬롯 폴더에서 돌고 인자 줄 앞에 `-C <슬롯>` 이 붙는다(Python 은 `-C` 없이 슬롯 폴더에서
    /// `check-ref-format --branch <b>`). R2-09 `normalize_branch_name` 이 늘 `-C` 를 붙여서다.
    #[test]
    fn branch_normalization_runs_in_slot_with_extra_dash_c() {
        let home = PoolHome::new();
        let slot = home.make_slot("work/R_1");
        home.seed(&[owned("work/R_1")]);
        let git = FakeGit::new().with_head("main");
        switch(&home.ctx(&git), "work/R_1", "feat").unwrap();
        let checks: Vec<_> = git.calls.borrow().iter().filter(|call| call.args.contains(&"check-ref-format".to_string())).cloned().collect();
        assert_eq!(checks.len(), 2, "정규화와 고정점 확인");
        for call in checks {
            assert_eq!(call.cwd, slot);
            assert_eq!(call.args, ["-C", &display(&slot), "check-ref-format", "--branch", "feat"]);
        }
    }

    #[test]
    fn switch_checkout_failure_is_git_error_and_record_mismatch_is_record_failed() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[owned("work/R_1")]);
        let failing = FakeGit::new().on(|args| args.starts_with(&["checkout"]).then(|| ok(1, "error: would be overwritten\n")));
        let error = refusal(switch(&home.ctx(&failing), "work/R_1", "feat").unwrap_err());
        assert!(error.to_string().ends_with("— 브랜치 전환 실패: error: would be overwritten"), "{error}");
        let stuck = FakeGit::new().on(|args| args.starts_with(&["checkout"]).then(|| ok(0, "")));
        let error = refusal(switch(&home.ctx(&stuck), "work/R_1", "feat").unwrap_err());
        assert!(error.to_string().ends_with("— 기록된 branch=`None`"), "{error}");
    }

    // ── task branch ──

    #[test]
    fn task_branch_checks_and_success() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[owned("work/R_1")]);
        let git = FakeGit::new();
        let error = refusal(create_task_branch(&home.ctx(&git), "work/R_1", "task/x", "main", "t2").unwrap_err());
        assert!(error.to_string().ends_with("— task 't2' · 보유 명의 't1'"), "{error}");
        assert_eq!(reason(create_task_branch(&home.ctx(&git), "work/R_1", "task/x", "main", "t1").unwrap_err()), "exists");
        let fresh = |answer: fn(&[&str]) -> Option<Result<crate::git::GitOutput, crate::git::GitError>>| FakeGit::new().on(answer);
        let ambiguous = fresh(|args| args.starts_with(&["show-ref"]).then(|| ok(if args[3].starts_with("refs/remotes/") { 0 } else { 1 }, "")));
        assert_eq!(reason(create_task_branch(&home.ctx(&ambiguous), "work/R_1", "x", "main", "t1").unwrap_err()), "ambiguous-ref");
        let df = fresh(|args| args.starts_with(&["show-ref"]).then(|| ok(if args[3] == "refs/heads/task" { 0 } else { 1 }, "")));
        assert_eq!(reason(create_task_branch(&home.ctx(&df), "work/R_1", "task/x", "main", "t1").unwrap_err()), "df-conflict");
        let no_parent = fresh(|args| args.starts_with(&["show-ref"]).then(|| ok(1, "")));
        assert_eq!(reason(create_task_branch(&home.ctx(&no_parent), "work/R_1", "task/x", "gone", "t1").unwrap_err()), "parent-missing");
        let ok_git = fresh(|args| (args.starts_with(&["show-ref"]) && args[3].contains("task")).then(|| ok(1, "")));
        let result = create_task_branch(&home.ctx(&ok_git), "work/R_1", "task/x", "main", "t1").unwrap();
        assert_eq!((result.branch.as_str(), result.head.as_deref()), ("task/x", Some(HEAD_SHA)));
        assert!(ok_git.did(&["checkout", "--no-recurse-submodules", "-b", "task/x", HEAD_SHA]));
        assert!(ok_git.config.borrow().iter().any(|(key, value)| key == "branch.task/x.pm-parent" && value == "main"));
    }

    // ── dev·sync ──

    /// 다른 동작 D9(G13·G14): `submodule status` 실패와 `show-ref` 2 이상 종료는 엔진 오류.
    #[test]
    fn dev_status_or_show_ref_failure_is_engine_error() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[owned("work/R_1")]);
        let failing = submodule_git("vendor/sub", false).on(|args| (args == ["submodule", "status"]).then(|| ok(128, "fatal\n")));
        assert_eq!(engine_kind(dev(&home.ctx(&failing), "work/R_1", "vendor/sub", "d").unwrap_err()), "명령 실패");
        let listed = || FakeGit { submodule_status: " a1 vendor/sub (heads/main)\n".into(), ..FakeGit::new() };
        let error = refusal(dev(&home.ctx(&listed()), "work/R_1", "../x", "d").unwrap_err());
        assert_eq!(error.to_string(), "submodule '../x' 이 슬롯 work/R_1 의 submodule 목록에 없다 (등록: ['vendor/sub']) — 슬롯 밖 경로·오타 거부(경계 보호).");
        let broken = listed()
            .on(|args| (args.get(2) == Some(&"checkout")).then(|| ok(128, "fatal: exists\n")))
            .on(|args| (args.get(2) == Some(&"show-ref")).then(|| ok(128, "")));
        assert_eq!(engine_kind(dev(&home.ctx(&broken), "work/R_1", "vendor/sub", "d").unwrap_err()), "명령 실패");
        let existing = listed()
            .on(|args| (args.get(2..4) == Some(&["checkout", "-b"])).then(|| ok(128, "fatal: exists\n")))
            .on(|args| (args.get(2) == Some(&"show-ref")).then(|| ok(0, "")));
        assert_eq!(dev(&home.ctx(&existing), "work/R_1", "vendor/sub", "d").unwrap(), (0, String::new()));
        assert!(existing.did(&["-C", "vendor/sub", "checkout", "d"]));
    }

    #[test]
    fn sync_and_dev_refuse_readonly() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[readonly("work/R_1", None)]);
        let git = FakeGit::new();
        assert_eq!(refusal(sync(&home.ctx(&git), "work/R_1").unwrap_err()).type_name(), "ReadonlySlotMutation");
        assert_eq!(refusal(dev(&home.ctx(&git), "work/R_1", "s", "b").unwrap_err()).type_name(), "ReadonlySlotMutation");
        assert!(git.calls.borrow().is_empty());
        home.seed(&[owned("work/R_1")]);
        sync(&home.ctx(&git), "work/R_1").unwrap();
        assert_eq!(git.argvs(), [crate::submodule_git::INDEX_ENTRIES]);
    }

    /// 다른 동작 D17(리뷰 F-002): 대여 행은 있고 슬롯 폴더가 없으면 git 을 부르지 않고 엔진 오류다(Python 은 `submodule status`
    /// 1회 뒤 정상 끝). 대여 기록은 바뀌지 않는다.
    #[test]
    fn sync_missing_slot_folder_is_engine_error() {
        let home = PoolHome::new();
        home.seed(&[owned("work/R_1")]);
        let before = std::fs::read(crate::paths::leases_file(&home.home)).unwrap();
        let git = FakeGit::new();
        let failure = sync(&home.ctx(&git), "work/R_1").unwrap_err();
        let error = failure.engine_error().expect("엔진 오류");
        assert_eq!(error.kind, "실행 오류");
        assert!(error.detail.contains("가 없다"), "{}", error.detail);
        assert!(git.calls.borrow().is_empty(), "{:?}", git.argvs());
        assert_eq!(std::fs::read(crate::paths::leases_file(&home.home)).unwrap(), before);
    }

    // ── 체크아웃·submodule 재동기(Python `_SubmoduleGit` 꼴) ──

    const OLD_SHA: &str = "0ld0000000000000000000000000000000000000";

    /// submodule 하나(`sub`, 분리 HEAD)가 있는 슬롯의 가짜 git. `dirty` 면 그 submodule 에 커밋 안 한 변경이 있다.
    fn submodule_git(sub: &'static str, dirty: bool) -> FakeGit {
        FakeGit { submodule_status: format!(" {} {sub} (heads/main)\n", "a".repeat(40)), ..FakeGit::new() }
            .on(move |args| (args == ["-C", sub, "symbolic-ref", "-q", "HEAD"]).then(|| ok(1, "")))
            .on(move |args| (args == ["-C", sub, "status", "--porcelain"]).then(|| ok(0, if dirty { " M lib.txt\n" } else { "" })))
    }

    /// 슬롯 폴더의 submodule `sub` 에 작업 트리 표지(`.git` 파일)를 둔다 — `submodule status` 의 ` `·`+` 항목은 표지가 있어야 꺼내진
    /// 것으로 읽는다(`submodule_entries`).
    fn populate(slot: &Path, sub: &str) {
        let tree = sub.split('/').fold(slot.to_path_buf(), |path, part| path.join(part));
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::write(tree.join(".git"), "gitdir: x\n").unwrap();
    }

    fn resynced(git: &FakeGit) -> Vec<String> {
        git.argvs().into_iter().filter(|args| args.starts_with(&["submodule".to_string(), "update".to_string()])).map(|args| args[args.len() - 1].clone()).collect()
    }

    /// Python `test_checkout_clears_preserved_keys_and_raises_on_other_failures`·`test_checkout_required_success_triggers_resync`·
    /// `test_checkout_required_failure_skips_resync`: 체크아웃 성공 뒤 도착 브랜치의 보존 기록 세 키를 지우고(없는 키 rc 5 는 통과)
    /// 분리 HEAD submodule 을 다시 맞춘다. 체크아웃 실패는 `CheckoutFailed` 이고 재동기가 없으며, 키 지우기의 다른 실패는
    /// `BranchParentError` 다.
    #[test]
    fn checkout_required_clears_preserved_keys_then_resyncs() {
        let home = PoolHome::new();
        let path = home.make_slot("work/R_1");
        populate(&path, "vendor/sub");
        let git = submodule_git("vendor/sub", false).with_head("old");
        let slot = SlotGit::new(&git, &home.env, &path).unwrap();
        checkout_required(&home.ctx(&git), "work/R_1", &slot, "feat").unwrap();
        let unset: Vec<String> = git.argvs().into_iter().filter(|args| args.starts_with(&["config".to_string(), "--unset".to_string()])).map(|args| args[2].clone()).collect();
        assert_eq!(unset, ["branch.feat.pm-slot", "branch.feat.pm-preserved-at", "branch.feat.pm-preserved-reason"]);
        assert!(git.did(&["checkout", "--no-recurse-submodules", "feat"]));
        assert_eq!(resynced(&git), ["vendor/sub"]);

        let failing = submodule_git("vendor/sub", false).with_head("old").on(|args| args.starts_with(&["checkout"]).then(|| ok(1, "error: conflict\n")));
        let slot = SlotGit::new(&failing, &home.env, &path).unwrap();
        let error = refusal(checkout_required(&home.ctx(&failing), "work/R_1", &slot, "feat").unwrap_err());
        assert_eq!(error.type_name(), "CheckoutFailed");
        assert!(!failing.did(&["submodule"]), "체크아웃 실패면 재동기하지 않는다");

        let locked = submodule_git("vendor/sub", false).with_head("old").on(|args| args.starts_with(&["config", "--unset"]).then(|| ok(255, "error: could not lock config file\n")));
        let slot = SlotGit::new(&locked, &home.env, &path).unwrap();
        let error = refusal(checkout_required(&home.ctx(&locked), "work/R_1", &slot, "feat").unwrap_err());
        assert_eq!(error.type_name(), "BranchParentError");
        assert!(error.to_string().contains("보존 기록 지우기 실패"), "{error}");
        assert!(resynced(&locked).is_empty());
    }

    // ── 재배치(Python `_RebaseGit` 꼴) ──

    fn seeded_rebase_lease(slot: &str, session: &str) -> Lease {
        let git = format!(r#"{{"branch": "feat", "head": "{OLD_SHA}", "submodules": [], "recorded_at": "t"}}"#);
        Lease { git: Some(loads(&git).unwrap()), ..lease(slot, "R", session, "leased") }
    }

    /// 브랜치 `feat`(부모 `main`, 갈라진 커밋 OLD) 위 슬롯의 가짜 git. `rebase` 호출마다 `codes` 를 차례로 돌려준다.
    fn rebase_git(codes: Vec<i32>) -> FakeGit {
        let calls = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let git = FakeGit::new().with_head("feat").on(move |args| {
            (args.first() == Some(&"rebase")).then(|| {
                let code = codes[calls.get()];
                calls.set(calls.get() + 1);
                ok(code, if code == 0 { "" } else { "CONFLICT (content): a/x.txt\n" })
            })
        });
        git.config.borrow_mut().push(("branch.feat.pm-parent".into(), "main".into()));
        git.config.borrow_mut().push(("branch.feat.pm-fork".into(), OLD_SHA.into()));
        git
    }

    /// Python `test_rebase_batch_independent_one_conflict_does_not_block_rest`·`test_rebase_task_owner_batch_succeeds`: 슬롯마다
    /// 따로 재배치한다. 앞 슬롯의 충돌이 뒤 슬롯을 막지 않고, 충돌 슬롯의 기록은 그대로다.
    #[test]
    fn rebase_batch_slots_are_independent() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.make_slot("work/R_2");
        home.seed(&[seeded_rebase_lease("work/R_1", "job"), seeded_rebase_lease("work/R_2", "job")]);
        let slots = ["work/R_1".to_string(), "work/R_2".to_string()];
        let git = rebase_git(vec![1, 0]);
        let results = rebase(&home.ctx(&git), &slots, None, Some("job")).unwrap();
        assert_eq!(results.iter().map(|result| result.outcome).collect::<Vec<_>>(), ["conflict", "rebased"]);
        let heads: Vec<Option<JValue>> = home.leases().iter().map(|lease| lease.git.as_ref().unwrap().get("head").cloned()).collect();
        assert_eq!(heads, [Some(JValue::Str(OLD_SHA.into())), Some(JValue::Str(HEAD_SHA.into()))]);
        let git = rebase_git(vec![0, 0]);
        let results = rebase(&home.ctx(&git), &slots, None, Some("job")).unwrap();
        assert_eq!(results.iter().map(|result| result.outcome).collect::<Vec<_>>(), ["rebased", "rebased"]);
    }

    /// Python `test_rebase_onto_conflict_leaves_records_fully_unchanged`: `--onto` 가 풀려도 충돌이면 부모 기록·대여 기록이 그대로다
    /// (onto 를 재배치 전에 쓰지 않는다). `rebase --abort` 도 없다.
    #[test]
    fn rebase_onto_conflict_leaves_records_fully_unchanged() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[seeded_rebase_lease("work/R_1", "job")]);
        let before = std::fs::read(crate::paths::leases_file(&home.home)).unwrap();
        let git = rebase_git(vec![1]);
        let result = rebase(&home.ctx(&git), &["work/R_1".to_string()], Some("develop"), Some("job")).unwrap().remove(0);
        assert_eq!((result.outcome, result.base.as_deref()), ("conflict", Some("develop")));
        assert!(git.did(&["rebase", "--merge", "develop"]));
        assert!(!git.argvs().iter().any(|args| args.contains(&"--abort".to_string())));
        assert_eq!(*git.config.borrow(), [("branch.feat.pm-parent".to_string(), "main".to_string()), ("branch.feat.pm-fork".to_string(), OLD_SHA.to_string())]);
        assert_eq!(std::fs::read(crate::paths::leases_file(&home.home)).unwrap(), before);
    }

    /// Python `test_rebase_slot_session_owner_unchanged_without_task`·`test_rebase_task_owner_does_not_fall_back_to_session`: 명의는
    /// `owner_task` 가 있으면 그것, 없으면 세션 이름이다. `owner_task` 를 주면 세션 이름이 달라도 그 task 의 슬롯을 재배치한다.
    #[test]
    fn rebase_owner_is_task_or_session_name() {
        let mut home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[seeded_rebase_lease("work/R_1", "A_1")]);
        home.env = crate::env::Env::from_pairs([("PM_SESSION_NAME", "A_1")]);
        let slots = ["work/R_1".to_string()];
        assert_eq!(rebase(&home.ctx(&rebase_git(vec![0])), &slots, None, None).unwrap()[0].outcome, "rebased");
        home.seed(&[seeded_rebase_lease("work/R_1", "job")]);
        home.env = crate::env::Env::from_pairs([("PM_SESSION_NAME", "other")]);
        assert_eq!(rebase(&home.ctx(&rebase_git(vec![0])), &slots, None, Some("job")).unwrap()[0].outcome, "rebased");
        assert_eq!(rebase(&home.ctx(&rebase_git(vec![0])), &slots, None, None).unwrap()[0].reason.as_deref(), Some("not-owner:job"));
    }

    // ── 갱신의 ref 고르기(Python `_RefTipGit` 꼴) ──

    const LOCAL_TIP: &str = "10ca100000000000000000000000000000000000";
    const ORIGIN_TIP: &str = "0r191n0000000000000000000000000000000000";

    /// ref 마다 끝 커밋이 정해진 가짜 git. `show-ref` 는 그 ref 가 있을 때 0, `checkout --detach <ref>` 는 HEAD 를 그 끝으로 옮기고
    /// 없는 ref 면 1 이다.
    fn tip_git(tips: &[(&str, &str)]) -> FakeGit {
        let tips: Vec<(String, String)> = tips.iter().map(|(name, tip)| (name.to_string(), tip.to_string())).collect();
        let head = std::rc::Rc::new(RefCell::new(OLD_SHA.to_string()));
        let (moved, shown) = (head.clone(), head);
        let known = tips.clone();
        FakeGit::new()
            .on(move |args| {
                args.starts_with(&["show-ref", "--verify", "--quiet"]).then(|| {
                    let name = args[3].strip_prefix("refs/remotes/").or_else(|| args[3].strip_prefix("refs/heads/")).unwrap();
                    ok(if known.iter().any(|(known, _)| known == name) { 0 } else { 1 }, "")
                })
            })
            .on(move |args| {
                args.starts_with(&["checkout", "--detach"]).then(|| match tips.iter().find(|(name, _)| name == args[2]) {
                    Some((_, tip)) => {
                        *moved.borrow_mut() = tip.clone();
                        ok(0, "")
                    }
                    None => ok(1, &format!("error: pathspec '{}' did not match\n", args[2])),
                })
            })
            .on(move |args| (args == ["rev-parse", "-q", "--verify", "HEAD"]).then(|| ok(0, &format!("{}\n", shown.borrow()))))
    }

    fn recorded_base(home: &PoolHome) -> String {
        pm_pycompat::pyjson::dumps(home.lease("work/R_1").unwrap().git.unwrap().get("base").unwrap(), pm_pycompat::pyjson::JsonLayout::OneLine)
    }

    /// Python `test_refresh_onto_local_branch_takes_local_tip_even_when_origin_differs`·`…_onto_origin_ref_moves_to_origin_tip`·
    /// `…_onto_overrides_recorded_base`·`…_without_onto_falls_back_to_local_when_origin_ref_absent`·
    /// `…_without_onto_still_prefers_origin_tip`·`…_updates_base_commit_when_onto_omitted`: `--onto` 는 준 ref 그대로(origin 대체 없음),
    /// 없으면 기록된 기준을 origin 우선·없으면 로컬로 푼다. 기록 기준은 (브랜치, 새 HEAD) 로 바뀐다.
    #[test]
    fn refresh_ref_choice_and_recorded_base() {
        let cases: [(&[(&str, &str)], Option<&str>, &str, &str, &str); 5] = [
            (&[("task/main", LOCAL_TIP), ("origin/task/main", ORIGIN_TIP)], Some("task/main"), "task/main", LOCAL_TIP, "task/main"),
            (&[("task/main", LOCAL_TIP), ("origin/task/main", ORIGIN_TIP)], Some("origin/task/main"), "origin/task/main", ORIGIN_TIP, "origin/task/main"),
            (&[("develop", LOCAL_TIP), ("origin/develop", ORIGIN_TIP)], Some("develop"), "develop", LOCAL_TIP, "develop"),
            (&[("main", LOCAL_TIP)], None, "main", LOCAL_TIP, "main"),
            (&[("main", LOCAL_TIP), ("origin/main", ORIGIN_TIP)], None, "origin/main", ORIGIN_TIP, "main"),
        ];
        for (tips, onto, expected_ref, expected_head, base_branch) in cases {
            let home = PoolHome::new();
            home.make_slot("work/R_1");
            home.seed(&[readonly("work/R_1", Some(r#"{"base": {"branch": "main", "commit": "c0"}}"#))]);
            let git = tip_git(tips);
            let (git_ref, head) = refresh(&home.ctx(&git), "work/R_1", onto).unwrap();
            assert_eq!((git_ref.as_str(), head.as_str()), (expected_ref, expected_head), "{onto:?}");
            assert_eq!(git.argvs().iter().filter(|args| args.starts_with(&["checkout".to_string()])).count(), 1, "대체 시도 없음");
            assert_eq!(recorded_base(&home), format!(r#"{{"branch": "{base_branch}", "commit": "{expected_head}"}}"#));
        }
    }

    /// Python `test_refresh_unresolvable_onto_fails_loud_without_substitution`: 로컬에 없는 `--onto` 는 origin 에 있어도 대체하지 않고
    /// git-error 로 멈추며 기록 기준이 그대로다.
    #[test]
    fn refresh_unresolvable_onto_fails_without_substitution() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[readonly("work/R_1", Some(r#"{"base": {"branch": "main", "commit": "c0"}}"#))]);
        let git = tip_git(&[("origin/task/main", ORIGIN_TIP)]);
        let error = refusal(refresh(&home.ctx(&git), "work/R_1", Some("task/main")).unwrap_err());
        assert!(matches!(&error, SlotRefusal::RefreshRefused(refused) if refused.reason == "git-error"), "{error}");
        assert!(error.to_string().contains("task/main") && error.to_string().contains("자동 대체"), "{error}");
        assert!(!git.did(&["checkout", "--detach", "origin/task/main"]));
        assert_eq!(recorded_base(&home), r#"{"branch": "main", "commit": "c0"}"#);
    }

    /// Python `test_refresh_fetch_failure_warning_names_the_actual_fallback_ref`: fetch 실패 경고가 로컬 브랜치와 멈춘 remote-tracking
    /// ref 를 가른다.
    #[test]
    fn refresh_fetch_failure_warning_names_the_actual_fallback_ref() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[readonly("work/R_1", Some(r#"{"base": {"branch": "main", "commit": "c0"}}"#))]);
        refresh(&home.ctx(&FakeGit { fetch_rc: 1, ..FakeGit::new() }), "work/R_1", None).unwrap();
        assert!(home.stderr().contains("로컬 `main`(동결 head)"), "{}", home.stderr());
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[readonly("work/R_1", Some(r#"{"base": {"branch": "main", "commit": "c0"}}"#))]);
        refresh(&home.ctx(&FakeGit { fetch_rc: 1, ..FakeGit::new() }), "work/R_1", Some("origin/main")).unwrap();
        assert!(home.stderr().contains("stale remote-tracking `origin/main`(직전 fetch 시점 동결)"), "{}", home.stderr());
        assert!(!home.stderr().contains("로컬 `origin/main`"));
    }

    // ── 전환 ──

    fn switch_home(git_record: Option<&str>) -> PoolHome {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[Lease { git: git_record.map(|text| loads(text).unwrap()), ..owned("work/R_1") }]);
        home
    }

    /// Python `test_switch_rebase_in_progress_refused`: 재배치가 진행 중이면 체크아웃 없이 거절하고 해소 명령을 싣는다.
    #[test]
    fn switch_rebase_in_progress_refused() {
        let home = switch_home(None);
        let marker = home.root().join("work/R_1/gitdir/rebase-merge");
        std::fs::create_dir_all(&marker).unwrap();
        let git = FakeGit::new().with_head("main").on(move |args| {
            (args == ["rev-parse", "--git-path", "rebase-merge"]).then(|| ok(0, &format!("{}\n", display(&marker))))
        });
        let error = refusal(switch(&home.ctx(&git), "work/R_1", "task/main").unwrap_err());
        assert!(matches!(&error, SlotRefusal::SwitchRefused(refused) if refused.reason == "rebase-in-progress"), "{error}");
        assert!(error.to_string().contains("pm worktree rebase work/R_1 --abort"), "{error}");
        assert!(!git.did(&["checkout"]));
    }

    /// Python `test_switch_revspec_expanding_to_protected_is_refused`·`test_switch_unnormalizable_ref_refused`: 보호 검사는 풀린 이름으로
    /// 한다(`@{-1}` → main 거절, 알림 한 줄). 정규화가 빈 출력이면 invalid-ref. 둘 다 체크아웃·기록 변경이 없다.
    #[test]
    fn switch_checks_the_resolved_name() {
        let home = switch_home(Some(r#"{"branch": "feature-x", "head": "h"}"#));
        let git = FakeGit::new().with_head("feature-x").on(|args| {
            (args.contains(&"check-ref-format") && args.last() == Some(&"@{-1}")).then(|| ok(0, "main\n"))
        });
        let error = refusal(switch(&home.ctx(&git), "work/R_1", "@{-1}").unwrap_err());
        assert!(matches!(&error, SlotRefusal::SwitchRefused(refused) if refused.reason == "protected" && refused.detail.contains("main")), "{error}");
        assert!(home.stderr().contains("해소됨"), "{}", home.stderr());
        let empty = FakeGit::new().with_head("main").on(|args| args.contains(&"check-ref-format").then(|| ok(0, "")));
        assert_eq!(reason(switch(&home.ctx(&empty), "work/R_1", "task/main").unwrap_err()), "invalid-ref");
        assert!(!git.did(&["checkout"]) && !empty.did(&["checkout"]));
        assert_eq!(home.lease("work/R_1").unwrap().git.unwrap().get("branch"), Some(&JValue::Str("feature-x".into())));
    }

    /// Python `test_switch_record_exception_converges_to_record_failed`·`test_switch_record_exception_preserves_cause`: 상태 기록
    /// 쓰기의 실패도 record-failed 로 모이고, 해소 명령과 원래 실패 글을 싣는다(기록 임시 자리에 폴더를 두어 쓰기를 실패시킨다).
    #[test]
    fn switch_record_write_failure_is_record_failed_with_cause() {
        let home = switch_home(None);
        std::fs::create_dir_all(crate::paths::leases_file(&home.home).with_extension("json.tmp")).unwrap();
        let git = FakeGit::new().with_head("main");
        let error = refusal(switch(&home.ctx(&git), "work/R_1", "task/main").unwrap_err());
        assert!(matches!(&error, SlotRefusal::SwitchRefused(refused) if refused.reason == "record-failed"), "{error}");
        let text = error.to_string();
        assert!(text.contains("record work/R_1"), "{text}");
        assert!(text.contains("슬롯 대여 기록 쓰기 예외: ") && text.contains("worktree-leases.json"), "{text}");
        assert!(git.did(&["checkout", "--no-recurse-submodules", "task/main"]), "전환은 이미 일어났다");
    }

    /// 손으로 다른 브랜치에 갔다가 같은 초 안에 돌아오면 새 기록이 앞의 기록과 같다. 기록한 것이므로 성공이다. 기록하지 못한 것은 슬롯 폴더가
    /// 사라진 때이고, 앞의 기록이 대상 브랜치를 가리켜도 실패다.
    #[test]
    fn switch_back_within_the_same_second_is_recorded() {
        let snapshot = format!(r#"{{"branch": "task/main", "head": "{HEAD_SHA}", "submodules": [], "recorded_at": "2026-12-10T09:00:00+09:00"}}"#);
        let home = switch_home(Some(&snapshot));
        switch(&home.ctx(&FakeGit::new().with_head("main")), "work/R_1", "task/main").unwrap();
        assert_eq!(home.lease("work/R_1").unwrap().git, Some(loads(&snapshot).unwrap()));

        let home = switch_home(Some(&snapshot));
        let folder = home.root().join("work/R_1");
        let git = FakeGit::new().with_head("main").on(move |args| {
            if args.contains(&"checkout") {
                std::fs::remove_dir_all(&folder).unwrap();
            }
            None
        });
        let error = refusal(switch(&home.ctx(&git), "work/R_1", "task/main").unwrap_err());
        assert!(matches!(&error, SlotRefusal::SwitchRefused(refused) if refused.reason == "record-failed"), "{error}");
        assert!(error.to_string().contains("슬롯 폴더가 없어"), "{error}");
    }

    /// Python `test_switch_records_snapshot_after_resync`·`test_switch_skips_dirty_submodule_with_warning`: 전환 → 재동기 → 상태 기록
    /// 차례. dirty 분리 HEAD submodule 은 경고 뒤 건너뛰고 전환·기록은 그대로 끝난다.
    #[test]
    fn switch_records_snapshot_after_resync() {
        let home = switch_home(None);
        populate(&home.root().join("work").join("R_1"), "vendor/sub");
        let git = submodule_git("vendor/sub", false).with_head("main");
        assert_eq!(switch(&home.ctx(&git), "work/R_1", "task/main").unwrap().branch, "task/main");
        let calls = git.argvs();
        let update = calls.iter().position(|args| args.starts_with(&["submodule".to_string(), "update".to_string()])).unwrap();
        let last_status = calls.iter().rposition(|args| args == &["submodule", "status"]).unwrap();
        assert!(last_status > update, "{calls:?}");

        let home = switch_home(None);
        populate(&home.root().join("work").join("R_1"), "vendor/wip");
        let dirty = submodule_git("vendor/wip", true).with_head("main");
        assert_eq!(switch(&home.ctx(&dirty), "work/R_1", "task/main").unwrap().branch, "task/main");
        assert!(resynced(&dirty).is_empty());
        assert!(home.stderr().contains("'vendor/wip'") && home.stderr().contains("dirty"), "{}", home.stderr());
        assert_eq!(home.lease("work/R_1").unwrap().git.unwrap().get("branch"), Some(&JValue::Str("task/main".into())));
    }

    /// Python `test_switch_feature_tracking_branch_still_allowed`·`test_switch_self_held_branch_passes_hermetic`·
    /// `test_switch_existing_branch_without_dash_c`: 보호 아닌 원격 브랜치 추적과 자기 슬롯이 쥔 브랜치는 통과하고, 기존 브랜치는 `-b`
    /// 없이 전환한다.
    #[test]
    fn switch_allows_feature_tracking_and_self_held_branch() {
        let home = switch_home(None);
        let tracking = FakeGit::new().with_head("main").on(|args| args.starts_with(&["rev-parse", "--abbrev-ref"]).then(|| ok(0, "origin/a5\n")));
        assert_eq!(switch(&home.ctx(&tracking), "work/R_1", "a5").unwrap().branch, "a5");
        assert!(tracking.did(&["checkout", "--no-recurse-submodules", "a5"]), "기존 브랜치는 -b 없이 전환한다");
        assert!(!tracking.argvs().iter().any(|args| args.contains(&"-b".to_string()) || args.contains(&"-B".to_string())));
        let held = FakeGit::new().with_head("task/main");
        *held.worktree_list.borrow_mut() =
            home.porcelain("R", &[]) + &format!("worktree {}\nHEAD {HEAD_SHA}\nbranch refs/heads/task/main\n\n", display(&home.root().join("work/R_1")));
        assert_eq!(switch(&home.ctx(&held), "work/R_1", "task/main").unwrap().branch, "task/main");
        assert_eq!(home.lease("work/R_1").unwrap().git.unwrap().get("branch"), Some(&JValue::Str("task/main".into())));
    }

    /// Python `test_switch_worktree_list_failure_failopen_but_primitive_blocks_reset` 을 R3-03 F7 대로 옮김: 작업 폴더 목록 조회
    /// 실패는 선-검사를 통과시키지 않고 엔진 오류다. 체크아웃·기록 변경이 없다.
    #[test]
    fn switch_worktree_list_failure_is_engine_error() {
        let home = switch_home(Some(r#"{"branch": "dev/x", "head": "h"}"#));
        let git = FakeGit::new().with_head("dev/x").on(|args| (args == ["worktree", "list", "--porcelain"]).then(|| ok(1, "fatal\n")));
        assert_eq!(engine_kind(switch(&home.ctx(&git), "work/R_1", "task/main").unwrap_err()), "명령 실패");
        assert!(!git.did(&["checkout"]));
        assert_eq!(home.lease("work/R_1").unwrap().git.unwrap().get("branch"), Some(&JValue::Str("dev/x".into())));
    }

    // ── dev·sync ──

    /// Python `test_dev_checkout_b_hard_failure_propagates_without_fallback`: 없는 브랜치의 `-b` 실패는 그 종료 코드·글 그대로이고
    /// 맨 체크아웃으로 넘어가지 않는다.
    #[test]
    fn dev_checkout_b_hard_failure_propagates_without_fallback() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[owned("work/R_1")]);
        let git = submodule_git("vendor/sub", false)
            .on(|args| (args.get(2..4) == Some(&["checkout", "-b"])).then(|| ok(128, "fatal: cannot lock ref 'refs/heads/newbranch'\n")))
            .on(|args| (args.get(2) == Some(&"show-ref")).then(|| ok(1, "")));
        let (code, text) = dev(&home.ctx(&git), "work/R_1", "vendor/sub", "newbranch").unwrap();
        assert_eq!((code, text.as_str()), (128, "fatal: cannot lock ref 'refs/heads/newbranch'\n"));
        assert!(!git.did(&["-C", "vendor/sub", "checkout", "newbranch"]));
    }

    /// Python `test_dev_rejects_submodule_outside_slot`: 목록 밖 경로(절대·`..`·오타)는 거절하고 그 경로로 git 을 부르지 않는다.
    #[test]
    fn dev_rejects_paths_outside_the_submodule_list() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[owned("work/R_1")]);
        let git = submodule_git("vendor/sub", false);
        for bad in ["/etc/evil", "../other-repo", "vendor/unknown"] {
            assert_eq!(refusal(dev(&home.ctx(&git), "work/R_1", bad, "feat").unwrap_err()).type_name(), "SubmoduleNotInSlot");
            assert!(!git.argvs().iter().any(|args| args.get(1).map(String::as_str) == Some(bad)), "{bad}");
        }
        assert_eq!(dev(&home.ctx(&git), "work/R_1", "vendor/sub", "feat").unwrap().0, 0);
        assert!(git.did(&["-C", "vendor/sub", "checkout", "-b", "feat"]));
    }

    /// Python `test_classification_failure_refuses_status_and_dev_but_sync_warns`: submodule 분류(인덱스 조회)가 실패하면 상태와 dev 는
    /// 거절, sync 는 경고 뒤 끝낸다. 어느 쪽도 체크아웃·받기를 하지 않는다.
    #[test]
    fn classification_failure_refuses_status_and_dev_but_sync_warns() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[owned("work/R_1")]);
        let git = FakeGit { submodule_status: format!("-{} a/subm\n", "a".repeat(40)), ..FakeGit::new() }
            .on(|args| args.starts_with(&["ls-files", "-t"]).then(|| ok(1, "index failed")));
        let refused = refusal(crate::worktree_status::status(&home.ctx(&git), None, Some("work/R_1")).unwrap_err());
        assert_eq!(refused.type_name(), "SlotFoldersRefused");
        assert_eq!(refusal(dev(&home.ctx(&git), "work/R_1", "a/subm", "dev").unwrap_err()).type_name(), "SlotFoldersRefused");
        sync(&home.ctx(&git), "work/R_1").unwrap();
        assert!(home.stderr().contains("[경고] submodule 분류 실패"), "{}", home.stderr());
        assert!(!git.argvs().iter().any(|args| args.contains(&"checkout".to_string()) || args.contains(&"update".to_string())));
    }

    /// Python `test_sync_dirty_detached_submodule_skipped_with_warning`.
    #[test]
    fn sync_dirty_detached_submodule_skipped_with_warning() {
        let home = PoolHome::new();
        populate(&home.make_slot("work/R_1"), "vendor/sub");
        home.seed(&[owned("work/R_1")]);
        let git = submodule_git("vendor/sub", true);
        sync(&home.ctx(&git), "work/R_1").unwrap();
        assert!(resynced(&git).is_empty());
        assert!(home.stderr().contains("'vendor/sub'") && home.stderr().contains("dirty"), "{}", home.stderr());
    }

    use std::cell::RefCell;

    // ── 옵션 꼴 값(리뷰 F-001) ──

    /// 대여 기록의 기준 브랜치나 `--onto=` 값이 `-` 로 시작하면 `checkout --detach` 를 부르기 전에 엔진 오류(`--` 는 그 자리를 경로로 바꾼다).
    /// 바른 기준의 인자는 그대로다(`refresh_moves_to_recorded_base_and_rerecords`).
    #[test]
    fn refresh_refuses_option_like_recorded_base() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[readonly("work/R_1", Some(r#"{"base": {"branch": "--upload-pack=touch MARK", "commit": "c"}}"#))]);
        let git = FakeGit::new();
        assert_eq!(engine_kind(refresh(&home.ctx(&git), "work/R_1", None).unwrap_err()), "값 오류");
        assert_eq!(engine_kind(refresh(&home.ctx(&git), "work/R_1", Some("--orphan=x")).unwrap_err()), "값 오류", "`--onto=` 값");
        assert!(git.calls.borrow().is_empty(), "{:?}", git.argvs());
    }

    /// 부모 기록(설정 값)이나 `--onto=` 값이 `-` 로 시작하면 `rebase <ref>`·`rev-parse` 를 부르기 전에 엔진 오류, 대여 기록 그대로.
    #[test]
    fn rebase_refuses_option_like_parent_record() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[seeded_rebase_lease("work/R_1", "job")]);
        let before = home.leases();
        let git = rebase_git(vec![0]);
        git.config.borrow_mut()[0].1 = "--exec=touch MARK".into();
        let slots = ["work/R_1".to_string()];
        assert_eq!(engine_kind(rebase(&home.ctx(&git), &slots, None, Some("job")).unwrap_err()), "값 오류");
        assert!(!git.did(&["rebase"]) && !git.did(&["fetch"]), "{:?}", git.argvs());
        let git = rebase_git(vec![0]);
        assert_eq!(engine_kind(rebase(&home.ctx(&git), &slots, Some("--exec=x"), Some("job")).unwrap_err()), "값 오류", "`--onto=` 값");
        assert!(!git.did(&["rebase"]) && !git.did(&["rev-parse", "--verify"]), "{:?}", git.argvs());
        assert_eq!(home.leases(), before);
    }
}
