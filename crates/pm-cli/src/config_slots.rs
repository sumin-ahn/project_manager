//! `pm config worktree add|prune-stale|remove`, `alloc`, `release` — 작업 슬롯 만들기·대여·반납·지우기 (Python `cli/config_slots.py`).
//!
//! 슬롯 폴더에서 git 을 부르기 전에 그 폴더의 `.git` 을 확인한다(`slot_worktree`, R3-04 리뷰가 넘긴 것). `worktree add` 는 슬롯을
//! 만든 뒤 보호 훅을 (재)설치한다(R7-06, 설치 실패는 엔진 오류이고 슬롯과 대여 행은 남는다). 사본 루트 제외 규칙 쓰기의 OS 오류는
//! 슬롯을 만든 뒤의 엔진 오류다(설계 W6, 슬롯과 대여 행은 남는다).

use crate::config_cli::{NewBranch, WorktreeAddArgs, FACADE_PROG};
use crate::config_tasks::task_branch;
use crate::config_cmd::{is_python_runtime_error, refuse, unhandled};
use crate::config_repo::{ensure_bare_ticket_copy_exclude, exists, repo_add};
use crate::config_cli::RepoAddArgs;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::worktree_records::Lease;
use pm_infra::areas_store::repo_base;
use pm_infra::ctx::Ctx;
use pm_infra::git_hooks::install_protected_hooks_reporting;
use pm_infra::lease_store::runtime_skill_entry;
use pm_infra::paths::{bare_repo_path, display, slot_path};
use pm_infra::pool_store::{find_task, slots_for_task};
use pm_infra::session_identity::validate_task_name_engine;
use pm_infra::sparse_checkout::slot_folders;
use pm_infra::worktree_git::{current_branch_at, SlotGit, SlotGitError};
use pm_infra::worktree_pool::{
    alloc as alloc_slot, create_slot, force_release, prune_stale_leases, release as release_slot, remove_slot, slot_worktree, CreateSlot,
    RemoveResult, SlotOpError, SlotRefusal,
};
use pm_pycompat::pyfmt::{py_repr_str, py_repr_str_list, py_strip};
use std::collections::BTreeSet;

/// 슬롯 제거 출력에 싣는 합쳐지지 않은 커밋 줄 상한 — 넘으면 "외 N개" 로 합친다.
const UNMERGED_COMMITS_SHOWN: usize = 10;
/// 브랜치가 없는 슬롯의 표시.
const DETACHED_LABEL: &str = "(detached)";
/// 폴더를 제한하지 않은 슬롯의 표시.
const UNLIMITED_FOLDERS: &str = "(제한 없음)";
/// 변경이 남은 슬롯에서 할 일.
pub(crate) const LEFT_CHANGES: &str = "고친 세션이 `pm session submit` 으로 낸다. 버릴지는 사용자에게 묻는다.";
const FOLDER_SEPARATOR: char = ',';

/// `--folders` 값을 쉼표로 나눠 앞뒤 공백을 뗀다.
fn split_folders(folders: Option<&str>) -> Option<Vec<String>> {
    folders.map(|text| text.split(FOLDER_SEPARATOR).map(|item| py_strip(item).to_string()).collect())
}

/// Python `shlex.quote`.
fn shell_quote(text: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    if text.is_empty() {
        return "''".to_string();
    }
    if text.chars().all(safe) {
        return text.to_string();
    }
    format!("'{}'", text.replace('\'', "'\"'\"'"))
}

/// 거절의 `[중단] {글}`.
fn refuse_with(ctx: &Ctx, refusal: &SlotRefusal) -> Exit {
    refuse(ctx, &refusal.to_string())
}

/// 슬롯 폴더 제한 목록. 부르는 곳은 git 이 방금 만든 슬롯(`create_slot`)과 `alloc` 이 잠금 안에서 `.git` 을 확인한 슬롯뿐이다.
/// 폴더 거절은 `[중단] {글}` 과 종료 1.
fn print_slot_folders(ctx: &Ctx, slot: &str) -> Result<Option<Exit>, PmError> {
    let folders = match slot_folders(ctx, slot) {
        Ok(folders) => folders,
        Err(SlotGitError::Refused(refused)) => return Ok(Some(refuse(ctx, &refused.to_string()))),
        Err(error) => return Err(unhandled(error.into())),
    };
    ctx.out.line(&format!("  폴더: {}", folders.map_or_else(|| UNLIMITED_FOLDERS.to_string(), |folders| folders.join(", "))));
    Ok(None)
}

/// `_validate_prebound_task` — task 이름 검사와 이미 있는 task 인지(alloc·`worktree add --task` 공용). 통과면 None.
fn validate_prebound_task(ctx: &Ctx, task: &str) -> Result<Option<Exit>, PmError> {
    if let Err(invalid) = validate_task_name_engine(&ctx.home, task)? {
        return Ok(Some(refuse(
            ctx,
            &format!(
                "부적합 task 명 {} — {}. `--task` 는 안전한 단일 이름이어야 하고 슬롯 예약패턴(`<repo>_<N>`)은 쓸 수 없다.",
                py_repr_str(task),
                invalid.reason
            ),
        )));
    }
    if find_task(&ctx.home, task)?.is_none() {
        return Ok(Some(refuse(
            ctx,
            &format!(
                "task {} 이(가) 아직 없다 — alloc/add 는 기존 task 에 슬롯을 붙일 뿐 정체성을 생성하지 않는다. 먼저 `pm config task new \
                 {task}`(정체성만) 또는 `{} --task {task}`(생성+진입) 로 task 를 만든 뒤 다시 시도하라.",
                py_repr_str(task),
                runtime_skill_entry(ctx.env, "pm-bootstrap")
            ),
        )));
    }
    Ok(None)
}

/// `_slot_live_branch` — 슬롯 작업 폴더의 지금 브랜치(폴더가 없거나 분리 HEAD 면 `(detached)`). `.git` 없는 폴더는 엔진 오류.
fn slot_live_branch(ctx: &Ctx, slot: &str) -> Result<String, PmError> {
    let Some(path) = slot_worktree(ctx, slot).map_err(unhandled)? else { return Ok(DETACHED_LABEL.to_string()) };
    let git = SlotGit::new(ctx.git, ctx.env, &path)?;
    Ok(current_branch_at(&git).map_err(|error| unhandled(error.into()))?.unwrap_or_else(|| DETACHED_LABEL.to_string()))
}

/// `_render_task_slots(home, task)` — task 가 보유한 슬롯 목록(슬롯 순).
pub(crate) fn render_task_slots(ctx: &Ctx, task: &str) -> Result<(), PmError> {
    let mut slots = slots_for_task(&ctx.home, task)?;
    let label = format!("작업공간 (task {} 보유 {})", py_repr_str(task), slots.len());
    if slots.is_empty() {
        ctx.out.line(&format!("{label}: (없음)"));
        return Ok(());
    }
    ctx.out.line(&format!("{label}:"));
    slots.sort_by(|a, b| a.slot.cmp(&b.slot));
    for lease in &slots {
        let branch = slot_live_branch(ctx, &lease.slot)?;
        ctx.out.line(&format!("  - {} · repo={} · branch={branch} · {}", lease.slot, lease.repo, lease.state));
    }
    Ok(())
}

// ── worktree add ─────────────────────────────────────────────────────────

/// `_require_worktree_add_user_ack` — 승인 값이 저장소 이름과 같아야 한다.
fn require_add_ack(ctx: &Ctx, repo: &str, user_ack: Option<&str>) -> bool {
    if user_ack == Some(repo) {
        ctx.out.line(&format!("[승인 감사] worktree add: 사용자 승인 토큰이 repo {} 값에 연결됨.", py_repr_str(repo)));
        return true;
    }
    let mismatch = user_ack.map_or_else(String::new, |ack| {
        format!(" 제공된 값 {}은 repo {} 값에 연결되지 않았다.", py_repr_str(ack), py_repr_str(repo))
    });
    let quoted = py_repr_str(repo);
    ctx.out.err_line(&format!(
        "[중단] worktree add {quoted}: 물리 슬롯 생성에는 사용자 명시 승인이 필요하다.{mismatch}\n  1순위: 사용자에게 repo {quoted}의 새 슬롯 \
         생성 승인을 요청하라.\n  부차 수단: 승인한 사용자만 `--user-ack {repo}`를 대상값 그대로 붙여 실행하라(세션 자동 부착 금지)."
    ));
    false
}

