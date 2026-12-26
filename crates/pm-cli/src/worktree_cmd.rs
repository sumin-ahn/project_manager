//! `pm worktree status|rebase|refresh|record|switch|dev|sync` (Python `cli/worktree_cmd.py`, `app/branch_checkout._rebase_skip_reason`).
//!
//! `status`·`rebase`·`refresh`·`record`·`switch` 는 위치 인자 `<slot>`(임의 슬롯), `dev`·`sync` 는 `--repo`·`--slot` 정체성 인자로 대상을
//! 정한다. 슬롯 폴더 git 은 R3-04 작업 함수가 `.git` 을 확인한 뒤 부르고, `record` 는 기록 전에 이 모듈이 확인한다. 대여 기록 손상은
//! 엔진 오류다(설계 W8).

use crate::config_cli::IdentityArgs;
use crate::config_cmd::{refuse, unhandled};
use crate::session_cmd::{confirmed, interrupt_guard, stop};
use pm_core::exit::{Exit, PmError};
use pm_core::identity_args::{parse_identity, IdentityKind};
use pm_core::slot_git_rules::normalize_folders;
use pm_core::worktree_records::{REBASE_CONFLICT, REBASE_REBASED};
use pm_infra::branch_checkout;
use pm_infra::ctx::Ctx;
use pm_infra::halted::{call_off, halted, halted_text, CalledOff};
use pm_infra::paths::{display, normalize_slot, slot_path, SlotValueError};
use pm_infra::pool_store::{is_registered_task, read_lease, slot_role, slots_for_task_strict};
use pm_infra::process::os_interrupt_raised;
use pm_infra::session_commit::with_slot_lock;
use pm_infra::session_store::caller;
use pm_infra::slot_resolution::{explicit_slot_path, resolve_actor_slot_for_repo, resolve_current_slot};
use pm_infra::slot_snapshot::record_git_snapshot;
use pm_infra::sparse_checkout::{require_tree_folders, run_sparse_checkout, slot_folders};
use pm_infra::worktree_git::{current_branch_at, SlotGit, SlotGitError};
use pm_infra::worktree_pool::{slot_worktree, SlotOpError, SlotRefusal};
use pm_infra::worktree_status;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use pm_pycompat::pyjson::{py_str_value, py_truthy, JValue};

/// 커밋 값을 보일 때의 앞 글자 수.
const SHORT_SHA: usize = 12;
const UNKNOWN_SHA: &str = "?";
/// 받은 git 글을 거절 글에 실을 때의 앞 글자 수.
const DEV_EXCERPT_CHARS: usize = 200;

fn short(text: Option<&str>, fallback: &str) -> String {
    text.filter(|text| !text.is_empty()).unwrap_or(fallback).chars().take(SHORT_SHA).collect()
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

/// `_normalize_slot` — 형식 거절은 `[중단] {글}`(종료 1), 그 밖은 엔진 오류.
fn normalized(ctx: &Ctx, slot: &str) -> Result<Result<String, Exit>, PmError> {
    match normalize_slot(&ctx.home, slot) {
        Ok(slot) => Ok(Ok(slot)),
        Err(SlotValueError::Refused(refused)) => Ok(Err(refuse(ctx, &refused.to_string()))),
        Err(SlotValueError::Engine(error)) => Err(error.into()),
    }
}

// ── status ───────────────────────────────────────────────────────────────

fn field<'a>(row: &'a JValue, key: &str) -> Option<&'a JValue> {
    row.get(key)
}

