//! `pm config status`·`whoami` 텍스트와 `status --json` (Python `cli/config_status.py`).
//!
//! 텍스트는 절을 쓰면서 낸다(슬롯 폴더 거절이면 앞 절 출력이 남는다). JSON 은 문서를 다 만든 뒤 UTF-8 한 줄만 낸다. `conf` 의 맨 앞
//! 키 `ctx_budget` 은 압축 한도 기록과 하네스 설정 파일을 읽기만 한 현황이다(R7-05, 조회·쓰기·git 0). `board` 는 `--with-board` 때만 찬다(R3-06 설계 8.2절, D1). `harnesses` 는 설치 기록의
//! 하네스이고 기록이 없으면 null 이다. `adapters` 와 `conf.missing_for_latest` 는 `--with-adapters` 때만 찬다(R6-03 설계 8.4절). areas.md 는 공용 해석(`stores::areas_rows`)으로 읽고 읽기 실패는 엔진 오류다(D9·D10). 홈이 자기 git
//! 저장소의 최상위가 아니면 JSON 이 거절한다(D4). 머리 줄 다음 줄과 JSON `sync` 는 맞춘 판 기록과 이 PC 의 pm 의 관계다(T-1181 S6절):
//! 같음·옛 판·새 판을 보고하고, 기록이 없거나 깨졌으면 `[중단]` 과 1 이다.

use crate::config_cmd::unhandled;
use crate::config_repo::REPO_LIST_COLUMNS;
use pm_core::areas_rules::row_get;
use pm_core::conf_schema::{missing_required, nonstandard};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::verify_rules::render;
use pm_core::worktree_records::{lease_is_open, short_sha, Lease, Task, LEASE_ROLE_WORK, LEASE_STATE_LEASED};
use pm_core::engine_pin::{EngineIdentity, EnginePin};
use pm_core::ENGINE_REV;
use pm_infra::engine_pin_store::{record_check, record_refusal, RecordCheck};
use pm_infra::areas_store::require_home_git_top;
use pm_infra::branch_store::{preserved_branches, PreservedBranch};
use pm_infra::clock::iso_utc_auto;
use pm_infra::conf_store::load;
use pm_infra::harness_ctx::ctx_budget_status;
use pm_infra::ctx::Ctx;
use pm_infra::git::{called_process_error, GitOutput, CLONE_GIT_TIMEOUT};
use pm_infra::lease_store::{session_name, user_name};
use pm_infra::paths::{display, resolve_lenient, slot_path};
use pm_infra::pool_store::{list_leases, list_tasks, read_records, slots_for_task};
use pm_infra::stores::areas_rows;
use pm_infra::task_store::read_task_todos;
use pm_infra::verification::effective_for;
use pm_infra::worktree_git::{current_branch_at, SlotGit};
use pm_infra::worktree_pool::{reconcile_worktrees, slot_worktree, SlotOpError, SlotRefusal};
use pm_infra::worktree_status::{slot_git_status, RepoReads};
use pm_infra::adapter_config::{adapter_config_reports, instance_owned_targets, AdapterReadError};
use pm_infra::install_receipt::{installed_harnesses, load_install_receipt, InstallReceipt};
use pm_core::adapter_specs::ADAPTER_CONFIG_NO_CHANNEL;
use pm_pycompat::pyfmt::{py_int, py_strip};
use pm_pycompat::pyjson::{dumps, py_str_value, JValue, JsonLayout};
use std::collections::BTreeMap;
use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;

/// `STATUS_JSON_SCHEMA` — 현황 JSON 의 판 번호(관리자가 읽는다).
pub(crate) const STATUS_JSON_SCHEMA: i64 = 2;
/// 브랜치를 읽지 못한 슬롯의 표기.
const BRANCH_UNKNOWN: &str = "(detached/조회불가)";
/// readonly 슬롯의 브랜치 칸.
const READONLY_BRANCH: &str = "(detached)";
/// 추적 원격 브랜치 네 칸(`_UPSTREAM_FORMAT`).
const UPSTREAM_FORMAT: &str = "%(upstream)%09%(upstream:short)%09%(upstream:remotename)%09%(upstream:remoteref)";
const UPSTREAM_FIELDS: usize = 4;
/// 원격이 아닌 로컬 브랜치에 연결된 추적의 원격 이름.
const LOCAL_TRACKING_REMOTE: &str = ".";
/// 원격 대조 실패 글에 싣는 git 출력의 글자 수.
const REMOTE_EXCERPT_CHARS: usize = 300;
/// 분리 HEAD·커밋 없음 등 "값 없음" 종료 코드(`symbolic-ref -q`, `rev-parse -q --verify`).
const GIT_QUIET_ABSENT_RC: i32 = 1;
const SYMREF_BRANCH_PREFIX: &str = "refs/heads/";
const POSTURE_AUTHORITATIVE: &str = "실 격리는 `board list --mine`(strict-exclude loud-warn)이 authoritative";
const POSTURE_FIX: &str = "`pm board init --owner <you>`";

/// `status --json` 을 만들다 멈춘 까닭.
pub(crate) enum StatusJsonError {
    /// `[중단] {글}` — 슬롯 폴더 거절, 검증 표기 오류.
    Refused(String),
    /// `[중단] 원격 대조 실패 — {글}`.
    Remote(String),
    Pm(PmError),
}

impl From<PmError> for StatusJsonError {
    fn from(error: PmError) -> Self {
        StatusJsonError::Pm(error)
    }
}

impl From<EngineError> for StatusJsonError {
    fn from(error: EngineError) -> Self {
        StatusJsonError::Pm(error.into())
    }
}

/// 슬롯 git 조회의 실패 — 슬롯 폴더 거절은 `Refused`, 그 밖은 엔진 오류(Python 이 잡지 않는 것).
impl From<SlotOpError> for StatusJsonError {
    fn from(error: SlotOpError) -> Self {
        match error {
            SlotOpError::Refused(SlotRefusal::Folders(refused)) => StatusJsonError::Refused(refused.to_string()),
            other => StatusJsonError::Pm(unhandled(other)),
        }
    }
}

fn s(text: &str) -> JValue {
    JValue::Str(text.to_string())
}

fn opt(text: Option<&str>) -> JValue {
    text.map_or(JValue::Null, s)
}

fn obj(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

fn int(number: u64) -> JValue {
    JValue::Int(i128::from(number))
}

/// `_distinct_area_owners(home)` — 등록부의 빈 글이 아닌 `area_owner` 서로 다른 값 수.
fn distinct_area_owners(ctx: &Ctx) -> Result<usize, PmError> {
    let rows = areas_rows(&ctx.home)?;
    let mut owners: Vec<&str> = rows.iter().filter_map(|row| row_get(row, "area_owner")).filter(|owner| !owner.is_empty()).collect();
    owners.sort_unstable();
    owners.dedup();
    Ok(owners.len())
}

/// `_slot_git_summary(status, readonly=)` — `<branch>@<head 앞 8> (부모: <parent>@<fork 앞 8> · 앞 N · 뒤 M)`.
pub(crate) fn slot_git_summary(status: &JValue, readonly: bool) -> String {
    let branch = if readonly { READONLY_BRANCH.to_string() } else { status.get("branch").and_then(JValue::as_str).unwrap_or(BRANCH_UNKNOWN).to_string() };
    let branch = if branch.is_empty() { BRANCH_UNKNOWN.to_string() } else { branch };
    let head = short_sha(status.get("head").and_then(JValue::as_str));
    let Some(parent) = status.get("parent").filter(|parent| **parent != JValue::Null) else {
        return format!("{branch}@{head} (부모 기록 없음)");
    };
    let named = format!("부모: {}@{}", py_str_value(parent.get("name")), short_sha(parent.get("fork").and_then(JValue::as_str)));
    if parent.get("ref").is_none_or(|reference| *reference == JValue::Null) {
        return format!("{branch}@{head} ({named} · 부모 브랜치 없음)");
    }
    format!("{branch}@{head} ({named} · 앞 {} · 뒤 {})", py_str_value(parent.get("ahead")), py_str_value(parent.get("behind")))
}

/// 범위 깃발을 `--json` 없이 준 글(Python `_status_json_usage_error`). 깃발 차례는 `--with-board` · `--with-adapters` · `--with-remote` 다.
fn usage_error(with_remote: bool, with_board: bool, with_adapters: bool) -> Option<String> {
    let given: Vec<&str> = [("--with-board", with_board), ("--with-adapters", with_adapters), ("--with-remote", with_remote)]
        .into_iter()
        .filter(|(_, on)| *on)
        .map(|(flag, _)| flag)
        .collect();
    if given.is_empty() {
        return None;
    }
    Some(format!(
        "[중단] {} 은 `--json` 과 함께만 쓴다 — 텍스트 출력에는 그 절이 없다. `pm config status --json {}` 로 다시 실행하라.",
        given.join(" · "),
        given.join(" ")
    ))
}

/// 맞춘 판 기록과 이 PC 의 pm 의 관계(기록이 읽히는 경우만).
pub(crate) struct SyncReport {
    state: SyncState,
    recorded: EnginePin,
    running: EngineIdentity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SyncState {
    Same,
    Behind,
    Ahead,
}

impl SyncState {
    fn name(self) -> &'static str {
        match self {
            SyncState::Same => "same",
            SyncState::Behind => "behind",
            SyncState::Ahead => "ahead",
        }
    }
}

/// 기록 읽기 — 없음·깨짐은 거절(`[중단]` 글).
pub(crate) fn sync_report(ctx: &Ctx) -> Result<SyncReport, PmError> {
    let running = crate::engine_identity();
    let check = record_check(&ctx.home.root, &running)?;
    let (state, recorded) = match check {
        RecordCheck::Same(pin) => (SyncState::Same, pin),
        RecordCheck::Behind(pin) => (SyncState::Behind, pin),
        RecordCheck::Ahead(pin) => (SyncState::Ahead, pin),
        other => return Err(PmError::Reject(record_refusal(&ctx.home.root, &other, &running).expect("없음·깨짐은 거절 글이 있다"))),
    };
    Ok(SyncReport { state, recorded, running })
}

/// 머리 줄 다음 줄.
fn sync_line(report: &SyncReport) -> String {
    let recorded = report.recorded.identity().short();
    let running = report.running.short();
    match report.state {
        SyncState::Same => format!("## 맞춘 판: {recorded} (이 PC 의 pm 과 같다)"),
        SyncState::Behind => format!("## 맞춘 판: {recorded} (이 PC 의 pm {running} 보다 옛 판이다. 다음 명령이 맞춘다)"),
        SyncState::Ahead => format!("## 맞춘 판: {recorded} (이 PC 의 pm {running} 보다 새 판이다. pm update 로 올린다)"),
    }
}

/// JSON `sync`.
fn sync_json(report: &SyncReport) -> JValue {
    let identity = |version: &str, commit: &str| obj(vec![("version", s(version)), ("commit", s(commit))]);
    obj(vec![
        ("state", s(report.state.name())),
        ("recorded", identity(&report.recorded.version, &report.recorded.commit)),
        ("running", identity(&report.running.version, &report.running.commit)),
    ])
}

/// `status | whoami` — task 상황과 slot 풀(슬롯당 git 요약), 또는 `--json` 의 기계 현황.
pub(crate) fn status(ctx: &Ctx, command_name: &str, json: bool, with_remote: bool, with_board: bool, with_adapters: bool) -> Result<Exit, PmError> {
    if !json {
        if let Some(text) = usage_error(with_remote, with_board, with_adapters) {
            ctx.out.err_line(&text);
            return Ok(Exit::UsageError);
        }
    }
    if json {
        return emit_status_json(ctx, with_remote, with_board, with_adapters);
    }
    status_text(ctx, command_name)
}

/// 슬롯 작업 폴더의 지금 브랜치(폴더가 없거나 분리 HEAD 면 `(detached/조회불가)`). `.git` 없는 폴더는 엔진 오류.
fn live_branch(ctx: &Ctx, slot: &str) -> Result<String, PmError> {
    let Some(path) = slot_worktree(ctx, slot).map_err(unhandled)? else { return Ok(BRANCH_UNKNOWN.to_string()) };
    let git = SlotGit::new(ctx.git, ctx.env, &path)?;
    Ok(current_branch_at(&git)?.filter(|branch| !branch.is_empty()).unwrap_or_else(|| BRANCH_UNKNOWN.to_string()))
}

fn posture(ctx: &Ctx, resolved_user: Option<&str>) -> Result<String, PmError> {
    let multi_user = distinct_area_owners(ctx)? > 1;
    Ok(if !multi_user {
        format!(
            "## 세션격리(registry/area_owner 기준): single-user (단일/미등록 registry) — 단, 티켓 귀속(created_by/claimed_by)이 다중이면 세션 뷰가 strict-exclude 될 수 있다. {POSTURE_AUTHORITATIVE}."
        )
    } else if resolved_user.is_some() {
        format!("## 세션격리(registry/area_owner 기준): strict (다중사용자·정체성 해소 — 세션 뷰 = 내 소유 open + claim). {POSTURE_AUTHORITATIVE}.")
    } else {
        format!(
            "## 세션격리(registry/area_owner 기준): ⚠ degrade-risk (다중사용자·정체성 미해소 — 소유 미해소 open 이 `board list --mine` 에서 strict-exclude). 해결 방법: {POSTURE_FIX}"
        )
    })
}

fn task_names(tasks: &[Task]) -> Vec<&str> {
    tasks.iter().map(|task| task.name.as_str()).collect()
}

fn owned_task<'a>(lease: &'a Lease, names: &[&str]) -> Option<&'a str> {
    (!lease.session.is_empty() && names.contains(&lease.session.as_str())).then_some(lease.session.as_str())
}