/// 슬롯 이름 `work/<repo>_<N>` 의 N(형식이 다르면 슬롯 이름 그대로).
fn slot_number_text(lease: &Lease) -> String {
    let tail = lease.slot.strip_prefix(&format!("work/{}_", lease.repo)).unwrap_or_default();
    if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) {
        tail.to_string()
    } else {
        lease.slot.clone()
    }
}

fn print_created(ctx: &Ctx, lease: &Lease, readonly: bool, task: Option<&str>) {
    let path = display(&slot_path(&ctx.home, &lease.slot));
    let (slot, repo) = (&lease.slot, &lease.repo);
    if readonly {
        ctx.out.line(&format!(
            "✓ readonly 공유 슬롯 생성: {slot} (repo={repo}·role=readonly) → {path}\n  research 전용 read-only 기준면(detached HEAD·배타 대여 \
             없음·session 없음). 코드를\n  *읽어* PM 홈 wiki(domain·architecture·status)를 쓰는 역할의 읽기 기준면이다.\n  갱신은 `{} refresh \
             {repo}_{}` 로만(fetch→detach 이동·dirty=거부). rebase/dev/sync 는 거부된다.",
            runtime_skill_entry(ctx.env, "pm-worktree"),
            slot_number_text(lease)
        ));
    } else if let Some(task) = task {
        let quoted = py_repr_str(task);
        ctx.out.line(&format!(
            "✓ worktree 슬롯 생성 + task 대여: {slot} (repo={repo} · task={quoted}) → {path}\n  생성 직후 이 슬롯을 task {quoted} 명의로 \
             leased — 코드 작업은 이 슬롯 cwd 에서. 보드/wiki 는 multi-PM 공유 `.project_manager`.\n  반납: `pm config release {slot} --task \
             {task}` (작업완료 시 idle 반납)."
        ));
    } else {
        ctx.out.line(&format!(
            "✓ worktree 슬롯 생성: {slot} (repo={repo}) → {path}\n  코드 작업은 이 슬롯 cwd 에서 — 보드/wiki 는 multi-PM 공유 \
             `.project_manager`.\n  이 슬롯은 idle 이다. task 가 빌려 쓴다: `pm config alloc {repo} --task <task>` (task 가 없으면 먼저 \
             `pm config task new <task>`)."
        ));
        ctx.out.line(&format!(
            "  세션 시작은 사용자가 `{} --task <task>` 로 한다. 세션이 이 안내를 읽고 스스로 실행하지 않는다.",
            runtime_skill_entry(ctx.env, "pm-bootstrap")
        ));
    }
}

/// 빌리기 앞의 확인. 만들 수 없는 브랜치면 까닭을 내고 그 종료다.
fn branch_refused(ctx: &Ctx, repo: &str, branch: Option<&NewBranch>) -> Result<Option<Exit>, PmError> {
    let Some(NewBranch { name, parent }) = branch else { return Ok(None) };
    Ok(match pm_infra::branch_checkout::new_branch_problem(ctx, repo, name, parent).map_err(unhandled)? {
        Some(problem) => Some(refuse(ctx, &format!("브랜치 `{name}` 을 만들 수 없어 작업 폴더를 빌리지 않았다. {problem}"))),
        None => None,
    })
}

/// 빌린 슬롯에 브랜치를 만든다. 만들지 못해도 슬롯은 빌린 채다.
fn make_branch(ctx: &Ctx, task: &str, slot: &str, branch: Option<&NewBranch>) -> Result<Exit, PmError> {
    let Some(NewBranch { name, parent }) = branch else { return Ok(Exit::Success) };
    let made = task_branch(ctx, task, slot, name, parent)?;
    if made != Exit::Success {
        ctx.out.err_line(&format!("작업 폴더 {slot} 은 빌렸다. 까닭을 푼 뒤: `pm config task branch {task} {slot} {name} --from {parent}`"));
    }
    Ok(made)
}

/// `cmd_worktree_add` — 승인 → base → 인자 조합 → task → (bare 가 없으면 등록 주소로 받기) → 슬롯 만들기 → 안내·폴더 → 제외 규칙
/// → task 보유 목록.
pub(crate) fn worktree_add(ctx: &Ctx, args: &WorktreeAddArgs) -> Result<Exit, PmError> {
    let repo = args.repo.as_str();
    if !require_add_ack(ctx, repo, args.user_ack.as_deref()) {
        return Ok(Exit::Rejected);
    }
    let Some(base) = repo_base(&ctx.home, repo)? else {
        return Ok(refuse(
            ctx,
            &format!(
                "repo {} 등록에 base 브랜치가 없다 — 슬롯 시작 커밋을 정할 수 없어 슬롯을 만들지 않는다. areas.md 의 그 repo 행 `base` 칸을 \
                 채운 뒤 다시 실행하라.",
                py_repr_str(repo)
            ),
        ));
    };
    let folders = split_folders(args.folders.as_deref());
    if args.readonly && folders.is_some() {
        return Ok(refuse(ctx, "`--readonly` 와 `--folders` 는 함께 쓸 수 없다."));
    }
    if let Some(task) = args.task.as_deref() {
        if args.readonly {
            return Ok(refuse(
                ctx,
                "`--readonly` 와 `--task` 는 함께 쓸 수 없다 — readonly 공유 슬롯은 무소유(session 없음·배타 대여 없음)라 task 명의 대여 대상이 \
                 아니다.",
            ));
        }
        if let Some(stopped) = validate_prebound_task(ctx, task)? {
            return Ok(stopped);
        }
    }
    let bare = bare_repo_path(&ctx.home, repo);
    if !exists(&bare)? {
        let hydrate = RepoAddArgs { name: repo.to_string(), git: None, owner: None, user: None, base: None, protected: None };
        let hydrated = repo_add(ctx, &hydrate)?;
        if hydrated != Exit::Success {
            return Ok(hydrated);
        }
    }
    if let Some(stopped) = branch_refused(ctx, repo, args.branch.as_ref())? {
        return Ok(stopped);
    }
    let request = CreateSlot { repo, base: &base, owner_task: args.task.as_deref(), readonly: args.readonly, folders: folders.as_deref() };
    let lease = match create_slot(ctx, &request) {
        Ok(lease) => lease,
        Err(SlotOpError::Refused(refusal @ SlotRefusal::Folders(_))) => return Ok(refuse_with(ctx, &refusal)),
        Err(SlotOpError::Refused(refusal)) if is_python_runtime_error(&refusal) => {
            return Ok(refuse(ctx, &format!("worktree 슬롯 생성 실패: {refusal}")))
        }
        Err(error) => return Err(unhandled(error)),
    };
    print_created(ctx, &lease, args.readonly, args.task.as_deref());
    if let Some(stopped) = print_slot_folders(ctx, &lease.slot)? {
        return Ok(stopped);
    }
    install_protected_hooks_reporting(ctx, repo, "(재)설치")?;
    if let Err(error) = ensure_bare_ticket_copy_exclude(ctx, &bare) {
        return Err(match error {
            PmError::Engine(engine) => EngineError::new(
                engine.kind,
                format!(
                    "{} — 슬롯 {} 은 만들어졌고 쓸 수 있다. 사본 루트 제외 규칙은 원인을 고친 뒤 `{FACADE_PROG} repo add {repo}` 를 다시 \
                     실행해 설치한다(멱등).",
                    engine.detail, lease.slot
                ),
            )
            .into(),
            other => other,
        });
    }
    let Some(task) = args.task.as_deref() else { return Ok(Exit::Success) };
    let made = make_branch(ctx, task, &lease.slot, args.branch.as_ref())?;
    render_task_slots(ctx, task)?;
    Ok(made)
}