fn field_text(row: &JValue, key: &str) -> Option<String> {
    match field(row, key) {
        Some(JValue::Str(text)) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

fn flag(row: &JValue, key: &str) -> bool {
    field(row, key).is_some_and(py_truthy)
}

/// `_print_status_row` — 슬롯 git 구성 9~10줄과 submodule 줄.
fn print_status_row(ctx: &Ctx, row: &JValue) -> Result<(), PmError> {
    let slot = field_text(row, "slot").unwrap_or_default();
    let parent = match field(row, "parent") {
        Some(parent @ JValue::Obj(_)) => {
            let fork = match parent.get("fork") {
                Some(JValue::Str(fork)) if !fork.is_empty() => fork.clone(),
                _ => UNKNOWN_SHA.to_string(),
            };
            let mut text = format!("{}@{}", py_str_value(parent.get("name")), short(Some(&fork), UNKNOWN_SHA));
            if matches!(parent.get("ref"), None | Some(JValue::Null)) {
                text.push_str(" (부모 브랜치 없음)");
            } else {
                text.push_str(&format!(" · 앞 {} · 뒤 {}", py_str_value(parent.get("ahead")), py_str_value(parent.get("behind"))));
            }
            text
        }
        _ => "(부모 기록 없음)".to_string(),
    };
    let children: Vec<String> = match field(row, "children") {
        Some(JValue::Arr(items)) => items.iter().map(|item| py_str_value(Some(item))).collect(),
        _ => Vec::new(),
    };
    let role = match field_text(row, "role") {
        Some(role) => role,
        None => slot_role(&ctx.home, &slot)?,
    };
    let out = ctx.out;
    out.line(&format!("# 슬롯 {slot} git 구성 (조회 — 손-git 불요)"));
    out.line(&format!("  role:   {role}"));
    out.line(&format!("  branch: {}", field_text(row, "branch").unwrap_or_else(|| "(detached/미상)".to_string())));
    out.line(&format!("  head:   {}", short(field_text(row, "head").as_deref(), "(미상)")));
    out.line(&format!("  parent: {parent}"));
    out.line(&format!("  children: {}", if children.is_empty() { "(없음)".to_string() } else { children.join(", ") }));
    out.line(&format!("  stashes: {}", field(row, "stashes").map_or_else(|| "0".to_string(), |value| py_str_value(Some(value)))));
    let folders = match field(row, "folders") {
        Some(JValue::Arr(items)) => items.iter().map(|item| py_str_value(Some(item))).collect::<Vec<_>>().join(", "),
        _ => "(제한 없음)".to_string(),
    };
    out.line(&format!("  folders: {folders}"));
    out.line(&format!("  dirty:  {}", if flag(row, "dirty") { "예 (미커밋 변경 있음)" } else { "아니오 (clean)" }));
    if let Some(JValue::Arr(submodules)) = field(row, "submodules") {
        for submodule in submodules {
            let mark = if flag(submodule, "warning") { "⚠" } else { "·" };
            let dirty = if flag(submodule, "dirty") { " ·dirty" } else { "" };
            out.line(&format!(
                "  submodule {mark} {}: {}{dirty}",
                py_str_value(submodule.get("path")),
                py_str_value(submodule.get("kind"))
            ));
        }
    }
    Ok(())
}

/// `_cmd_status` — `--task`(일괄) > `<slot>`(단일) > 인자 없음(기본 세션의 슬롯).
pub(crate) fn status(ctx: &Ctx, slot: Option<&str>, task: Option<&str>) -> Result<Exit, PmError> {
    let (slot, task) = (non_empty(slot), non_empty(task));
    if slot.is_some() && task.is_some() {
        return Ok(refuse(ctx, "status 는 `<slot>`(단일) 또는 `--task <task>`(일괄) 중 하나만 받는다."));
    }
    let rows = match worktree_status::status(ctx, task, slot) {
        Ok(rows) => rows,
        Err(SlotOpError::Refused(refusal @ SlotRefusal::Folders(_))) => return Ok(refuse(ctx, &refusal.to_string())),
        Err(SlotOpError::Refused(SlotRefusal::SlotResolution(error))) => {
            return Ok(refuse(ctx, &format!("대상 슬롯 해소 실패 — {error}")))
        }
        Err(error) => return Err(unhandled(error)),
    };
    if rows.is_empty() {
        ctx.out.line(
            "# 조회 대상 슬롯 없음 — 내 세션 명의로 보유한 leased 슬롯이 없다 (task 모드면 `--task <task>`, 아니면 `<slot>` 으로 대상을 \
             명시하라).",
        );
        return Ok(Exit::Success);
    }
    for (index, row) in rows.iter().enumerate() {
        if index > 0 {
            ctx.out.line("");
        }
        print_status_row(ctx, row)?;
    }
    Ok(Exit::Success)
}

// ── rebase ───────────────────────────────────────────────────────────────

/// `_rebase_skip_reason(home, reason)` — 건너뛴 사유 코드의 사람용 글. 보유자가 등록 task 면 `--task` 안내를 붙인다(잠금 밖에서 부른다).
pub(crate) fn rebase_skip_reason(ctx: &Ctx, reason: Option<&str>) -> Result<String, PmError> {
    let reason = reason.unwrap_or_default();
    if let Some(holder) = reason.strip_prefix("not-owner:") {
        let mut text = format!("명의 {} 이(가) 보유 — 내 슬롯 아님(rebase 차단·소유검사)", py_repr_str(holder));
        if is_registered_task(&ctx.home, holder)? {
            text.push_str(&format!(" · 이 슬롯이 내 task 명의면 `--task {holder}` 를 붙여 그 명의로 rebase 하라 (소유검사)"));
        }
        return Ok(text);
    }
    if let Some(open) = reason.strip_prefix("open-work:") {
        return Ok(format!("이 슬롯에서 일하는 세션이 있다: {open}. 그 일이 끝난 뒤 다시 부른다"));
    }
    Ok(match reason {
        "readonly" => "readonly 공유 슬롯 — mutation 불가(refresh 로만 갱신·)",
        "not-owner" => "내 명의(세션/task) 소유(leased) 슬롯이 아니다 — 남의/미점유 슬롯 rebase 차단",
        "dirty" => "미커밋 변경(dirty) — rebase 는 clean 전제(정리 후 재시도)",
        "in-progress" => "하다 만 재배치나 합침이 있다",
        "interrupted" => "Ctrl+C 로 멈췄다. 바뀐 것은 없다",
        "no-branch" => "슬롯이 브랜치 위에 있지 않다(detached) — rebase 할 브랜치가 없다",
        "no-parent" => "브랜치 부모 기록 없음 + --onto 없음 — `--onto <부모 브랜치>` 로 옮길 부모를 지정하라(추론 금지)",
        "unresolvable-onto" => "`--onto` ref 해소 실패(오타·미fetch — 실재 브랜치/커밋 지정)",
        "no-worktree" => "슬롯 worktree 경로 부재",
        "" => "미상",
        other => other,
    }
    .to_string())
}

/// `_cmd_rebase` — `<slot>` 단일(성공일 때만 0) 또는 `--task` 단독 일괄(충돌이 있으면 1). 보유 슬롯 기록이 손상이면 엔진 오류(설계
/// W8, Python 은 `[중단] … 조회 실패`).
pub(crate) fn rebase(ctx: &Ctx, slot: Option<&str>, task: Option<&str>, onto: Option<&str>) -> Result<Exit, PmError> {
    let (slot_arg, task_arg) = (non_empty(slot), non_empty(task));
    if slot_arg.is_none() && task_arg.is_none() {
        return Ok(refuse(ctx, "rebase 대상을 지정하라 — `<slot>`(단일) 또는 `--task <task>`(일괄)."));
    }
    let batch = slot_arg.is_none();
    let slots: Vec<String> = match slot_arg {
        None => {
            let task = task_arg.expect("대상 확인을 지났다");
            let slots: Vec<String> = slots_for_task_strict(&ctx.home, task)?.into_iter().map(|lease| lease.slot).collect();
            if slots.is_empty() {
                ctx.out.line(&format!("# task {} 이(가) 보유한 leased 슬롯이 없다 — rebase 대상 0.", py_repr_str(task)));
                return Ok(Exit::Success);
            }
            slots
        }
        Some(slot) => match normalized(ctx, slot)? {
            Ok(slot) => vec![slot],
            Err(exit) => return Ok(exit),
        },
    };
    // PM 세션이 부르면 그 task 의 슬롯이다.
    let caller = caller(&ctx.home, ctx.env)?;
    let owner = task_arg.or(caller.as_ref().map(|row| row.task.as_str()));
    let results = branch_checkout::rebase(ctx, &slots, onto, owner).map_err(unhandled)?;
    let (mut rebased, mut skipped, mut conflicts) = (0, 0, 0);
    for result in &results {
        match result.outcome {
            REBASE_REBASED => {
                rebased += 1;
                ctx.out.line(&format!(
                    "✓ 슬롯 {} rebase 성공 — 부모 {} 최신 위로 이동 (head {} · 부모 기록 fork·대여 기록 head/recorded_at 갱신).",
                    result.slot,
                    result.base.as_deref().unwrap_or("None"),
                    short(result.new_head.as_deref(), UNKNOWN_SHA)
                ));
            }
            REBASE_CONFLICT => {
                conflicts += 1;
                let halted = halted_in(ctx, &result.slot)?.unwrap_or_else(|| format!("git 이 재배치를 시작하지 못했다. 바뀐 것은 없다.\n{}", result.reason.as_deref().unwrap_or_default()));
                ctx.out.err_line(&format!("✗ 슬롯 {}: {halted}", result.slot));
            }
            _ => {
                skipped += 1;
                ctx.out.err_line(&format!("— 슬롯 {} rebase 스킵 ({}).", result.slot, rebase_skip_reason(ctx, result.reason.as_deref())?));
                if let Some(text) = halted_in(ctx, &result.slot)?.filter(|_| result.reason.as_deref() == Some("in-progress")) {
                    ctx.out.err_line(&text);
                }
            }
        }
    }
    ctx.out.line("");
    ctx.out.line(&format!(
        "# rebase 요약: 성공 {rebased} · 스킵 {skipped} · 충돌 {conflicts} (일괄=슬롯 독립·한 충돌이 나머지를 안 막음)."
    ));
    let ok = if batch { conflicts == 0 } else { rebased == 1 };
    Ok(if ok { Exit::Success } else { Exit::Rejected })
}

/// 그 슬롯의 하다 만 재배치를 푸는 길. 하다 만 것이 없으면 None 이다.
fn halted_in(ctx: &Ctx, slot: &str) -> Result<Option<String>, PmError> {
    let Some(tree) = slot_worktree(ctx, slot).map_err(unhandled)? else { return Ok(None) };
    let git = SlotGit::new(ctx.git, ctx.env, &tree)?;
    halted(&git)?.map(|found| halted_text(ctx, &git, slot, &found)).transpose()
}

/// `pm worktree rebase <slot> --abort` — 하다 만 재배치나 합침을 되돌린다. 열린 일이 있어도 받는다.
pub(crate) fn call_off_rebase(ctx: &Ctx, slot: &str) -> Result<Exit, PmError> {
    let slot = match normalized(ctx, slot)? {
        Ok(slot) => slot,
        Err(exit) => return Ok(exit),
    };
    let Some(lease) = read_lease(&ctx.home, &slot)? else { return Err(stop(format!("{slot} 이 대여 기록에 없다. 슬롯은 `pm config status` 로 본다"))) };
    if let Some(row) = caller(&ctx.home, ctx.env)?.filter(|row| row.task != lease.session) {
        return Err(stop(format!("{slot} 은 task {} 의 슬롯이다. 이 세션은 {} 의 것이다", lease.session, row.task)));
    }
    let Some(tree) = slot_worktree(ctx, &slot).map_err(unhandled)? else { return Err(stop(format!("{slot} 의 폴더가 없다"))) };
    let done = with_slot_lock(ctx, &slot, "재배치 되돌리기", &os_interrupt_raised, || {
        let called_off = call_off(ctx, &SlotGit::new(ctx.git, ctx.env, &tree)?)?;
        if matches!(called_off, CalledOff::Done { .. }) {
            record_git_snapshot(ctx, &slot, None).map_err(|error| unhandled(error.into()))?;
        }
        Ok(called_off)
    })?;
    match done {
        None => Ok(Exit::Interrupted),
        Some(CalledOff::Nothing) => {
            ctx.out.line(&format!("{slot} 에 되돌릴 것이 없다"));
            Ok(Exit::Success)
        }
        Some(CalledOff::Done { left }) => {
            ctx.out.line(&format!("{slot} 을 시작하기 전으로 되돌렸다"));
            if !left.is_empty() {
                ctx.out.line(&format!("추적하지 않는 파일은 남아 있다: {}", left.join(", ")));
            }
            Ok(Exit::Success)
        }
        Some(CalledOff::Locked(lock)) => Err(stop(format!("git 이 남긴 잠금 파일이 있다: {}\n그 슬롯에서 도는 git 이 없으면 사용자가 그 파일을 지우고 같은 명령을 다시 부른다", display(&lock)))),
        Some(CalledOff::Refused(text)) => Err(stop(format!("git 이 되돌리지 못했다.\n{text}"))),
    }
}

// ── refresh·record·switch ────────────────────────────────────────────────

/// `_cmd_refresh` — readonly 슬롯을 기준 ref 최신으로 옮긴다.
pub(crate) fn refresh(ctx: &Ctx, slot: &str, onto: Option<&str>) -> Result<Exit, PmError> {
    let slot = match normalized(ctx, slot)? {
        Ok(slot) => slot,
        Err(exit) => return Ok(exit),
    };
    let (reference, head) = match branch_checkout::refresh(ctx, &slot, onto) {
        Ok(moved) => moved,
        Err(SlotOpError::Refused(refusal @ SlotRefusal::RefreshRefused(_))) => return Ok(refuse(ctx, &refusal.to_string())),
        Err(error) => return Err(unhandled(error)),
    };
    ctx.out.line(&format!(
        "✓ 슬롯 {slot} refresh: detached HEAD → {reference} @ {} 로 이동(fetch→detach).",
        short(Some(&head), UNKNOWN_SHA)
    ));
    Ok(Exit::Success)
}

fn git_record(value: Option<&JValue>) -> Option<&JValue> {
    value.filter(|value| matches!(value, JValue::Obj(_)))
}

/// `_cmd_record` — 슬롯 도착 상태 기록을 지금 git 상태로 다시 쓴다(base 보존). 슬롯 폴더의 `.git` 을 확인한 뒤 git 을 부른다.
pub(crate) fn record(ctx: &Ctx, slot: &str, user_ack: Option<&str>) -> Result<Exit, PmError> {
    let slot = match normalized(ctx, slot)? {
        Ok(slot) => slot,
        Err(exit) => return Ok(exit),
    };
    let missing = |ctx: &Ctx| {
        refuse(ctx, &format!("슬롯 {slot} 이 대여 기록에 없다 — record 는 등록된 슬롯에만 git 상태를 기록한다."))
    };
    if read_lease(&ctx.home, &slot)?.is_none() {
        return Ok(missing(ctx));
    }
    if slot_worktree(ctx, &slot).map_err(unhandled)?.is_none() {
        return Ok(refuse(
            ctx,
            &format!(
                "슬롯 {slot} git 상태 다시 기록 실패 — 슬롯 worktree 의 상태를 기록할 수 없다(경로 부재/git 오류). 슬롯이 실재하는지 확인하라."
            ),
        ));
    }
    if !confirmed(ctx, user_ack, &slot)? {
        let lease = read_lease(&ctx.home, &slot)?;
        let recorded = lease.as_ref().and_then(|lease| git_record(lease.git.as_ref())).and_then(|git| git.get("branch").and_then(JValue::as_str).map(str::to_string));
        let git = SlotGit::new(ctx.git, ctx.env, &slot_path(&ctx.home, &slot))?;
        let now = current_branch_at(&git).map_err(|error| unhandled(error.into()))?;
        let shown = |branch: Option<String>| branch.unwrap_or_else(|| "브랜치 없음".into());
        return Ok(refuse(ctx, &format!(
            "슬롯 {slot} 의 기록은 `{}` 이고 지금은 `{}` 다. 사용자에게 물을 것: \"{slot} 의 지금 상태를 새 기록으로 삼을까?\" 그러라고 하면 `pm worktree record {slot} --user-ack {slot}`. \
             원래 브랜치로 돌아가려면 `pm worktree switch {slot} <브랜치>`",
            shown(recorded), shown(now)
        )));
    }
    let Some(lease) = record_git_snapshot(ctx, &slot, None)? else { return Ok(missing(ctx)) };
    let Some(after) = git_record(lease.git.as_ref()) else { return Ok(missing(ctx)) };
    let head = match after.get("head") {
        Some(JValue::Str(head)) => Some(head.as_str()),
        _ => None,
    };
    ctx.out.line(&format!(
        "✓ 슬롯 {slot} 도착 상태 다시 기록: branch=`{}` head=`{}` (base 보존·이후 0단계 일치 판정이 이 기록 기준).",
        py_str_value(after.get("branch")),
        short(head, UNKNOWN_SHA)
    ));
    Ok(Exit::Success)
}

/// `_cmd_switch` — 있는 브랜치로 전환하고 도착 상태를 다시 기록한다.
pub(crate) fn switch(ctx: &Ctx, slot: &str, branch: &str) -> Result<Exit, PmError> {
    let slot = match normalized(ctx, slot)? {
        Ok(slot) => slot,
        Err(exit) => return Ok(exit),
    };
    let result = match branch_checkout::switch(ctx, &slot, branch) {
        Ok(result) => result,
        Err(SlotOpError::Refused(refusal @ (SlotRefusal::SwitchRefused(_) | SlotRefusal::ReadonlySlotMutation(_)))) => {
            return Ok(refuse(ctx, &refusal.to_string()))
        }
        Err(error) => return Err(unhandled(error)),
    };
    let asked = if result.expanded() { format!(" (입력 `{}` → 해소)", result.requested) } else { String::new() };
    ctx.out.line(&format!(
        "✓ 슬롯 {slot} → 기존 브랜치 `{}`{asked} 전환 + 도착 상태 다시 기록 (head=`{}`·원자) — 0단계 재진입이 '기록↔live diverged' 로 막히지 \
         않는다.",
        result.branch,
        short(result.head.as_deref(), UNKNOWN_SHA)
    ));
    Ok(Exit::Success)
}

// ── dev·sync ─────────────────────────────────────────────────────────────

/// 정체성 인자로 대상 슬롯을 정한다. 정체성 오류와 해소 거절은 안내를 쓰고 그 종료.
fn target_slot(ctx: &Ctx, identity: &IdentityArgs) -> Result<Result<String, Exit>, PmError> {
    let parsed = match parse_identity(identity.repo.as_deref(), identity.slot, identity.task.as_deref()) {
        Ok(parsed) => parsed,
        Err(error) => return Ok(Err(refuse(ctx, &error.to_string()))),
    };
    let repo = parsed.repo.as_deref().unwrap_or_default();
    let resolved = match parsed.kind {
        IdentityKind::Slot => {
            let number = u64::try_from(parsed.slot.expect("Slot 판정은 번호가 있다")).expect("parse_identity 가 1 이상을 확인했다");
            explicit_slot_path(ctx, repo, number).and_then(|path| resolve_current_slot(ctx, Some(&path)))
        }
        IdentityKind::Repo => resolve_actor_slot_for_repo(ctx, repo),
        IdentityKind::None => resolve_current_slot(ctx, None),
    };
    match resolved {
        Ok(slot) => Ok(Ok(slot)),
        Err(SlotOpError::Refused(SlotRefusal::SlotResolution(error))) => {
            Ok(Err(refuse(ctx, &format!("대상 슬롯 해소 실패 — {error}"))))
        }
        Err(error) => Err(unhandled(error)),
    }
}

/// `dev <sub> <branch>` — 슬롯의 submodule 을 dev 브랜치로 지정한다.
pub(crate) fn dev(ctx: &Ctx, submodule: &str, branch: &str, identity: &IdentityArgs) -> Result<Exit, PmError> {
    let slot = match target_slot(ctx, identity)? {
        Ok(slot) => slot,
        Err(exit) => return Ok(exit),
    };
    let (code, received) = match branch_checkout::dev(ctx, &slot, submodule, branch) {
        Ok(outcome) => outcome,
        Err(SlotOpError::Refused(refusal @ (SlotRefusal::ReadonlySlotMutation(_) | SlotRefusal::SubmoduleNotInSlot(_)))) => {
            return Ok(refuse(ctx, &refusal.to_string()))
        }
        Err(error) => return Err(unhandled(error)),
    };
    if code != 0 {
        let excerpt: String = pm_pycompat::pyfmt::py_strip(&received).chars().take(DEV_EXCERPT_CHARS).collect();
        return Ok(refuse(
            ctx,
            &format!(
                "슬롯 {slot} · submodule {} 을 dev 브랜치 {} 로 지정 실패 (rc={code}): {excerpt}",
                py_repr_str(submodule),
                py_repr_str(branch)
            ),
        ));
    }
    ctx.out.line(&format!(
        "✓ 슬롯 {slot} · submodule {submodule} → dev 브랜치 {} (on-branch·이후 selective resync 가 이 submodule 을 skip).",
        py_repr_str(branch)
    ));
    Ok(Exit::Success)
}

/// 폴더를 제한한 슬롯에 폴더를 더 꺼낸다. 멈추면 그 종료다.
fn add_to_slot(ctx: &Ctx, slot: &str, folders: &str) -> Result<Option<Exit>, PmError> {
    let Some(tree) = slot_worktree(ctx, slot).map_err(unhandled)? else { return Ok(Some(refuse(ctx, &format!("슬롯 {slot} 의 폴더가 없다")))) };
    let git = SlotGit::new(ctx.git, ctx.env, &tree)?;
    let add = || -> Result<Option<String>, SlotGitError> {
        if slot_folders(ctx, slot)?.is_none() {
            return Ok(None);
        }
        let names: Vec<String> = folders.split(',').map(|folder| py_strip(folder).to_string()).collect();
        let names = normalize_folders(&names, slot)?;
        require_tree_folders(&git, &names, "HEAD", slot)?;
        let mut args = vec!["add", "--"];
        args.extend(names.iter().map(String::as_str));
        run_sparse_checkout(&git, &args, slot)?;
        Ok(Some(names.join(", ")))
    };
    let guard = interrupt_guard()?;
    let done = with_slot_lock(ctx, slot, "폴더 더 꺼내기", &|| guard.interrupted(), || Ok(add()))?;
    match done {
        None => return Ok(Some(Exit::Interrupted)),
        Some(Ok(None)) => ctx.out.line(&format!("슬롯 {slot} 에는 모든 폴더가 있다")),
        Some(Ok(Some(names))) => ctx.out.line(&format!("✓ 슬롯 {slot} 에 폴더를 더 꺼냈다: {names}")),
        Some(Err(SlotGitError::Refused(refused))) => return Ok(Some(refuse(ctx, &refused.to_string()))),
        Some(Err(error)) => return Err(unhandled(error.into())),
    }
    Ok(None)
}

/// `sync` — 슬롯 submodule 을 pin 에 맞춘다(머리 줄을 먼저 쓴다).
pub(crate) fn sync(ctx: &Ctx, identity: &IdentityArgs, add_folders: Option<&str>) -> Result<Exit, PmError> {
    let slot = match target_slot(ctx, identity)? {
        Ok(slot) => slot,
        Err(exit) => return Ok(exit),
    };
    if let Some(folders) = add_folders {
        if let Some(exit) = add_to_slot(ctx, &slot, folders)? {
            return Ok(exit);
        }
    }
    ctx.out.line(&format!("# 슬롯 {slot} submodule selective 재동기 (detached=pin 재동기·on-branch=skip·dirty=skip+경고)"));
    match branch_checkout::sync(ctx, &slot) {
        Ok(()) => {}
        Err(SlotOpError::Refused(refusal @ SlotRefusal::ReadonlySlotMutation(_))) => return Ok(refuse(ctx, &refusal.to_string())),
        Err(error) => return Err(unhandled(error)),
    }
    ctx.out.line(&format!("✓ 슬롯 {slot} 재동기 완료 (skip/경고 사유는 위 stderr 참조)."));
    Ok(Exit::Success)
}

#[cfg(test)]
mod tests {
    //! Python `test_worktree_pool.py`·`test_slot_identity_value.py`·`test_flag_unification_parity.py` 의 `worktree_pool.py` 진입 시험
    //! 옮김. Python 은 작업 함수를 대역으로 바꿔 넘긴 값을 보지만, 여기서는 임시 홈의 실제 git(로컬 원본, 등록 bare, 슬롯)으로 출력·종료·
    //! 대여 기록을 본다.
    use super::*;
    use crate::config_cli::{IdentityArgs, WorktreeAddArgs};
    use crate::config_slots::worktree_add;
    use crate::test_git::{calls_in, RecordingGit, TestHome};
    use pm_infra::env::Env;
    use pm_infra::git::RealGit;
    use pm_infra::paths::{bare_repo_path, slot_path};
    use std::path::Path;

    fn outcome(home: &TestHome, result: Result<Exit, PmError>) -> (String, String, String) {
        let code = match result {
            Ok(exit) => exit.code().to_string(),
            Err(PmError::Engine(error)) => error.lines().join("\n"),
            Err(PmError::Reject(text)) => format!("거절: {text}"),
        };
        let (out, err) = home.take();
        (code, out, err)
    }

    fn run(home: &TestHome, body: impl FnOnce(&Ctx) -> Result<Exit, PmError>) -> (String, String, String) {
        let real = RealGit::new(&home.env).unwrap();
        let ctx = home.ctx(&real);
        let result = body(&ctx);
        outcome(home, result)
    }

    /// 다른 환경 값(세션 이름)으로 돈다.
    fn run_with_env(home: &TestHome, extra: &[(&str, &str)], body: impl FnOnce(&Ctx) -> Result<Exit, PmError>) -> (String, String, String) {
        let mut pairs: Vec<(std::ffi::OsString, std::ffi::OsString)> = home.env.iter().map(|(k, v)| (k.to_os_string(), v.to_os_string())).collect();
        pairs.extend(extra.iter().map(|(k, v)| ((*k).into(), (*v).into())));
        let env = Env::from_pairs(pairs);
        let real = RealGit::new(&env).unwrap();
        let ctx = Ctx { env: &env, ..home.ctx(&real) };
        let result = body(&ctx);
        outcome(home, result)
    }

    fn add(home: &TestHome, task: Option<&str>, readonly: bool) {
        let args = WorktreeAddArgs { repo: "code".into(), readonly, task: task.map(str::to_string), user_ack: Some("code".into()), folders: None, branch: None };
        let (code, out, err) = run(home, |ctx| worktree_add(ctx, &args));
        assert_eq!(code, "0", "{out}{err}");
    }

    /// 원본(code-remote)·bare·task t1 이 빌린 work/code_1(브랜치 feat, 부모 main) 을 둔 홈과 원본 경로.
    fn seated() -> (TestHome, String) {
        let home = TestHome::new();
        let remote = home.registered("code");
        home.task("t1");
        add(&home, Some("t1"), false);
        let slot = slot_path(&home.home, "work/code_1");
        home.git(&slot, &["switch", "-q", "-c", "feat"]);
        let fork = home.git(&slot, &["rev-parse", "HEAD"]);
        home.git(&slot, &["config", "branch.feat.pm-parent", "main"]);
        home.git(&slot, &["config", "branch.feat.pm-fork", fork.trim()]);
        (home, remote)
    }

    fn commit(home: &TestHome, dir: &Path, file: &str, text: &str) -> String {
        std::fs::write(dir.join(file), text).unwrap();
        home.git(dir, &["add", "-A"]);
        home.git(dir, &["commit", "-q", "-m", file]);
        home.git(dir, &["rev-parse", "HEAD"]).trim().to_string()
    }

    fn identity(repo: Option<&str>, slot: Option<i64>) -> IdentityArgs {
        IdentityArgs { repo: repo.map(str::to_string), slot, task: None }
    }

    // ── status ──

    /// `test_cli_status_renders_parent_children_stashes`, `test_cli_status_parent_branch_deleted`, `test_main_status_surfaces_role`,
    /// `test_cli_status_prints_the_folders_line`, `test_cli_status_without_worktree_shows_no_parent_record`,
    /// `test_cli_status_task_batch_lists_all`, `test_cli_status_no_arg_resolves_session_slot`, `test_cli_status_slot_and_task_conflict_rc1`.
    #[test]
    fn status_renders_each_slot() {
        let (home, _) = seated();
        add(&home, None, true);
        let slot = slot_path(&home.home, "work/code_1");
        let head = commit(&home, &slot, "f.txt", "f\n");
        home.git(&slot, &["branch", "child"]);
        home.git(&slot, &["config", "branch.child.pm-parent", "feat"]);
        home.git(&slot, &["config", "branch.child.pm-fork", &head]);
        std::fs::write(slot.join("top.txt"), "stash me\n").unwrap();
        home.git(&slot, &["stash", "-q"]);
        let fork = home.git(&slot, &["config", "branch.feat.pm-fork"]);
        let (code, out, _) = run(&home, |ctx| status(ctx, Some("code_1"), None));
        assert_eq!(code, "0");
        assert_eq!(
            out,
            format!(
                "# 슬롯 work/code_1 git 구성 (조회 — 손-git 불요)\n  role:   work\n  branch: feat\n  head:   {}\n  parent: main@{} · 앞 1 · 뒤 0\n  \
                 children: child\n  stashes: 1\n  folders: (제한 없음)\n  dirty:  아니오 (clean)\n",
                &head[..12],
                &fork.trim()[..12]
            )
        );
        home.git(&slot, &["config", "branch.feat.pm-parent", "gone"]);
        let (_, out, _) = run(&home, |ctx| status(ctx, Some("work/code_1"), None));
        assert!(out.contains(&format!("  parent: gone@{} (부모 브랜치 없음)\n", &fork.trim()[..12])), "{out}");
        let (code, out, _) = run(&home, |ctx| status(ctx, Some("work/code_2"), None));
        assert_eq!(code, "0");
        assert!(out.contains("  role:   readonly\n  branch: (detached/미상)\n"), "{out}");
        let (code, out, _) = run(&home, |ctx| status(ctx, None, Some("t1")));
        assert!(code == "0" && out.starts_with("# 슬롯 work/code_1 ") && !out.contains("work/code_2"), "{out}");
        let (_, by_session, _) = run(&home, |ctx| status(ctx, None, None));
        assert_eq!(by_session, out, "대여 세션이 하나면 인자 없는 조회는 그 세션의 슬롯");
        let (_, none, _) = run_with_env(&home, &[("PM_SESSION_NAME", "nobody")], |ctx| status(ctx, None, None));
        assert!(none.starts_with("# 조회 대상 슬롯 없음"), "{none}");
        let (code, _, err) = run(&home, |ctx| status(ctx, Some("code_1"), Some("t1")));
        assert_eq!((code.as_str(), err.as_str()), ("1", "[중단] status 는 `<slot>`(단일) 또는 `--task <task>`(일괄) 중 하나만 받는다.\n"));
    }

    // ── rebase ──

    /// `test_cli_rebase_single_success_rc0`, `test_cli_rebase_slot_with_task_owner_rc0`, `test_cli_rebase_slot_with_task_only_targets_that_slot`,
    /// `test_cli_rebase_task_batch_in_task_mode_rc0`, `test_cli_rebase_batch_summary_rc0`, `test_cli_rebase_no_target_rc1`,
    /// `test_cli_rebase_slot_with_other_task_rc1_loud`, `test_cli_rebase_task_slot_without_task_flag_skips_with_fix`,
    /// `test_rebase_skip_reason_no_task_hint_for_slot_session_holder`, `test_rebase_without_parent_record_skips_no_parent`.
    #[test]
    fn rebase_single_batch_and_skips() {
        let (home, remote) = seated();
        home.task("t2");
        let slot = slot_path(&home.home, "work/code_1");
        commit(&home, &slot, "mine.txt", "mine\n");
        let new_base = commit(&home, Path::new(&remote), "theirs.txt", "theirs\n");
        let (code, _, err) = run(&home, |ctx| rebase(ctx, None, None, None));
        assert_eq!((code.as_str(), err.as_str()), ("1", "[중단] rebase 대상을 지정하라 — `<slot>`(단일) 또는 `--task <task>`(일괄).\n"));
        let (code, _, err) = run_with_env(&home, &[("PM_SESSION_NAME", "someone")], |ctx| rebase(ctx, Some("code_1"), None, None));
        assert_eq!(code, "1");
        assert_eq!(
            err,
            "— 슬롯 work/code_1 rebase 스킵 (명의 't1' 이(가) 보유 — 내 슬롯 아님(rebase 차단·소유검사) · 이 슬롯이 내 task 명의면 `--task t1` 를 \
             붙여 그 명의로 rebase 하라 (소유검사)).\n"
        );
        let (code, _, err) = run(&home, |ctx| rebase(ctx, Some("code_1"), Some("t2"), None));
        assert!(code == "1" && err.contains("명의 't1' 이(가) 보유"), "{err}");
        let (code, out, err) = run(&home, |ctx| rebase(ctx, Some("code_1"), Some("t1"), None));
        assert_eq!((code.as_str(), err.as_str()), ("0", ""), "{out}");
        let head = home.git(&slot, &["rev-parse", "HEAD"]);
        assert_eq!(
            out,
            format!(
                "✓ 슬롯 work/code_1 rebase 성공 — 부모 main 최신 위로 이동 (head {} · 부모 기록 fork·대여 기록 head/recorded_at 갱신).\n\n# \
                 rebase 요약: 성공 1 · 스킵 0 · 충돌 0 (일괄=슬롯 독립·한 충돌이 나머지를 안 막음).\n",
                &head[..12]
            )
        );
        assert_eq!(home.git(&slot, &["config", "branch.feat.pm-fork"]).trim(), new_base);
        add(&home, Some("t1"), false);
        let (code, out, err) = run(&home, |ctx| rebase(ctx, None, Some("t1"), None));
        assert_eq!(code, "0", "{err}");
        assert!(out.ends_with("# rebase 요약: 성공 1 · 스킵 1 · 충돌 0 (일괄=슬롯 독립·한 충돌이 나머지를 안 막음).\n"), "{out}");
        assert!(err.contains("— 슬롯 work/code_2 rebase 스킵 (슬롯이 브랜치 위에 있지 않다(detached)"), "{err}");
        let (code, out, _) = run(&home, |ctx| rebase(ctx, None, Some("t2"), None));
        assert_eq!((code.as_str(), out.as_str()), ("0", "# task 't2' 이(가) 보유한 leased 슬롯이 없다 — rebase 대상 0.\n"));
        let slot2 = slot_path(&home.home, "work/code_2");
        home.git(&slot2, &["switch", "-q", "-c", "loose"]);
        let (_, _, err) = run(&home, |ctx| rebase(ctx, Some("code_2"), Some("t1"), None));
        assert!(err.contains("브랜치 부모 기록 없음 + --onto 없음"), "{err}");
        let ctx_git = crate::test_git::ScriptedGit::new();
        let ctx = home.ctx(&ctx_git);
        assert_eq!(rebase_skip_reason(&ctx, Some("not-owner:code_2")).unwrap(), "명의 'code_2' 이(가) 보유 — 내 슬롯 아님(rebase 차단·소유검사)");
        assert_eq!(rebase_skip_reason(&ctx, None).unwrap(), "미상");
    }

    /// `test_cli_rebase_single_conflict_rc1_loud` — 충돌은 그 상태로 두고 종료 1.
    #[test]
    fn rebase_conflict_leaves_the_slot_as_is() {
        let (home, remote) = seated();
        let slot = slot_path(&home.home, "work/code_1");
        commit(&home, &slot, "top.txt", "mine\n");
        commit(&home, Path::new(&remote), "top.txt", "theirs\n");
        let fork = home.git(&slot, &["config", "branch.feat.pm-fork"]);
        let (code, out, err) = run(&home, |ctx| rebase(ctx, Some("code_1"), Some("t1"), None));
        assert_eq!(code, "1");
        assert!(err.starts_with("✗ 슬롯 work/code_1: 재배치 충돌. 통합 브랜치의 새 변경과 겹친다.\n  top.txt   (제출을 거치지 않은 커밋 ") && err.contains("`pm worktree rebase work/code_1 --abort`"), "{err}");
        assert!(out.contains("성공 0 · 스킵 0 · 충돌 1"));
        assert_eq!(home.git(&slot, &["config", "branch.feat.pm-fork"]), fork);
        assert!(slot_path(&home.home, "work/code_1").join(".git").exists());
    }

    /// `test_cli_rebase_task_corrupt_records_fails_instead_of_zero_targets` 바꿔 옮김(설계 D6·W8): 손상 기록은 엔진 오류, 파일 그대로.
    #[test]
    fn rebase_batch_on_corrupt_records_is_an_engine_error() {
        let home = TestHome::new();
        let payload = "{\"leases\":\"broken\",\"tasks\":[]}\n";
        home.write(".project_manager/.local/worktree-leases.json", payload);
        let (code, _, _) = run(&home, |ctx| rebase(ctx, None, Some("job"), None));
        assert!(code.starts_with("[엔진 오류] "), "{code}");
        assert_eq!(home.read(".project_manager/.local/worktree-leases.json"), payload);
    }

    // ── refresh·record·switch ──

    /// `test_main_refresh_dispatches_to_refresh_backbone`, `test_main_refresh_reports_resolved_ref_and_sha`, `test_main_refresh_dirty_refused_returns_rc1`.
    /// `test_main_refresh_reports_unknown_sha_placeholder` 는 `?` 표기 단위로 본다.
    #[test]
    fn refresh_moves_a_readonly_slot() {
        let home = TestHome::new();
        let remote = home.registered("code");
        add(&home, None, true);
        let tip = commit(&home, Path::new(&remote), "new.txt", "n\n");
        let (code, out, err) = run(&home, |ctx| refresh(ctx, "code_1", None));
        assert_eq!(code, "0", "{err}");
        assert_eq!(out, format!("✓ 슬롯 work/code_1 refresh: detached HEAD → origin/main @ {} 로 이동(fetch→detach).\n", &tip[..12]));
        let (code, out, _) = run(&home, |ctx| refresh(ctx, "code_1", Some("origin/develop")));
        assert!(code == "0" && out.contains("→ origin/develop @ "), "{out}");
        std::fs::write(slot_path(&home.home, "work/code_1").join("top.txt"), "dirty\n").unwrap();
        let (code, _, err) = run(&home, |ctx| refresh(ctx, "code_1", None));
        assert!(code == "1" && err.starts_with("[중단] "), "{err}");
        assert_eq!(short(Some(""), UNKNOWN_SHA), "?");
        assert_eq!(short(None, UNKNOWN_SHA), "?");
    }

    /// `test_cmd_record_success_reports_updated_snapshot`, `test_cmd_record_records_missing_slot_fails`, `test_cmd_record_bad_slot_rejected` —
    /// 같은 초 안의 두 번째 기록은 앞의 것과 같고 성공이다. 슬롯 폴더가 없으면 거절이고 대여 기록은 그대로다.
    #[test]
    fn record_rewrites_the_arrival_state() {
        let (home, _) = seated();
        let slot = slot_path(&home.home, "work/code_1");
        let (code, out, _) = run(&home, |ctx| record(ctx, "code_1", None));
        assert_eq!(code, "0");
        let head = home.git(&slot, &["rev-parse", "HEAD"]);
        assert_eq!(out, format!("✓ 슬롯 work/code_1 도착 상태 다시 기록: branch=`feat` head=`{}` (base 보존·이후 0단계 일치 판정이 이 기록 기준).\n", &head[..12]));
        let before = home.read(".project_manager/.local/worktree-leases.json");
        let (code, again, err) = run(&home, |ctx| record(ctx, "code_1", None));
        assert_eq!((code.as_str(), again), ("0", out), "{err}");
        assert_eq!(home.read(".project_manager/.local/worktree-leases.json"), before);
        std::fs::rename(&slot, slot.with_extension("away")).unwrap();
        let (code, _, err) = run(&home, |ctx| record(ctx, "code_1", None));
        assert!(code == "1" && err.starts_with("[중단] 슬롯 work/code_1 git 상태 다시 기록 실패"), "{err}");
        assert_eq!(home.read(".project_manager/.local/worktree-leases.json"), before);
        let (code, _, err) = run(&home, |ctx| record(ctx, "code_9", None));
        assert_eq!((code.as_str(), err.as_str()), ("1", "[중단] 슬롯 work/code_9 이 대여 기록에 없다 — record 는 등록된 슬롯에만 git 상태를 기록한다.\n"));
        let (code, _, err) = run(&home, |ctx| record(ctx, "../x", None));
        assert!(code == "1" && err.starts_with("[중단] "), "{err}");
    }

    /// `test_cmd_switch_success_reports_what_happened`, `test_cmd_switch_refusal_is_rc1_loud`, `test_cmd_switch_bad_slot_rejected`,
    /// `test_switch_preserved_record_clear_failure_is_record_failed`. 다른 작업 폴더가 쥔 브랜치는 `worktree_cmd_process`.
    #[test]
    fn switch_to_an_existing_branch() {
        let (home, _) = seated();
        let slot = slot_path(&home.home, "work/code_1");
        let (code, out, err) = run(&home, |ctx| switch(ctx, "code_1", "feat-x"));
        assert_eq!(code, "0", "{err}");
        let head = home.git(&slot, &["rev-parse", "HEAD"]);
        assert!(out.starts_with("✓ 슬롯 work/code_1 → 기존 브랜치 `feat-x`") && out.contains(&format!("(head=`{}`·원자)", &head[..12])), "{out}");
        assert_eq!(home.lease("work/code_1").unwrap().git.unwrap().get("branch"), Some(&JValue::Str("feat-x".into())));
        let (code, _, err) = run(&home, |ctx| switch(ctx, "code_1", "main"));
        assert!(code == "1" && err.contains("보호 브랜치로 전환"), "{err}");
        // bare 설정 파일 잠금으로 보존 기록 지우기가 실패하면 전환은 이미 일어났고 `record-failed` 거절(종료 1)이다.
        let lock = bare_repo_path(&home.home, "code").join("config.lock");
        std::fs::write(&lock, "").unwrap();
        let (code, _, err) = run(&home, |ctx| switch(ctx, "code_1", "feat"));
        std::fs::remove_file(&lock).unwrap();
        assert!(code == "1" && err.starts_with("[중단] 슬롯 'work/code_1' 브랜치 전환은 됐으나 기록") && err.contains("보존 기록 지우기 실패"), "{err}");
        assert_eq!(home.git(&slot, &["branch", "--show-current"]).trim(), "feat");
        let (code, _, err) = run(&home, |ctx| switch(ctx, "a/../b", "feat-x"));
        assert!(code == "1" && err.starts_with("[중단] "), "{err}");
    }

    // ── dev·sync ──

    /// `test_main_dev_rejects_out_of_slot_submodule_returns_rc1`, `test_entry_worktree_cli_targets_the_record_row` — 기록 행의 슬롯을
    /// 대상으로 잡고 없는 submodule 은 거절한다. 실제 submodule 의 성공·git 실패는 `worktree_cmd_process`.
    #[test]
    fn dev_targets_the_record_row_and_refuses_unknown_submodules() {
        let (home, _) = seated();
        let (code, _, err) = run(&home, |ctx| dev(ctx, "vendor/sub", "devb", &identity(Some("code"), Some(1))));
        assert_eq!(code, "1");
        assert!(err.starts_with("[중단] ") && err.contains("work/code_1") && err.contains("vendor/sub"), "{err}");
        // 기록 행이 없는 번호는 규칙 경로(work/code_5)를 대상으로 잡고, 폴더가 없어 슬롯 밖 거절이다(Python 과 같은 판정).
        let (code, _, err) = run(&home, |ctx| dev(ctx, "vendor/sub", "devb", &identity(Some("code"), Some(5))));
        assert!(code == "1" && err.contains("슬롯 work/code_5 의 submodule 목록에 없다 (등록: (없음/조회 실패))"), "{err}");
    }

    /// `test_main_sync_dispatches_to_sync_backbone`, `test_worktree_pool_accepts_repo_and_slot_homomorphically`,
    /// `test_main_repo_alone_resolves_single_active_slot`, `test_main_repo_alone_no_active_slot_fails_loud`,
    /// `test_main_repo_alone_ambiguous_active_slots_fails_loud`, `test_main_sync_unresolvable_slot_returns_rc1`,
    /// `test_main_rejects_traversal_repo_returns_rc1`, `test_main_bare_slot_without_repo_fails_loud`, `test_worktree_pool_bare_slot_fails_loud`.
    #[test]
    fn sync_resolves_identity_arguments() {
        let (home, _) = seated();
        let done = "# 슬롯 work/code_1 submodule selective 재동기 (detached=pin 재동기·on-branch=skip·dirty=skip+경고)\n✓ 슬롯 work/code_1 재동기 완료 (skip/경고 사유는 위 stderr 참조).\n";
        for args in [identity(Some("code"), Some(1)), identity(Some("code"), None), identity(None, None)] {
            let (code, out, err) = run(&home, |ctx| sync(ctx, &args, None));
            assert_eq!((code.as_str(), out.as_str()), ("0", done), "{:?}: {err}", (&args.repo, args.slot));
        }
        let (code, _, err) = run(&home, |ctx| sync(ctx, &identity(None, Some(3)), None));
        assert!(code == "1" && err.contains("--repo"), "{err}");
        let (code, _, err) = run(&home, |ctx| sync(ctx, &identity(Some("../x"), Some(1)), None));
        assert!(code == "1" && err.starts_with("[중단] "), "{err}");
        let (code, _, err) = run_with_env(&home, &[("PM_SESSION_NAME", "nobody")], |ctx| sync(ctx, &identity(None, None), None));
        assert!(code == "1" && err.starts_with("[중단] 대상 슬롯 해소 실패 — "), "{err}");
        let (code, _, err) = run(&home, |ctx| sync(ctx, &identity(Some("other"), None), None));
        assert!(code == "1" && err.starts_with("[중단] 대상 슬롯 해소 실패 — "), "{err}");
        add(&home, Some("t1"), false);
        let (code, _, err) = run(&home, |ctx| sync(ctx, &identity(Some("code"), None), None));
        assert!(code == "1" && err.starts_with("[중단] 대상 슬롯 해소 실패 — "), "둘이면 모호: {err}");
    }

    /// 로드맵 넘김 1: `.git` 을 지운 슬롯에 `pm worktree` 쓰기 명령은 그 폴더에서 git 을 부르지 않고 엔진 오류, 대여 기록 그대로.
    /// 홈 뿌리는 git 저장소라(첫 커밋) `.git` 없는 폴더의 git 이 홈 저장소를 슬롯으로 읽는 사고를 재현할 수 있고, 명령마다 홈의 HEAD·
    /// 현재 브랜치·추적 파일 상태가 그대로인지 본다.
    #[test]
    fn slot_without_dot_git_never_reaches_git() {
        let (home, _) = seated();
        add(&home, None, true);
        let slot = slot_path(&home.home, "work/code_1");
        std::fs::remove_file(slot.join(".git")).unwrap();
        let readonly = slot_path(&home.home, "work/code_2");
        std::fs::remove_file(readonly.join(".git")).unwrap();
        home.init_home_git();
        let before = home.state_bytes();
        let home_git = home.home_git_state();
        let real = RealGit::new(&home.env).unwrap();
        type Command<'a> = Box<dyn Fn(&Ctx) -> Result<Exit, PmError> + 'a>;
        let commands: [(&str, Command); 7] = [
            ("status", Box::new(|ctx| status(ctx, Some("code_1"), None))),
            ("rebase", Box::new(|ctx| rebase(ctx, Some("code_1"), Some("t1"), None))),
            ("refresh", Box::new(|ctx| refresh(ctx, "code_2", None))),
            ("record", Box::new(|ctx| record(ctx, "code_1", None))),
            ("switch", Box::new(|ctx| switch(ctx, "code_1", "feat-x"))),
            ("dev", Box::new(|ctx| dev(ctx, "vendor/sub", "devb", &identity(Some("code"), Some(1))))),
            ("sync", Box::new(|ctx| sync(ctx, &identity(Some("code"), Some(1)), None))),
        ];
        for (name, command) in commands {
            let git = RecordingGit::new(&real);
            let (code, _, err) = outcome(&home, command(&home.ctx(&git)));
            assert!(code.starts_with("[엔진 오류] ") && code.contains(".git"), "{name}: {code} {err}");
            assert_eq!(calls_in(&git, &slot), Vec::<Vec<String>>::new(), "{name}");
            assert_eq!(calls_in(&git, &readonly), Vec::<Vec<String>>::new(), "{name}");
            assert!(home.state_bytes() == before, "{name}: 홈이 바뀌었다");
            assert_eq!(home.home_git_state(), home_git, "{name}: 홈 저장소가 바뀌었다");
        }
    }
}