/// 텍스트 현황. 슬롯 폴더 거절은 `[중단] {글}` 과 1(앞 절 출력은 남는다).
fn status_text(ctx: &Ctx, command_name: &str) -> Result<Exit, PmError> {
    let sync = sync_report(ctx)?;
    let leases = list_leases(&ctx.home)?;
    let session = session_name(&ctx.home, ctx.env, None)?;
    ctx.out.line(&format!("# pm config {command_name} — 세션: {}", session.as_deref().unwrap_or("(비바인딩)")));
    ctx.out.line(&sync_line(&sync));
    let resolved_user = user_name(&ctx.home, ctx.git, None)?;
    ctx.out.line(&format!(
        "## 정체성(user): {}",
        resolved_user.as_deref().unwrap_or("(미해소 — local.conf identity.user= / git config user.email 미설정)")
    ));
    ctx.out.line(&posture(ctx, resolved_user.as_deref())?);

    let mine: Vec<&Lease> =
        leases.iter().filter(|lease| lease.state == LEASE_STATE_LEASED && session.as_deref() == Some(lease.session.as_str())).collect();
    if mine.is_empty() {
        ctx.out.line("## 이 세션의 대여: (없음)");
    } else {
        ctx.out.line("## 이 세션의 대여:");
        for lease in mine {
            ctx.out.line(&format!("  - {} (repo={} · branch={})", lease.slot, lease.repo, live_branch(ctx, &lease.slot)?));
        }
    }

    let tasks = list_tasks(&ctx.home)?;
    let names = task_names(&tasks);
    ctx.out.line("## task 상황 (사람이 명명한 작업스트림):");
    if tasks.is_empty() {
        ctx.out.line("  (task 없음 — 명명한 task 미등록·세션은 아래 풀 목록에만 나타남)");
    }
    for task in &tasks {
        let slots: Vec<String> = slots_for_task(&ctx.home, &task.name)?.into_iter().map(|lease| lease.slot).collect();
        let workspaces = if slots.is_empty() { "(보유 작업공간 없음)".to_string() } else { slots.join(", ") };
        let prefix = task.prefix.as_deref().filter(|prefix| !prefix.is_empty()).unwrap_or("없음(기본)");
        ctx.out.line(&format!("  - {} · prefix={prefix} · 작업공간: {workspaces}", task.name));
    }

    ctx.out.line("## slot 풀 (풀 전체 슬롯 대여 기록 · 슬롯별 state·보유 task·role + git 요약):");
    if leases.is_empty() {
        ctx.out.line("  (대여 없음 — 아직 worktree 슬롯이 생성되지 않음)");
    }
    let mut repo_reads = RepoReads::default();
    for lease in &leases {
        let role = if lease.role.is_empty() { LEASE_ROLE_WORK } else { lease.role.as_str() };
        let role_text = if role == LEASE_ROLE_WORK { String::new() } else { format!(" · role={role}") };
        ctx.out.line(&format!(
            "  - {} · repo={} · branch={} · state={} · session={} · {}{role_text}",
            lease.slot,
            lease.repo,
            live_branch(ctx, &lease.slot)?,
            lease.state,
            if lease.session.is_empty() { "-" } else { lease.session.as_str() },
            if lease_is_open(lease) { "열림" } else { "닫힘" }
        ));
        let owner = owned_task(lease, &names).unwrap_or("-");
        let git = match slot_git_status(ctx, &lease.slot, &mut repo_reads) {
            Ok(git) => git,
            Err(SlotOpError::Refused(SlotRefusal::Folders(refused))) => {
                ctx.out.err_line(&format!("[중단] {refused}"));
                return Ok(Exit::Rejected);
            }
            Err(error) => return Err(unhandled(error)),
        };
        let mut line = slot_git_summary(&git, role == pm_core::worktree_records::LEASE_ROLE_READONLY);
        if let Some(JValue::Arr(folders)) = git.get("folders") {
            let names: Vec<String> = folders.iter().map(|folder| py_str_value(Some(folder))).collect();
            line.push_str(&format!(" · 폴더 {}", names.join(", ")));
        }
        ctx.out.line(&format!("      ↳ 보유 task={owner} · git: {line}"));
    }

    let preserved = preserved_branches(ctx)?;
    if !preserved.is_empty() {
        ctx.out.line("## 슬롯 없는 보존 브랜치 (슬롯 제거 때 삭제 판정이 남긴 브랜치 · 정리는 사용자):");
    }
    for row in &preserved {
        let parent = row.parent.as_deref().map_or_else(|| "부모 기록 없음".to_string(), |parent| format!("부모 {parent}"));
        let unmerged = row.unmerged.map_or_else(|| "합쳐짐 판정 불가".to_string(), |count| format!("합쳐지지 않은 커밋 {count}개"));
        ctx.out.line(&format!(
            "  - {} · {} · 쓰던 슬롯 {} · 보존 {} · 사유 {} · {parent} · {unmerged}",
            row.repo, row.name, row.slot, row.preserved_at, row.reason
        ));
    }

    let recon = reconcile_worktrees(ctx).map_err(unhandled)?;
    if !(recon.orphans.is_empty() && recon.stale.is_empty() && recon.incomplete.is_empty()) {
        ctx.out.line("## ⚠ worktree × 슬롯 대여 기록 drift (조회 전용 — 자동삭제 안 함·정리는 사용자):");
        for tree in &recon.orphans {
            ctx.out.line(&format!(
                "  - [orphan] {} · git worktree 존재·기록 미등록 (중단된 create/수동 add 잔존) — 다음 create 번호 충돌·status blind 원인",
                tree.slot.as_deref().unwrap_or("None")
            ));
        }
        for lease in &recon.stale {
            ctx.out.line(&format!("  - [stale] {} · 기록 등록(state={})·git worktree 없음 (dir 삭제/prune) — 기록에 남음", lease.slot, lease.state));
        }
        for lease in &recon.incomplete {
            ctx.out.line(&format!(
                "  - [incomplete] {} · 중단된 생성(state=creating·provisional) — worktree add 후 확정 전 중단(SIGKILL 등) 가능성",
                lease.slot
            ));
        }
        for line in [
            "  복구:",
            "    - orphan worktree(git 측·disk 에 존재·작업 있을 수 있음) → 확인 후 사용자의 승인을 받아 `pm config worktree remove work/<저장소>_<N> --user-ack work/<저장소>_<N>`.",
            "    - stale/incomplete 중 worktree dir 이 사라진 dangling 기록 항목 → `pm config worktree prune-stale`(안전·이미 없는 worktree 의 기록만 정리).",
            "    - incomplete 인데 worktree 가 남아있으면 위의 `pm config worktree remove`.",
        ] {
            ctx.out.line(line);
        }
    }
    Ok(Exit::Success)
}

// ── 기계 현황 (`status --json`) ───────────────────────────────────────────

/// `status --json` — 문서를 다 만든 뒤 한 줄. 실패면 표준 출력에 아무것도 쓰지 않는다.
fn emit_status_json(ctx: &Ctx, with_remote: bool, with_board: bool, with_adapters: bool) -> Result<Exit, PmError> {
    match status_json_document(ctx, with_remote, with_board, with_adapters) {
        Ok(document) => {
            ctx.out.machine_line(&dumps(&document, JsonLayout::OneLine));
            Ok(Exit::Success)
        }
        Err(StatusJsonError::Refused(text)) => {
            ctx.out.err_line(&format!("[중단] {text}"));
            Ok(Exit::Rejected)
        }
        Err(StatusJsonError::Remote(text)) => {
            ctx.out.err_line(&format!("[중단] 원격 대조 실패 — {text}"));
            Ok(Exit::Rejected)
        }
        Err(StatusJsonError::Pm(error)) => Err(error),
    }
}

/// `_status_json_document` — 현황 JSON 한 벌(키 순서는 Python 과 같다). `board` 는 `with_board` 일 때만
/// `status_snapshot`(R4-10)이고 그 밖은 null 이다(티켓 파일을 읽지 않는다). 설치 기록은 한 번 읽는다(미등록·유령 경고 한 번).
pub(crate) fn status_json_document(ctx: &Ctx, with_remote: bool, with_board: bool, with_adapters: bool) -> Result<JValue, StatusJsonError> {
    let sync = sync_report(ctx)?;
    let leases = list_leases(&ctx.home)?;
    let tasks = list_tasks(&ctx.home)?;
    let remote = if with_remote { Some(remote_rows(ctx, &leases)?) } else { None };
    let pm_home = display(&resolve_lenient(&ctx.home.root)?);
    let generated_at = iso_utc_auto(ctx.clock.now());
    let slots = slots_json(ctx, &leases, &task_names(&tasks), remote.as_ref())?;
    let preserved = preserved_branches(ctx).map_err(PmError::from)?;
    let tasks_json = tasks_json(ctx, &tasks)?;
    let git = home_git_json(ctx)?;
    let repos = repos_json(ctx)?;
    let receipt = load_install_receipt(&ctx.home.root, ctx.out).map_err(EngineError::from)?;
    let harnesses = match &receipt {
        Some(receipt) => Some(installed_harnesses(&ctx.home.root, receipt, ctx.out).map_err(EngineError::from)?),
        None => None,
    };
    let conf = conf_json(ctx, with_adapters)?;
    let board = if with_board { pm_infra::board_dashboard::status_snapshot(ctx)? } else { JValue::Null };
    let adapters = if with_adapters { adapters_json(ctx, receipt.as_ref(), harnesses.as_deref())? } else { JValue::Null };
    Ok(obj(vec![
        ("schema", JValue::Int(i128::from(STATUS_JSON_SCHEMA))),
        ("engine_rev", s(ENGINE_REV)),
        ("sync", sync_json(&sync)),
        ("pm_home", s(&pm_home)),
        ("generated_at", s(&generated_at)),
        ("slots", slots),
        ("preserved_branches", JValue::Arr(preserved.iter().map(preserved_json).collect())),
        ("tasks", tasks_json),
        ("git", git),
        ("repos", repos),
        ("harnesses", harnesses.map_or(JValue::Null, |names| JValue::Arr(names.into_iter().map(s).collect()))),
        ("conf", conf),
        ("board", board),
        ("adapters", adapters),
    ]))
}

/// 기록이 없는 홈의 거절 글(`[중단]` 뒤, `sync-adapter-config` 와 같다).
pub(crate) fn receipt_missing_text(ctx: &Ctx) -> String {
    pm_core::update_rules::receipt_missing_text(&display(&ctx.home.root))
}

fn usize_json(value: Option<usize>) -> JValue {
    value.map_or(JValue::Null, |number| JValue::Int(number as i128))
}