/// `cmd_worktree_prune_stale` — 작업 폴더가 없는 대여 행 정리.
pub(crate) fn worktree_prune_stale(ctx: &Ctx) -> Result<Exit, PmError> {
    let pruned = prune_stale_leases(ctx).map_err(unhandled)?;
    if pruned.is_empty() {
        ctx.out.line("정리할 dangling 항목 없음 (worktree 부재 기록 항목 0).");
    } else {
        ctx.out.line(&format!(
            "✓ dangling 기록 항목 {}개 정리 (worktree 부재·이미 사라진 기록): {}",
            pruned.len(),
            pruned.join(", ")
        ));
    }
    Ok(Exit::Success)
}

// ── worktree remove ──────────────────────────────────────────────────────

/// `_require_worktree_remove_user_ack` — 승인 값 가운데 슬롯 이름이 있어야 한다.
fn require_remove_ack(ctx: &Ctx, slot: &str, user_acks: &[String]) -> bool {
    let quoted = py_repr_str(slot);
    if user_acks.iter().any(|ack| ack == slot) {
        ctx.out.line(&format!("[승인 감사] worktree remove: 사용자 승인 토큰이 슬롯 {quoted} 값에 연결됨."));
        return true;
    }
    let mismatch =
        if user_acks.is_empty() { String::new() } else { format!(" 제공된 값 {}에 슬롯 {quoted}이 없다.", py_repr_str_list(user_acks)) };
    ctx.out.err_line(&format!(
        "[중단] worktree remove {quoted}: 슬롯 제거에는 사용자 명시 승인이 필요하다.{mismatch}\n  1순위: 사용자에게 슬롯 {quoted}의 제거 승인을 \
         요청하라.\n  부차 수단: 승인한 사용자만 `--user-ack {slot}`를 대상값 그대로 붙여 실행하라(세션 자동 부착 금지). 합쳐지지 않은 \
         브랜치도 지우려면 그 브랜치 이름을 `--user-ack <브랜치>` 로 함께 붙인다."
    ));
    false
}

/// `cmd_worktree_remove` — 승인 → 엔진 `remove_slot` → 결과(강제 반납 경고, 잔재 정리, 브랜치 판정과 합쳐지지 않은 커밋 10줄까지).
pub(crate) fn worktree_remove(ctx: &Ctx, slot: &str, user_acks: &[String], force: bool) -> Result<Exit, PmError> {
    if !require_remove_ack(ctx, slot, user_acks) {
        return Ok(Exit::Rejected);
    }
    let acked: BTreeSet<String> = user_acks.iter().cloned().collect();
    match remove_slot(ctx, slot, force, &acked) {
        Ok(result) => {
            print_removal(ctx, slot, result.as_ref());
            Ok(Exit::Success)
        }
        Err(error) => removal_refused(ctx, slot, error),
    }
}

/// `remove_slot` 의 거절 글(`RemoveRefused` 사유 셋, `RuntimeError` 하위). 그 밖은 엔진 오류.
fn removal_refused(ctx: &Ctx, slot: &str, error: SlotOpError) -> Result<Exit, PmError> {
    let quoted = py_repr_str(slot);
    match error {
        SlotOpError::Refused(SlotRefusal::RemoveRefused(refused)) => {
            let text = match refused.reason.as_str() {
                "active-lease" => format!(
                    "슬롯 {quoted} 이 활성(사용 중·state={}) — 제거 거부. 먼저 `release` 로 반납하거나 `worktree remove --force`(점유 무시).",
                    refused.state.as_deref().unwrap_or("None")
                ),
                "dirty" => format!(
                    "슬롯 {quoted} 에 커밋 안 한 변경이 있다 — 제거 거부. {LEFT_CHANGES} `--force` 는 이 거부를 넘지 않는다."
                ),
                _ => format!(
                    "슬롯 {quoted} 의 트리 {} 는 git 이 worktree 로 등록하지 않았다 — 커밋 안 한 변경을 물을 수 없어 엔진이 지우지 않는다. \
                     사용자가 그 경로를 직접 확인·삭제한 뒤 `pm config worktree prune-stale` 로 슬롯 대여 기록을 정리하라.",
                    refused.path.as_deref().map_or_else(|| "None".to_string(), display)
                ),
            };
            Ok(refuse(ctx, &text))
        }
        SlotOpError::Refused(refusal) if is_python_runtime_error(&refusal) => Ok(refuse(ctx, &format!("worktree 슬롯 제거 실패: {refusal}"))),
        error => Err(unhandled(error)),
    }
}

/// 지운 결과의 안내. 기록에 없던 슬롯은 무해 안내.
fn print_removal(ctx: &Ctx, slot: &str, result: Option<&RemoveResult>) {
    let quoted = py_repr_str(slot);
    let Some(result) = result else {
        ctx.out.line(&format!(
            "✓ 슬롯 {quoted}: 대여 기록에도 git 의 작업 폴더 목록에도 없음 — 이미 정리됨(무해)."
        ));
        return;
    };
    if let Some(state) = &result.forced_state {
        ctx.out.err_line(&format!(
            "⚠ 활성(state={state}) 슬롯 {quoted} 을 강제 반납 (--force override — 다른 세션이 사용 중이었을 수 있다)."
        ));
    }
    ctx.out.line(&format!("✓ 슬롯 {quoted} 제거 — worktree remove + 기록 항목 삭제(빈 번호 재사용 가능)."));
    if result.tree_cleaned {
        ctx.out.line("  git 이 등록만 지우고 남긴 디렉터리 잔재를 엔진이 마저 정리했다.");
    }
    if let Some(deletion) = &result.branch_deletion {
        ctx.out.line(&format!("  {}", deletion.summary()));
        for line in deletion.unmerged_commits.iter().take(UNMERGED_COMMITS_SHOWN) {
            ctx.out.line(&format!("    {line}"));
        }
        if deletion.unmerged_commits.len() > UNMERGED_COMMITS_SHOWN {
            ctx.out.line(&format!("    … 외 {}개", deletion.unmerged_commits.len() - UNMERGED_COMMITS_SHOWN));
        }
    }
}

// ── release ──────────────────────────────────────────────────────────────

fn dirty_release(ctx: &Ctx, slot: &str, forced: bool) -> Exit {
    let quoted = py_repr_str(slot);
    let text = if forced {
        format!(
            "슬롯 {quoted} 에 커밋 안 한 변경이 있다 — 강제 반납도 거부. {LEFT_CHANGES}"
        )
    } else {
        format!(
            "슬롯 {quoted} 에 커밋 안 한 변경이 있다 — 반납 거부(작업 유실 방지). {LEFT_CHANGES} `release --force` 는 점유·소유검사만 넘는다."
        )
    };
    refuse(ctx, &text)
}

/// `cmd_release` — `--force` 는 점유·소유를 넘는 강제 반납, 그 밖은 (명의를 주면 소유 확인 뒤) 반납.
pub(crate) fn release(ctx: &Ctx, slot: &str, task: Option<&str>, force: bool) -> Result<Exit, PmError> {
    let quoted = py_repr_str(slot);
    if force {
        let lease = match force_release(ctx, slot) {
            Ok(lease) => lease,
            Err(SlotOpError::Refused(refusal @ SlotRefusal::ReadonlySlotNotLeasable(_))) => return Ok(refuse_with(ctx, &refusal)),
            Err(SlotOpError::Refused(SlotRefusal::ReleaseRefused(_))) => return Ok(dirty_release(ctx, slot, true)),
            Err(error) => return Err(unhandled(error)),
        };
        match lease {
            None => ctx.out.line(&format!("✓ 슬롯 {quoted}: 대여 기록에 없음 — 이미 정리됨(무해).")),
            Some(_) => ctx.out.line(&format!("✓ 슬롯 {quoted} 강제 반납(idle 화).")),
        }
        return Ok(Exit::Success);
    }
    match release_slot(ctx, slot, task) {
        Ok(_) => {}
        Err(SlotOpError::Refused(SlotRefusal::NoLease(_))) => return Ok(refuse(ctx, &format!("슬롯 {quoted} 에 대한 대여가 없다."))),
        Err(SlotOpError::Refused(refusal @ SlotRefusal::ReadonlySlotNotLeasable(_))) => return Ok(refuse_with(ctx, &refusal)),
        Err(SlotOpError::Refused(SlotRefusal::NotTaskOwner(owner))) => {
            let held = if owner.holder.is_empty() {
                "미점유(idle)".to_string()
            } else {
                format!("session {} 보유 중", py_repr_str(&owner.holder))
            };
            return Ok(refuse(
                ctx,
                &format!(
                    "슬롯 {quoted} 은 task {} 소유가 아니다 — 반납 거부({held}). 내 task 가 대여한 슬롯만 `--task` 로 반납할 수 있다(다른 task \
                     슬롯 보호).",
                    task.map_or_else(|| "None".to_string(), py_repr_str)
                ),
            ));
        }
        Err(SlotOpError::Refused(SlotRefusal::ReleaseRefused(_))) => return Ok(dirty_release(ctx, slot, false)),
        Err(error) => return Err(unhandled(error)),
    }
    let task_line = task.filter(|task| !task.is_empty()).map_or_else(String::new, |task| format!(" (task {} 소유검사 통과)", py_repr_str(task)));
    ctx.out.line(&format!("✓ 슬롯 {quoted} 작업완료 반납(idle 화){task_line} — 풀에 재사용 컨테이너로 반환."));
    if let Some(task) = task.filter(|task| !task.is_empty()) {
        render_task_slots(ctx, task)?;
    }
    Ok(Exit::Success)
}

// ── alloc ────────────────────────────────────────────────────────────────

/// `cmd_alloc` — task 검사 → idle 최소 번호 슬롯 대여 → 안내·폴더 → task 보유 목록.
pub(crate) fn alloc(ctx: &Ctx, repo: &str, task: &str, folders_arg: Option<&str>, branch: Option<&NewBranch>) -> Result<Exit, PmError> {
    if let Some(stopped) = validate_prebound_task(ctx, task)? {
        return Ok(stopped);
    }
    if exists(&bare_repo_path(&ctx.home, repo))? {
        if let Some(stopped) = branch_refused(ctx, repo, branch)? {
            return Ok(stopped);
        }
    }
    let folders = split_folders(folders_arg);
    let lease = match alloc_slot(ctx, repo, task, folders.as_deref()) {
        Ok(lease) => lease,
        Err(SlotOpError::Refused(SlotRefusal::NeedsCreate(_))) => {
            let folders_option = folders_arg.map_or_else(String::new, |text| format!(" --folders {}", shell_quote(text)));
            let quoted = py_repr_str(repo);
            return Ok(refuse(
                ctx,
                &format!(
                    "repo {quoted} 에 대여 가능한 idle 슬롯이 없다 — 풀 소진. 새 슬롯은 디스크(코드 전체 사본×슬롯·clone 시간)라 자동 생성하지 \
                     않는다(물리층=사용자 승인). 사용자에게 repo {quoted} 슬롯 생성 승인을 요청하라. 승인한 사용자만 `pm config worktree add \
                     {repo} --task {task}{folders_option} --user-ack {repo}` 를 직접 실행해 새 슬롯을 만들며 곧바로 이 task 명의로 대여한다(생성+대여 \
                     한 흐름·ⓓB·오슬롯 없음·세션 자동 실행 금지)."
                ),
            ));
        }
        Err(SlotOpError::Refused(refusal @ (SlotRefusal::Folders(_) | SlotRefusal::BareRepoMissing(_)))) => {
            return Ok(refuse_with(ctx, &refusal))
        }
        Err(SlotOpError::Refused(SlotRefusal::CheckoutFailed(failed))) => {
            return Ok(refuse(ctx, &format!("슬롯 체크아웃 실패: {failed}")))
        }
        Err(error) => return Err(unhandled(error)),
    };
    let path = display(&slot_path(&ctx.home, &lease.slot));
    ctx.out.line(&format!(
        "✓ 슬롯 대여: {} (repo={} · task={task}) → {path}\n  이 슬롯은 task {} 명의로 leased — 코드 작업은 이 슬롯 cwd 에서. 보드/wiki 는 \
         multi-PM 공유 `.project_manager`.\n  반납: `pm config release {} --task {task}` (작업완료 시 idle 반납).",
        lease.slot,
        lease.repo,
        py_repr_str(task),
        lease.slot
    ));
    if let Some(stopped) = print_slot_folders(ctx, &lease.slot)? {
        return Ok(stopped);
    }
    if folders.is_some() {
        ctx.out.line("  폴더를 줄이면 빠진 폴더 안의 추적 밖 파일(빌드 결과물 등)은 git 이 지운다");
    }
    let made = make_branch(ctx, task, &lease.slot, branch)?;
    render_task_slots(ctx, task)?;
    Ok(made)
}

#[cfg(test)]
mod tests {
    //! Python `test_pm_config_facade.py` 의 슬롯 명령, `test_pm_config_worktree_remove.py`, `test_user_ack_creation_checks.py` 의 옮김.
    //! Python 은 엔진 함수를 대역으로 바꿔 넘긴 값을 보지만, 여기서는 임시 홈의 실제 git(로컬 원본, 등록한 bare)으로 결과(출력, 종료,
    //! 대여 기록, 작업 폴더)를 본다. 출력 모양만 보는 시험(브랜치 판정 줄, 거절 글)은 결과 값을 직접 만든다.
    use super::*;
    use crate::test_git::TestHome;
    use pm_core::worktree_records::RemoveRefused;
    use pm_infra::branch_store::BranchDeletion;
    use pm_infra::git::RealGit;

    fn add_args(repo: &str) -> WorktreeAddArgs {
        WorktreeAddArgs { repo: repo.into(), readonly: false, task: None, user_ack: Some(repo.into()), folders: None, branch: None }
    }

    /// (종료 코드 또는 엔진 오류 줄, 표준 출력, 표준 오류).
    fn outcome(home: &TestHome, result: Result<Exit, PmError>) -> (String, String, String) {
        let code = match result {
            Ok(exit) => exit.code().to_string(),
            Err(PmError::Engine(error)) => error.lines().join("\n"),
            Err(PmError::Reject(text)) => format!("거절: {text}"),
        };
        let (out, err) = home.take();
        (code, out, err)
    }

    fn add(home: &TestHome, args: &WorktreeAddArgs) -> (String, String, String) {
        let real = RealGit::new(&home.env).unwrap();
        outcome(home, worktree_add(&home.ctx(&real), args))
    }

    fn run(home: &TestHome, body: impl FnOnce(&Ctx) -> Result<Exit, PmError>) -> (String, String, String) {
        let real = RealGit::new(&home.env).unwrap();
        let ctx = home.ctx(&real);
        let result = body(&ctx);
        outcome(home, result)
    }

    /// `test_s8c_worktree_ack_rejects_before_creation`, `test_worktree_add_variants_reject_without_ack`(4펼침),
    /// `test_worktree_add_rejects_ack_bound_to_other_repo`, `test_worktree_add_bound_ack_preserves_create_slot_semantics` — 승인 값이
    /// 저장소 이름이 아니면 슬롯을 만들지 않는다(승인 감사 줄이 먼저 나온다).
    #[test]
    fn worktree_add_requires_the_repo_ack() {
        let home = TestHome::new();
        home.registered("code");
        home.task("t1");
        let refused = |args: WorktreeAddArgs| {
            let (code, out, err) = add(&home, &args);
            assert_eq!((code.as_str(), out.as_str()), ("1", ""), "{err}");
            err
        };
        assert_eq!(
            refused(WorktreeAddArgs { user_ack: None, ..add_args("code") }),
            "[중단] worktree add 'code': 물리 슬롯 생성에는 사용자 명시 승인이 필요하다.\n  1순위: 사용자에게 repo 'code'의 새 슬롯 생성 승인을 \
             요청하라.\n  부차 수단: 승인한 사용자만 `--user-ack code`를 대상값 그대로 붙여 실행하라(세션 자동 부착 금지).\n"
        );
        for args in [
            WorktreeAddArgs { user_ack: Some("other".into()), ..add_args("code") },
            WorktreeAddArgs { user_ack: Some("".into()), task: Some("t1".into()), ..add_args("code") },
            WorktreeAddArgs { user_ack: Some("t1".into()), readonly: true, ..add_args("code") },
            WorktreeAddArgs { user_ack: Some("work/code_1".into()), folders: Some("a".into()), ..add_args("code") },
        ] {
            assert!(refused(args).contains("은 repo 'code' 값에 연결되지 않았다."));
        }
        assert!(!home.path("work").exists() && home.lease("work/code_1").is_none());
        let (code, out, _) = add(&home, &add_args("code"));
        assert_eq!(code, "0");
        assert!(out.starts_with("[승인 감사] worktree add: 사용자 승인 토큰이 repo 'code' 값에 연결됨.\n"));
    }