/// `_status_json_adapters` — 채널 설정 보고 행과 진입 문서 행(검사 없음), 경로 차례. 기록이 없으면 거절, 설정을 풀지 못하면 거절(D8),
/// 읽지 못하면 엔진 오류다.
fn adapters_json(ctx: &Ctx, receipt: Option<&InstallReceipt>, harnesses: Option<&[&'static str]>) -> Result<JValue, StatusJsonError> {
    let (Some(receipt), Some(harnesses)) = (receipt, harnesses) else { return Err(StatusJsonError::Refused(receipt_missing_text(ctx))) };
    let reports = adapter_config_reports(&ctx.home.root, receipt, harnesses).map_err(|error| match error {
        AdapterReadError::Document(error) => StatusJsonError::Refused(error.to_string()),
        unreadable => StatusJsonError::Pm(EngineError::from(unreadable).into()),
    })?;
    let mut files: Vec<(String, JValue)> = reports
        .into_iter()
        .map(|report| {
            let features = report
                .features
                .iter()
                .map(|feature| {
                    obj(vec![
                        ("name", s(&feature.name)),
                        ("project", feature.project.clone().unwrap_or(JValue::Null)),
                        ("latest", feature.latest.clone().unwrap_or(JValue::Null)),
                        ("verdict", s(feature.verdict)),
                    ])
                })
                .collect();
            let row = obj(vec![
                ("path", s(&report.relpath)),
                ("harness", s(&report.harness)),
                ("mode", s(&report.mode)),
                ("status", opt(report.status.map(|status| status.as_str()))),
                ("template_rev", opt(report.template_rev.as_deref())),
                ("diff_lines", obj(vec![("added", usize_json(report.added)), ("removed", usize_json(report.removed))])),
                ("diff_vs_baseline", opt(report.diff_vs_baseline.as_deref())),
                ("diff_vs_latest", s(&report.diff_vs_latest)),
                ("features", JValue::Arr(features)),
                ("distance", usize_json(Some(report.distance))),
            ]);
            (report.relpath, row)
        })
        .collect();
    files.extend(
        instance_owned_targets(harnesses)
            .into_iter()
            .filter(|target| target.mode == ADAPTER_CONFIG_NO_CHANNEL)
            .map(|target| (target.relpath.to_string(), obj(vec![("path", s(target.relpath)), ("ownership", s("instance")), ("status", s("unchecked"))]))),
    );
    files.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(obj(vec![("source", s(&format!("pm {ENGINE_REV}"))), ("files", JValue::Arr(files.into_iter().map(|(_, row)| row).collect()))]))
}

fn preserved_json(row: &PreservedBranch) -> JValue {
    obj(vec![
        ("repo", s(&row.repo)),
        ("name", s(&row.name)),
        ("slot", s(&row.slot)),
        ("preserved_at", s(&row.preserved_at)),
        ("reason", s(&row.reason)),
        ("parent", opt(row.parent.as_deref())),
        ("unmerged", row.unmerged.map_or(JValue::Null, int)),
    ])
}

/// `_status_json_slots` — 대여 행과 슬롯당 git 요약, 원격 칸(요청했을 때), 검증 값.
fn slots_json(ctx: &Ctx, leases: &[Lease], names: &[&str], remote: Option<&Vec<(String, JValue)>>) -> Result<JValue, StatusJsonError> {
    let mut repo_verify: BTreeMap<String, Option<String>> = BTreeMap::new();
    for row in areas_rows(&ctx.home)? {
        let repo = row_get(&row, "repo").unwrap_or_default().to_string();
        let verify = row_get(&row, "verify").filter(|value| !value.is_empty()).map(str::to_string);
        repo_verify.entry(repo).or_insert(verify);
    }
    let mut repo_reads = RepoReads::default();
    let mut rows = Vec::new();
    for lease in leases {
        let git = slot_git_status(ctx, &lease.slot, &mut repo_reads)?;
        let field = |key: &str| git.get(key).cloned().unwrap_or(JValue::Null);
        let resolved = effective_for(lease, repo_verify.get(&lease.repo).cloned().flatten().as_deref())
            .map_err(|error| StatusJsonError::Refused(error.to_string()))?;
        let remote_value = match remote {
            None => JValue::Null,
            Some(rows) => rows.iter().rev().find(|(slot, _)| *slot == lease.slot).map(|(_, value)| value.clone()).unwrap_or(JValue::Null),
        };
        rows.push(obj(vec![
            ("slot", s(&lease.slot)),
            ("repo", s(&lease.repo)),
            ("state", s(&lease.state)),
            ("session", opt(Some(lease.session.as_str()).filter(|session| !session.is_empty()))),
            ("alive", JValue::Bool(lease_is_open(lease))),
            ("role", s(if lease.role.is_empty() { LEASE_ROLE_WORK } else { &lease.role })),
            ("task", opt(owned_task(lease, names))),
            ("branch", field("branch")),
            ("head", field("head")),
            ("parent", field("parent")),
            ("children", field("children")),
            ("stashes", field("stashes")),
            ("dirty", JValue::Bool(git.get("dirty") == Some(&JValue::Bool(true)))),
            ("folders", field("folders")),
            ("remote", remote_value),
            ("verify", opt(lease.verify.as_deref())),
            (
                "verify_effective",
                obj(vec![
                    ("value", resolved.value.as_ref().map_or(JValue::Null, |value| s(&render(value)))),
                    ("source", opt(resolved.source.map(|layer| layer.name()))),
                ]),
            ),
        ]));
    }
    Ok(JValue::Arr(rows))
}

/// `_status_json_tasks` — 정체성, 보유 슬롯, 열린 할 일.
fn tasks_json(ctx: &Ctx, tasks: &[Task]) -> Result<JValue, StatusJsonError> {
    let records = read_records(&ctx.home).map_err(EngineError::from)?;
    let mut rows = Vec::new();
    for task in tasks {
        let slots: Vec<JValue> = slots_for_task(&ctx.home, &task.name)?.into_iter().map(|lease| JValue::Str(lease.slot)).collect();
        rows.push(obj(vec![
            ("name", s(&task.name)),
            ("prefix", opt(task.prefix.as_deref().filter(|prefix| !prefix.is_empty()))),
            ("alive", JValue::Bool(records.task_open(&task.name))),
            ("started", opt(Some(task.started.as_str()).filter(|started| !started.is_empty()))),
            ("slots", JValue::Arr(slots)),
            ("todos", JValue::Arr(read_task_todos(&ctx.home, &task.name)?)),
        ]));
    }
    Ok(JValue::Arr(rows))
}

/// 홈 git 한 번 — 정한 "값 없음" 종료 코드면 None, 0 이면 출력, 그 밖은 엔진 오류.
fn home_git(ctx: &Ctx, args: &[&str], absent_rc: Option<i32>) -> Result<Option<GitOutput>, StatusJsonError> {
    let output = ctx.git.run(&ctx.home.root, args, &[], Some(pm_infra::git::BOARD_GIT_TIMEOUT)).map_err(EngineError::from)?;
    match output.code {
        0 => Ok(Some(output)),
        code if Some(code) == absent_rc => Ok(None),
        _ => Err(called_process_error(&ctx.home.root, args, &output).into()),
    }
}

/// `_status_json_git` — 홈 checkout 의 branch·head·dirty. 홈이 자기 git 저장소의 최상위가 아니면 거절(D4).
fn home_git_json(ctx: &Ctx) -> Result<JValue, StatusJsonError> {
    require_home_git_top(ctx.git, &ctx.home).map_err(PmError::from)?;
    let branch = home_git(ctx, &["symbolic-ref", "-q", "HEAD"], Some(GIT_QUIET_ABSENT_RC))?
        .and_then(|output| py_strip(&output.stdout).strip_prefix(SYMREF_BRANCH_PREFIX).filter(|name| !name.is_empty()).map(str::to_string));
    let head = home_git(ctx, &["rev-parse", "-q", "--verify", "HEAD"], Some(GIT_QUIET_ABSENT_RC))?
        .map(|output| py_strip(&output.stdout).to_string());
    let dirty = home_git(ctx, &["status", "--porcelain"], None)?.is_some_and(|output| !py_strip(&output.stdout).is_empty());
    Ok(obj(vec![("branch", opt(branch.as_deref())), ("head", opt(head.as_deref())), ("dirty", JValue::Bool(dirty))]))
}

/// `_status_json_repos` — 등록부 행(`repo list` 칼럼, 빈 칸은 null).
fn repos_json(ctx: &Ctx) -> Result<JValue, StatusJsonError> {
    let rows = areas_rows(&ctx.home)?;
    Ok(JValue::Arr(
        rows.iter()
            .filter(|row| row_get(row, "repo").is_some_and(|repo| !repo.is_empty()))
            .map(|row| {
                JValue::Obj(
                    REPO_LIST_COLUMNS
                        .iter()
                        .map(|column| (column.to_string(), opt(row_get(row, column).filter(|value| !value.is_empty()))))
                        .collect(),
                )
            })
            .collect(),
    ))
}

/// `_status_json_conf` — 압축 한도 현황(`harness_ctx::ctx_budget_status`), 필수 누락·모르는 키(v1.10 구표기 키 포함)·표준과 다른 값, 최신 기준 누락
/// (`--with-adapters` 때 이 실행 파일 키 표의 필수 키 가운데 없는 것, 그 밖은 null, D15).
fn conf_json(ctx: &Ctx, with_adapters: bool) -> Result<JValue, StatusJsonError> {
    let result = load(&ctx.home.local_conf).map_err(EngineError::from)?;
    Ok(obj(vec![
        ("ctx_budget", ctx_budget_status(&ctx.home.root, &result.values, ctx.env, ctx.cwd)?),
        ("missing_required", JValue::Arr(missing_required(&result.values).into_iter().map(s).collect())),
        ("unknown", JValue::Arr(result.unknown().iter().map(|key| s(key)).collect())),
        (
            "nonstandard",
            JValue::Arr(
                nonstandard(&result.values)
                    .iter()
                    .map(|(key, value, default)| obj(vec![("key", s(key)), ("value", s(value)), ("default", s(default))]))
                    .collect(),
            ),
        ),
        (
            "missing_for_latest",
            if with_adapters { JValue::Arr(missing_required(&result.values).into_iter().map(s).collect()) } else { JValue::Null },
        ),
    ]))
}

// ── 원격 대조 (`--with-remote`) ───────────────────────────────────────────

/// 슬롯 폴더의 git 한 번 — (종료 코드, 표준 출력 뒤 표준 오류).
fn slot_git_run(ctx: &Ctx, path: &Path, args: &[&str]) -> Result<(i32, String), StatusJsonError> {
    let output = ctx.git.run(path, args, &[], Some(CLONE_GIT_TIMEOUT)).map_err(EngineError::from)?;
    Ok((output.code, output.stdout + &output.stderr))
}

/// 실패 글에 싣는 git 출력(앞뒤 공백을 뗀 앞 300 글자).
fn excerpt(text: &str) -> String {
    py_strip(text).chars().take(REMOTE_EXCERPT_CHARS).collect()
}

/// `_git_ok` — 0 이 아니면 무엇을 하다 실패했는지 말하며 멈춘다. 앞뒤 공백을 뗀 출력.
fn git_ok(ctx: &Ctx, path: &Path, args: &[&str], what: &str) -> Result<String, StatusJsonError> {
    let (code, text) = slot_git_run(ctx, path, args)?;
    if code != 0 {
        return Err(StatusJsonError::Remote(format!("{what} 실패 (rc={code}): {}", excerpt(&text))));
    }
    Ok(py_strip(&text).to_string())
}

/// 추적 원격 브랜치(`for-each-ref` 네 칸).
struct Upstream {
    reference: String,
    name: String,
    remote: String,
    remote_ref: String,
}

/// 원격 대조할 (저장소, 원격) — 첫 슬롯 경로와 원격 ref → 받을 자리.
struct Wanted {
    repo: String,
    remote: String,
    path: std::path::PathBuf,
    targets: BTreeMap<String, String>,
    present: Vec<String>,
}

/// Python `int(part)` — 읽지 못하면 `ValueError` 엔진 오류.
fn count_value(text: &str) -> Result<u64, StatusJsonError> {
    py_int(text)
        .and_then(|number| u64::try_from(number).ok())
        .ok_or_else(|| EngineError::new("값 오류", format!("정수가 아니다: {}", pm_pycompat::pyfmt::py_repr_str(text))).into())
}

/// `_status_json_remote` — 슬롯마다 origin 주소와 추적 원격 브랜치(이름·끝 커밋·앞/뒤). (저장소, 원격)마다 `ls-remote` 한 번으로
/// 있는 추적 대상을 묻고 있는 것만 `fetch` 한 번으로 받는다. git 실패는 원격 대조 실패다(빈 값으로 접지 않는다).
fn remote_rows(ctx: &Ctx, leases: &[Lease]) -> Result<Vec<(String, JValue)>, StatusJsonError> {
    let mut slots: Vec<(&Lease, std::path::PathBuf, Option<Upstream>)> = Vec::new();
    let mut wanted: Vec<Wanted> = Vec::new();
    for lease in leases {
        // `.git` 없는 슬롯 폴더는 git 을 부르지 않고 엔진 오류다. 폴더가 없으면 Python 처럼 git 이 실패한다.
        let path = slot_worktree(ctx, &lease.slot).map_err(unhandled)?.unwrap_or_else(|| slot_path(&ctx.home, &lease.slot));
        let (code, reference) = slot_git_run(ctx, &path, &["symbolic-ref", "-q", "HEAD"])?;
        if code != 0 && code != GIT_QUIET_ABSENT_RC {
            return Err(StatusJsonError::Remote(format!("{}: 현재 브랜치 조회 실패 (rc={code}): {}", lease.slot, excerpt(&reference))));
        }
        let mut upstream = None;
        if code == 0 {
            let format = format!("--format={UPSTREAM_FORMAT}");
            let fields_text = git_ok(
                ctx,
                &path,
                &["for-each-ref", &format, py_strip(&reference)],
                &format!("{}: 추적 원격 브랜치 조회", lease.slot),
            )?;
            // 첫 칸이 비면(추적 원격 브랜치 없음, 커밋 없는 브랜치의 빈 출력) 앞뒤 공백 떼기가 빈 칸들을 지웠으므로 칸 수를 보지 않는다.
            let fields: Vec<&str> = fields_text.split('\t').collect();
            if !fields[0].is_empty() && fields.len() != UPSTREAM_FIELDS {
                return Err(EngineError::new("키 없음", format!("추적 원격 브랜치 칸이 {UPSTREAM_FIELDS}개가 아니다: {}", lease.slot)).into());
            }
            if !fields[0].is_empty() && fields[2] != LOCAL_TRACKING_REMOTE {
                let found = Upstream {
                    reference: fields[0].to_string(),
                    name: fields[1].to_string(),
                    remote: fields[2].to_string(),
                    remote_ref: fields[3].to_string(),
                };
                match wanted.iter_mut().find(|entry| entry.repo == lease.repo && entry.remote == found.remote) {
                    Some(entry) => {
                        entry.targets.insert(found.remote_ref.clone(), found.reference.clone());
                    }
                    None => wanted.push(Wanted {
                        repo: lease.repo.clone(),
                        remote: found.remote.clone(),
                        path: path.clone(),
                        targets: BTreeMap::from([(found.remote_ref.clone(), found.reference.clone())]),
                        present: Vec::new(),
                    }),
                }
                upstream = Some(found);
            }
        }
        slots.push((lease, path, upstream));
    }
    for entry in &mut wanted {
        let mut args: Vec<&str> = vec!["ls-remote", &entry.remote];
        args.extend(entry.targets.keys().map(String::as_str));
        let listed = git_ok(ctx, &entry.path, &args, &format!("{}: {} 원격 조회", entry.repo, entry.remote))?;
        let advertised: Vec<&str> = listed.lines().map(|line| line.split_once('\t').map_or("", |(_, name)| name)).collect();
        entry.present = entry.targets.keys().filter(|source| advertised.contains(&source.as_str())).cloned().collect();
        if !entry.present.is_empty() {
            let refspecs: Vec<String> = entry.present.iter().map(|source| format!("+{source}:{}", entry.targets[source])).collect();
            let mut args: Vec<&str> = vec!["fetch", &entry.remote];
            args.extend(refspecs.iter().map(String::as_str));
            git_ok(ctx, &entry.path, &args, &format!("{}: git fetch {}", entry.repo, entry.remote))?;
        }
    }
    let mut rows = Vec::new();
    for (lease, path, upstream) in slots {
        let tracked = match upstream {
            None => JValue::Null,
            Some(upstream) => {
                let present = wanted
                    .iter()
                    .find(|entry| entry.repo == lease.repo && entry.remote == upstream.remote)
                    .is_some_and(|entry| entry.present.contains(&upstream.remote_ref));
                let (mut head, mut ahead, mut behind) = (JValue::Null, JValue::Null, JValue::Null);
                if present {
                    let what = format!("{}: 추적 원격 브랜치 대비 커밋 수", lease.slot);
                    let range = format!("HEAD...{}", upstream.reference);
                    let counts = git_ok(ctx, &path, &["rev-list", "--left-right", "--count", &range], &what)?;
                    let parts: Vec<&str> = counts.split_whitespace().collect();
                    let [left, right] = parts[..] else {
                        return Err(EngineError::new("값 오류", format!("rev-list 개수가 둘이 아니다: {counts}")).into());
                    };
                    ahead = int(count_value(left)?);
                    behind = int(count_value(right)?);
                    let what = format!("{}: {} 해소", lease.slot, upstream.reference);
                    head = s(&git_ok(ctx, &path, &["rev-parse", &upstream.reference], &what)?);
                }
                obj(vec![("name", s(&upstream.name)), ("head", head), ("ahead", ahead), ("behind", behind)])
            }
        };
        let url = git_ok(ctx, &path, &["remote", "get-url", "origin"], &format!("{}: origin 주소", lease.slot))?;
        rows.push((lease.slot.clone(), obj(vec![("url", s(&url)), ("upstream", tracked)])));
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    //! Python `test_pm_config_facade.py`(현황), `test_pm_config_status_json.py`, `test_pm_config_console.py`(정체성·격리 판정),
    //! `test_session_alive_from_records.py`(현황 JSON), `test_home_slot_concept_removed.py`, `test_worktree_sparse_folders.py` 의 옮김.
    //! Python 은 엔진 함수를 대역으로 바꿔 넘긴 값을 보지만, 여기서는 임시 홈의 실제 기록·실제 git 으로 출력을 본다. 슬롯 git 요약 글의
    //! 갈래(부모 기록·앞뒤)는 요약 함수에 상태 값을 직접 넣는다. 시계는 2026-12-10T00:00:00Z 고정이다.
    use super::*;
    use crate::config_cli::WorktreeAddArgs;
    use crate::config_slots::{alloc, worktree_add};
    use crate::test_git::{RecordingGit, TestHome};
    use pm_infra::env::Env;
    use pm_infra::git::{GitRunner, RealGit};
    use pm_pycompat::pyjson::loads;

    const LEASES: &str = ".project_manager/.local/worktree-leases.json";
    const AREAS: &str = ".project_manager/board/areas.md";
    const AREAS_HEAD: &str = "| repo | prefix | git | verify | owner | base | protected | area_owner | ci | ask | release |\n|---|---|---|---|---|---|---|---|---|---|---|\n";

    /// 세션 이름을 더한 환경.
    fn with_session(home: &TestHome, session: &str) -> Env {
        Env::from_pairs(home.env.iter().map(|(k, v)| (k.to_os_string(), v.to_os_string())).chain([("PM_SESSION_NAME".into(), session.into())]))
    }

    /// (종료 코드 또는 엔진 오류 줄, 표준 출력, 표준 오류).
    fn run_env(home: &TestHome, env: &Env, git: &dyn GitRunner, command: &str, json: bool, remote: bool) -> (String, String, String) {
        run_flags(home, env, git, command, json, remote, false)
    }

    /// `run_env` 에 `--with-board`(R4-10)를 더한 것.
    fn run_flags(home: &TestHome, env: &Env, git: &dyn GitRunner, command: &str, json: bool, remote: bool, board: bool) -> (String, String, String) {
        let ctx = Ctx { home: home.home.clone(), cwd: &home.home.root, env, git, out: &home.out, clock: &crate::test_git::FixedClock };
        let code = match status(&ctx, command, json, remote, board, false) {
            Ok(exit) => exit.code().to_string(),
            Err(PmError::Engine(error)) => error.lines().join("\n"),
            Err(PmError::Reject(text)) => format!("거절: {text}"),
        };
        let (out, err) = home.take();
        (code, out, err)
    }

    fn run(home: &TestHome, command: &str, json: bool, remote: bool) -> (String, String, String) {
        let real = RealGit::new(&home.env).unwrap();
        run_env(home, &home.env, &real, command, json, remote)
    }

    fn document(home: &TestHome) -> JValue {
        let (code, out, err) = run(home, "status", true, false);
        assert_eq!((code.as_str(), err.as_str()), ("0", ""), "{out}");
        assert!(out.ends_with('\n') && !out[..out.len() - 1].contains('\n'));
        loads(out.trim_end()).unwrap()
    }

    /// AT-010: 맞춘 판 줄과 JSON `sync` — 같음·옛 판·새 판은 보고하고 0, 없음·깨짐은 거절. 키 차례는 `engine_rev` 다음 `sync`.
    #[test]
    fn sync_state_is_reported() {
        let home = TestHome::new();
        home.init_home_git();
        let running = crate::engine_identity();
        let major: u64 = running.version.trim_start_matches('v').split('.').next().unwrap().parse().unwrap();
        let write = |version: &str| {
            let pin = EnginePin { version: version.into(), commit: "b".repeat(40), release: String::new() };
            home.write(".project_manager/engine.pin", &pm_core::engine_pin::render_pin(&pin));
        };
        let recorded = |version: &str| EngineIdentity { version: version.into(), commit: "b".repeat(40) }.short();
        let ahead = format!("v{}.0.0", major + 1);
        for (version, state, line) in [
            ("v0.0.1", "behind", format!("## 맞춘 판: {} (이 PC 의 pm {} 보다 옛 판이다. 다음 명령이 맞춘다)", recorded("v0.0.1"), running.short())),
            (ahead.as_str(), "ahead", format!("## 맞춘 판: {} (이 PC 의 pm {} 보다 새 판이다. pm update 로 올린다)", recorded(&ahead), running.short())),
        ] {
            write(version);
            let (code, out, _) = run(&home, "status", false, false);
            assert_eq!(code, "0", "{out}");
            assert_eq!(out.lines().nth(1), Some(line.as_str()));
            let document = document(&home);
            let sync = document.get("sync").unwrap();
            assert_eq!(sync.get("state"), Some(&s(state)));
            assert_eq!(sync.get("recorded").unwrap().get("version"), Some(&s(version)));
            assert_eq!(sync.get("running").unwrap().get("commit"), Some(&s(&running.commit)));
        }
        let same = EnginePin { version: running.version.clone(), commit: running.commit.clone(), release: String::new() };
        home.write(".project_manager/engine.pin", &pm_core::engine_pin::render_pin(&same));
        let (_, out, _) = run(&home, "status", false, false);
        assert_eq!(out.lines().nth(1), Some(format!("## 맞춘 판: {} (이 PC 의 pm 과 같다)", running.short()).as_str()));
        assert_eq!(document(&home).get("sync").unwrap().get("state"), Some(&s("same")));
        home.write(".project_manager/engine.pin", "version=v2.0.0\n");
        let (code, _, _) = run(&home, "status", true, false);
        assert!(code.starts_with("거절: [중단] 맞춘 판 기록의 꼴이 틀렸다: "), "{code}");
        std::fs::remove_file(home.home.root.join(".project_manager").join("engine.pin")).unwrap();
        let (code, out, _) = run(&home, "status", false, false);
        assert!(code.starts_with("거절: [중단] 맞춘 판 기록이 없다: "), "{code}");
        assert_eq!(out, "", "거절은 첫 줄보다 먼저다");
    }

    fn add_slot(home: &TestHome, readonly: bool) {
        let args = WorktreeAddArgs { repo: "code".into(), readonly, task: None, user_ack: Some("code".into()), folders: None, branch: None };
        let real = RealGit::new(&home.env).unwrap();
        assert_eq!(worktree_add(&home.ctx(&real), &args).unwrap(), Exit::Success);
        home.take();
    }

    fn lease_to(home: &TestHome, task: &str) {
        let real = RealGit::new(&home.env).unwrap();
        assert_eq!(alloc(&home.ctx(&real), "code", task, None, None).unwrap(), Exit::Success);
        home.take();
    }

    /// 홈 git(최상위) + 저장소 `code` + 슬롯 `count` 개.
    fn slot_home(count: usize) -> TestHome {
        let home = TestHome::new();
        home.init_home_git();
        home.registered("code");
        for _ in 0..count {
            add_slot(&home, false);
        }
        home
    }

    fn section<'a>(out: &'a str, from: &str, to: &str) -> &'a str {
        let start = out.find(from).unwrap_or_else(|| panic!("{from}: {out}"));
        let rest = &out[start..];
        rest.find(to).map_or(rest, |end| &rest[..end])
    }

    /// `test_text_path_output_is_byte_identical`, `test_status_empty_pool`, `test_status_task_section_empty_when_no_named_tasks`,
    /// `test_status_unbound_session_surfaces_placeholder`(대여 없는 몫), `test_status_no_drift_omits_section` — 빈 홈의 텍스트 바이트.
    #[test]
    fn empty_home_text_is_byte_identical() {
        let home = TestHome::new();
        home.write(".project_manager/local.conf", "identity.user=me@example.invalid\n");
        let (code, out, err) = run(&home, "status", false, false);
        assert_eq!((code.as_str(), err.as_str()), ("0", ""));
        assert_eq!(
            out,
            format!("# pm config status — 세션: (비바인딩)\n## 맞춘 판: {} (이 PC 의 pm 과 같다)\n## 정체성(user): me@example.invalid\n## 세션격리(registry/area_owner 기준): single-user (단일/미등록 \
             registry) — 단, 티켓 귀속(created_by/claimed_by)이 다중이면 세션 뷰가 strict-exclude 될 수 있다. 실 격리는 `board list --mine`(strict-exclude \
             loud-warn)이 authoritative.\n## 이 세션의 대여: (없음)\n## task 상황 (사람이 명명한 작업스트림):\n  (task 없음 — 명명한 task 미등록·세션은 \
             아래 풀 목록에만 나타남)\n## slot 풀 (풀 전체 슬롯 대여 기록 · 슬롯별 state·보유 task·role + git 요약):\n  (대여 없음 — 아직 worktree 슬롯이 \
             생성되지 않음)\n", crate::engine_identity().short())
        );
    }

    /// `test_distinct_area_owners_absent_is_zero`, `…_dedup`, `…_empty_cells_ignored`, `…_multi`, `…_old_schema_no_column_zero`, `…_single`,
    /// `…_upgrade_wider_row`, `…_corrupt_utf8_is_zero`(바꿔 옮김 C3: UTF-8 아닌 등록부는 엔진 오류).
    #[test]
    fn distinct_area_owners_counts_filled_cells() {
        let home = TestHome::new();
        let real = RealGit::new(&home.env).unwrap();
        let count = |text: Option<&str>| {
            match text {
                Some(text) => home.write(AREAS, text),
                None => {
                    let _ = std::fs::remove_file(home.path(AREAS));
                }
            }
            distinct_area_owners(&home.ctx(&real)).unwrap()
        };
        let row = |repo: &str, owner: &str| format!("| {repo} | AL | g:a | command: pytest -q | reg | develop | main | {owner} |\n");
        assert_eq!(count(None), 0);
        assert_eq!(count(Some(&format!("# Areas\n\n{AREAS_HEAD}{}{}", row("alpha", "alice"), row("beta", "bob")))), 2);
        assert_eq!(count(Some(&format!("{AREAS_HEAD}{}", row("alpha", "alice")))), 1);
        assert_eq!(count(Some(&format!("{AREAS_HEAD}{}{}", row("alpha", "alice"), row("gamma", "alice")))), 1);
        assert_eq!(count(Some(&format!("{AREAS_HEAD}{}{}", row("alpha", ""), row("beta", "bob")))), 1);
        let narrow = "| repo | prefix | git | verify | owner |\n|---|---|---|---|---|\n";
        assert_eq!(count(Some(&format!("{narrow}| alpha | AL | g:a | command: pytest -q | reg |\n"))), 0);
        assert_eq!(count(Some(&format!("{narrow}{}{}", row("alpha", "alice"), row("beta", "bob")))), 2);
        std::fs::write(home.path(AREAS), b"\xff\xfe not valid utf-8 \x80\x81").unwrap();
        assert!(matches!(distinct_area_owners(&home.ctx(&real)), Err(PmError::Engine(_))));
    }

    /// `test_status_surface_single_user`, `test_status_surface_strict`, `test_status_surface_degrade_with_fix`,
    /// `test_status_surface_single_user_unresolved_user_not_falsely_reassure` — 격리 판정 세 갈래와 정체성 줄.
    #[test]
    fn posture_lines() {
        let home = TestHome::new();
        let real = RealGit::new(&home.env).unwrap();
        let two = format!("{AREAS_HEAD}| a |  |  |  |  |  |  | alice |\n| b |  |  |  |  |  |  | bob |\n");
        let ctx = home.ctx(&real);
        let single = posture(&ctx, Some("alice@x")).unwrap();
        assert!(single.contains("single-user") && single.contains(POSTURE_AUTHORITATIVE) && !single.contains("정상"), "{single}");
        let unresolved = posture(&ctx, None).unwrap();
        assert_eq!(unresolved, single);
        assert!(!unresolved.contains("board init --owner"));
        home.write(AREAS, &two);
        let strict = posture(&ctx, Some("alice@x")).unwrap();
        assert!(strict.contains("strict (다중사용자·정체성 해소") && strict.contains(POSTURE_AUTHORITATIVE), "{strict}");
        let degrade = posture(&ctx, None).unwrap();
        assert!(degrade.contains("⚠ degrade-risk") && degrade.ends_with("해결 방법: `pm board init --owner <you>`"), "{degrade}");
        assert!(degrade.contains("strict-exclude"), "{degrade}");
        let (_, out, _) = run(&home, "status", false, false);
        assert!(out.contains("## 정체성(user): t@t\n"), "{out}");
    }

    /// `test_status_slot_git_summary_shows_parent_ahead_behind`, `…_parent_branch_deleted`, `…_without_parent_record`,
    /// `test_status_readonly_slot_git_shows_detached_and_role`(요약 몫) — 요약 글의 갈래.
    #[test]
    fn slot_git_summary_branches() {
        let status = |parent: &str, branch: &str, head: &str| loads(&format!(r#"{{"branch": "{branch}", "head": "{head}", "parent": {parent}}}"#)).unwrap();
        let ahead = r#"{"name": "main", "fork": "def6789012345", "ref": "origin/main", "ahead": 1, "behind": 3}"#;
        assert_eq!(slot_git_summary(&status(ahead, "feat-x", "abc1234567890"), false), "feat-x@abc12345 (부모: main@def67890 · 앞 1 · 뒤 3)");
        let deleted = r#"{"name": "dev", "fork": "0011223344", "ref": null, "ahead": null, "behind": null}"#;
        assert_eq!(slot_git_summary(&status(deleted, "feat", "99887766"), false), "feat@99887766 (부모: dev@00112233 · 부모 브랜치 없음)");
        assert_eq!(slot_git_summary(&status("null", "feat-x", "abc1234567890"), false), "feat-x@abc12345 (부모 기록 없음)");
        assert_eq!(
            slot_git_summary(&status(r#"{"name": "main", "fork": "aabbccdd1122", "ref": "origin/main", "ahead": 0, "behind": 0}"#, "feat-live", "ffee00112233"), true),
            "(detached)@ffee0011 (부모: main@aabbccdd · 앞 0 · 뒤 0)"
        );
        assert_eq!(slot_git_summary(&loads(r#"{"branch": null, "head": null, "parent": null}"#).unwrap(), false), "(detached/조회불가)@? (부모 기록 없음)");
    }

    /// `test_status_lists_leases`, `test_status_shows_live_branch_from_current_branch`, `test_status_detached_branch_shows_placeholder`,
    /// `test_status_surfaces_readonly_role`, `test_status_idle_lease_not_attributed_to_none_task`, `test_status_slot_git_summary_task_attribution`,
    /// `test_status_task_section_lists_named_tasks_and_workspaces`, `test_whoami_highlights_my_lease`, `test_status_unbound_session_surfaces_placeholder`
    /// — 실제 슬롯 셋(task 대여, idle 분리 HEAD, readonly)의 텍스트 절.
    #[test]
    fn text_sections_from_real_slots() {
        let home = slot_home(2);
        add_slot(&home, true);
        home.task("payjob");
        home.task("readmod");
        lease_to(&home, "payjob");
        let real = RealGit::new(&home.env).unwrap();
        crate::config_tasks::task_branch(&home.ctx(&real), "payjob", "work/code_1", "live-feat", "main").unwrap();
        crate::config_tasks::task_prefix(&home.ctx(&real), "payjob", "PAY", Some("PAY")).unwrap();
        home.take();
        let mine = with_session(&home, "payjob");
        let (code, out, err) = run_env(&home, &mine, &real, "whoami", false, false);
        assert_eq!((code.as_str(), err.as_str()), ("0", ""), "{out}");
        assert!(out.starts_with("# pm config whoami — 세션: payjob\n"), "{out}");
        assert!(section(&out, "## 이 세션의 대여:", "## task").contains("  - work/code_1 (repo=code · branch=live-feat)\n"), "{out}");
        assert!(!section(&out, "## 이 세션의 대여:", "## task").contains("work/code_2"));
        let tasks = section(&out, "## task 상황", "## slot 풀");
        assert!(tasks.contains("  - payjob · prefix=PAY · 작업공간: work/code_1\n") && tasks.contains("  - readmod · prefix=없음(기본) · 작업공간: (보유 작업공간 없음)\n"), "{tasks}");
        let pool = section(&out, "## slot 풀", "## ⚠");
        assert!(pool.contains("  - work/code_1 · repo=code · branch=live-feat · state=leased · session=payjob · 열림\n      ↳ 보유 task=payjob · git: live-feat@"), "{pool}");
        assert!(pool.contains("  - work/code_2 · repo=code · branch=(detached/조회불가) · state=idle · session=- · 닫힘\n      ↳ 보유 task=- · git: (detached/조회불가)@"), "{pool}");
        assert!(pool.contains("  - work/code_3 · repo=code · branch=(detached/조회불가) · state=leased · session=- · 닫힘 · role=readonly\n      ↳ 보유 task=- · git: (detached)@"), "{pool}");
        assert!(!pool.contains("보유 task=None") && !out.contains("drift"), "{out}");
        let (_, unbound, _) = run(&home, "whoami", false, false);
        assert!(unbound.contains("— 세션: payjob") || unbound.contains("(비바인딩)"), "{unbound}");
        let other = with_session(&home, "me");
        let (_, out, _) = run_env(&home, &other, &real, "status", false, false);
        assert!(out.contains("## 이 세션의 대여: (없음)\n") && !section(&out, "## task 상황", "## slot 풀").contains("me"), "{out}");
    }

    /// `test_status_surfaces_orphan_drift`, `test_status_surfaces_stale_and_incomplete_drift`, `test_status_drift_guidance_recommends_prune_not_force_release`
    /// — 기록 없는 작업 폴더, 폴더 없는 기록, 만들다 멈춘 기록의 drift 절과 복구 안내.
    #[test]
    fn drift_section_and_guidance() {
        let home = slot_home(1);
        let orphan = home.path("work/code_7");
        home.git(&home.path(".repos/code.git"), &["worktree", "add", "-q", "--detach", &display(&orphan)]);
        let mut leases = home.read(LEASES);
        let row = |slot: &str, state: &str| format!(r#"{{"slot": "{slot}", "repo": "code", "session": "", "started": "s", "state": "{state}", "role": "work"}}"#);
        leases = leases.replacen("\"leases\": [", &format!("\"leases\": [{}, {}, ", row("work/code_9", "idle"), row("work/code_5", "creating")), 1);
        home.write(LEASES, &leases);
        let (code, out, _) = run(&home, "status", false, false);
        assert_eq!(code, "0", "{out}");
        let drift = section(&out, "## ⚠ worktree × 슬롯 대여 기록 drift (조회 전용 — 자동삭제 안 함·정리는 사용자):\n", "\0");
        assert!(drift.contains("  - [orphan] work/code_7 · git worktree 존재·기록 미등록"), "{drift}");
        assert!(drift.contains("  - [stale] work/code_9 · 기록 등록(state=idle)·git worktree 없음"), "{drift}");
        assert!(drift.contains("  - [incomplete] work/code_5 · 중단된 생성(state=creating·provisional)"), "{drift}");
        assert!(drift.contains("prune-stale") && drift.contains("worktree remove") && !drift.contains("release --force"), "{drift}");
    }

    /// `test_status_slot_git_failure_propagates_after_task_section`, `test_status_reconcile_failure_propagates`(바꿔 옮김) — `.git` 없는 대여
    /// 슬롯 폴더와 깨진 공용 저장소는 엔진 오류이고 앞 절 출력은 남는다(표시 글로 접지 않는다).
    #[test]
    fn slot_and_reconcile_failures_are_engine_errors() {
        let home = slot_home(1);
        home.task("payjob");
        lease_to(&home, "payjob");
        std::fs::remove_file(home.path("work/code_1/.git")).unwrap();
        let real = RealGit::new(&home.env).unwrap();
        let (code, out, _) = run_env(&home, &with_session(&home, "me"), &real, "status", false, false);
        assert!(code.starts_with("[엔진 오류] "), "{code}");
        assert!(section(&out, "## task 상황", "\0").contains("work/code_1") && !out.contains("(조회 불가)"), "{out}");
        let home = slot_home(0);
        std::fs::write(home.path(".repos/code.git/config"), "[broken\n").unwrap();
        let (code, _, _) = run(&home, "status", false, false);
        assert!(code.starts_with("[엔진 오류] "), "{code}");
    }

    /// `test_status_text_lists_preserved_branches_section`, `test_status_json_preserved_branches_from_engine_slot_removal` — 슬롯 제거가
    /// 남긴 보존 브랜치가 텍스트 절과 JSON `preserved_branches` 에 실린다.
    #[test]
    fn preserved_branches_text_and_json() {
        let home = slot_home(1);
        home.task("t1");
        lease_to(&home, "t1");
        let real = RealGit::new(&home.env).unwrap();
        crate::config_tasks::task_branch(&home.ctx(&real), "t1", "work/code_1", "feat-t1", "main").unwrap();
        home.write("work/code_1/new.txt", "n\n");
        home.git(&home.path("work/code_1"), &["add", "-A"]);
        home.git(&home.path("work/code_1"), &["commit", "-q", "-m", "work"]);
        assert_eq!(crate::config_slots::release(&home.ctx(&real), "work/code_1", Some("t1"), false).unwrap(), Exit::Success);
        let acks = ["work/code_1".to_string()];
        let removed = crate::config_slots::worktree_remove(&home.ctx(&real), "work/code_1", &acks, false);
        let (out, err) = home.take();
        assert_eq!(removed.unwrap(), Exit::Success, "{out}{err}");
        let (_, out, _) = run(&home, "status", false, false);
        assert!(out.contains("## 슬롯 없는 보존 브랜치 (슬롯 제거 때 삭제 판정이 남긴 브랜치 · 정리는 사용자):\n  - code · feat-t1 · 쓰던 슬롯 work/code_1 · 보존 "), "{out}");
        assert!(out.contains(" · 부모 main · 합쳐지지 않은 커밋 1개\n"), "{out}");
        let preserved = document(&home).get("preserved_branches").cloned().unwrap();
        let row = match preserved {
            JValue::Arr(rows) => rows.into_iter().next().unwrap(),
            other => panic!("{other:?}"),
        };
        assert_eq!(row.get("name"), Some(&s("feat-t1")));
        assert_eq!(row.get("unmerged"), Some(&JValue::Int(1)));
        assert_eq!(row.get("parent"), Some(&s("main")));
    }

    fn keys(value: &JValue) -> Vec<String> {
        match value {
            JValue::Obj(pairs) => pairs.iter().map(|(key, _)| key.clone()).collect(),
            other => panic!("{other:?}"),
        }
    }

    /// `test_status_json_light_sections_from_real_records`(바꿔 옮김: 기록 없는 홈의 `harnesses` 는 null(R6-03),
    /// `test_non_pm_tree_stays_undetected_without_a_receipt` 바꿔 옮김), `test_status_json_alive_is_the_open_record`,
    /// `test_status_json_alive_follows_the_records_a_real_session_left`, `test_status_json_normalizes_role_and_task_attribution`,
    /// `test_the_status_json_rows_have_no_pid_key`, `test_status_json_conf_five_lists_from_real_local_conf`(바꿔 옮김: `runtime.py` 는 모르는
    /// 키) — 키 순서, 슬롯·task·저장소·설정 절의 값.
    #[test]
    fn json_document_shape_and_values() {
        let home = slot_home(2);
        add_slot(&home, true);
        home.task("main");
        lease_to(&home, "main");
        home.write(".project_manager/local.conf", "project.name=demo\nruntime.py=python3\nsession=x\nctx.checkpoint_at_pct=50\n");
        let mut records = loads(&home.read(LEASES)).unwrap();
        if let JValue::Obj(pairs) = &mut records {
            for (key, value) in pairs.iter_mut() {
                if let (true, JValue::Arr(rows)) = (key == "tasks", value) {
                    for row in rows.iter_mut() {
                        if let JValue::Obj(cells) = row {
                            for (cell, value) in cells.iter_mut() {
                                if cell == "prefix" {
                                    *value = s("app");
                                }
                            }
                        }
                    }
                }
            }
        }
        home.write(LEASES, &dumps(&records, JsonLayout::Indent2));
        pm_infra::pool_store::edit_records(&home.home, |records| {
            records.named_mut("main", "pm").expect("pm 행").session = "s-test".into();
            Ok(())
        })
        .unwrap();
        let document = document(&home);
        assert_eq!(
            keys(&document),
            ["schema", "engine_rev", "sync", "pm_home", "generated_at", "slots", "preserved_branches", "tasks", "git", "repos", "harnesses", "conf", "board", "adapters"]
        );
        assert_eq!(document.get("harnesses"), Some(&JValue::Null));
        assert_eq!(document.get("schema"), Some(&JValue::Int(2)));
        assert_eq!(document.get("engine_rev"), Some(&s(ENGINE_REV)));
        assert_eq!(document.get("pm_home"), Some(&s(&display(&home.home.root))));
        assert_eq!(document.get("generated_at"), Some(&s("2026-12-10T00:00:00+00:00")));
        assert_eq!((document.get("board"), document.get("adapters")), (Some(&JValue::Null), Some(&JValue::Null)));
        let JValue::Arr(slots) = document.get("slots").unwrap() else { panic!() };
        assert_eq!(
            keys(&slots[0]),
            ["slot", "repo", "state", "session", "alive", "role", "task", "branch", "head", "parent", "children", "stashes", "dirty", "folders", "remote", "verify", "verify_effective"]
        );
        let field = |row: &JValue, key: &str| row.get(key).cloned().unwrap();
        assert_eq!((field(&slots[0], "session"), field(&slots[0], "alive"), field(&slots[0], "task")), (s("main"), JValue::Bool(true), s("main")));
        assert_eq!((field(&slots[1], "session"), field(&slots[1], "alive"), field(&slots[1], "task")), (JValue::Null, JValue::Bool(false), JValue::Null));
        assert_eq!((field(&slots[2], "role"), field(&slots[2], "alive")), (s("readonly"), JValue::Bool(false)));
        assert_eq!(field(&slots[0], "head"), s(home.git(&home.path("work/code_1"), &["rev-parse", "HEAD"]).trim()));
        assert_eq!((field(&slots[0], "remote"), field(&slots[0], "dirty")), (JValue::Null, JValue::Bool(false)));
        assert!(slots.iter().all(|row| row.get("pid").is_none()));
        assert_eq!(
            dumps(document.get("tasks").unwrap(), JsonLayout::OneLine),
            r#"[{"name": "main", "prefix": "app", "alive": true, "started": "2026-12-10T00:00:00+00:00", "slots": ["work/code_1"], "todos": []}]"#
        );
        let conf = document.get("conf").unwrap();
        // 현황 `conf.legacy` 칸은 없다(다른 동작 D4). v1.10 구표기 키 `session` 은 모르는 키다(D3).
        assert_eq!(keys(conf), ["ctx_budget", "missing_required", "unknown", "nonstandard", "missing_for_latest"]);
        let JValue::Obj(mut rest) = conf.clone() else { panic!() };
        rest.remove(0);
        assert_eq!(
            dumps(&JValue::Obj(rest), JsonLayout::OneLine),
            r#"{"missing_required": [], "unknown": ["runtime.py", "session"], "nonstandard": [{"key": "ctx.checkpoint_at_pct", "value": "50", "default": "70"}], "missing_for_latest": null}"#
        );
        let JValue::Arr(repos) = document.get("repos").unwrap() else { panic!() };
        assert_eq!(keys(&repos[0]), ["repo", "prefix", "git", "base", "protected", "verify", "area_owner"]);
    }

    /// 압축 한도 기록 — codex 만 기록한 홈(값은 측정 홈의 꼴, 시각만 고정).
    const CTX_RECORD: &str = r#"{
  "applied_at": "2026-12-10T20:00:00+00:00",
  "harnesses": {
    "codex": {"C": 200000, "E": 200000, "P": 180000, "W": 200000, "checkpoint": 140000,
      "models": [{"C": 200000, "basis": {"context_window": 1000000, "max_context_window": null, "model_context_window": null, "percent": 100}, "id": "fixture-model", "provider": "openai"}],
      "precompact": 160000, "settings": {"model_auto_compact_token_limit": 180000}}
  },
  "inputs": {"ctx.checkpoint_at_pct": "70", "ctx.compact_at_pct": "90", "ctx.precompact_at_pct": "80",
    "harness.claude.ctx_window_tokens": "200000", "harness.codex.ctx_window_tokens": "200000", "harness.opencode.ctx_window_tokens": "200000"},
  "schema": 5
}"#;

    /// 홈 트리 바이트(`.git` 과 현황이 대여 기록을 읽으며 만드는 잠금 파일 `*.lock` 제외).
    fn tree_bytes(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut found = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.file_name().is_some_and(|name| name == ".git") || path.extension().is_some_and(|ext| ext == "lock") {
                    continue;
                }
                if path.is_dir() {
                    stack.push(path);
                } else {
                    found.push((path.clone(), std::fs::read(&path).unwrap()));
                }
            }
        }
        found.sort();
        found
    }

    /// `test_t0943_status_ctx_budget_shape_and_readonly`·`test_t0949_status_ctx_budget_settings_mismatch`(넘김 받음, R7-05 U4 연결) — `conf` 의
    /// 맨 앞 키 `ctx_budget` 은 하네스 차례(claude, codex, opencode)의 현황이다. 기록한 하네스는 ok 칸 차례대로, 손으로 바꾼 설정 값은
    /// `settings_mismatch`, 기록 없는 하네스는 사유(설정 파일 없음, PATH 에 실행 파일 없음)를 가른다. 현황은 하네스를 띄우지 않고(PATH 의 가짜
    /// codex 가 불리면 표지를 남긴다) 홈에 아무것도 쓰지 않는다.
    #[test]
    fn ctx_budget_section_reads_records_without_launching() {
        let home = slot_home(0);
        home.write(".project_manager/local.conf", "harness.codex.ctx_window_tokens=200000\n");
        home.write(".project_manager/.local/ctx-budget.json", CTX_RECORD);
        home.write(".claude/settings.json", "{}\n");
        home.write(".codex/config.toml", "# 머리\nmodel_auto_compact_token_limit = 123456\n");
        let bin = home.root.join("fake-bin");
        let marker = home.root.join("launched");
        std::fs::create_dir_all(&bin).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let program = bin.join("codex");
            std::fs::write(&program, format!("#!/bin/sh\n: > '{}'\n", marker.display())).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(windows)]
        std::fs::write(bin.join("codex.cmd"), format!("@type nul > \"{}\"\r\n", marker.display())).unwrap();
        let env = Env::from_pairs(home.env.iter().map(|(k, v)| (k.to_os_string(), v.to_os_string())).filter(|(k, _)| !k.eq_ignore_ascii_case("PATH")).chain([("PATH".into(), bin.clone().into_os_string())]));
        let before = tree_bytes(&home.home.root);
        let real = RealGit::new(&home.env).unwrap();
        let (code, out, err) = run_env(&home, &env, &real, "status", true, false);
        assert_eq!((code.as_str(), err.as_str()), ("0", ""), "{out}");
        assert_eq!(tree_bytes(&home.home.root), before);
        assert!(!marker.exists(), "현황이 하네스를 띄움");
        let document = loads(out.trim_end()).unwrap();
        let conf = document.get("conf").unwrap();
        assert_eq!(keys(conf)[0], "ctx_budget");
        let budget = conf.get("ctx_budget").unwrap();
        assert_eq!(keys(budget), ["claude", "codex", "opencode"]);
        let codex = budget.get("codex").unwrap();
        assert_eq!(
            keys(codex),
            ["status", "E", "P", "checkpoint", "precompact", "checkpoint_at_pct", "precompact_at_pct", "models", "applied_at", "warning", "C", "basis_text", "settings_mismatch"]
        );
        assert_eq!(codex.get("status"), Some(&s("ok")));
        assert_eq!(codex.get("applied_at"), Some(&s("2026-12-10T20:00:00+00:00")));
        assert_eq!(
            dumps(codex.get("settings_mismatch").unwrap(), JsonLayout::OneLine),
            r#"[{"path": "model_auto_compact_token_limit", "file": 123456, "record": 180000}]"#
        );
        let reason = |harness: &str| budget.get(harness).unwrap().get("reason").and_then(JValue::as_str).unwrap().to_string();
        assert_eq!(budget.get("claude").unwrap().get("status"), Some(&s("error")));
        assert_eq!(reason("claude"), "이 PC 의 PATH 에 claude 실행 파일이 없어 사용 한도를 반영하지 않았습니다. 실행 파일을 설치한 뒤 `pm config apply` 를 다시 실행하십시오.");
        assert_eq!(
            reason("opencode"),
            "opencode 설정 파일(.opencode/opencode.jsonc)이 이 홈에 없어 사용 한도를 반영하지 않습니다. 이 하네스를 쓰려면 `pm config add-harness opencode` 를 실행하십시오."
        );
    }

    /// R6-03 현황 절 — `harnesses` 는 기록 하네스(미등록 경고 한 번), `--with-adapters` 면 `adapters` 와 `conf.missing_for_latest`(목록)가 차고
    /// 그 밖은 null, 기록 없는 홈의 `--with-adapters` 는 `[중단]` 1, 풀리지 않는 설정은 `[중단]` 1(D8), `--with-adapters` 를 `--json` 없이 주면 2.
    /// `test_status_json_missing_for_latest_reads_source_registry`, `test_with_adapters_reports_engine_status_vocabulary`(바꿔 옮김).
    #[test]
    fn harnesses_and_adapter_sections() {
        let home = slot_home(0);
        let real = RealGit::new(&home.env).unwrap();
        let run_adapters = |json: bool| {
            let ctx = Ctx { home: home.home.clone(), cwd: &home.home.root, env: &home.env, git: &real, out: &home.out, clock: &crate::test_git::FixedClock };
            let code = match status(&ctx, "status", json, false, false, true) {
                Ok(exit) => exit.code().to_string(),
                Err(PmError::Engine(error)) => error.lines().join("\n"),
                Err(PmError::Reject(text)) => text,
            };
            let (out, err) = home.take();
            (code, out, err)
        };
        let (code, out, err) = run_adapters(false);
        assert_eq!((code.as_str(), out.as_str()), ("2", ""));
        assert_eq!(err, "[중단] --with-adapters 은 `--json` 과 함께만 쓴다 — 텍스트 출력에는 그 절이 없다. `pm config status --json --with-adapters` 로 다시 실행하라.\n");
        let (code, out, err) = run_adapters(true);
        assert_eq!((code.as_str(), out.as_str()), ("1", ""));
        assert_eq!(err, format!("[중단] 홈에 .project_manager/install.json 이 없어 설치된 하네스를 알 수 없다: {}. git 이 추적하는 파일이므로 사용자가 터미널에서 git 으로 되살린 뒤 같은 명령을 다시 실행한다 (예: git checkout HEAD -- .project_manager/install.json). 1.x 에서 올리다 멈춘 홈이면 pm update 를 다시 실행한다\n", display(&home.home.root)));
        home.write(".project_manager/install.json", "{\"harnesses\": [\"zzz\", \"claude\"]}\n");
        home.write(".claude/settings.json", "{\"env\": {}}\n");
        home.write("CLAUDE.md", "x\n");
        let (code, out, err) = run(&home, "status", true, false);
        assert_eq!((code.as_str(), err.matches("경고:").count()), ("0", 1), "{err}");
        let document = loads(out.trim_end()).unwrap();
        assert_eq!(document.get("harnesses"), Some(&JValue::Arr(vec![s("claude")])));
        assert_eq!((document.get("adapters"), document.get("conf").unwrap().get("missing_for_latest")), (Some(&JValue::Null), Some(&JValue::Null)));
        let (code, out, err) = run_adapters(true);
        assert_eq!(code, "0", "{err}");
        assert_eq!(err.matches("경고: 설치 기록에 미등록 하네스가 있어").count(), 1, "{err}");
        let document = loads(out.trim_end()).unwrap();
        assert_eq!(document.get("conf").unwrap().get("missing_for_latest"), Some(&JValue::Arr(Vec::new())));
        let adapters = document.get("adapters").unwrap();
        assert_eq!(adapters.get("source"), Some(&s(&format!("pm {ENGINE_REV}"))));
        let JValue::Arr(files) = adapters.get("files").unwrap() else { panic!() };
        assert_eq!(files.len(), 2);
        assert_eq!(keys(&files[0]), ["path", "harness", "mode", "status", "template_rev", "diff_lines", "diff_vs_baseline", "diff_vs_latest", "features", "distance"]);
        assert_eq!((files[0].get("path"), files[0].get("status"), files[0].get("template_rev")), (Some(&s(".claude/settings.json")), Some(&s("unrecorded")), Some(&JValue::Null)));
        assert_eq!(dumps(&files[1], JsonLayout::OneLine), r#"{"path": "CLAUDE.md", "ownership": "instance", "status": "unchecked"}"#);
        home.write(".claude/settings.json", "{\n");
        let (code, out, err) = run_adapters(true);
        assert_eq!((code.as_str(), out.as_str()), ("1", ""));
        assert_eq!(err.lines().last(), Some("[중단] 어댑터 config 를 풀지 못했다: .claude/settings.json (JSON 2번째 줄 1번째 글자: Expecting property name enclosed in double quotes)"));
    }

    /// 마이크로초가 0 이 아닌 시각은 `generated_at` 에 여섯 자리로 실린다(Python `datetime.now(timezone.utc).isoformat()`).
    #[test]
    fn generated_at_keeps_microseconds() {
        struct MicroClock;
        impl pm_infra::clock::Clock for MicroClock {
            fn now(&self) -> pm_infra::clock::UtcInstant {
                pm_infra::clock::UtcInstant { secs: 1_796_860_800, micros: 123_456 }
            }
            fn local_offset(&self, _at: pm_infra::clock::UtcInstant) -> Result<i32, EngineError> {
                Ok(0)
            }
        }
        let home = TestHome::new();
        home.init_home_git();
        let real = RealGit::new(&home.env).unwrap();
        let ctx = Ctx { home: home.home.clone(), cwd: &home.home.root, env: &home.env, git: &real, out: &home.out, clock: &MicroClock };
        let Ok(document) = status_json_document(&ctx, false, false, false) else { panic!("문서를 만들지 못했다") };
        assert_eq!(document.get("generated_at"), Some(&s("2026-12-10T00:00:00.123456+00:00")));
    }

    /// `test_status_json_verify_fields_follow_slot_then_repo`, `test_status_json_wide_row_under_a_narrow_header_reads_the_fourth_cell_as_verify`,
    /// `test_status_json_stops_on_a_bad_repo_verify_value`, `test_status_json_repos_reads_the_registry_inside_a_separate_board` — 검증 값의
    /// 층(슬롯 → 저장소), 좁은 머리 아래 넓은 행, 틀린 표기의 거절.
    #[test]
    fn json_verify_fields_and_registry_rows() {
        let home = slot_home(3);
        let git = display(&home.root.join("code-remote"));
        home.write(AREAS, &home.read(AREAS).replace(&format!("| {git} |  |"), &format!("| {git} | command: make check |")));
        let leases = home.read(LEASES);
        let leases = leases.replacen("\"slot\": \"work/code_1\"", "\"slot\": \"work/code_1\", \"verify\": \"command: make slot\"", 1);
        let leases = leases.replacen("\"slot\": \"work/code_3\"", "\"slot\": \"work/code_3\", \"verify\": \"none\"", 1);
        home.write(LEASES, &leases);
        let document = document(&home);
        let JValue::Arr(slots) = document.get("slots").unwrap() else { panic!() };
        let effective = |index: usize| dumps(slots[index].get("verify_effective").unwrap(), JsonLayout::OneLine);
        let repo_verify = document.get("repos").and_then(|repos| match repos {
            JValue::Arr(rows) => rows.iter().find(|row| row.get("repo") == Some(&s("code"))).and_then(|row| row.get("verify")).cloned(),
            _ => None,
        });
        assert_eq!(repo_verify, Some(s("command: make check")), "{}", home.read(AREAS));
        assert_eq!(effective(0), r#"{"value": "command: make slot", "source": "slot"}"#);
        assert_eq!(effective(1), r#"{"value": "command: make check", "source": "repo"}"#);
        assert_eq!(effective(2), r#"{"value": "none", "source": "slot"}"#);
        home.write(AREAS, &home.read(AREAS).replace("command: make check", "make check"));
        let (code, out, err) = run(&home, "status", true, false);
        assert_eq!((code.as_str(), out.as_str()), ("1", ""));
        assert!(err.starts_with("[중단] ") && err.contains("'make check'") && err.contains("pm config verify code <값>"), "{err}");
        let narrow = "| repo | prefix | git | verify | owner |\n|---|---|---|---|---|\n";
        home.write(AREAS, &format!("{narrow}| code |  | git@example.invalid:app.git | command: make wide | me | trunk | main | me |\n"));
        let document = self::document(&home);
        let repos = dumps(document.get("repos").unwrap(), JsonLayout::OneLine);
        assert_eq!(repos, r#"[{"repo": "code", "prefix": null, "git": "git@example.invalid:app.git", "base": "trunk", "protected": "main", "verify": "command: make wide", "area_owner": "me"}]"#);
    }

    /// `test_status_json_git_section_tracks_pm_home_checkout`, `…_reports_detached_head_as_null_branch`, `…_handles_zero_commit_clone`,
    /// `…_is_not_shadowed_by_a_tag_of_the_same_name`, `…_is_null_outside_git`(바꿔 옮김 D4: git 이 아닌 홈은 거절).
    #[test]
    fn json_home_git_section() {
        let home = TestHome::new();
        std::fs::remove_dir_all(home.home.root.join(".git")).unwrap();
        let (code, out, err) = run(&home, "status", true, false);
        let root = display(&home.home.root);
        assert!(code.starts_with(&format!("거절: [중단] PM 홈이 git 저장소가 아닙니다: {root}.")), "{code}");
        assert_eq!((out.as_str(), err.as_str()), ("", ""));
        home.git(&home.home.root, &["init", "-q"]);
        home.git(&home.home.root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        assert_eq!(dumps(document(&home).get("git").unwrap(), JsonLayout::OneLine), r#"{"branch": "main", "head": null, "dirty": true}"#);
        home.init_home_git();
        let head = home.git(&home.home.root, &["rev-parse", "HEAD"]).trim().to_string();
        assert_eq!(dumps(document(&home).get("git").unwrap(), JsonLayout::OneLine), format!(r#"{{"branch": "main", "head": "{head}", "dirty": false}}"#));
        home.git(&home.home.root, &["checkout", "-q", "-b", "v1.7.13"]);
        home.git(&home.home.root, &["tag", "v1.7.13"]);
        assert_eq!(document(&home).get("git").unwrap().get("branch"), Some(&s("v1.7.13")));
        home.git(&home.home.root, &["checkout", "-q", "--detach"]);
        home.write("loose.txt", "x\n");
        assert_eq!(dumps(document(&home).get("git").unwrap(), JsonLayout::OneLine), format!(r#"{{"branch": null, "head": "{head}", "dirty": true}}"#));
    }

    /// `test_scope_flags_without_json_are_usage_error`(바꿔 옮김, 처리 함수 몫) — `--with-remote` 를 `--json` 없이 주면 2 와 사용 안내.
    /// `test_json_path_writes_nothing`(바꿔 옮김) — `--json`·`--json --with-remote` 는 홈 파일을 바꾸지 않는다.
    #[test]
    fn usage_error_and_json_writes_nothing() {
        let home = slot_home(1);
        assert_eq!(
            run(&home, "status", false, true),
            ("2".into(), String::new(), "[중단] --with-remote 은 `--json` 과 함께만 쓴다 — 텍스트 출력에는 그 절이 없다. `pm config status --json --with-remote` 로 다시 실행하라.\n".into())
        );
        let before = home.state_bytes();
        document(&home);
        assert_eq!(run(&home, "status", true, true).0, "0");
        assert_eq!(home.state_bytes(), before);
    }

    /// `test_scope_flags_without_json_are_usage_error`(R4-10 몫) — `--with-board` 도 `--json` 없이는 2 이고, 둘을 함께 주면 Python 깃발
    /// 차례(`--with-board` · `--with-remote`)로 적는다. `--json --with-board` 는 `board` 절을 채우고(기본은 null) 홈 파일을 바꾸지 않는다.
    #[test]
    fn with_board_needs_json_and_fills_the_board_section() {
        let home = slot_home(1);
        let real = RealGit::new(&home.env).unwrap();
        assert_eq!(
            run_flags(&home, &home.env, &real, "status", false, true, true),
            ("2".into(), String::new(), "[중단] --with-board · --with-remote 은 `--json` 과 함께만 쓴다 — 텍스트 출력에는 그 절이 없다. `pm config status --json --with-board --with-remote` 로 다시 실행하라.\n".into())
        );
        assert_eq!(run_flags(&home, &home.env, &real, "status", false, false, true).0, "2");
        assert_eq!(document(&home).get("board"), Some(&JValue::Null));
        let before = home.state_bytes();
        let (code, out, err) = run_flags(&home, &home.env, &real, "status", true, false, true);
        assert_eq!((code.as_str(), err.as_str()), ("0", ""), "{out}");
        let board = loads(out.trim_end()).unwrap().get("board").cloned().unwrap();
        let keys: Vec<String> = match &board { JValue::Obj(pairs) => pairs.iter().map(|(key, _)| key.clone()).collect(), other => panic!("{other:?}") };
        assert_eq!(keys, ["counts", "open", "lint", "regression", "live_test"]);
        assert_eq!(home.state_bytes(), before);
    }

    /// `test_status_json_with_remote_reports_the_tracked_remote_branch`, `…_reports_origin_url_without_a_tracked_branch`,
    /// `…_stops_without_a_partial_document` — 추적 원격 브랜치의 값, 원격에서 지워진 브랜치(이름만), 분리 HEAD(null), 추적 없이 브랜치에
    /// 올린 슬롯(null, 리뷰 F-001), 원격에 닿지 못하면 표준 출력 없이 1.
    #[test]
    fn json_with_remote() {
        let home = slot_home(4);
        home.git(&home.path("work/code_4"), &["checkout", "-q", "-b", "plain"]);
        let remote = home.root.join("code-remote");
        home.git(&remote, &["branch", "feat/x"]);
        home.git(&remote, &["branch", "feat/gone"]);
        for (slot, branch) in [("work/code_1", "feat/x"), ("work/code_2", "feat/gone")] {
            let path = home.path(slot);
            home.git(&path, &["fetch", "-q", "origin", &format!("+refs/heads/{branch}:refs/remotes/origin/{branch}")]);
            home.git(&path, &["checkout", "-q", "-b", branch, &format!("origin/{branch}")]);
        }
        home.git(&remote, &["branch", "-D", "feat/gone"]);
        home.git(&remote, &["checkout", "-q", "feat/x"]);
        home.write("../code-remote/UPSTREAM.md", "upstream\n");
        home.git(&remote, &["add", "UPSTREAM.md"]);
        home.git(&remote, &["commit", "-q", "-m", "upstream"]);
        home.git(&remote, &["checkout", "-q", "main"]);
        let (code, out, err) = run(&home, "status", true, true);
        assert_eq!((code.as_str(), err.as_str()), ("0", ""), "{out}");
        let document = loads(out.trim_end()).unwrap();
        let JValue::Arr(slots) = document.get("slots").unwrap() else { panic!() };
        let remote_of = |index: usize| dumps(slots[index].get("remote").unwrap(), JsonLayout::OneLine);
        // JSON 글 안에서는 Windows 경로의 역사선이 겹쳐 찍힌다.
        let url = display(&remote).replace('\\', "\\\\");
        let upstream_head = home.git(&remote, &["rev-parse", "feat/x"]).trim().to_string();
        assert_eq!(remote_of(0), format!(r#"{{"url": "{url}", "upstream": {{"name": "origin/feat/x", "head": "{upstream_head}", "ahead": 0, "behind": 1}}}}"#));
        assert_eq!(remote_of(1), format!(r#"{{"url": "{url}", "upstream": {{"name": "origin/feat/gone", "head": null, "ahead": null, "behind": null}}}}"#));
        assert_eq!(remote_of(2), format!(r#"{{"url": "{url}", "upstream": null}}"#));
        assert_eq!(slots[3].get("branch"), Some(&s("plain")));
        assert_eq!(remote_of(3), format!(r#"{{"url": "{url}", "upstream": null}}"#));
        std::fs::rename(&remote, home.root.join("code-remote-moved")).unwrap();
        let (code, out, err) = run(&home, "status", true, true);
        assert_eq!((code.as_str(), out.as_str()), ("1", ""));
        assert!(err.starts_with("[중단] 원격 대조 실패 — code: origin 원격 조회 실패 (rc="), "{err}");
    }

    /// `test_status_git_calls_per_slot_are_bounded`(2펼침), `test_status_repo_reads_stay_per_repo`(한 저장소 몫) — 슬롯을 더해도 git 호출은
    /// 슬롯당 고정 수만큼 늘고 submodule 조회가 없으며, 부모 기록·stash 목록은 조회 한 번에 한 번씩만 읽는다.
    #[test]
    fn git_calls_per_slot_are_bounded() {
        let home = slot_home(1);
        let branch = |home: &TestHome, slot: &str| home.git(&home.path(slot), &["checkout", "-q", "-b", &format!("b-{}", &slot[5..])]);
        branch(&home, "work/code_1");
        let real = RealGit::new(&home.env).unwrap();
        let count = |json: bool| {
            let recording = RecordingGit::new(&real);
            let (code, _, _) = run_env(&home, &home.env, &recording, "status", json, false);
            assert_eq!(code, "0");
            recording.argvs()
        };
        let one = [count(true), count(false)];
        add_slot(&home, false);
        add_slot(&home, false);
        branch(&home, "work/code_2");
        branch(&home, "work/code_3");
        let three = [count(true), count(false)];
        for (index, per_slot) in [(0, 5), (1, 6)] {
            assert!(three[index].len() - one[index].len() <= 2 * per_slot, "{:?}", three[index]);
            for calls in [&one[index], &three[index]] {
                assert!(!calls.iter().any(|argv| argv.iter().any(|arg| arg == "submodule")), "{calls:?}");
                assert_eq!(calls.iter().filter(|argv| argv.iter().any(|arg| arg == r"^branch\..*\.pm-(parent|fork)$")).count(), 1, "{calls:?}");
                assert_eq!(calls.iter().filter(|argv| argv.ends_with(&["stash".into(), "list".into(), "--format=%gs".into()])).count(), 1, "{calls:?}");
            }
        }
    }

    /// `test_status_repo_reads_stay_per_repo` — 저장소 공용 값(부모 기록·stash 목록)은 저장소마다 따로 한 번씩 읽히고 슬롯은 자기 저장소의
    /// stash 수·자식 기록을 받는다.
    #[test]
    fn repo_reads_stay_per_repo() {
        let home = slot_home(1);
        home.registered("lib");
        let args = WorktreeAddArgs { repo: "lib".into(), readonly: false, task: None, user_ack: Some("lib".into()), folders: None, branch: None };
        let real = RealGit::new(&home.env).unwrap();
        assert_eq!(worktree_add(&home.ctx(&real), &args).unwrap(), Exit::Success);
        home.take();
        for (slot, branch, stashes) in [("work/code_1", "code-main", 1), ("work/lib_1", "lib-main", 2)] {
            let path = home.path(slot);
            home.git(&path, &["checkout", "-q", "-b", branch]);
            for index in 0..stashes {
                std::fs::write(path.join("top.txt"), format!("stash {index}\n")).unwrap();
                home.git(&path, &["stash", "push", "-q", "-m", &format!("stash {index}")]);
            }
        }
        let bare = home.path(".repos/lib.git");
        home.git(&bare, &["branch", "lib-child", "lib-main"]);
        home.git(&bare, &["config", "branch.lib-child.pm-parent", "lib-main"]);
        let fork = home.git(&bare, &["rev-parse", "lib-main"]);
        home.git(&bare, &["config", "branch.lib-child.pm-fork", fork.trim()]);
        let recording = RecordingGit::new(&real);
        let (code, out, err) = run_env(&home, &home.env, &recording, "status", true, false);
        assert_eq!((code.as_str(), err.as_str()), ("0", ""), "{out}");
        let document = loads(out.trim_end()).unwrap();
        let JValue::Arr(slots) = document.get("slots").unwrap() else { panic!() };
        let pair = |index: usize| (dumps(slots[index].get("stashes").unwrap(), JsonLayout::OneLine), dumps(slots[index].get("children").unwrap(), JsonLayout::OneLine));
        assert_eq!(pair(0), ("1".into(), "[]".into()));
        assert_eq!(pair(1), ("2".into(), r#"["lib-child"]"#.into()));
        let calls = recording.argvs();
        assert_eq!(calls.iter().filter(|argv| argv.iter().any(|arg| arg == r"^branch\..*\.pm-(parent|fork)$")).count(), 2, "{calls:?}");
        assert_eq!(calls.iter().filter(|argv| argv.ends_with(&["stash".into(), "list".into(), "--format=%gs".into()])).count(), 2, "{calls:?}");
    }

    /// `test_status_json_slot_rows_include_folders`, `test_slot_folders_round_trips_git_quoted_names` — 폴더 제한 슬롯의 폴더 목록(따옴표가
    /// 필요한 이름 포함)이 JSON `folders` 와 텍스트 요약에 실린다.
    #[test]
    fn folders_in_json_and_text() {
        let home = TestHome::new();
        home.init_home_git();
        let remote = home.code_remote("code-remote");
        let remote_path = PathBuf::from(&remote);
        std::fs::create_dir_all(remote_path.join("한글 폴더")).unwrap();
        std::fs::write(remote_path.join("한글 폴더/z.txt"), "z\n").unwrap();
        home.git(&remote_path, &["add", "-A"]);
        home.git(&remote_path, &["commit", "-q", "-m", "korean"]);
        let real = RealGit::new(&home.env).unwrap();
        let args = crate::config_cli::RepoAddArgs { name: "code".into(), git: Some(remote), owner: None, user: None, base: None, protected: None };
        crate::config_repo::repo_add(&home.ctx(&real), &args).unwrap();
        let args = WorktreeAddArgs { repo: "code".into(), readonly: false, task: None, user_ack: Some("code".into()), folders: Some("a,한글 폴더".into()), branch: None };
        assert_eq!(worktree_add(&home.ctx(&real), &args).unwrap(), Exit::Success);
        home.take();
        let document = document(&home);
        let JValue::Arr(slots) = document.get("slots").unwrap() else { panic!() };
        assert_eq!(dumps(slots[0].get("folders").unwrap(), JsonLayout::OneLine), r#"["a", "한글 폴더"]"#);
        let (_, out, _) = run(&home, "status", false, false);
        assert!(out.contains(" · 폴더 a, 한글 폴더\n"), "{out}");
    }
}