    /// `test_worktree_add_without_registered_base_refuses_before_create_slot`, `test_worktree_add_task_and_readonly_mutually_exclusive`,
    /// `test_worktree_add_task_validates_name`, `test_worktree_add_task_reserved_name_rejected_via_resolved_board`,
    /// `test_worktree_add_task_forwards_registered_repos_when_injected`, `test_worktree_add_task_requires_prebound` — 슬롯을 만들기 전 거절.
    #[test]
    fn worktree_add_refusals_before_creation() {
        let home = TestHome::new();
        home.registered("code");
        let areas = home.read(".project_manager/board/areas.md");
        home.write(".project_manager/board/areas.md", &areas.replace("| main |  |", "|  |  |"));
        let (code, _, err) = add(&home, &add_args("code"));
        assert!(code == "1" && err.contains("[중단] repo 'code' 등록에 base 브랜치가 없다"), "{err}");
        home.write(".project_manager/board/areas.md", &areas);
        let (code, _, err) = add(&home, &WorktreeAddArgs { readonly: true, folders: Some("a".into()), ..add_args("code") });
        assert_eq!((code.as_str(), err.as_str()), ("1", "[중단] `--readonly` 와 `--folders` 는 함께 쓸 수 없다.\n"));
        let (code, _, err) = add(&home, &WorktreeAddArgs { readonly: true, task: Some("t1".into()), ..add_args("code") });
        assert!(code == "1" && err.starts_with("[중단] `--readonly` 와 `--task` 는 함께 쓸 수 없다"), "{err}");
        for (task, words) in [("../x", "부적합 task 명 '../x' — "), ("code_1", "부적합 task 명 'code_1' — "), ("t9", "task 't9' 이(가) 아직 없다")] {
            let (code, _, err) = add(&home, &WorktreeAddArgs { task: Some(task.into()), ..add_args("code") });
            assert!(code == "1" && err.contains(words), "{task}: {err}");
        }
        assert!(!home.path("work").exists());
    }

    /// `test_worktree_add_calls_create_slot`, `test_worktree_add_passes_areas_base_to_create_slot`, `test_worktree_add_default_not_readonly`,
    /// `test_worktree_add_success_output_shows_task_entry_next_step`, `test_worktree_add_without_task_no_reenumerate`,
    /// `test_worktree_add_installs_the_ticket_copy_exclude`, `test_worktree_add_on_tty_does_not_ask_for_a_build_command`,
    /// `test_main_routes_worktree_add_to_engine` — idle 슬롯, 안내 넷과 폴더 줄, 제외 규칙은 이미 있어 다시 쓰지 않는다.
    #[test]
    fn worktree_add_creates_an_idle_slot() {
        let home = TestHome::new();
        home.registered("code");
        let (code, out, err) = add(&home, &add_args("code"));
        assert_eq!((code.as_str(), err.as_str()), ("0", ""), "{out}");
        let path = display(&slot_path(&home.home, "work/code_1"));
        assert!(
            out.ends_with(&format!(
                "✓ worktree 슬롯 생성: work/code_1 (repo=code) → {path}\n  코드 작업은 이 슬롯 cwd 에서 — 보드/wiki 는 multi-PM 공유 \
                 `.project_manager`.\n  이 슬롯은 idle 이다. task 가 빌려 쓴다: `pm config alloc code --task <task>` (task 가 없으면 먼저 `pm config \
                 task new <task>`).\n  세션 시작은 사용자가 `/pm-bootstrap --task <task>` 로 한다. 세션이 이 안내를 읽고 스스로 실행하지 \
                 않는다.\n  폴더: (제한 없음)\n✓ 보호 브랜치 pre-push + pre-commit 훅 (재)설치: code.\n"
            )),
            "{out}"
        );
        let lease = home.lease("work/code_1").unwrap();
        assert_eq!((lease.state.as_str(), lease.session.as_str(), lease.role.as_str()), ("idle", "", "work"));
        assert!(home.read(".repos/code.git/info/exclude").matches("/.project_manager/.local/").count() == 1);
        // R7-06: 슬롯을 만든 뒤 보호 훅을 (재)설치한다(옮김 `test_worktree_add_installs_protected_hook`).
        assert!(home.path(".project_manager/.local/repo-hooks/code/pre-push").is_file());
        assert!(home.path(".project_manager/.local/repo-hooks/code/pre-commit").is_file());
    }

    /// `test_worktree_add_task_creates_and_leases_and_reenumerates`, `test_worktree_add_readonly_flag_forwards_readonly`,
    /// `test_worktree_add_and_alloc_forward_folders`(add 몫).
    #[test]
    fn worktree_add_task_readonly_and_folders() {
        let home = TestHome::new();
        home.registered("code");
        home.task("t1");
        let (code, out, _) = add(&home, &WorktreeAddArgs { task: Some("t1".into()), ..add_args("code") });
        assert_eq!(code, "0");
        assert!(out.contains("✓ worktree 슬롯 생성 + task 대여: work/code_1 (repo=code · task='t1') → "), "{out}");
        assert!(
            out.ends_with(
                "  폴더: (제한 없음)\n✓ 보호 브랜치 pre-push + pre-commit 훅 (재)설치: code.\n작업공간 (task 't1' 보유 1):\n  - work/code_1 · repo=code · \
                 branch=(detached) · leased\n"
            ),
            "{out}"
        );
        assert_eq!(home.lease("work/code_1").unwrap().session, "t1");
        let (code, out, _) = add(&home, &WorktreeAddArgs { readonly: true, ..add_args("code") });
        assert_eq!(code, "0");
        assert!(out.contains("✓ readonly 공유 슬롯 생성: work/code_2 (repo=code·role=readonly) → ") && out.contains("`/pm-worktree refresh code_2` 로만"), "{out}");
        assert_eq!(home.lease("work/code_2").unwrap().role, "readonly");
        let (code, out, _) = add(&home, &WorktreeAddArgs { folders: Some(" a ".into()), ..add_args("code") });
        assert_eq!(code, "0", "{out}");
        assert!(out.ends_with("  폴더: a\n✓ 보호 브랜치 pre-push + pre-commit 훅 (재)설치: code.\n"), "{out}");
        assert!(home.path("work/code_3/a/x.txt").exists() && !home.path("work/code_3/b/y.txt").exists());
    }

    /// `test_t0956_worktree_add_hydrates_missing_bare`, `test_worktree_add_bare_missing_caught_as_runtime_error`,
    /// `test_worktree_add_create_failure_errors` — bare 가 없으면 등록 주소로 받은 뒤 만들고, 깨진 bare 와 `worktree add` 실패는
    /// `[중단] worktree 슬롯 생성 실패: …`(되돌려 대여 행이 없다).
    #[test]
    fn worktree_add_hydrates_and_reports_creation_failures() {
        let home = TestHome::new();
        let remote = home.registered("code");
        let bare = bare_repo_path(&home.home, "code");
        std::fs::remove_dir_all(&bare).unwrap();
        let (code, out, _) = add(&home, &add_args("code"));
        assert_eq!(code, "0", "{out}");
        assert!(out.contains(&format!("✓ `--git` 미제공 — areas.md 등록 URL 로 hydrate: {remote} (2번째 사용자).")) && out.contains("work/code_1"));
        std::fs::create_dir_all(home.path("work/code_2/leftover")).unwrap();
        let (code, _, err) = add(&home, &add_args("code"));
        assert!(code == "1" && err.starts_with("[중단] worktree 슬롯 생성 실패: git worktree add failed for 'work/code_2' (rc="), "{err}");
        assert!(home.lease("work/code_2").is_none());
        std::fs::remove_dir_all(&bare).unwrap();
        std::fs::create_dir_all(&bare).unwrap();
        let (code, _, err) = add(&home, &add_args("code"));
        assert!(code == "1" && err.starts_with("[중단] worktree 슬롯 생성 실패: "), "{err}");
    }

    /// 바꿔 옮김 `test_worktree_add_stays_green_when_the_exclude_install_fails`(설계 W6·D4): 슬롯을 만든 뒤 제외 규칙 쓰기가 OS 오류면
    /// 엔진 오류이고, 슬롯과 대여 행은 남으며 글에 다시 설치하는 명령이 있다.
    #[test]
    fn exclude_failure_after_creation_keeps_the_slot() {
        let home = TestHome::new();
        home.registered("code");
        let info = bare_repo_path(&home.home, "code").join("info");
        std::fs::remove_dir_all(&info).unwrap();
        std::fs::write(&info, "in the way").unwrap();
        let (code, out, _) = add(&home, &add_args("code"));
        assert!(code.starts_with("[엔진 오류] ") && code.contains("슬롯 work/code_1 은 만들어졌고 쓸 수 있다") && code.contains("`pm config repo add code`"), "{code}");
        assert!(out.contains("✓ worktree 슬롯 생성: work/code_1"));
        assert!(home.lease("work/code_1").is_some() && home.path("work/code_1/top.txt").exists());
    }

    /// `test_worktree_prune_stale_wires_to_engine`, `test_worktree_prune_stale_empty_is_harmless`.
    #[test]
    fn prune_stale_removes_rows_without_folders() {
        let home = TestHome::new();
        home.registered("code");
        assert_eq!(add(&home, &add_args("code")).0, "0");
        assert_eq!(add(&home, &add_args("code")).0, "0");
        let (code, out, _) = run(&home, worktree_prune_stale);
        assert_eq!((code.as_str(), out.as_str()), ("0", "정리할 dangling 항목 없음 (worktree 부재 기록 항목 0).\n"));
        std::fs::remove_dir_all(home.path("work/code_2")).unwrap();
        let (code, out, _) = run(&home, worktree_prune_stale);
        assert_eq!((code.as_str(), out.as_str()), ("0", "✓ dangling 기록 항목 1개 정리 (worktree 부재·이미 사라진 기록): work/code_2\n"));
        assert!(home.lease("work/code_2").is_none() && home.lease("work/code_1").is_some());
    }

    /// `test_alloc_success_leases_under_task_session`, `test_alloc_forwards_owner_task_for_always_new_lease`, `test_alloc_reenumerates_held_slots`,
    /// `test_main_routes_alloc_to_engine`, `test_alloc_pool_exhausted_requests_user_creation`, `test_alloc_pool_exhausted_suggests_add_task`,
    /// `test_alloc_requires_prebound_task`, `test_alloc_validates_task_name`, `test_alloc_forwards_registered_repos_for_reserved_check`,
    /// `test_worktree_add_and_alloc_forward_folders`(alloc 몫).
    #[test]
    fn alloc_leases_the_lowest_idle_slot() {
        let home = TestHome::new();
        home.registered("code");
        home.task("t1");
        assert_eq!(add(&home, &add_args("code")).0, "0");
        for (task, words) in [("../x", "부적합 task 명 '../x' — "), ("code_7", "부적합 task 명 'code_7' — "), ("t9", "task 't9' 이(가) 아직 없다")] {
            let (code, _, err) = run(&home, |ctx| alloc(ctx, "code", task, None, None));
            assert!(code == "1" && err.contains(words), "{task}: {err}");
        }
        let (code, out, _) = run(&home, |ctx| alloc(ctx, "code", "t1", None, None));
        assert_eq!(code, "0");
        assert!(out.starts_with("✓ 슬롯 대여: work/code_1 (repo=code · task=t1) → "), "{out}");
        assert!(
            out.ends_with(
                "  이 슬롯은 task 't1' 명의로 leased — 코드 작업은 이 슬롯 cwd 에서. 보드/wiki 는 multi-PM 공유 `.project_manager`.\n  반납: \
                 `pm config release work/code_1 --task t1` (작업완료 시 idle 반납).\n  폴더: (제한 없음)\n작업공간 (task 't1' 보유 1):\n  - \
                 work/code_1 · repo=code · branch=(detached) · leased\n"
            ),
            "{out}"
        );
        let (code, _, err) = run(&home, |ctx| alloc(ctx, "code", "t1", Some("a b,c"), None));
        assert_eq!(code, "1");
        assert!(err.contains("`pm config worktree add code --task t1 --folders 'a b,c' --user-ack code` 를 직접 실행해"), "{err}");
        assert_eq!(add(&home, &add_args("code")).0, "0");
        let (code, out, _) = run(&home, |ctx| alloc(ctx, "code", "t1", Some("a"), None));
        assert_eq!(code, "0", "{out}");
        assert!(out.contains("  폴더: a\n  폴더를 줄이면 빠진 폴더 안의 추적 밖 파일(빌드 결과물 등)은 git 이 지운다\n작업공간 (task 't1' 보유 2):"), "{out}");
    }

    /// `test_release_calls_release`, `test_main_routes_release_to_engine`, `test_release_no_task_skips_reenumerate`,
    /// `test_release_task_forwards_owner_task`, `test_release_task_reenumerates_remaining`, `test_release_task_not_owner_refused`,
    /// `test_release_dirty_refused`, `test_release_unknown_slot_errors`, `test_release_readonly_slot_refused`,
    /// `test_release_force_calls_force_release`, `test_release_force_ignores_task`, `test_release_force_absent_slot_is_harmless`,
    /// `test_release_force_uncommitted_changes_refused`.
    #[test]
    fn release_and_force_release() {
        let home = TestHome::new();
        home.registered("code");
        home.task("t1");
        home.task("t2");
        for args in [WorktreeAddArgs { task: Some("t1".into()), ..add_args("code") }, WorktreeAddArgs { task: Some("t1".into()), ..add_args("code") }] {
            assert_eq!(add(&home, &args).0, "0");
        }
        assert_eq!(add(&home, &WorktreeAddArgs { readonly: true, ..add_args("code") }).0, "0");
        let (code, _, err) = run(&home, |ctx| release(ctx, "work/code_1", Some("t2"), false));
        assert_eq!(code, "1");
        assert_eq!(err, "[중단] 슬롯 'work/code_1' 은 task 't2' 소유가 아니다 — 반납 거부(session 't1' 보유 중). 내 task 가 대여한 슬롯만 `--task` 로 반납할 수 있다(다른 task 슬롯 보호).\n");
        let (code, out, _) = run(&home, |ctx| release(ctx, "work/code_1", Some("t1"), false));
        assert_eq!(code, "0");
        assert_eq!(
            out,
            "✓ 슬롯 'work/code_1' 작업완료 반납(idle 화) (task 't1' 소유검사 통과) — 풀에 재사용 컨테이너로 반환.\n작업공간 (task 't1' 보유 1):\n  - \
             work/code_2 · repo=code · branch=(detached) · leased\n"
        );
        std::fs::write(home.path("work/code_2/top.txt"), "dirty\n").unwrap();
        let (code, _, err) = run(&home, |ctx| release(ctx, "work/code_2", None, false));
        assert!(code == "1" && err.starts_with("[중단] 슬롯 'work/code_2' 에 커밋 안 한 변경이 있다 — 반납 거부(작업 유실 방지"), "{err}");
        let (code, _, err) = run(&home, |ctx| release(ctx, "work/code_2", Some("t2"), true));
        assert!(code == "1" && err.starts_with("[중단] 슬롯 'work/code_2' 에 커밋 안 한 변경이 있다 — 강제 반납도 거부"), "{err}");
        home.git(&home.path("work/code_2"), &["checkout", "--", "top.txt"]);
        let (code, out, _) = run(&home, |ctx| release(ctx, "work/code_2", Some("t2"), true));
        assert_eq!((code.as_str(), out.as_str()), ("0", "✓ 슬롯 'work/code_2' 강제 반납(idle 화).\n"));
        assert_eq!(home.lease("work/code_2").unwrap().state, "idle");
        let (code, out, _) = run(&home, |ctx| release(ctx, "work/code_9", None, true));
        assert_eq!((code.as_str(), out.as_str()), ("0", "✓ 슬롯 'work/code_9': 대여 기록에 없음 — 이미 정리됨(무해).\n"));
        let (code, _, err) = run(&home, |ctx| release(ctx, "work/code_9", None, false));
        assert_eq!((code.as_str(), err.as_str()), ("1", "[중단] 슬롯 'work/code_9' 에 대한 대여가 없다.\n"));
        for force in [false, true] {
            let (code, _, err) = run(&home, |ctx| release(ctx, "work/code_3", None, force));
            assert!(code == "1" && err.starts_with("[중단] 슬롯 'work/code_3' 은 readonly 공유 슬롯(role=readonly)이라"), "{err}");
        }
        let (code, out, _) = run(&home, |ctx| release(ctx, "work/code_1", None, false));
        assert_eq!((code.as_str(), out.as_str()), ("0", "✓ 슬롯 'work/code_1' 작업완료 반납(idle 화) — 풀에 재사용 컨테이너로 반환.\n"));
    }

    /// `test_cmd_remove_without_user_ack_refuses_before_engine`, `test_cmd_remove_with_other_user_ack_refuses_before_engine`,
    /// `test_main_worktree_remove_without_user_ack_rc1`, `test_cmd_remove_with_slot_user_ack_calls_engine_with_all_ack_values`,
    /// `test_main_routes_worktree_remove_with_user_ack_and_force`, `test_cmd_remove_force_passes_force_true`,
    /// `test_cmd_remove_absent_records_harmless_rc0`, `test_cmd_remove_active_lease_refusal_points_to_release_or_force`,
    /// `test_cmd_remove_dirty_refusal_says_no_stash_and_force_does_not_pass`, `test_cmd_remove_forced_state_warns_on_stderr`,
    /// `test_cmd_remove_merged_branch_deleted_line`, `test_cmd_remove_without_branch_prints_no_branch_line` — 실제 git 흐름.
    #[test]
    fn worktree_remove_flow() {
        let home = TestHome::new();
        home.registered("code");
        home.task("t1");
        assert_eq!(add(&home, &WorktreeAddArgs { task: Some("t1".into()), ..add_args("code") }).0, "0");
        assert_eq!(add(&home, &add_args("code")).0, "0");
        let acks = |values: &[&str]| values.iter().map(|v| v.to_string()).collect::<Vec<_>>();
        let (code, out, err) = run(&home, |ctx| worktree_remove(ctx, "work/code_2", &[], false));
        assert_eq!((code.as_str(), out.as_str()), ("1", ""));
        assert!(err.starts_with("[중단] worktree remove 'work/code_2': 슬롯 제거에는 사용자 명시 승인이 필요하다.\n"), "{err}");
        let (code, _, err) = run(&home, |ctx| worktree_remove(ctx, "work/code_2", &acks(&["code_2", "x"]), false));
        assert!(code == "1" && err.contains(" 제공된 값 ['code_2', 'x']에 슬롯 'work/code_2'이 없다."), "{err}");
        assert!(home.path("work/code_2").exists());
        let (code, _, err) = run(&home, |ctx| worktree_remove(ctx, "work/code_1", &acks(&["work/code_1"]), false));
        assert!(code == "1" && err.starts_with("[중단] 슬롯 'work/code_1' 이 활성(사용 중·state=leased) — 제거 거부."), "{err}");
        std::fs::write(home.path("work/code_1/top.txt"), "dirty\n").unwrap();
        let (code, _, err) = run(&home, |ctx| worktree_remove(ctx, "work/code_1", &acks(&["work/code_1"]), true));
        assert!(code == "1" && err.contains("`--force` 는 이 거부를 넘지 않는다."), "{err}");
        home.git(&home.path("work/code_1"), &["checkout", "--", "top.txt"]);
        let (code, out, err) = run(&home, |ctx| worktree_remove(ctx, "work/code_1", &acks(&["work/code_1"]), true));
        assert_eq!(code, "0", "{err}");
        assert_eq!(err, "⚠ 활성(state=leased) 슬롯 'work/code_1' 을 강제 반납 (--force override — 다른 세션이 사용 중이었을 수 있다).\n");
        assert_eq!(out, "[승인 감사] worktree remove: 사용자 승인 토큰이 슬롯 'work/code_1' 값에 연결됨.\n✓ 슬롯 'work/code_1' 제거 — worktree remove + 기록 항목 삭제(빈 번호 재사용 가능).\n");
        assert!(home.lease("work/code_1").is_none() && !home.path("work/code_1").exists());
        home.git(&home.path("work/code_2"), &["switch", "-q", "-c", "topic"]);
        let fork = home.git(&home.path("work/code_2"), &["rev-parse", "HEAD"]);
        home.git(&home.path("work/code_2"), &["config", "branch.topic.pm-parent", "main"]);
        home.git(&home.path("work/code_2"), &["config", "branch.topic.pm-fork", fork.trim()]);
        let (code, out, err) = run(&home, |ctx| worktree_remove(ctx, "work/code_2", &acks(&["work/code_2"]), false));
        assert_eq!(code, "0", "{out}{err}");
        assert!(out.ends_with("✓ 슬롯 'work/code_2' 제거 — worktree remove + 기록 항목 삭제(빈 번호 재사용 가능).\n  브랜치 topic 삭제 (부모 origin/main 에 다 합쳐짐)\n"), "{out}");
        let (code, out, _) = run(&home, |ctx| worktree_remove(ctx, "work/code_2", &acks(&["work/code_2"]), false));
        assert_eq!(code, "0");
        assert!(out.ends_with("✓ 슬롯 'work/code_2': 대여 기록에도 git 의 작업 폴더 목록에도 없음 — 이미 정리됨(무해).\n"));
    }

    fn deletion(action: &str, reason: &str) -> BranchDeletion {
        BranchDeletion {
            branch: "A_1".into(),
            action: action.into(),
            reason: reason.into(),
            parent: None,
            parent_ref: Some("origin/main".into()),
            children: Vec::new(),
            unmerged_commits: Vec::new(),
            origin: None,
            detail: None,
        }
    }

    /// `test_cmd_remove_branch_line_per_reason`(8), `test_cmd_remove_unmerged_branch_preserved_lists_commits_and_origin`,
    /// `test_cmd_remove_unmerged_commit_list_folds_over_limit`, `test_cmd_remove_tree_cleaned_is_announced` — 결과 출력 모양.
    #[test]
    fn removal_output_lines() {
        let home = TestHome::new();
        let ctx_git = crate::test_git::ScriptedGit::new();
        let ctx = home.ctx(&ctx_git);
        let cases: [(BranchDeletion, &str); 8] = [
            (BranchDeletion { unmerged_commits: vec!["a1 x".into()], ..deletion("deleted", "acked") }, "브랜치 A_1 삭제 (합쳐지지 않은 커밋 1개 · 사용자 승인값)"),
            (deletion("preserved", "protected"), "브랜치 A_1 보존 (보호 브랜치)"),
            (deletion("preserved", "default-branch"), "브랜치 A_1 보존 (공용 저장소 기본 브랜치)"),
            (BranchDeletion { children: vec!["c1".into(), "c2".into()], ..deletion("preserved", "children") }, "브랜치 A_1 보존 (자식 브랜치 c1, c2)"),
            (deletion("preserved", "no-parent"), "브랜치 A_1 보존 (부모 기록 없음 · 합쳐짐 판정 불가)"),
            (BranchDeletion { parent: Some("task/x".into()), ..deletion("preserved", "parent-gone") }, "브랜치 A_1 보존 (부모 브랜치 task/x 없음 · 합쳐짐 판정 불가)"),
            (
                BranchDeletion { detail: Some("판정 때 aaa → 지금 bbb".into()), ..deletion("preserved", "tip-moved") },
                "브랜치 A_1 보존 (판정 뒤 끝 커밋이 바뀜 · 판정 때 aaa → 지금 bbb)",
            ),
            (
                BranchDeletion { detail: Some("rc=1: error: used by worktree".into()), ..deletion("preserved", "delete-refused") },
                "브랜치 A_1 보존 (git branch -D 거부 · rc=1: error: used by worktree)",
            ),
        ];
        for (branch_deletion, line) in cases {
            let commits = branch_deletion.unmerged_commits.clone();
            let result = RemoveResult { slot: "work/A_1".into(), branch: Some("A_1".into()), branch_deletion: Some(branch_deletion), tree_cleaned: false, forced_state: None };
            print_removal(&ctx, "work/A_1", Some(&result));
            let mut expected = format!("✓ 슬롯 'work/A_1' 제거 — worktree remove + 기록 항목 삭제(빈 번호 재사용 가능).\n  {line}\n");
            for commit in commits {
                expected.push_str(&format!("    {commit}\n"));
            }
            assert_eq!(home.take().0, expected);
        }
        let commits: Vec<String> = (0..12).map(|n| format!("c{n} 커밋")).collect();
        let result = RemoveResult {
            slot: "work/A_1".into(),
            branch: Some("A_1".into()),
            branch_deletion: Some(BranchDeletion { unmerged_commits: commits, origin: Some("no-branch".into()), ..deletion("preserved", "unmerged") }),
            tree_cleaned: true,
            forced_state: None,
        };
        print_removal(&ctx, "work/A_1", Some(&result));
        let out = home.take().0;
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[1], "  git 이 등록만 지우고 남긴 디렉터리 잔재를 엔진이 마저 정리했다.");
        assert_eq!(lines[2], "  브랜치 A_1 보존 (부모 origin/main 에 합쳐지지 않은 커밋 12개 · origin 에 브랜치 없음)");
        assert_eq!((lines[3], lines[12], lines[13], lines.len()), ("    c0 커밋", "    c9 커밋", "    … 외 2개", 14));
    }

    /// `test_cmd_remove_unregistered_tree_refusal_hands_path_to_user`, `test_cmd_remove_engine_runtime_error_rc1_without_force_advice` —
    /// 거절 글. Python 이 잡지 않던 거절은 엔진 오류.
    #[test]
    fn removal_refusal_texts() {
        let home = TestHome::new();
        let git = crate::test_git::ScriptedGit::new();
        let ctx = home.ctx(&git);
        let unregistered = SlotRefusal::RemoveRefused(RemoveRefused {
            slot: "work/A_1".into(),
            reason: "unregistered-tree".into(),
            state: None,
            path: Some(std::path::PathBuf::from("/x/work/A_1")),
        });
        assert_eq!(removal_refused(&ctx, "work/A_1", unregistered.into()).unwrap(), Exit::Rejected);
        assert!(home.take().1.starts_with("[중단] 슬롯 'work/A_1' 의 트리 /x/work/A_1 는 git 이 worktree 로 등록하지 않았다"));
        assert_eq!(removal_refused(&ctx, "work/A_1", SlotRefusal::Runtime("git worktree remove failed".into()).into()).unwrap(), Exit::Rejected);
        assert_eq!(home.take().1, "[중단] worktree 슬롯 제거 실패: git worktree remove failed\n");
        match removal_refused(&ctx, "work/A_1", SlotRefusal::Value("x".into()).into()) {
            Err(PmError::Engine(error)) => assert_eq!(error.kind, "값 오류"),
            other => panic!("{other:?}"),
        }
    }

    /// Python `shlex.quote` 와 같은 꼴.
    #[test]
    fn shell_quote_like_python() {
        for (text, want) in [("", "''"), ("a,b", "a,b"), ("a b", "'a b'"), ("it's", "'it'\"'\"'s'"), ("한글", "'한글'"), ("-x", "-x")] {
            assert_eq!(shell_quote(text), want, "{text:?}");
        }
    }

    /// 로드맵 넘김 1(슬롯 `.git` 확인): `.git` 을 지운 슬롯에 쓰는 명령은 그 폴더에서 git 을 부르지 않고 엔진 오류로 끝나며 대여 기록과
    /// board 가 그대로다(release·강제 release·remove·alloc). 홈 뿌리는 git 저장소이고 명령마다 홈의 HEAD·현재 브랜치·추적 파일 상태가
    /// 그대로인지 본다.
    #[test]
    fn slot_without_dot_git_never_reaches_git() {
        let home = TestHome::new();
        home.registered("code");
        home.task("t1");
        assert_eq!(add(&home, &add_args("code")).0, "0");
        home.init_home_git();
        let slot_dir = slot_path(&home.home, "work/code_1");
        std::fs::remove_file(slot_dir.join(".git")).unwrap();
        let before = home.state_bytes();
        let home_git = home.home_git_state();
        let real = RealGit::new(&home.env).unwrap();
        type Command<'a> = Box<dyn Fn(&Ctx) -> Result<Exit, PmError> + 'a>;
        let commands: [(&str, Command); 4] = [
            ("release", Box::new(|ctx| release(ctx, "work/code_1", None, false))),
            ("release --force", Box::new(|ctx| release(ctx, "work/code_1", None, true))),
            ("worktree remove", Box::new(|ctx| worktree_remove(ctx, "work/code_1", &["work/code_1".into()], true))),
            ("alloc", Box::new(|ctx| alloc(ctx, "code", "t1", None, None))),
        ];
        for (name, command) in commands {
            let git = crate::test_git::RecordingGit::new(&real);
            let (code, _, _) = outcome(&home, command(&home.ctx(&git)));
            assert!(code.starts_with("[엔진 오류] ") && code.contains(".git"), "{name}: {code}");
            assert_eq!(crate::test_git::calls_in(&git, &slot_dir), Vec::<Vec<String>>::new(), "{name}");
            assert!(home.state_bytes() == before, "{name}: 홈이 바뀌었다");
            assert_eq!(home.home_git_state(), home_git, "{name}: 홈 저장소가 바뀌었다");
        }
    }

    /// 로드맵 넘김 1: task 의 작업공간 목록(`render_task_slots`)은 그 task 가 쥔 슬롯마다 지금 브랜치를 읽기 전에 `.git` 을 확인한다.
    /// t1 이 쥔 work/code_1 의 `.git` 을 지우고 `worktree add --task t1` 을 부르면 새 슬롯을 만든 뒤 목록에서 엔진 오류로 끝나고,
    /// work/code_1 안의 git 호출은 0 이며 홈 저장소는 그대로다.
    #[test]
    fn task_listing_checks_every_held_slot_for_dot_git() {
        let home = TestHome::new();
        home.registered("code");
        home.task("t1");
        assert_eq!(add(&home, &WorktreeAddArgs { task: Some("t1".into()), ..add_args("code") }).0, "0");
        home.init_home_git();
        let slot_dir = slot_path(&home.home, "work/code_1");
        std::fs::remove_file(slot_dir.join(".git")).unwrap();
        let home_git = home.home_git_state();
        let real = RealGit::new(&home.env).unwrap();
        let git = crate::test_git::RecordingGit::new(&real);
        let args = WorktreeAddArgs { task: Some("t1".into()), ..add_args("code") };
        let (code, out, _) = outcome(&home, worktree_add(&home.ctx(&git), &args));
        assert!(code.starts_with("[엔진 오류] ") && code.contains(".git") && code.contains("work/code_1"), "{code}");
        assert!(out.contains("✓ worktree 슬롯 생성 + task 대여: work/code_2"), "{out}");
        assert_eq!(crate::test_git::calls_in(&git, &slot_dir), Vec::<Vec<String>>::new());
        assert_eq!(home.home_git_state(), home_git);
    }

    /// `test_alloc_bare_missing_errors` — bare 가 없으면 슬롯을 빌리지 않고 `[중단]` 과 종료 1.
    #[test]
    fn alloc_without_bare_stops() {
        let home = TestHome::new();
        home.registered("code");
        home.task("t1");
        assert_eq!(add(&home, &add_args("code")).0, "0");
        std::fs::remove_dir_all(bare_repo_path(&home.home, "code")).unwrap();
        let before = home.state_bytes();
        let (code, _, err) = run(&home, |ctx| alloc(ctx, "code", "t1", None, None));
        assert!(code == "1" && err.starts_with("[중단] "), "{err}");
        assert!(home.state_bytes() == before);
    }
}

