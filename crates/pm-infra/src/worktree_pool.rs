//! 슬롯 만들기·대여·반납·지우기·대조·정리·검증 값 (Python `app/worktree_pool.py`)과 이 티켓 app 파일들이 함께 쓰는 오류 형,
//! `fetch` 실패 경고(설계 U1), 슬롯 폴더 확인.
//!
//! 대여 기록을 읽고 고치고 쓰는 구간은 모두 대여 기록 잠금 한 번 안이다(`locked`). 잠금 안에서는 스스로 잠금을 잡는 함수
//! (`record_git_snapshot`, `read_lease`)를 부르지 않는다. git 의 0 아닌 종료를 경고로 바꾸는 곳은 `fetch_origin_or_warn`
//! 하나이고, 그 밖의 실패는 거절 형(Python 이 형을 정해 던지는 실패)이나 엔진 오류다. git 의 사람용 글로 판정하지 않는다.

use crate::board_git::path_exists;
use crate::branch_checkout::apply_slot_folders;
use crate::branch_store::{delete_branch_by_rule, record_preserved_branch, BranchDeletion};
use crate::clock::now_utc;
use crate::ctx::Ctx;
use crate::fs::{force_rmtree, is_absent, lock_is_held, FsError};
use crate::git::{
    env_git_timeout, limited_by, GitError, GIT_TIMEOUT_VAR, SUBMODULE_GIT_TIMEOUT_DEFAULT, SUBMODULE_TIMEOUT_VAR, WORKTREE_GIT_TIMEOUT_DEFAULT,
};
use crate::install_files::ensure_pool_dir_ignored;
use crate::paths::{bare_repo_path, display, is_pool_worktree_slot, slot_lock_file, slot_path, work_dir, SlotValueError};
use crate::pool_store::{list_leases, read_leases, read_records, with_lease_lock, write_leases, ReadonlySlotMutation, ReadonlySlotNotLeasable, Records};
use crate::repo_coordinates::{slot_without_git_detail, SLOT_GIT_MARKER};
use crate::slot_snapshot::snapshot_slot_git;
use crate::sparse_checkout::{checkout_folders, index_gitlink_tags, require_clean_for_folders, require_sparse_git, require_tree_folders};
use crate::submodule_git::needs_submodule_update;
use crate::worktree_git::{
    current_branch_at, git_slot_numbers, is_dirty, is_valid_bare, list_git_worktrees, received, rollback_worktree,
    worktree_registered, SlotGit, SlotGitError,
};
use pm_core::exit::{EngineError, PmError};
use pm_core::identity_args::InvalidTaskName;
use pm_core::session_rules::SessionRole;
use pm_core::slot_git_rules::{apply_git_snapshot, normalize_folders, SKIP_WORKTREE_TAG};
use pm_core::verify_rules::{render, VerifyNotationError, VerifyValue};
use pm_core::worktree_records::{
    existing_slot_numbers, frozen_fallback_label, slot_for, slot_number_key, BareRepoMissing, CheckoutFailed, Lease, NeedsCreate,
    NotTaskOwner, ReconcileResult, RefreshRefused, ReleaseRefused, RemoveRefused, SessionRow, SlotFoldersRefused, SlotResolutionError,
    SubmoduleNotInSlot, SwitchRefused, TaskArchived, TaskBranchRefused, TaskEndRefused, TaskReopenRefused, Work, BRANCH_PRESERVED,
    LEASE_ROLE_READONLY, LEASE_ROLE_WORK, UNRECORDED_PRESERVED_REASONS,
};
use pm_pycompat::pyfmt::{py_repr_str, py_repr_str_list, py_strip};
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};

/// 대여 행 state.
pub(crate) const STATE_IDLE: &str = "idle";
pub(crate) const STATE_LEASED: &str = "leased";
pub(crate) const STATE_CREATING: &str = "creating";
/// 경고·거절에 싣는 git 받은 글의 글자 수(Python `str(out).strip()[:200]`).
pub(crate) const RECEIVED_EXCERPT_CHARS: usize = 200;
/// 슬롯 폴더를 담는 PM 홈 아래 폴더 이름(`work/<이름>`)과 그 홈의 대여 기록 파일 이름(`paths::leases_file`).
const SLOT_PARENT_FOLDER: &str = "work";
const LEASES_FILE_NAME: &str = "worktree-leases.json";

// ── 오류 형 ──────────────────────────────────────────────────────────────

/// Python 이 형을 정해 던지고 명령(R3-05·R3-06)이 잡아 안내하는 실패. 변형은 Python 예외 형과 하나씩 맞는다.
#[derive(Debug)]
pub enum SlotRefusal {
    NeedsCreate(NeedsCreate),
    ReleaseRefused(ReleaseRefused),
    NotTaskOwner(NotTaskOwner),
    RemoveRefused(RemoveRefused),
    BareRepoMissing(BareRepoMissing),
    CheckoutFailed(CheckoutFailed),
    RefreshRefused(RefreshRefused),
    SwitchRefused(SwitchRefused),
    TaskBranchRefused(TaskBranchRefused),
    SubmoduleNotInSlot(SubmoduleNotInSlot),
    SlotResolution(SlotResolutionError),
    TaskArchived(TaskArchived),
    TaskEndRefused(TaskEndRefused),
    TaskReopenRefused(TaskReopenRefused),
    InvalidTaskName(InvalidTaskName),
    ReadonlySlotMutation(ReadonlySlotMutation),
    ReadonlySlotNotLeasable(ReadonlySlotNotLeasable),
    /// R3-03 `SlotFoldersRefused`.
    Folders(SlotFoldersRefused),
    /// R3-03 `BranchParentError`(RuntimeError 하위).
    BranchParent(String),
    /// Python `RuntimeError`.
    Runtime(String),
    /// Python `ValueError`.
    Value(String),
    /// Python `KeyError`(글은 `str(KeyError(글))`, 따옴표가 붙는다).
    NoLease(String),
    /// Python `LookupError`.
    NoTodo(String),
    /// R3-01 `VerifyNotationError`.
    VerifyNotation(VerifyNotationError),
}

impl SlotRefusal {
    /// 검증 표기 오류면 그 사본(시험용).
    #[cfg(test)]
    pub(crate) fn clone_notation(&self) -> SlotRefusal {
        match self {
            SlotRefusal::VerifyNotation(error) => SlotRefusal::VerifyNotation(error.clone()),
            other => panic!("검증 표기 오류가 아니다: {other}"),
        }
    }

    /// Python `type(e).__name__`.
    pub fn type_name(&self) -> &'static str {
        match self {
            SlotRefusal::NeedsCreate(_) => NeedsCreate::TYPE_NAME,
            SlotRefusal::ReleaseRefused(_) => ReleaseRefused::TYPE_NAME,
            SlotRefusal::NotTaskOwner(_) => NotTaskOwner::TYPE_NAME,
            SlotRefusal::RemoveRefused(_) => RemoveRefused::TYPE_NAME,
            SlotRefusal::BareRepoMissing(_) => BareRepoMissing::TYPE_NAME,
            SlotRefusal::CheckoutFailed(_) => CheckoutFailed::TYPE_NAME,
            SlotRefusal::RefreshRefused(_) => RefreshRefused::TYPE_NAME,
            SlotRefusal::SwitchRefused(_) => SwitchRefused::TYPE_NAME,
            SlotRefusal::TaskBranchRefused(_) => TaskBranchRefused::TYPE_NAME,
            SlotRefusal::SubmoduleNotInSlot(_) => SubmoduleNotInSlot::TYPE_NAME,
            SlotRefusal::SlotResolution(_) => SlotResolutionError::TYPE_NAME,
            SlotRefusal::TaskArchived(_) => TaskArchived::TYPE_NAME,
            SlotRefusal::TaskEndRefused(_) => TaskEndRefused::TYPE_NAME,
            SlotRefusal::TaskReopenRefused(_) => TaskReopenRefused::TYPE_NAME,
            SlotRefusal::InvalidTaskName(_) => "InvalidTaskName",
            SlotRefusal::ReadonlySlotMutation(_) => ReadonlySlotMutation::TYPE_NAME,
            SlotRefusal::ReadonlySlotNotLeasable(_) => ReadonlySlotNotLeasable::TYPE_NAME,
            SlotRefusal::Folders(_) => SlotFoldersRefused::TYPE_NAME,
            SlotRefusal::BranchParent(_) => "BranchParentError",
            SlotRefusal::Runtime(_) => "실행 오류",
            SlotRefusal::Value(_) => "값 오류",
            SlotRefusal::NoLease(_) => "키 없음",
            SlotRefusal::NoTodo(_) => "값 오류",
            SlotRefusal::VerifyNotation(_) => VerifyNotationError::TYPE_NAME,
        }
    }
}

impl fmt::Display for SlotRefusal {
    /// Python `str(e)`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SlotRefusal::NeedsCreate(e) => e.fmt(f),
            SlotRefusal::ReleaseRefused(e) => e.fmt(f),
            SlotRefusal::NotTaskOwner(e) => e.fmt(f),
            SlotRefusal::RemoveRefused(e) => e.fmt(f),
            SlotRefusal::BareRepoMissing(e) => e.fmt(f),
            SlotRefusal::CheckoutFailed(e) => e.fmt(f),
            SlotRefusal::RefreshRefused(e) => e.fmt(f),
            SlotRefusal::SwitchRefused(e) => e.fmt(f),
            SlotRefusal::TaskBranchRefused(e) => e.fmt(f),
            SlotRefusal::SubmoduleNotInSlot(e) => e.fmt(f),
            SlotRefusal::SlotResolution(e) => e.fmt(f),
            SlotRefusal::TaskArchived(e) => e.fmt(f),
            SlotRefusal::TaskEndRefused(e) => e.fmt(f),
            SlotRefusal::TaskReopenRefused(e) => e.fmt(f),
            SlotRefusal::InvalidTaskName(e) => e.fmt(f),
            SlotRefusal::ReadonlySlotMutation(e) => e.fmt(f),
            SlotRefusal::ReadonlySlotNotLeasable(e) => e.fmt(f),
            SlotRefusal::Folders(e) => e.fmt(f),
            SlotRefusal::VerifyNotation(e) => e.fmt(f),
            SlotRefusal::NoLease(text) => f.write_str(&py_repr_str(text)),
            SlotRefusal::BranchParent(text) | SlotRefusal::Runtime(text) | SlotRefusal::Value(text) | SlotRefusal::NoTodo(text) => {
                f.write_str(text)
            }
        }
    }
}

/// 이 티켓 app 함수의 실패.
#[derive(Debug)]
pub enum SlotOpError {
    /// Python 이 형을 정해 던지고 명령이 잡아 안내하는 실패.
    Refused(SlotRefusal),
    /// 처리하지 못한 실패(Python traceback 자리). 명령은 `[엔진 오류] …` 와 종료 코드 1 로 쓴다.
    Pm(PmError),
}

impl SlotOpError {
    pub(crate) fn engine(kind: &str, detail: impl Into<String>) -> SlotOpError {
        SlotOpError::Pm(PmError::Engine(EngineError::new(kind, detail)))
    }

    /// 거절이면 그 값(시험·부르는 쪽 편의).
    pub fn refusal(&self) -> Option<&SlotRefusal> {
        match self {
            SlotOpError::Refused(refusal) => Some(refusal),
            SlotOpError::Pm(_) => None,
        }
    }

    /// 엔진 오류이면 그 값.
    pub fn engine_error(&self) -> Option<&EngineError> {
        match self {
            SlotOpError::Pm(PmError::Engine(error)) => Some(error),
            _ => None,
        }
    }

    /// 원인 줄을 붙인다. 거절이면 그 형 이름과 글의 엔진 오류로 바꿔 붙인다(되돌리기 실패를 숨기지 않는다).
    fn caused_by(self, cause: impl fmt::Display) -> SlotOpError {
        let engine = match self {
            SlotOpError::Refused(refusal) => EngineError::new(refusal.type_name(), refusal.to_string()),
            SlotOpError::Pm(PmError::Engine(error)) => error,
            SlotOpError::Pm(PmError::Reject(text)) => EngineError::new("실행 오류", text),
        };
        SlotOpError::Pm(PmError::Engine(engine.caused_by(cause)))
    }
}

impl fmt::Display for SlotOpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SlotOpError::Refused(refusal) => write!(f, "{}: {refusal}", refusal.type_name()),
            SlotOpError::Pm(PmError::Engine(error)) => write!(f, "{}: {}", error.kind, error.detail),
            SlotOpError::Pm(PmError::Reject(text)) => f.write_str(text),
        }
    }
}

impl From<SlotRefusal> for SlotOpError {
    fn from(refusal: SlotRefusal) -> Self {
        SlotOpError::Refused(refusal)
    }
}

impl From<SlotGitError> for SlotOpError {
    fn from(error: SlotGitError) -> Self {
        match error {
            SlotGitError::Refused(refused) => SlotOpError::Refused(SlotRefusal::Folders(refused)),
            SlotGitError::BranchParent(text) => SlotOpError::Refused(SlotRefusal::BranchParent(text)),
            SlotGitError::Engine(error) => SlotOpError::Pm(PmError::Engine(error)),
        }
    }
}

impl From<SlotValueError> for SlotOpError {
    fn from(error: SlotValueError) -> Self {
        match error {
            SlotValueError::Refused(refused) => SlotOpError::Refused(SlotRefusal::SlotResolution(refused)),
            SlotValueError::Engine(error) => SlotOpError::Pm(PmError::Engine(error)),
        }
    }
}

impl From<EngineError> for SlotOpError {
    fn from(error: EngineError) -> Self {
        SlotOpError::Pm(PmError::Engine(error))
    }
}

impl From<PmError> for SlotOpError {
    fn from(error: PmError) -> Self {
        SlotOpError::Pm(error)
    }
}

impl From<GitError> for SlotOpError {
    fn from(error: GitError) -> Self {
        SlotOpError::Pm(PmError::Engine(error.into()))
    }
}

impl From<FsError> for SlotOpError {
    fn from(error: FsError) -> Self {
        SlotOpError::Pm(PmError::Engine(error.into()))
    }
}

impl From<crate::lease_store::LeaseReadError> for SlotOpError {
    fn from(error: crate::lease_store::LeaseReadError) -> Self {
        SlotOpError::Pm(PmError::Engine(error.into()))
    }
}

/// 대여 기록 잠금 안에서 `body` 를 돌린다. 거절은 잠금을 놓은 뒤 그대로 올린다.
pub(crate) fn locked<T>(ctx: &Ctx, body: impl FnOnce() -> Result<T, SlotOpError>) -> Result<T, SlotOpError> {
    let mut refusal = None;
    let result = with_lease_lock(&ctx.home, || match body() {
        Ok(value) => Ok(Some(value)),
        Err(SlotOpError::Refused(refused)) => {
            refusal = Some(refused);
            Ok(None)
        }
        Err(SlotOpError::Pm(error)) => Err(error),
    });
    match result {
        Ok(Some(value)) => Ok(value),
        Ok(None) => Err(SlotOpError::Refused(refusal.expect("거절을 담았다"))),
        Err(error) => Err(SlotOpError::Pm(error)),
    }
}

// ── 슬롯 폴더와 fetch 경고 ───────────────────────────────────────────────

/// 슬롯 폴더 확인(설계 D2). 폴더가 없으면(없음·중간이 폴더 아님) None, 있으면 그 경로. 폴더는 있는데 `.git` 이 없으면 엔진
/// 오류(E1): git 이 위 폴더의 저장소를 슬롯으로 읽게 되므로 git 을 돌리지 않는다.
pub fn slot_worktree(ctx: &Ctx, slot: &str) -> Result<Option<PathBuf>, SlotOpError> {
    let path = slot_path(&ctx.home, slot);
    if !path_exists(&path)? {
        return Ok(None);
    }
    if !path_exists(&path.join(SLOT_GIT_MARKER))? {
        return Err(SlotOpError::engine("실행 오류", slot_without_git_detail(slot, &path)));
    }
    Ok(Some(path))
}

/// 슬롯 폴더 확인을 경로로(T-1124 `require_git_work_folder_at` 과 같은 규칙). `path`(절대 경로)를 링크를 풀어 자신과 위 폴더마다
/// 보고, 부모가 `<X>/work` 이면 `X` 를 PM 홈으로 보아 그 홈 대여 기록에 `work/<이름>` 행이 있는지 본다. 있으면 `slot_worktree` 와
/// 같은 판정(폴더가 있고 `.git` 이 없으면 엔진 오류)을 하고 끝낸다. 맞는 행이 없으면(PM 홈 자신, 슬롯 아닌 폴더) 판정하지
/// 않는다. git 을 부르지 않는다. 대여 기록 손상은 엔진 오류다.
pub fn slot_worktree_at(path: &Path) -> Result<(), SlotOpError> {
    let resolved = crate::paths::resolve_lenient(path)?;
    for folder in resolved.ancestors() {
        let (Some(parent), Some(name)) = (folder.parent(), folder.file_name()) else { continue };
        if parent.file_name().is_none_or(|work| work != SLOT_PARENT_FOLDER) {
            continue;
        }
        let Some(home_root) = parent.parent() else { continue };
        let slot = format!("{}/{}", SLOT_PARENT_FOLDER, name.to_string_lossy());
        let leases = home_root.join(".project_manager").join(".local").join(LEASES_FILE_NAME);
        let (_, rows) = crate::lease_store::read_lease_rows_status(&leases)?;
        let leased = rows.iter().any(|row| {
            row.get("slot").and_then(pm_pycompat::pyjson::JValue::as_str).map(pm_core::identity_args::normalize_slot_value)
                == Some(slot.clone())
        });
        if !leased {
            continue;
        }
        if path_exists(folder)? && !path_exists(&folder.join(SLOT_GIT_MARKER))? {
            return Err(SlotOpError::engine("실행 오류", slot_without_git_detail(&slot, folder)));
        }
        return Ok(());
    }
    Ok(())
}

/// `fetch origin` 실패 때 대신 쓰는 기준과 경고 꼬리.
#[derive(Clone, Copy, Debug)]
pub enum FetchFallback<'a> {
    /// 슬롯 만들기(공용 저장소에서 fetch).
    CreateSlot { bare: &'a Path, base: &'a str, readonly: bool, slot: &'a str },
    /// readonly 슬롯 갱신.
    Refresh { slot: &'a str, base: &'a str },
    /// 재배치.
    Rebase { slot: &'a str, parent: &'a str },
    /// 저장소 등록(`repo add`)의 bare 설정(R3-05, PM 확인 P1).
    RepoAdd { bare: &'a Path },
    /// 부트스트랩 최신 맞추기(R5-04, P7·PM 판단 K2). 경고 줄을 쓰지 않고(보고의 "⚠ fetch 실패" 가 알린다), 시간 초과도 fetch
    /// 실패와 같게 Ok(false) 다(네트워크가 멈춘 곳에서도 세션을 연다).
    Freshness,
}

/// 받은 글(표준 출력 뒤 표준 오류)의 앞뒤 공백을 떼고 앞 200 글자.
pub(crate) fn received_excerpt(output: &crate::git::GitOutput) -> String {
    py_strip(&received(output)).chars().take(RECEIVED_EXCERPT_CHARS).collect()
}

/// 설계 U1. `git fetch origin` 의 종료 코드가 0 이 아니면 Python 과 같은 경고를 표준 오류에 쓰고 Ok(false). 시간 초과·git 없음·
/// 띄우기 실패는 엔진 오류다. 이 티켓에서 git 실패를 경고로 바꾸는 유일한 함수다.
pub fn fetch_origin_or_warn(ctx: &Ctx, git: &SlotGit, fallback: FetchFallback) -> Result<bool, SlotOpError> {
    let output = match git.run(&["fetch", "origin"]) {
        Err(GitError::Timeout { .. }) if matches!(fallback, FetchFallback::Freshness) => return Ok(false),
        result => result?,
    };
    if output.code == 0 {
        return Ok(true);
    }
    let (code, excerpt) = (output.code, received_excerpt(&output));
    let warning = match fallback {
        FetchFallback::CreateSlot { bare, base, readonly, slot } => {
            let tail = if readonly {
                format!(
                    "에서 readonly 슬롯을 detach 한다 — 네트워크가 돌아오면 `pm worktree refresh {slot}` 으로 맞춘다 (fail-soft)."
                )
            } else {
                "에서 슬롯을 시작한다 — 네트워크 복구 후 새 슬롯은 origin 최신에서 시작한다 (fail-soft).".to_string()
            };
            format!(
                "[경고] `git -C {} fetch origin` 실패 (rc={code}): {excerpt}\n  {}{tail}",
                display(bare),
                frozen_fallback_label(base)
            )
        }
        FetchFallback::Refresh { slot, base } => format!(
            "[경고] 슬롯 {slot} `git fetch origin` 실패 (rc={code}): {excerpt}\n  {}로 detach 이동한다 — 네트워크 복구 후 재-refresh 하라 \
             (fail-soft).",
            frozen_fallback_label(base)
        ),
        FetchFallback::Rebase { slot, parent } => format!(
            "[경고] 슬롯 {slot} `git fetch origin` 실패 (rc={code}): {excerpt}\n  {}로 rebase 를 시도한다 — 네트워크 복구 후 재시도 권장 \
             (fail-soft).",
            frozen_fallback_label(parent)
        ),
        FetchFallback::RepoAdd { bare } => format!(
            "[경고] bare `git -C {} fetch origin` 실패 (rc={code}): {excerpt}\n  refspec 은 설정됨 — 네트워크 복구 후 `git -C <bare> fetch \
             origin` 으로 origin/* 채우면 라이브 시험 통과 조건의 baseline(origin/main)이 해소된다.",
            display(bare)
        ),
        FetchFallback::Freshness => return Ok(false),
    };
    ctx.out.err_line(&warning);
    Ok(false)
}

// ── 공통 ─────────────────────────────────────────────────────────────────

/// 잠금 안 대여 행 읽기.
fn read_rows(ctx: &Ctx) -> Result<Vec<Lease>, SlotOpError> {
    Ok(read_leases(&ctx.home)?)
}

fn write_rows(ctx: &Ctx, leases: &[Lease]) -> Result<(), SlotOpError> {
    Ok(write_leases(&ctx.home, leases)?)
}

/// `repo {repo!r}` — 폴더 정규화의 대상 표기.
fn repo_target(repo: &str) -> String {
    format!("repo {}", py_repr_str(repo))
}

/// 슬롯 폴더 정규화(Python `_normalize_folders`).
fn normalized_folders(folders: Option<&[String]>, repo: &str) -> Result<Option<Vec<String>>, SlotOpError> {
    match folders {
        None => Ok(None),
        Some(folders) => normalize_folders(folders, &repo_target(repo)).map(Some).map_err(|refused| SlotRefusal::Folders(refused).into()),
    }
}

/// `release`·`force_release`·`end_task` 의 반납 꼴(state idle, session 빈 글, git 없음, bound 거짓, 고치는 중인 파일과 기다리는 리뷰 없음).
pub(crate) fn mark_released(lease: &mut Lease) {
    lease.state = STATE_IDLE.to_string();
    lease.session = String::new();
    lease.git = None;
    lease.bound = false;
    lease.editing.clear();
    lease.waiting.clear();
}

/// 슬롯 폴더가 있으면 커밋 안 한 변경이 있는가(`.git` 없는 폴더는 E1).
pub(crate) fn slot_dirty(ctx: &Ctx, slot: &str) -> Result<bool, SlotOpError> {
    match slot_worktree(ctx, slot)? {
        Some(path) => Ok(is_dirty(&SlotGit::new(ctx.git, ctx.env, &path)?)?),
        None => Ok(false),
    }
}

// ── 대여·반납 ────────────────────────────────────────────────────────────

/// `alloc(home, repo, owner_task=, folders=)` — 그 저장소의 idle 슬롯 가운데 번호가 가장 작은 것(번호 없는 행은 뒤)을 task 명의로
/// 빌린다. 폴더가 없는 후보는 건너뛰고, 후보가 없으면 `NeedsCreate`. Python 의 `branch`·`resume` 갈래는 옮기지 않는다(설계 P13).
pub fn alloc(ctx: &Ctx, repo: &str, owner_task: &str, folders: Option<&[String]>) -> Result<Lease, SlotOpError> {
    if owner_task.is_empty() {
        return Err(SlotRefusal::Value("alloc: owner_task(task 명의)가 필요하다 — 세션 명의 대여는 없다".to_string()).into());
    }
    let folders = normalized_folders(folders, repo)?;
    locked(ctx, || {
        let mut leases = read_rows(ctx)?;
        let mut idle: Vec<(Option<u64>, usize)> = Vec::new();
        for (index, lease) in leases.iter().enumerate() {
            if lease.repo == repo && lease.state == STATE_IDLE {
                idle.push((slot_number_key(repo, lease)?, index));
            }
        }
        idle.sort_by_key(|(number, _)| (number.is_none(), *number));
        for (_, index) in idle {
            let slot = leases[index].slot.clone();
            let Some(path) = slot_worktree(ctx, &slot)? else { continue };
            if let Some(folders) = &folders {
                let git = SlotGit::new(ctx.git, ctx.env, &path)?;
                require_sparse_git(&git, &slot)?;
                require_tree_folders(&git, folders, "HEAD", &slot)?;
                require_clean_for_folders(&git, &slot)?;
            }
            apply_slot_folders(ctx, &slot, folders.as_deref())?;
            let snapshot = snapshot_slot_git(ctx, &slot)?;
            let lease = &mut leases[index];
            lease.state = STATE_LEASED.to_string();
            lease.session = owner_task.to_string();
            lease.started = now_utc(ctx.clock);
            lease.bound = false;
            apply_git_snapshot(lease, snapshot, None);
            let leased = lease.clone();
            write_rows(ctx, &leases)?;
            return Ok(leased);
        }
        Err(SlotRefusal::NeedsCreate(NeedsCreate { repo: repo.to_string() }).into())
    })
}

/// 행이 없을 때의 `KeyError` 글.
pub(crate) fn no_lease(slot: &str) -> SlotOpError {
    SlotRefusal::NoLease(format!("no lease for slot {}", py_repr_str(slot))).into()
}

/// 이 폴더에서 끝나지 않은 리뷰(대상, 맡은 이름). 열린 것과 전체 시험을 기다리는 것을 함께 본다.
pub fn open_reviews<'r>(records: &'r Records, lease: &'r Lease) -> Vec<(&'r str, &'r str)> {
    let reviewer = SessionRole::CodeReviewer.as_str();
    let open = works_on(records, lease).filter(|(_, work)| work.role == reviewer).map(|(row, work)| (work.target(), row.name.as_str()));
    let mut found: Vec<(&str, &str)> = open.chain(lease.waiting.iter().map(|waiting| (waiting.cluster.as_str(), waiting.name.as_str()))).collect();
    found.dedup();
    found
}

/// 끝나지 않은 리뷰들의 글과 거두는 명령. `task` 가 맡긴 것이다.
pub(crate) fn reviews_text(reviews: &[(&str, &str)], task: &str) -> String {
    let open: Vec<String> = reviews.iter().map(|(target, reviewer)| format!("{target} ({reviewer})")).collect();
    let mut commands: Vec<String> = Vec::new();
    for (_, reviewer) in reviews {
        let command = format!("`pm session end {reviewer} --task {task} --force`");
        if !commands.contains(&command) {
            commands.push(command);
        }
    }
    format!("{}. 기다리거나 먼저 거둔다: {}", open.join(", "), commands.join(", "))
}

fn works_on<'r>(records: &'r Records, lease: &'r Lease) -> impl Iterator<Item = (&'r SessionRow, &'r Work)> {
    records.sessions.iter().flat_map(|row| row.work.iter().map(move |work| (row, work))).filter(|(_, work)| work.slot.as_ref() == Some(&lease.slot))
}

/// 이 폴더를 쓰는 중인 까닭. `own` 이 표시한 파일은 세지 않는다.
pub fn slot_in_use(records: &Records, lease: &Lease, own: Option<u64>, lock_held: bool) -> Option<String> {
    if let Some((row, work)) = works_on(records, lease).next() {
        return Some(format!("{} 가 맡은 {} 의 일이 열려 있다", row.name, work.target()));
    }
    if let Some(waiting) = lease.waiting.first() {
        return Some(format!("{} 의 리뷰가 전체 시험을 기다린다", waiting.cluster));
    }
    let editing: Vec<&str> = lease.editing.iter().filter(|(_, id)| Some(*id) != own).map(|(path, _)| path.as_str()).collect();
    if !editing.is_empty() {
        return Some(format!("고치는 중인 파일이 있다 ({})", editing.join(", ")));
    }
    lock_held.then(|| "제출이나 시험, 종결이 쓰는 중이다".to_string())
}

/// 끝나지 않은 리뷰가 있어 돌려주거나 지울 수 없는 까닭. 돌려주면 다음에 빌린 task 의 PM 이 그 결과를 받는다.
fn review_refusal(records: &Records, lease: &Lease) -> Option<SlotOpError> {
    let reviews = open_reviews(records, lease);
    (!reviews.is_empty()).then(|| kept(format!("{} 에 task {} 이 맡긴 리뷰가 끝나지 않았다: {}", lease.slot, lease.session, reviews_text(&reviews, &lease.session))))
}

/// `by` 가 부른 반납을 받을 수 없는 까닭. 등록된 세션이면 자기 task 의 쉬는 폴더만 돌려준다. None 은 사용자의 터미널과 관리자 앱이다.
fn return_refusal(ctx: &Ctx, records: &Records, lease: &Lease, by: Option<&SessionRow>) -> Result<Option<SlotOpError>, SlotOpError> {
    let slot = &lease.slot;
    if let Some(row) = by.filter(|row| !lease.session.is_empty() && lease.session != row.task) {
        return Ok(Some(kept(format!(
            "{slot} 은 task {} 이 빌린 폴더다. 이 세션은 {} 이다. 그 task 의 PM 이 돌려주거나, 사용자가 터미널에서 `pm config release {slot}` 을 부른다",
            lease.session,
            if row.task.is_empty() { row.name.clone() } else { format!("task {} 의 {}", row.task, row.name) }
        ))));
    }
    if let Some(refusal) = review_refusal(records, lease) {
        return Ok(Some(refusal));
    }
    let Some(row) = by else { return Ok(None) };
    let Some(reason) = slot_in_use(records, lease, Some(row.id), lock_is_held(&slot_lock_file(&ctx.home, slot))?) else { return Ok(None) };
    let then = works_on(records, lease).next().map_or("끝난 뒤에 다시 부른다".to_string(), |(row, _)| format!("끝나기를 기다리거나 먼저 거둔다: `pm session end {} --force`", row.name));
    Ok(Some(kept(format!("{slot} 을 쓰는 중이다. {reason}. {then}"))))
}

fn kept(text: String) -> SlotOpError {
    SlotOpError::Pm(PmError::Reject(format!("멈춤: {text}")))
}

/// `release(home, slot, owner_task=)` — readonly 거절, 부른 세션과 리뷰의 확인, (명의를 주면) 명의 확인, 커밋 안 한 변경 거절 뒤 idle 로 반납한다.
pub fn release(ctx: &Ctx, slot: &str, owner_task: Option<&str>, by: Option<&SessionRow>) -> Result<Lease, SlotOpError> {
    locked(ctx, || {
        let records = read_records(&ctx.home)?;
        let mut leases = records.leases.clone();
        let Some(index) = leases.iter().position(|lease| lease.slot == slot) else { return Err(no_lease(slot)) };
        let target = &leases[index];
        if target.role == LEASE_ROLE_READONLY {
            return Err(SlotRefusal::ReadonlySlotNotLeasable(ReadonlySlotNotLeasable::new(slot, "release")).into());
        }
        if let Some(owner) = owner_task.filter(|owner| *owner != target.session) {
            return Err(SlotRefusal::NotTaskOwner(NotTaskOwner {
                slot: slot.to_string(),
                task: owner.to_string(),
                holder: target.session.clone(),
            })
            .into());
        }
        if let Some(refusal) = return_refusal(ctx, &records, target, by)? {
            return Err(refusal);
        }
        if slot_dirty(ctx, slot)? {
            return Err(SlotRefusal::ReleaseRefused(ReleaseRefused { slot: slot.to_string() }).into());
        }
        mark_released(&mut leases[index]);
        let released = leases[index].clone();
        write_rows(ctx, &leases)?;
        Ok(released)
    })
}

/// `force_release(home, slot)` — 터미널에서는 명의를 보지 않고 idle 로. 행이 없으면 None. readonly 와 커밋 안 한 변경, `release` 가 보는 부른 세션과 리뷰의
/// 거절은 그대로다.
pub fn force_release(ctx: &Ctx, slot: &str, by: Option<&SessionRow>) -> Result<Option<Lease>, SlotOpError> {
    locked(ctx, || {
        let records = read_records(&ctx.home)?;
        let mut leases = records.leases.clone();
        let Some(index) = leases.iter().position(|lease| lease.slot == slot) else { return Ok(None) };
        if leases[index].role == LEASE_ROLE_READONLY {
            return Err(SlotRefusal::ReadonlySlotNotLeasable(ReadonlySlotNotLeasable::new(slot, "force-release")).into());
        }
        if let Some(refusal) = return_refusal(ctx, &records, &leases[index], by)? {
            return Err(refusal);
        }
        if slot_dirty(ctx, slot)? {
            return Err(SlotRefusal::ReleaseRefused(ReleaseRefused { slot: slot.to_string() }).into());
        }
        mark_released(&mut leases[index]);
        let released = leases[index].clone();
        write_rows(ctx, &leases)?;
        Ok(Some(released))
    })
}

// ── 지우기 ───────────────────────────────────────────────────────────────

/// `RemoveResult` — 지운 슬롯과 그 브랜치 처리.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoveResult {
    pub slot: String,
    pub branch: Option<String>,
    pub branch_deletion: Option<BranchDeletion>,
    pub tree_cleaned: bool,
    /// `force` 로 넘긴 활성 대여의 원래 state(idle 이면 None).
    pub forced_state: Option<String>,
}

/// 대여 행이 없는 `work/<저장소>_<N>` 이 그 저장소의 작업 폴더로 등록돼 있으면 저장소의 이름.
fn unleased_repo(ctx: &Ctx, slot: &str) -> Result<Option<String>, SlotOpError> {
    let Some((repo, _)) = slot.strip_prefix("work/").and_then(|name| name.rsplit_once('_')) else { return Ok(None) };
    let (bare, path) = (bare_repo_path(&ctx.home, repo), slot_path(&ctx.home, slot));
    if !is_pool_worktree_slot(&ctx.home, slot)? || !path_exists(&bare)? {
        return Ok(None);
    }
    Ok(worktree_registered(&ctx.home, &SlotGit::new(ctx.git, ctx.env, &bare)?, &path)?.then(|| repo.to_string()))
}

/// `remove_slot(home, slot, force=, acked_branches=)` — 대여 확인, 등록 확인, 커밋 안 한 변경 확인 뒤 `worktree remove --force`,
/// `worktree prune`, 브랜치 판정(보존이면 보존 기록), 행 지우기. 끝나지 않은 리뷰가 있으면 `force` 로도 지우지 않는다. 행도 git 의 작업 폴더도 없으면 None. `worktree prune` 실패는 엔진 오류(설계 D11).
pub fn remove_slot(ctx: &Ctx, slot: &str, force: bool, acked_branches: &BTreeSet<String>) -> Result<Option<RemoveResult>, SlotOpError> {
    locked(ctx, || {
        let records = read_records(&ctx.home)?;
        let mut leases = records.leases.clone();
        if let Some(refusal) = records.lease(slot).and_then(|lease| review_refusal(&records, lease)) {
            return Err(refusal);
        }
        let leased = leases.iter().find(|lease| lease.slot == slot).map(|lease| (lease.repo.clone(), lease.state.clone()));
        // 대여 행을 잃은 작업 폴더도 git 의 목록에 있으면 같은 확인으로 지운다.
        let Some((repo, state)) = leased.map_or_else(|| Ok::<_, SlotOpError>(unleased_repo(ctx, slot)?.map(|repo| (repo, STATE_IDLE.to_string()))), |found| Ok(Some(found)))? else { return Ok(None) };
        let forced_state = (state != STATE_IDLE).then(|| state.clone());
        if let Some(state) = forced_state.as_ref().filter(|_| !force) {
            return Err(SlotRefusal::RemoveRefused(RemoveRefused {
                slot: slot.to_string(),
                reason: "active-lease".to_string(),
                state: Some(state.clone()),
                path: None,
            })
            .into());
        }
        let path = slot_path(&ctx.home, slot);
        let bare_git = SlotGit::new(ctx.git, ctx.env, &bare_repo_path(&ctx.home, &repo))?;
        let drop_row = |leases: &mut Vec<Lease>| -> Result<(), SlotOpError> {
            leases.retain(|lease| lease.slot != slot);
            write_rows(ctx, leases)
        };
        // 그 슬롯의 시험 사본은 거절할 것을 모두 본 뒤 가장 먼저 지운다. 지우지 못하면 슬롯과 기록이 그대로라 다시 부르면 처음부터 이어 간다.
        let drop_copy = || crate::test_copy::remove(&ctx.home, slot);
        if !path_exists(&path)? {
            drop_copy()?;
            bare_git.run_checked(&["worktree", "prune"])?;
            drop_row(&mut leases)?;
            return Ok(Some(RemoveResult { slot: slot.to_string(), branch: None, branch_deletion: None, tree_cleaned: false, forced_state }));
        }
        if !worktree_registered(&ctx.home, &bare_git, &path)? {
            if !is_pool_worktree_slot(&ctx.home, slot)? {
                return Err(SlotRefusal::Runtime(format!(
                    "slot {} 은 git worktree 등록이 없고 그 경로({})는 pool 슬롯 자리도 아니다 — 지울 등록도 지울 자리도 없어 아무것도 하지 \
                     않았다(슬롯 대여 기록/트리 미변경).",
                    py_repr_str(slot),
                    display(&path)
                ))
                .into());
            }
            return Err(SlotRefusal::RemoveRefused(RemoveRefused {
                slot: slot.to_string(),
                reason: "unregistered-tree".to_string(),
                state: None,
                path: Some(path),
            })
            .into());
        }
        // 등록은 있어도 `.git` 이 없는 폴더에서는 git 이 위 폴더의 저장소를 읽으므로 슬롯 git 을 만들기 전에 멈춘다(E1).
        slot_worktree(ctx, slot)?;
        let slot_git = SlotGit::new(ctx.git, ctx.env, &path)?;
        if is_dirty(&slot_git)? {
            return Err(SlotRefusal::RemoveRefused(RemoveRefused {
                slot: slot.to_string(),
                reason: "dirty".to_string(),
                state: None,
                path: None,
            })
            .into());
        }
        let branch = current_branch_at(&slot_git)?;
        let path_text = display(&path);
        drop_copy()?;
        let removed = bare_git.run(&["worktree", "remove", "--force", &path_text])?;
        let mut tree_cleaned = false;
        if removed.code != 0 {
            if worktree_registered(&ctx.home, &bare_git, &path)? {
                return Err(SlotRefusal::Runtime(format!(
                    "git worktree remove failed for {} (rc={}, out={}) — git 등록·슬롯 대여 기록·브랜치가 그대로다.",
                    py_repr_str(slot),
                    removed.code,
                    py_repr_str(&received(&removed))
                ))
                .into());
            }
            tree_cleaned = path_exists(&path)?;
            force_rmtree(&path)?;
        }
        bare_git.run_checked(&["worktree", "prune"])?;
        let mut branch_deletion = None;
        if let Some(branch) = &branch {
            let deletion = delete_branch_by_rule(&ctx.home, &bare_git, branch, &repo, acked_branches)?;
            if deletion.action == BRANCH_PRESERVED && !UNRECORDED_PRESERVED_REASONS.contains(&deletion.reason.as_str()) {
                record_preserved_branch(&bare_git, ctx.clock, branch, slot, &deletion.reason)?;
            }
            branch_deletion = Some(deletion);
        }
        drop_row(&mut leases)?;
        Ok(Some(RemoveResult { slot: slot.to_string(), branch, branch_deletion, tree_cleaned, forced_state }))
    })
}

// ── 만들기 ───────────────────────────────────────────────────────────────

/// `create_slot` 의 인자.
#[derive(Clone, Copy, Debug)]
pub struct CreateSlot<'a> {
    pub repo: &'a str,
    pub base: &'a str,
    pub owner_task: Option<&'a str>,
    pub readonly: bool,
    pub folders: Option<&'a [String]>,
}

/// `create_slot(home, repo, base=, owner_task=, readonly=, folders=)` — 새 슬롯을 만든다(사용자 승인 뒤). task 명의면 그 task 의
/// leased, readonly 면 무소유 공유 슬롯, 그 밖은 무소유 idle. 순서는 설계 5.3절, 도중 실패는 6.1절(만든 작업 폴더를 되돌리고 임시
/// 행을 지운다. 되돌리기·임시 행 지우기 실패는 원래 오류의 원인 줄).
pub fn create_slot(ctx: &Ctx, request: &CreateSlot) -> Result<Lease, SlotOpError> {
    let CreateSlot { repo, base, owner_task, readonly, folders } = *request;
    if folders.is_some() && readonly {
        return Err(SlotRefusal::Value("create_slot: readonly 와 folders 는 함께 쓸 수 없다".to_string()).into());
    }
    let folders = normalized_folders(folders, repo)?;
    if owner_task.is_some() && readonly {
        return Err(SlotRefusal::Value(
            "create_slot: owner_task 와 readonly 는 상호배타다 — readonly 공유 슬롯은 무소유(session 없음·배타 대여 없음)라 task 명의 \
             대여 대상이 아니다."
                .to_string(),
        )
        .into());
    }
    if base.is_empty() {
        return Err(SlotRefusal::Value(format!(
            "create_slot: repo {} 등록에 base 브랜치가 없다 — 슬롯을 어느 커밋에서 시작할지 정할 수 없다. areas.md 의 그 repo base 를 \
             채운 뒤 다시 실행하라.",
            py_repr_str(repo)
        ))
        .into());
    }
    let bare = bare_repo_path(&ctx.home, repo);
    if !path_exists(&bare)? {
        return Err(SlotRefusal::BareRepoMissing(BareRepoMissing { repo: repo.to_string(), bare_path: bare, broken: false }).into());
    }
    let bare_git = SlotGit::new(ctx.git, ctx.env, &bare)?;
    if !is_valid_bare(ctx.git, &bare, &bare, bare_git.timeout)? {
        return Err(SlotRefusal::BareRepoMissing(BareRepoMissing { repo: repo.to_string(), bare_path: bare, broken: true }).into());
    }
    locked(ctx, || {
        let mut leases = read_rows(ctx)?;
        let mut used = existing_slot_numbers(repo, &leases)?;
        used.extend(git_slot_numbers(ctx, repo)?);
        let number = (1..).find(|n| !used.contains(n)).expect("빈 번호");
        let slot = slot_for(repo, number);
        let path = slot_path(&ctx.home, &slot);
        let provisional = Lease {
            slot: slot.clone(),
            repo: repo.to_string(),
            session: owner_task.unwrap_or_default().to_string(),
            started: now_utc(ctx.clock),
            state: STATE_CREATING.to_string(),
            git: None,
            role: LEASE_ROLE_WORK.to_string(),
            bound: false,
            verify: None,
            editing: Vec::new(),
            waiting: Vec::new(),
            extra: Vec::new(),
        };
        let mut progress = CreateProgress { provisional_recorded: folders.is_none(), worktree_created: false };
        if progress.provisional_recorded {
            leases.push(provisional.clone());
            write_rows(ctx, &leases)?;
        }
        let steps = CreateSteps { ctx, repo, base, readonly, owner_task, folders: folders.as_deref(), bare: &bare, bare_git: &bare_git, slot: &slot, path: &path };
        match steps.run(&mut leases, provisional, &mut progress) {
            Ok(lease) => Ok(lease),
            Err(error) => Err(clean_up_failed_create(ctx, repo, &slot, &path, &mut leases, &progress, error)),
        }
    })
}

/// 슬롯 만들기 도중 상태(되돌리기 대상).
struct CreateProgress {
    provisional_recorded: bool,
    worktree_created: bool,
}

/// 슬롯 만들기의 잠금 안 단계(임시 행 쓰기 뒤).
struct CreateSteps<'a> {
    ctx: &'a Ctx<'a>,
    repo: &'a str,
    base: &'a str,
    readonly: bool,
    owner_task: Option<&'a str>,
    folders: Option<&'a [String]>,
    bare: &'a Path,
    bare_git: &'a SlotGit<'a>,
    slot: &'a str,
    path: &'a Path,
}

impl CreateSteps<'_> {
    fn run(&self, leases: &mut Vec<Lease>, provisional: Lease, progress: &mut CreateProgress) -> Result<Lease, SlotOpError> {
        let ctx = self.ctx;
        let fallback = FetchFallback::CreateSlot { bare: self.bare, base: self.base, readonly: self.readonly, slot: self.slot };
        let fetched = fetch_origin_or_warn(ctx, self.bare_git, fallback)?;
        let remote = format!("origin/{}", self.base);
        let git_ref = if fetched && self.bare_git.ref_exists(&format!("refs/remotes/{remote}"))? { remote } else { self.base.to_string() };
        if let Some(folders) = self.folders {
            require_sparse_git(self.bare_git, self.slot)?;
            require_tree_folders(self.bare_git, folders, &git_ref, self.slot)?;
            leases.push(provisional);
            write_rows(ctx, leases)?;
            progress.provisional_recorded = true;
        }
        let work = work_dir(&ctx.home);
        let work_name = work.file_name().expect("work 폴더 이름").to_string_lossy().into_owned();
        ensure_pool_dir_ignored(&ctx.home.root, &work_name).map_err(EngineError::from)?;
        let path_text = display(self.path);
        let mut add_args = vec!["worktree", "add"];
        if self.folders.is_some() {
            add_args.push("--no-checkout");
        }
        add_args.extend(["--detach", "--", path_text.as_str(), git_ref.as_str()]);
        let git_timeout = env_git_timeout(ctx.env, GIT_TIMEOUT_VAR, WORKTREE_GIT_TIMEOUT_DEFAULT)?;
        let code = ctx.git.run_interactive(self.bare, &add_args, ctx.out.child_streams()?, git_timeout).map_err(|error| limited_by(error, GIT_TIMEOUT_VAR))?;
        if code != 0 {
            return Err(self.add_failure(code));
        }
        progress.worktree_created = true;
        if let Some(folders) = self.folders {
            checkout_folders(ctx, self.slot, self.path, folders)?;
        }
        self.init_submodules()?;
        let index = leases.iter().position(|lease| lease.slot == self.slot).expect("임시 행을 썼다");
        let snapshot = snapshot_slot_git(ctx, self.slot)?;
        let lease = &mut leases[index];
        lease.state = STATE_LEASED.to_string();
        if self.readonly {
            lease.session = String::new();
            lease.role = LEASE_ROLE_READONLY.to_string();
        } else if self.owner_task.is_none() {
            lease.state = STATE_IDLE.to_string();
            lease.session = String::new();
        }
        apply_git_snapshot(lease, snapshot, Some(self.base));
        let created = lease.clone();
        write_rows(ctx, leases)?;
        Ok(created)
    }

    /// `worktree add` 실패의 `RuntimeError`. 안내는 공용 저장소 상태와 작업 폴더 목록·경로 상태로 가른다(설계 8장, git 글을 읽지
    /// 않는다).
    fn add_failure(&self, code: i32) -> SlotOpError {
        let ctx = self.ctx;
        let repo = self.repo;
        let hints = || -> Result<String, SlotOpError> {
            let mut hint = String::new();
            if !is_valid_bare(ctx.git, self.bare, self.bare, self.bare_git.timeout)? {
                hint.push_str(&format!(
                    "`.repos/{repo}.git` 가 유효 bare 가 아니다(부분/깨진 bare 가능성) — 수동 삭제 후 `pm config repo add {repo}` 로 \
                     재hydrate 하라. "
                ));
            }
            if worktree_registered(&ctx.home, self.bare_git, self.path)? {
                hint.push_str(&format!(
                    "경로 `{}` 에 worktree 가 이미 등록돼 있다(orphan·중단된 create/수동 add 잔존 가능성) — `pm config status` 로 \
                     orphan/stale 을 확인하고 정리(worktree prune 또는 수동 삭제)하라. ",
                    display(self.path)
                ));
            } else if path_present(self.path)? {
                hint.push_str(&format!(
                    "경로 `{}` 에 등록 없는 폴더가 이미 있다. 안의 파일을 확인하고 사용자가 지운 뒤 다시 만든다. ",
                    display(self.path)
                ));
            }
            Ok(hint)
        };
        let failure = |hint: &str| {
            format!("git worktree add failed for {} (rc={code}, out=''). {hint}", py_repr_str(self.slot)).trim_end().to_string()
        };
        match hints() {
            Ok(hint) => SlotRefusal::Runtime(failure(&hint)).into(),
            Err(error) => error.caused_by(format!("실행 오류: {}", failure(""))),
        }
    }

    /// 대화형 `submodule update --init --recursive --force [-- 보이는 submodule]`(3,600초). 폴더 지정 슬롯은 꺼낸 gitlink 만.
    /// 할 일이 없으면 부르지 않는다.
    fn init_submodules(&self) -> Result<(), SlotOpError> {
        let ctx = self.ctx;
        let git = SlotGit::new(ctx.git, ctx.env, self.path)?;
        let mut args: Vec<String> = ["submodule", "update", "--init", "--recursive", "--force"].map(String::from).to_vec();
        if self.folders.is_some() {
            let tags = index_gitlink_tags(&git, self.slot, None)?;
            let shown: Vec<String> = tags.into_iter().filter(|(_, tag)| tag != SKIP_WORKTREE_TAG).map(|(sub, _)| sub).collect();
            if shown.is_empty() {
                return Ok(());
            }
            args.push("--".to_string());
            args.extend(shown);
        } else if !needs_submodule_update(&git)? {
            return Ok(());
        }
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        let timeout = env_git_timeout(ctx.env, SUBMODULE_TIMEOUT_VAR, SUBMODULE_GIT_TIMEOUT_DEFAULT)?;
        let code = ctx.git.run_interactive(self.path, &argv, ctx.out.child_streams()?, timeout).map_err(|error| limited_by(error, SUBMODULE_TIMEOUT_VAR))?;
        if code != 0 {
            return Err(SlotRefusal::Runtime(format!(
                "git submodule init failed for {}: rc={code}, argv={}, out=''",
                py_repr_str(self.slot),
                py_repr_str_list(&args)
            ))
            .into());
        }
        Ok(())
    }
}

/// 경로에 무엇이 있는가(링크 자체 포함). 없음·중간이 폴더 아님만 거짓, 그 밖의 OS 오류는 엔진 오류.
fn path_present(path: &Path) -> Result<bool, SlotOpError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(FsError::io(error, path).into()),
    }
}

/// 슬롯 만들기 실패의 정리 — 만든 작업 폴더 되돌리기, 임시 행 지우기. 둘의 실패는 원래 오류의 원인 줄이다.
fn clean_up_failed_create(
    ctx: &Ctx,
    repo: &str,
    slot: &str,
    path: &Path,
    leases: &mut Vec<Lease>,
    progress: &CreateProgress,
    error: SlotOpError,
) -> SlotOpError {
    let mut error = error;
    if progress.worktree_created {
        if let Err(rollback) = rollback_worktree(ctx, repo, path) {
            for line in EngineError::from(rollback).lines() {
                error = error.caused_by(line);
            }
        }
    }
    if progress.provisional_recorded {
        leases.retain(|lease| lease.slot != slot);
        if let Err(cleanup) = write_rows(ctx, leases) {
            error = error.caused_by(format!("임시 행({slot}, creating)을 지우지 못했다: {cleanup}"));
        }
    }
    error
}

// ── 대조·정리·검증 값 ────────────────────────────────────────────────────

/// `reconcile_worktrees(home)` — 대여 기록과 git 작업 폴더 목록의 어긋남(조회만). 목록 조회 실패는 엔진 오류(설계 G20).
pub fn reconcile_worktrees(ctx: &Ctx) -> Result<ReconcileResult, SlotOpError> {
    let leases = list_leases(&ctx.home)?;
    let slot_trees: Vec<_> = list_git_worktrees(ctx, None)?.into_iter().filter(|tree| tree.slot.is_some() && !tree.bare).collect();
    let lease_slots: BTreeSet<&str> = leases.iter().map(|lease| lease.slot.as_str()).collect();
    let git_slots: BTreeSet<String> = slot_trees.iter().filter_map(|tree| tree.slot.clone()).collect();
    let orphans = slot_trees.iter().filter(|tree| !lease_slots.contains(tree.slot.as_deref().unwrap_or_default())).cloned().collect();
    let incomplete = leases.iter().filter(|lease| lease.state == STATE_CREATING).cloned().collect();
    let mut stale = Vec::new();
    // 폴더만 지운 작업 폴더는 git 의 등록이 남는다.
    for lease in &leases {
        if lease.state != STATE_CREATING && is_pool_worktree_slot(&ctx.home, &lease.slot)? && (!git_slots.contains(&lease.slot) || !path_exists(&slot_path(&ctx.home, &lease.slot))?) {
            stale.push(lease.clone());
        }
    }
    Ok(ReconcileResult { orphans, stale, incomplete })
}

/// `prune_stale_leases(home)` — 슬롯 폴더가 없는 행을 지우고 지운 슬롯 목록을 돌려준다(지운 것이 있을 때만 쓴다).
pub fn prune_stale_leases(ctx: &Ctx) -> Result<Vec<String>, SlotOpError> {
    locked(ctx, || {
        let leases = read_rows(ctx)?;
        let mut kept = Vec::new();
        let mut pruned = Vec::new();
        for lease in leases {
            if path_exists(&slot_path(&ctx.home, &lease.slot))? {
                kept.push(lease);
            } else {
                pruned.push(lease.slot);
            }
        }
        if !pruned.is_empty() {
            write_rows(ctx, &kept)?;
        }
        Ok(pruned)
    })
}

/// `set_verify(home, slot, value)` — 슬롯 행의 검증 값을 쓴다(None 이면 지운다). 행이 없으면 `KeyError`.
pub fn set_verify(ctx: &Ctx, slot: &str, value: Option<&VerifyValue>) -> Result<Lease, SlotOpError> {
    locked(ctx, || {
        let mut leases = read_rows(ctx)?;
        let Some(index) = leases.iter().position(|lease| lease.slot == slot) else { return Err(no_lease(slot)) };
        leases[index].verify = value.map(render);
        let updated = leases[index].clone();
        write_rows(ctx, &leases)?;
        Ok(updated)
    })
}

#[cfg(test)]
pub(crate) mod fake {
    //! 슬롯 작업 시험의 가짜 git(Python `FakeGit` 꼴)과 시험 홈. 슬롯 폴더와 그 안 `.git` 파일은 실제로 만든다(설계 12.3절: Rust 는
    //! 실행기와 상관없이 슬롯 폴더를 확인한다).
    use crate::clock::Clock;
    use crate::ctx::Ctx;
    use crate::env::Env;
    use crate::git::{ChildStreams, GitError, GitOutput, GitRunner};
    use crate::out::Out;
    use crate::paths::{bare_repo_path, display, home_at, slot_path};
    use crate::pool_store::{read_leases, with_lease_lock, write_leases};
    use crate::submodule_git::{gitlink_entries, INDEX_ENTRIES};
    use crate::tempdir::TempDir;
    use crate::worktree_git::slot_fixture::FIXED_CLOCK;
    use pm_core::exit::EngineError;
    use pm_core::home::Home;
    use pm_core::slot_git_rules::parse_submodule_paths;
    use pm_core::worktree_records::{Lease, LEASE_ROLE_WORK};
    use std::cell::{Cell, RefCell};
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    pub const HEAD_SHA: &str = "abc1230000000000000000000000000000000000";

    /// 기록한 호출 하나.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FakeCall {
        pub interactive: bool,
        pub cwd: PathBuf,
        pub args: Vec<String>,
        pub timeout: Option<Duration>,
    }

    pub type Override = Box<dyn Fn(&[&str]) -> Option<Result<GitOutput, GitError>>>;

    /// Python `FakeGit` — 호출을 기록하고 정해 둔 답을 준다. `head` 는 슬롯의 현재 브랜치(checkout 으로 바뀐다), `config` 는 git
    /// 설정 저장소 흉내다. `on` 으로 앞에 끼운 답이 먼저다.
    pub struct FakeGit {
        pub dirty: Cell<bool>,
        pub head: RefCell<Option<String>>,
        pub head_sha: String,
        pub fetch_rc: i32,
        pub origin_has_base: bool,
        pub is_bare: bool,
        pub head_resolves: bool,
        pub submodule_status: String,
        pub worktree_list: RefCell<String>,
        pub config: RefCell<Vec<(String, String)>>,
        pub calls: RefCell<Vec<FakeCall>>,
        pub overrides: Vec<Override>,
    }

    pub fn ok(code: i32, stdout: &str) -> Result<GitOutput, GitError> {
        Ok(GitOutput { code, stdout: stdout.to_string(), stderr: String::new() })
    }

    impl FakeGit {
        pub fn new() -> FakeGit {
            FakeGit {
                dirty: Cell::new(false),
                head: RefCell::new(None),
                head_sha: HEAD_SHA.to_string(),
                fetch_rc: 0,
                origin_has_base: true,
                is_bare: true,
                head_resolves: true,
                submodule_status: String::new(),
                worktree_list: RefCell::new(String::new()),
                config: RefCell::new(Vec::new()),
                calls: RefCell::new(Vec::new()),
                overrides: Vec::new(),
            }
        }

        /// argv 가 `prefix` 로 시작하면 `answer` 가 먼저 답한다(None 이면 기본 답으로 넘어간다).
        pub fn on(mut self, answer: impl Fn(&[&str]) -> Option<Result<GitOutput, GitError>> + 'static) -> FakeGit {
            self.overrides.push(Box::new(answer));
            self
        }

        pub fn with_head(self, head: &str) -> FakeGit {
            *self.head.borrow_mut() = Some(head.to_string());
            self
        }

        /// 기록한 인자 목록(시험 단언용).
        pub fn argvs(&self) -> Vec<Vec<String>> {
            self.calls.borrow().iter().map(|call| call.args.clone()).collect()
        }

        pub fn did(&self, prefix: &[&str]) -> bool {
            self.calls.borrow().iter().any(|call| call.args.len() >= prefix.len() && call.args[..prefix.len()] == *prefix)
        }

        fn answer_config(&self, args: &[&str]) -> Result<GitOutput, GitError> {
            let mut config = self.config.borrow_mut();
            match args {
                ["--unset", key] => match config.iter().position(|(k, _)| k == key) {
                    Some(index) => {
                        config.remove(index);
                        ok(0, "")
                    }
                    None => ok(5, ""),
                },
                ["--get", key] | ["--type=bool", "--get", key] => match config.iter().find(|(k, _)| k == key) {
                    Some((_, value)) => ok(0, &format!("{value}\n")),
                    None => ok(1, ""),
                },
                ["--get-regexp", pattern] => {
                    let pattern = regex::Regex::new(pattern).unwrap();
                    let lines: Vec<String> =
                        config.iter().filter(|(key, _)| pattern.is_match(key)).map(|(key, value)| format!("{key} {value}")).collect();
                    if lines.is_empty() { ok(1, "") } else { ok(0, &(lines.join("\n") + "\n")) }
                }
                [key, value] => {
                    config.retain(|(k, _)| k != key);
                    config.push((key.to_string(), value.to_string()));
                    ok(0, "")
                }
                _ => ok(0, ""),
            }
        }

        fn answer(&self, args: &[&str]) -> Result<GitOutput, GitError> {
            for answer in &self.overrides {
                if let Some(result) = answer(args) {
                    return result;
                }
            }
            if args.first() == Some(&"-C") && args.contains(&"--is-bare-repository") {
                return ok(0, if self.is_bare { "true\n" } else { "false\n" });
            }
            if args.first() == Some(&"-C") && args.ends_with(&["--verify", "HEAD"]) {
                return if self.head_resolves { ok(0, "0123abc\n") } else { ok(128, "fatal: Needed a single revision\n") };
            }
            if let Some(index) = args.iter().position(|arg| *arg == "check-ref-format") {
                return ok(0, &format!("{}\n", args[index + 2]));
            }
            match args {
                ["rev-parse", "-q", "--verify", "HEAD"] => ok(0, &format!("{}\n", self.head_sha)),
                ["rev-parse", "--verify", target] if target.ends_with("^{commit}") => ok(0, &format!("{}\n", self.head_sha)),
                ["rev-parse", "--git-path", rest @ ..] => ok(0, &rest.iter().filter(|word| **word != "--git-path").map(|name| format!("gitdir/{name}\n")).collect::<String>()),
                ["config", rest @ ..] => self.answer_config(rest),
                ["rev-list", "--left-right", "--count", ..] => ok(0, "0\t0\n"),
                ["stash", "list", ..] => ok(0, ""),
                args if *args == INDEX_ENTRIES => ok(0, &gitlink_entries(parse_submodule_paths(&self.submodule_status).iter().map(String::as_str))),
                ["submodule", "status"] => ok(0, &self.submodule_status),
                ["merge-base", "--is-ancestor", ..] => ok(0, ""),
                ["status", "--porcelain"] => ok(0, if self.dirty.get() { " M file.py\n" } else { "" }),
                ["symbolic-ref", "-q", "HEAD"] => match self.head.borrow().as_ref() {
                    Some(head) => ok(0, &format!("refs/heads/{head}\n")),
                    None => ok(1, ""),
                },
                ["checkout", rest @ ..] => {
                    let branch = match rest.iter().position(|arg| *arg == "-b") {
                        Some(index) => rest[index + 1],
                        None => rest[rest.len() - 1],
                    };
                    *self.head.borrow_mut() = Some(branch.to_string());
                    ok(0, "")
                }
                ["fetch", "origin"] => {
                    if self.fetch_rc == 0 { ok(0, "") } else { ok(self.fetch_rc, "fatal: could not fetch\n") }
                }
                ["show-ref", "--verify", "--quiet", _] => ok(if self.origin_has_base { 0 } else { 1 }, ""),
                ["worktree", "list", "--porcelain"] => ok(0, &self.worktree_list.borrow()),
                _ => ok(0, ""),
            }
        }

        fn record(&self, interactive: bool, cwd: &Path, args: &[&str], timeout: Option<Duration>) {
            self.calls.borrow_mut().push(FakeCall {
                interactive,
                cwd: cwd.to_path_buf(),
                args: args.iter().map(|arg| arg.to_string()).collect(),
                timeout,
            });
        }
    }

    impl GitRunner for FakeGit {
        fn run(&self, cwd: &Path, args: &[&str], _env_add: &[(&str, &str)], timeout: Option<Duration>)
            -> Result<GitOutput, GitError> {
            // `-c 이름=값` 은 한 번만 쓰는 설정이라 명령만 본다.
            let args = args.chunks(2).position(|pair| pair[0] != "-c").map_or(&args[args.len()..], |pairs| &args[pairs * 2..]);
            self.record(false, cwd, args, timeout);
            self.answer(args)
        }

        fn run_interactive(&self, cwd: &Path, args: &[&str], _streams: ChildStreams, timeout: Option<Duration>)
            -> Result<i32, GitError> {
            self.record(true, cwd, args, timeout);
            self.answer(args).map(|output| output.code)
        }
    }

    /// 시험 홈 — `.project_manager/.local`, `work/`, `.repos/R.git`(빈 폴더) 가 있다. 대여 기록 쓰기·읽기 도우미를 둔다.
    pub struct PoolHome {
        dir: TempDir,
        pub home: Home,
        pub env: Env,
        pub out: Out,
        pub memory: crate::board_git::testhome::Memory,
    }

    impl PoolHome {
        pub fn new() -> PoolHome {
            let dir = TempDir::new();
            for folder in [".project_manager/.local", ".project_manager/wiki", "work", ".repos/R.git"] {
                std::fs::create_dir_all(dir.path().join(folder)).unwrap();
            }
            let home = home_at(dir.path(), None, None).unwrap();
            let env = Env::from_pairs(Vec::<(&str, &str)>::new());
            let (out, memory) = crate::board_git::testhome::captured();
            PoolHome { dir, home, env, out, memory }
        }

        pub fn root(&self) -> &Path {
            self.dir.path()
        }

        pub fn ctx<'a>(&'a self, git: &'a dyn GitRunner) -> Ctx<'a> {
            self.ctx_with_clock(git, &FIXED_CLOCK)
        }

        pub fn ctx_with_clock<'a>(&'a self, git: &'a dyn GitRunner, clock: &'a dyn Clock) -> Ctx<'a> {
            Ctx { home: self.home.clone(), cwd: self.dir.path(), env: &self.env, git, out: &self.out, clock }
        }

        /// 슬롯 폴더와 그 안 `.git` 파일(작업 폴더 표지).
        pub fn make_slot(&self, slot: &str) -> PathBuf {
            let path = slot_path(&self.home, slot);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join(".git"), "gitdir: x\n").unwrap();
            path
        }

        pub fn bare(&self, repo: &str) -> PathBuf {
            bare_repo_path(&self.home, repo)
        }

        pub fn seed(&self, leases: &[Lease]) {
            with_lease_lock(&self.home, || Ok(write_leases(&self.home, leases)?)).unwrap();
        }

        pub fn leases(&self) -> Vec<Lease> {
            with_lease_lock(&self.home, || Ok(read_leases(&self.home).map_err(EngineError::from)?)).unwrap()
        }

        pub fn lease(&self, slot: &str) -> Option<Lease> {
            self.leases().into_iter().find(|lease| lease.slot == slot)
        }

        pub fn stderr(&self) -> String {
            self.memory.text()
        }

        /// `worktree list --porcelain` 꼴(bare 항목과 슬롯 항목).
        pub fn porcelain(&self, repo: &str, slots: &[&str]) -> String {
            let mut text = format!("worktree {}\nbare\n\n", display(&self.bare(repo)));
            for slot in slots {
                text.push_str(&format!("worktree {}\nHEAD {HEAD_SHA}\ndetached\n\n", display(&slot_path(&self.home, slot))));
            }
            text
        }
    }

    /// Python `_lease(wp, slot=, repo=, session=, state=)`.
    pub fn lease(slot: &str, repo: &str, session: &str, state: &str) -> Lease {
        Lease {
            slot: slot.to_string(),
            repo: repo.to_string(),
            session: session.to_string(),
            started: "t".to_string(),
            state: state.to_string(),
            git: None,
            role: LEASE_ROLE_WORK.to_string(),
            bound: false,
            verify: None,
            editing: Vec::new(),
            waiting: Vec::new(),
            extra: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    //! Python `test_worktree_pool.py`·`test_worktree_sparse_folders.py` 가운데 이 모듈 몫(설계 시험 대응표 `worktree_pool::tests`)과
    //! 설계 D1·D2·D7·D10·D11, G 엔진 오류 자리, 6.1절 도중 실패 행, 민감도 S1·S2·S3·S5·S7·S8.
    use super::fake::*;
    use super::*;
    use crate::git::GitOutput;
    use crate::submodule_git::INDEX_ENTRIES;
    use pm_core::worktree_records::LEASE_ROLE_READONLY;
    use std::time::Duration;

    const POOL_TIMEOUT: Option<Duration> = Some(Duration::from_secs(1800));
    const SUBMODULE_TIMEOUT: Option<Duration> = Some(Duration::from_secs(3600));

    fn refusal(error: SlotOpError) -> SlotRefusal {
        match error {
            SlotOpError::Refused(refusal) => refusal,
            other => panic!("거절이 아니다: {other}"),
        }
    }

    fn engine(error: SlotOpError) -> EngineError {
        match error {
            SlotOpError::Pm(PmError::Engine(error)) => error,
            other => panic!("엔진 오류가 아니다: {other}"),
        }
    }

    fn create<'a>(repo: &'a str, base: &'a str) -> CreateSlot<'a> {
        CreateSlot { repo, base, owner_task: None, readonly: false, folders: None }
    }

    // ── alloc ──

    #[test]
    fn alloc_empty_pool_raises_needscreate() {
        let home = PoolHome::new();
        let git = FakeGit::new();
        let error = refusal(alloc(&home.ctx(&git), "R", "t1", None).unwrap_err());
        assert_eq!(error.to_string(), "worktree pool exhausted for repo 'R' — needs `git worktree add`");
        assert!(git.calls.borrow().is_empty());
        assert_eq!(home.leases(), Vec::<Lease>::new());
    }

    #[test]
    fn alloc_pool_exhausted_raises_needscreate() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[lease("work/R_1", "R", "other", "leased"), lease("work/S_1", "S", "", "idle")]);
        let git = FakeGit::new();
        assert!(matches!(refusal(alloc(&home.ctx(&git), "R", "t1", None).unwrap_err()), SlotRefusal::NeedsCreate(_)));
        assert_eq!(home.lease("work/R_1").unwrap().session, "other");
    }

    /// 민감도 S8: 기록 순서가 아니라 가장 작은 번호(번호 없는 행은 뒤).
    #[test]
    fn alloc_picks_minimum_number_not_record_order() {
        let home = PoolHome::new();
        for slot in ["work/R_3", "work/R_2", "work/R_custom"] {
            home.make_slot(slot);
        }
        home.seed(&[lease("work/R_custom", "R", "", "idle"), lease("work/R_3", "R", "", "idle"), lease("work/R_2", "R", "", "idle")]);
        let git = FakeGit::new();
        let leased = alloc(&home.ctx(&git), "R", "t1", None).unwrap();
        assert_eq!(leased.slot, "work/R_2");
        assert_eq!((leased.state.as_str(), leased.session.as_str(), leased.started.as_str()), ("leased", "t1", "2026-12-10T00:00:00+00:00"));
    }

    /// 바꿔 옮김(단언 도우미 대신 행 값): Python `test_alloc_idle_slot_leases_it` 의 행 값과 상태 기록·호출 순서(설계 5.3절).
    #[test]
    fn alloc_idle_slot_records_snapshot_in_order() {
        let home = PoolHome::new();
        let path = home.make_slot("work/R_1");
        home.seed(&[Lease { bound: true, ..lease("work/R_1", "R", "", "idle") }]);
        let git = FakeGit::new().with_head("feat");
        let leased = alloc(&home.ctx(&git), "R", "t1", None).unwrap();
        assert_eq!((leased.slot.as_str(), leased.state.as_str(), leased.session.as_str()), ("work/R_1", "leased", "t1"));
        assert!(!leased.bound);
        assert_eq!(
            pm_pycompat::pyjson::dumps(leased.git.as_ref().unwrap(), pm_pycompat::pyjson::JsonLayout::OneLine),
            format!(r#"{{"branch": "feat", "head": "{HEAD_SHA}", "submodules": [], "recorded_at": "2026-12-10T09:00:00+09:00"}}"#)
        );
        assert_eq!(
            git.argvs(),
            [
                vec!["config", "--type=bool", "--get", "core.sparseCheckout"],
                vec!["symbolic-ref", "-q", "HEAD"],
                vec!["rev-parse", "-q", "--verify", "HEAD"],
                INDEX_ENTRIES.to_vec(),
            ]
        );
        assert!(git.calls.borrow().iter().all(|call| call.cwd == path && call.timeout == POOL_TIMEOUT && !call.interactive));
        assert_eq!(home.lease("work/R_1").unwrap(), leased);
    }

    #[test]
    fn alloc_skips_idle_slot_with_missing_worktree() {
        let home = PoolHome::new();
        home.make_slot("work/R_2");
        home.seed(&[lease("work/R_1", "R", "", "idle"), lease("work/R_2", "R", "", "idle")]);
        let git = FakeGit::new();
        assert_eq!(alloc(&home.ctx(&git), "R", "t1", None).unwrap().slot, "work/R_2");
        assert_eq!(home.lease("work/R_1").unwrap().state, "idle");
    }

    #[test]
    fn t0962_alloc_requires_owner_task() {
        let home = PoolHome::new();
        let git = FakeGit::new();
        let error = refusal(alloc(&home.ctx(&git), "R", "", None).unwrap_err());
        assert_eq!((error.type_name(), error.to_string().as_str()), ("값 오류", "alloc: owner_task(task 명의)가 필요하다 — 세션 명의 대여는 없다"));
    }

    #[test]
    fn readonly_slot_excluded_from_alloc() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[Lease { role: LEASE_ROLE_READONLY.into(), ..lease("work/R_1", "R", "", "leased") }]);
        let git = FakeGit::new();
        assert!(matches!(refusal(alloc(&home.ctx(&git), "R", "t1", None).unwrap_err()), SlotRefusal::NeedsCreate(_)));
    }

    #[test]
    fn bound_lease_survives_other_session_alloc_pm78() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.make_slot("work/R_2");
        let bound = Lease { bound: true, ..lease("work/R_1", "R", "human", "leased") };
        home.seed(&[bound.clone(), lease("work/R_2", "R", "", "idle")]);
        let git = FakeGit::new();
        assert_eq!(alloc(&home.ctx(&git), "R", "t2", None).unwrap().slot, "work/R_2");
        assert_eq!(home.lease("work/R_1").unwrap(), bound);
    }

    /// 다른 동작 D2(민감도 S5): `.git` 없는 슬롯 폴더는 엔진 오류이고 git 을 하나도 부르지 않는다(Python 은 위 폴더의 저장소를 읽는다).
    #[test]
    fn alloc_on_folder_without_git_marker_is_engine_error() {
        let home = PoolHome::new();
        std::fs::create_dir_all(home.root().join("work/R_1")).unwrap();
        home.seed(&[lease("work/R_1", "R", "", "idle")]);
        let git = FakeGit::new();
        let error = engine(alloc(&home.ctx(&git), "R", "t1", None).unwrap_err());
        assert_eq!(error.kind, "실행 오류");
        assert!(error.detail.contains("`.git` 이 없다"), "{}", error.detail);
        assert!(git.calls.borrow().is_empty());
        assert_eq!(home.lease("work/R_1").unwrap().state, "idle");
    }

    // ── release·force_release ──

    fn leased_with_git(slot: &str, session: &str) -> Lease {
        Lease {
            git: Some(pm_pycompat::pyjson::loads(r#"{"branch": "b", "head": "h"}"#).unwrap()),
            bound: true,
            ..lease(slot, "R", session, "leased")
        }
    }

    /// 바꿔 옮김: Python `test_release_clean_slot_goes_idle`(행 값 단언). git 상태·bind 표지도 지운다.
    #[test]
    fn release_clean_slot_goes_idle() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[leased_with_git("work/R_1", "t1")]);
        let git = FakeGit::new();
        let released = release(&home.ctx(&git), "work/R_1", None, None).unwrap();
        assert_eq!((released.state.as_str(), released.session.as_str(), released.git.is_none(), released.bound), ("idle", "", true, false));
        assert_eq!(home.lease("work/R_1").unwrap(), released);
        assert_eq!(git.argvs(), [vec!["status", "--porcelain"]]);
    }

    #[test]
    fn release_uncommitted_changes_refused_without_stash() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[lease("work/R_1", "R", "t1", "leased")]);
        let git = FakeGit::new();
        git.dirty.set(true);
        let error = refusal(release(&home.ctx(&git), "work/R_1", None, None).unwrap_err());
        assert_eq!(error.to_string(), "refusing to release slot 'work/R_1' — uncommitted changes");
        assert!(!git.did(&["stash"]));
        assert_eq!(home.lease("work/R_1").unwrap().state, "leased");
    }

    #[test]
    fn release_owner_task_mismatch_raises_not_task_owner_before_dirty() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[lease("work/R_1", "R", "t2", "leased")]);
        let git = FakeGit::new();
        git.dirty.set(true);
        let error = refusal(release(&home.ctx(&git), "work/R_1", Some("t1"), None).unwrap_err());
        assert_eq!(error.to_string(), "슬롯 'work/R_1' 은 task 't1' 소유가 아님 — session 't2' 이(가) 보유 중");
        assert!(git.calls.borrow().is_empty(), "명의 확인이 dirty 확인보다 먼저다");
        assert_eq!(release(&home.ctx(&git), "work/R_1", Some("t2"), None).unwrap_err().refusal().unwrap().type_name(), "ReleaseRefused");
        git.dirty.set(false);
        assert_eq!(release(&home.ctx(&git), "work/R_1", Some("t2"), None).unwrap().state, "idle");
    }

    #[test]
    fn release_no_owner_task_skips_ownership_check() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[lease("work/R_1", "R", "someone", "leased")]);
        let git = FakeGit::new();
        assert_eq!(release(&home.ctx(&git), "work/R_1", None, None).unwrap().state, "idle");
    }

    #[test]
    fn release_unknown_slot_raises_and_readonly_is_refused() {
        let home = PoolHome::new();
        home.seed(&[Lease { role: LEASE_ROLE_READONLY.into(), ..lease("work/R_1", "R", "", "leased") }]);
        let git = FakeGit::new();
        let error = refusal(release(&home.ctx(&git), "work/R_9", None, None).unwrap_err());
        assert_eq!((error.type_name(), error.to_string().as_str()), ("키 없음", "\"no lease for slot 'work/R_9'\""));
        assert_eq!(refusal(release(&home.ctx(&git), "work/R_1", None, None).unwrap_err()).type_name(), "ReadonlySlotNotLeasable");
        let forced = refusal(force_release(&home.ctx(&git), "work/R_1", None).unwrap_err());
        assert!(forced.to_string().contains("`force-release`(대여/반납)"), "{forced}");
        assert_eq!(force_release(&home.ctx(&git), "work/R_9", None).unwrap(), None);
    }

    #[test]
    fn force_release_idles_leased_slot_and_refuses_dirty() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[leased_with_git("work/R_1", "other")]);
        let git = FakeGit::new();
        git.dirty.set(true);
        assert_eq!(refusal(force_release(&home.ctx(&git), "work/R_1", None).unwrap_err()).type_name(), "ReleaseRefused");
        git.dirty.set(false);
        let released = force_release(&home.ctx(&git), "work/R_1", None).unwrap().unwrap();
        assert_eq!((released.state.as_str(), released.session.as_str(), released.git.is_none(), released.bound), ("idle", "", true, false));
        assert_eq!(home.lease("work/R_1").unwrap(), released);
    }

    /// 7장 G23: 폴더 없는 슬롯은 dirty 확인 없이 반납(없음은 정상 상태).
    #[test]
    fn release_without_folder_skips_dirty_check() {
        let home = PoolHome::new();
        home.seed(&[lease("work/R_1", "R", "t1", "leased")]);
        let git = FakeGit::new();
        assert_eq!(release(&home.ctx(&git), "work/R_1", None, None).unwrap().state, "idle");
        assert!(git.calls.borrow().is_empty());
    }

    // ── remove_slot ──

    fn no_ack() -> BTreeSet<String> {
        BTreeSet::new()
    }

    #[test]
    fn remove_slot_absent_records_returns_none() {
        let home = PoolHome::new();
        let git = FakeGit::new();
        assert_eq!(remove_slot(&home.ctx(&git), "work/R_1", false, &no_ack()).unwrap(), None);
        assert!(!git.did(&["worktree", "remove"]) && !git.did(&["worktree", "prune"]), "묻기만 한다");
    }

    #[test]
    fn remove_slot_active_lease_refused_without_force_and_force_reports_state() {
        let home = PoolHome::new();
        home.seed(&[lease("work/R_1", "R", "t1", "leased")]);
        let git = FakeGit::new();
        let error = refusal(remove_slot(&home.ctx(&git), "work/R_1", false, &no_ack()).unwrap_err());
        assert_eq!(error.to_string(), "refusing to remove slot 'work/R_1' — active-lease (state=leased)");
        assert!(git.calls.borrow().is_empty());
        let result = remove_slot(&home.ctx(&git), "work/R_1", true, &no_ack()).unwrap().unwrap();
        assert_eq!(result.forced_state.as_deref(), Some("leased"));
        assert_eq!(home.leases(), Vec::<Lease>::new());
    }

    /// 폴더가 없으면 bare 에서 `worktree prune` 뒤 행만 지운다(idle 은 forced_state None).
    #[test]
    fn remove_slot_tree_missing_prunes_and_cleans_records() {
        let home = PoolHome::new();
        home.seed(&[lease("work/R_1", "R", "", "idle"), lease("work/R_2", "R", "", "idle")]);
        let git = FakeGit::new();
        let result = remove_slot(&home.ctx(&git), "work/R_1", false, &no_ack()).unwrap().unwrap();
        assert_eq!(result, RemoveResult { slot: "work/R_1".into(), branch: None, branch_deletion: None, tree_cleaned: false, forced_state: None });
        assert_eq!(git.argvs(), [vec!["worktree", "prune"]]);
        assert_eq!(git.calls.borrow()[0].cwd, home.bare("R"));
        assert_eq!(home.leases().iter().map(|lease| lease.slot.as_str()).collect::<Vec<_>>(), ["work/R_2"]);
    }

    /// 다른 동작 D11(G7·G8): `worktree prune` 실패는 엔진 오류이고 행을 남긴다.
    #[test]
    fn remove_slot_prune_failure_is_engine_error_and_keeps_row() {
        let home = PoolHome::new();
        home.seed(&[lease("work/R_1", "R", "", "idle")]);
        let git = FakeGit::new().on(|args| (args == ["worktree", "prune"]).then(|| ok(128, "fatal: x\n")));
        let error = engine(remove_slot(&home.ctx(&git), "work/R_1", false, &no_ack()).unwrap_err());
        assert_eq!(error.kind, "명령 실패");
        assert_eq!(home.leases().len(), 1);
        let path = home.make_slot("work/R_1");
        *git.worktree_list.borrow_mut() = home.porcelain("R", &["work/R_1"]);
        let error = engine(remove_slot(&home.ctx(&git), "work/R_1", false, &no_ack()).unwrap_err());
        assert_eq!(error.kind, "명령 실패");
        assert!(git.did(&["worktree", "remove", "--force", &display(&path)]));
        assert_eq!(home.leases().len(), 1);
    }

    #[test]
    fn remove_slot_unregistered_tree_refused_with_or_without_force() {
        let home = PoolHome::new();
        let path = home.make_slot("work/R_1");
        home.seed(&[lease("work/R_1", "R", "", "idle")]);
        let git = FakeGit::new();
        *git.worktree_list.borrow_mut() = home.porcelain("R", &[]);
        for force in [false, true] {
            let error = refusal(remove_slot(&home.ctx(&git), "work/R_1", force, &no_ack()).unwrap_err());
            assert_eq!(error.to_string(), format!("refusing to remove slot 'work/R_1' — unregistered-tree (path={})", display(&path)));
        }
        assert!(path.exists() && home.leases().len() == 1);
        assert!(!git.did(&["worktree", "remove"]));
    }

    /// pool 자리가 아닌 행(PM 홈 자신 `.`)의 등록 없는 트리는 `RuntimeError`(아무것도 바꾸지 않음).
    #[test]
    fn remove_slot_non_pool_row_without_registration_is_runtime_error() {
        let home = PoolHome::new();
        home.seed(&[lease(".", "R", "", "idle")]);
        let git = FakeGit::new();
        *git.worktree_list.borrow_mut() = home.porcelain("R", &[]);
        let error = refusal(remove_slot(&home.ctx(&git), ".", false, &no_ack()).unwrap_err());
        assert_eq!(error.type_name(), "실행 오류");
        assert!(error.to_string().starts_with("slot '.' 은 git worktree 등록이 없고"), "{error}");
        assert_eq!(home.leases().len(), 1);
    }

    #[test]
    fn remove_slot_uncommitted_changes_refused_with_or_without_force() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[lease("work/R_1", "R", "", "idle")]);
        let git = FakeGit::new();
        *git.worktree_list.borrow_mut() = home.porcelain("R", &["work/R_1"]);
        git.dirty.set(true);
        for force in [false, true] {
            let error = refusal(remove_slot(&home.ctx(&git), "work/R_1", force, &no_ack()).unwrap_err());
            assert_eq!(error.to_string(), "refusing to remove slot 'work/R_1' — dirty");
        }
        assert!(!git.did(&["worktree", "remove"]));
    }

    /// 다른 동작 D2·E1(리뷰 F-001): 등록은 있는데 슬롯 폴더에 `.git` 이 없으면 슬롯 폴더에서 git 을 돌리지 않고 엔진 오류다. 행·폴더·
    /// 등록은 그대로다.
    #[test]
    fn remove_slot_on_folder_without_git_marker_is_engine_error() {
        let home = PoolHome::new();
        let path = slot_path(&home.home, "work/R_1");
        std::fs::create_dir_all(&path).unwrap();
        home.seed(&[lease("work/R_1", "R", "", "idle")]);
        let git = FakeGit::new();
        *git.worktree_list.borrow_mut() = home.porcelain("R", &["work/R_1"]);
        let error = engine(remove_slot(&home.ctx(&git), "work/R_1", false, &no_ack()).unwrap_err());
        assert_eq!(error.kind, "실행 오류");
        assert!(error.detail.contains("`.git` 이 없다"), "{}", error.detail);
        assert_eq!(git.calls.borrow().iter().filter(|call| call.cwd == path).count(), 0, "{:?}", git.argvs());
        assert!(!git.did(&["worktree", "remove"]) && !git.did(&["worktree", "prune"]));
        assert_eq!(home.lease("work/R_1").unwrap().state, "idle");
        assert!(path.is_dir());
    }

    /// 민감도 S7: `worktree remove` 실패 뒤 등록이 남아 있으면 `RuntimeError` 이고 아무것도 바꾸지 않는다.
    #[test]
    fn remove_slot_registration_intact_failure_changes_nothing() {
        let home = PoolHome::new();
        let path = home.make_slot("work/R_1");
        home.seed(&[lease("work/R_1", "R", "", "idle")]);
        let git = FakeGit::new().on(|args| (args.starts_with(&["worktree", "remove"])).then(|| ok(128, "fatal: locked\n")));
        *git.worktree_list.borrow_mut() = home.porcelain("R", &["work/R_1"]);
        let error = refusal(remove_slot(&home.ctx(&git), "work/R_1", false, &no_ack()).unwrap_err());
        assert_eq!(
            error.to_string(),
            "git worktree remove failed for 'work/R_1' (rc=128, out='fatal: locked\\n') — git 등록·슬롯 대여 기록·브랜치가 그대로다."
        );
        assert!(path.exists());
        assert_eq!(home.leases().len(), 1);
        assert!(!git.did(&["worktree", "prune"]));
    }

    /// 7장 G9: 실패 뒤 등록이 사라졌으면 남은 트리를 지우고 계속한다(tree_cleaned).
    #[test]
    fn remove_slot_finishes_when_git_deregistered_but_tree_remains() {
        let home = PoolHome::new();
        let path = home.make_slot("work/R_1");
        home.seed(&[lease("work/R_1", "R", "", "idle")]);
        let list = std::rc::Rc::new(RefCell::new(home.porcelain("R", &["work/R_1"])));
        let bare_only = home.porcelain("R", &[]);
        let shared = list.clone();
        let git = FakeGit::new()
            .on(move |args| {
                args.starts_with(&["worktree", "remove"]).then(|| {
                    *shared.borrow_mut() = bare_only.clone();
                    ok(255, "error: Permission denied\n")
                })
            })
            .on(move |args| (args == ["worktree", "list", "--porcelain"]).then(|| ok(0, &list.borrow())));
        let result = remove_slot(&home.ctx(&git), "work/R_1", false, &no_ack()).unwrap().unwrap();
        assert!(result.tree_cleaned);
        assert!(!path.exists());
        assert!(git.did(&["worktree", "prune"]));
        assert_eq!(home.leases(), Vec::<Lease>::new());
    }

    #[test]
    fn remove_slot_detached_head_no_branch_judgement() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[lease("work/R_1", "R", "", "idle")]);
        let git = FakeGit::new();
        *git.worktree_list.borrow_mut() = home.porcelain("R", &["work/R_1"]);
        let result = remove_slot(&home.ctx(&git), "work/R_1", false, &no_ack()).unwrap().unwrap();
        assert_eq!((result.branch, result.branch_deletion), (None, None));
        assert!(!git.did(&["rev-parse", "--git-common-dir"]));
    }

    use std::cell::RefCell;

    // ── create_slot ──

    #[test]
    fn create_slot_missing_vs_broken_bare_distinct() {
        let home = PoolHome::new();
        let git = FakeGit::new();
        let missing = refusal(create_slot(&home.ctx(&git), &create("Q", "main")).unwrap_err());
        assert!(matches!(&missing, SlotRefusal::BareRepoMissing(error) if !error.broken), "{missing}");
        assert!(git.calls.borrow().is_empty());
        let broken = FakeGit { is_bare: false, ..FakeGit::new() };
        assert!(matches!(refusal(create_slot(&home.ctx(&broken), &create("R", "main")).unwrap_err()), SlotRefusal::BareRepoMissing(e) if e.broken));
        let no_head = FakeGit { head_resolves: false, ..FakeGit::new() };
        assert!(matches!(refusal(create_slot(&home.ctx(&no_head), &create("R", "main")).unwrap_err()), SlotRefusal::BareRepoMissing(e) if e.broken));
        let bare = display(&home.bare("R"));
        assert_eq!(
            no_head.argvs(),
            [vec!["-C", bare.as_str(), "rev-parse", "--is-bare-repository"], vec!["-C", bare.as_str(), "rev-parse", "--verify", "HEAD"]]
        );
        assert_eq!(home.leases(), Vec::<Lease>::new());
    }

    #[test]
    fn create_slot_value_errors_come_before_side_effects() {
        let home = PoolHome::new();
        let git = FakeGit::new();
        let both = CreateSlot { owner_task: Some("t1"), readonly: true, ..create("R", "main") };
        assert_eq!(refusal(create_slot(&home.ctx(&git), &both).unwrap_err()).type_name(), "값 오류");
        let no_base = refusal(create_slot(&home.ctx(&git), &create("R", "")).unwrap_err());
        assert!(no_base.to_string().starts_with("create_slot: repo 'R' 등록에 base 브랜치가 없다"), "{no_base}");
        let folders = ["a".to_string()];
        let readonly_folders = CreateSlot { readonly: true, folders: Some(&folders), ..create("R", "main") };
        assert_eq!(refusal(create_slot(&home.ctx(&git), &readonly_folders).unwrap_err()).to_string(), "create_slot: readonly 와 folders 는 함께 쓸 수 없다");
        assert!(git.calls.borrow().is_empty());
    }

    /// submodule 하나가 있는 저장소의 가짜 git.
    fn one_submodule() -> FakeGit {
        FakeGit { submodule_status: format!("-{} vendor/sub\n", "a".repeat(40)), ..FakeGit::new() }
    }

    /// 풀 슬롯 만들기의 호출 순서·실행 방식·시간 제한(설계 5.3절, R3-03 D3 의 `-q`)과 확정 행(무소유 idle), `work/.gitignore`.
    #[test]
    fn create_slot_pool_slot_call_order_and_idle_row() {
        let home = PoolHome::new();
        let bare = home.bare("R");
        let path = slot_path(&home.home, "work/R_1");
        let add_path = path.clone();
        let git = one_submodule().on(move |args| {
            (args.starts_with(&["worktree", "add"])).then(|| {
                std::fs::create_dir_all(&add_path).unwrap();
                std::fs::write(add_path.join(".git"), "gitdir: x\n").unwrap();
                ok(0, "")
            })
        });
        let created = create_slot(&home.ctx(&git), &create("R", "main")).unwrap();
        let (bare_text, path_text) = (display(&bare), display(&path));
        let calls = git.calls.borrow().clone();
        let seen: Vec<(bool, &str, Vec<&str>, Option<Duration>)> =
            calls.iter().map(|call| (call.interactive, if call.cwd == bare { "bare" } else { "slot" }, call.args.iter().map(String::as_str).collect(), call.timeout)).collect();
        assert_eq!(
            seen,
            [
                (false, "bare", vec!["-C", bare_text.as_str(), "rev-parse", "--is-bare-repository"], POOL_TIMEOUT),
                (false, "bare", vec!["-C", bare_text.as_str(), "rev-parse", "--verify", "HEAD"], POOL_TIMEOUT),
                (false, "bare", vec!["worktree", "list", "--porcelain"], POOL_TIMEOUT),
                (false, "bare", vec!["fetch", "origin"], POOL_TIMEOUT),
                (false, "bare", vec!["show-ref", "--verify", "--quiet", "refs/remotes/origin/main"], POOL_TIMEOUT),
                (true, "bare", vec!["worktree", "add", "--detach", "--", path_text.as_str(), "origin/main"], POOL_TIMEOUT),
                (false, "slot", INDEX_ENTRIES.to_vec(), POOL_TIMEOUT),
                (true, "slot", vec!["submodule", "update", "--init", "--recursive", "--force"], SUBMODULE_TIMEOUT),
                (false, "slot", vec!["symbolic-ref", "-q", "HEAD"], POOL_TIMEOUT),
                (false, "slot", vec!["rev-parse", "-q", "--verify", "HEAD"], POOL_TIMEOUT),
                (false, "slot", INDEX_ENTRIES.to_vec(), POOL_TIMEOUT),
                (false, "slot", vec!["submodule", "status"], POOL_TIMEOUT),
            ]
        );
        assert_eq!((created.slot.as_str(), created.state.as_str(), created.session.as_str()), ("work/R_1", "idle", ""));
        assert!(created.git.as_ref().unwrap().get("base").is_none(), "작업 슬롯은 base 를 기록하지 않는다");
        assert_eq!(home.leases(), vec![created]);
        assert_eq!(std::fs::read_to_string(home.root().join("work/.gitignore")).unwrap(), "*\n");
    }

    /// 민감도 S3: 임시 행(`creating`)은 `worktree add` 순간 이미 기록에 있다(Python `seen["at_add"]`).
    #[test]
    fn create_slot_writes_provisional_before_worktree_add() {
        let home = PoolHome::new();
        let leases_path = crate::paths::leases_file(&home.home);
        let seen = std::rc::Rc::new(RefCell::new(String::new()));
        let at_add = seen.clone();
        let git = FakeGit::new().on(move |args| {
            args.starts_with(&["worktree", "add"]).then(|| {
                *at_add.borrow_mut() = std::fs::read_to_string(&leases_path).unwrap_or_default();
                ok(1, "")
            })
        });
        create_slot(&home.ctx(&git), &CreateSlot { owner_task: Some("t1"), ..create("R", "main") }).unwrap_err();
        assert!(seen.borrow().contains("\"state\": \"creating\"") && seen.borrow().contains("\"session\": \"t1\""), "{}", seen.borrow());
        assert_eq!(home.leases(), Vec::<Lease>::new(), "실패하면 임시 행을 지운다");
    }

    /// 7장 G1(U1): fetch 종료 코드가 0 이 아니면 경고 한 줄 뒤 로컬 base 에서 시작한다(show-ref 를 묻지 않는다).
    #[test]
    fn create_slot_base_fetch_failure_falls_back_to_local() {
        let home = PoolHome::new();
        let git = FakeGit { fetch_rc: 128, ..FakeGit::new() }.on(|args| args.starts_with(&["worktree", "add"]).then(|| ok(1, "")));
        create_slot(&home.ctx(&git), &create("R", "develop")).unwrap_err();
        assert!(!git.did(&["show-ref"]));
        let path = display(&slot_path(&home.home, "work/R_1"));
        assert!(git.did(&["worktree", "add", "--detach", "--", &path, "develop"]));
        assert_eq!(
            home.stderr(),
            format!(
                "[경고] `git -C {} fetch origin` 실패 (rc=128): fatal: could not fetch\n  로컬 `develop`(동결 head)에서 슬롯을 시작한다 — 네트워크 \
                 복구 후 새 슬롯은 origin 최신에서 시작한다 (fail-soft).\n",
                display(&home.bare("R"))
            )
        );
    }

    #[test]
    fn create_slot_base_origin_ref_unresolvable_falls_back_to_local() {
        let home = PoolHome::new();
        let git = FakeGit { origin_has_base: false, ..FakeGit::new() }.on(|args| args.starts_with(&["worktree", "add"]).then(|| ok(1, "")));
        create_slot(&home.ctx(&git), &create("R", "main")).unwrap_err();
        let path = display(&slot_path(&home.home, "work/R_1"));
        assert!(git.did(&["worktree", "add", "--detach", "--", &path, "main"]));
        assert_eq!(home.stderr(), "");
    }

    /// 다른 동작 D7·민감도 S2(G4): fetch 의 git 없음·시간 초과는 경고가 아니라 엔진 오류이고 임시 행을 지운다.
    #[test]
    fn create_slot_fetch_missing_or_timeout_is_engine_error() {
        for missing in [true, false] {
            let home = PoolHome::new();
            let git = FakeGit::new().on(move |args| {
                (args == ["fetch", "origin"]).then(|| {
                    if missing {
                        Err(GitError::Missing)
                    } else {
                        Err(GitError::Timeout { argv: vec!["git".into()], after: Duration::from_secs(1800) })
                    }
                })
            });
            let error = engine(create_slot(&home.ctx(&git), &create("R", "main")).unwrap_err());
            assert_eq!(error.kind, if missing { "OS 오류" } else { "시간 초과" });
            assert_eq!(home.stderr(), "");
            assert_eq!(home.leases(), Vec::<Lease>::new());
            assert!(!git.did(&["worktree", "add"]));
        }
    }

    /// 다른 동작 D10(민감도 S10): `show-ref refs/remotes/origin/<base>` 의 종료 코드 2 이상은 엔진 오류.
    #[test]
    fn create_slot_show_ref_failure_is_engine_error() {
        let home = PoolHome::new();
        let git = FakeGit::new().on(|args| args.starts_with(&["show-ref"]).then(|| ok(128, "fatal: bad\n")));
        assert_eq!(engine(create_slot(&home.ctx(&git), &create("R", "main")).unwrap_err()).kind, "명령 실패");
        assert_eq!(home.leases(), Vec::<Lease>::new());
    }

    /// 7장 G6: 작업 폴더 목록 조회 실패는 빈 집합이 아니라 엔진 오류.
    #[test]
    fn create_slot_worktree_list_failure_is_engine_error() {
        let home = PoolHome::new();
        let git = FakeGit::new().on(|args| (args == ["worktree", "list", "--porcelain"]).then(|| ok(128, "fatal: x\n")));
        assert_eq!(engine(create_slot(&home.ctx(&git), &create("R", "main")).unwrap_err()).kind, "명령 실패");
        assert!(!git.did(&["fetch"]));
    }

    /// 번호는 기록 번호 ∪ 등록 번호의 가장 작은 빈 번호(등록만 있는 orphan 번호도 피한다).
    #[test]
    fn create_slot_avoids_orphan_slot_number() {
        let home = PoolHome::new();
        home.seed(&[lease("work/R_1", "R", "", "idle"), lease("work/R_custom", "R", "R_3", "idle")]);
        let git = FakeGit::new().on(|args| args.starts_with(&["worktree", "add"]).then(|| ok(1, "")));
        *git.worktree_list.borrow_mut() = home.porcelain("R", &["work/R_2"]);
        create_slot(&home.ctx(&git), &create("R", "main")).unwrap_err();
        let path = display(&slot_path(&home.home, "work/R_4"));
        assert!(git.did(&["worktree", "add", "--detach", "--", &path, "origin/main"]), "{:?}", git.argvs());
    }

    /// `worktree add` 실패: 되돌리기 없음(만든 것이 없다), 임시 행 지움, 안내는 상태 세 갈래(다른 동작 D1).
    #[test]
    fn create_slot_worktree_add_failure_hints_by_state() {
        let hint_registered = "에 worktree 가 이미 등록돼 있다";
        let hint_folder = "에 등록 없는 폴더가 이미 있다";
        for (registered, folder, expected) in [(true, true, Some(hint_registered)), (false, true, Some(hint_folder)), (false, false, None)] {
            let home = PoolHome::new();
            if folder {
                std::fs::create_dir_all(home.root().join("work/R_1")).unwrap();
                std::fs::write(home.root().join("work/R_1/keep.txt"), "x").unwrap();
            }
            let list = if registered { home.porcelain("R", &["work/R_1"]) } else { home.porcelain("R", &[]) };
            // 등록은 번호 고르기에서 피하므로 등록 갈래는 번호 고르기 뒤에 생긴 등록(중간 경쟁)을 흉내 낸다.
            let after_pick = std::rc::Rc::new(std::cell::Cell::new(false));
            let flag = after_pick.clone();
            let bare_list = home.porcelain("R", &[]);
            // 민감도 S1: git 이 한국어 글을 내도 판정은 상태로만 한다.
            let git = FakeGit::new()
                .on(move |args| {
                    args.starts_with(&["worktree", "add"]).then(|| {
                        flag.set(true);
                        ok(128, "fatal: '…/work/R_1'이(가) 이미 있습니다\n")
                    })
                })
                .on(move |args| {
                    (args == ["worktree", "list", "--porcelain"]).then(|| ok(0, if after_pick.get() { &list } else { &bare_list }))
                });
            let error = refusal(create_slot(&home.ctx(&git), &create("R", "main")).unwrap_err());
            let text = error.to_string();
            assert_eq!(error.type_name(), "실행 오류");
            assert!(text.starts_with("git worktree add failed for 'work/R_1' (rc=128, out='')."), "{text}");
            assert!(!text.contains("PM_GIT_TIMEOUT"), "시간이 다 된 것이 아니다: {text}");
            assert_eq!(text.contains(hint_registered), expected == Some(hint_registered), "{text}");
            assert_eq!(text.contains(hint_folder), expected == Some(hint_folder), "{text}");
            assert!(!git.did(&["worktree", "remove"]), "add 실패는 되돌리지 않는다");
            assert_eq!(home.leases(), Vec::<Lease>::new());
            assert_eq!(home.root().join("work/R_1/keep.txt").exists(), folder, "남은 폴더는 그대로");
        }
    }

    /// submodule 받기 실패: 만든 작업 폴더를 되돌리고 임시 행을 지운다(설계 6.1절).
    #[test]
    fn create_slot_submodule_failure_rolls_back_worktree() {
        let home = PoolHome::new();
        let git = one_submodule().on(|args| args.starts_with(&["submodule", "update"]).then(|| ok(1, "")));
        let error = refusal(create_slot(&home.ctx(&git), &create("R", "main")).unwrap_err());
        assert_eq!(
            error.to_string(),
            "git submodule init failed for 'work/R_1': rc=1, argv=['submodule', 'update', '--init', '--recursive', '--force'], out=''"
        );
        let path = display(&slot_path(&home.home, "work/R_1"));
        assert!(git.did(&["worktree", "remove", &path, "--force"]));
        assert_eq!(home.leases(), Vec::<Lease>::new());
    }

    /// 되돌리기의 remove·prune 이 모두 실패하면 원래 오류에 원인 줄로 붙는다(R3-03 F13, 설계 6.1절).
    #[test]
    fn create_slot_rollback_failure_still_raises_original() {
        let home = PoolHome::new();
        let git = one_submodule()
            .on(|args| args.starts_with(&["submodule", "update"]).then(|| ok(1, "")))
            .on(|args| args.starts_with(&["worktree", "remove"]).then(|| ok(128, "fatal: remove\n")))
            .on(|args| (args == ["worktree", "prune"]).then(|| ok(128, "fatal: prune\n")));
        let error = engine(create_slot(&home.ctx(&git), &create("R", "main")).unwrap_err());
        assert_eq!(error.kind, "실행 오류");
        assert!(error.detail.starts_with("git submodule init failed for 'work/R_1'"), "{}", error.detail);
        let lines = error.lines().join("\n");
        assert!(lines.contains("prune") && lines.contains("remove"), "{lines}");
        assert_eq!(home.leases(), Vec::<Lease>::new());
    }

    #[test]
    fn create_slot_owner_task_leases_under_task_and_readonly_records_base() {
        let home = PoolHome::new();
        let make = |home: &PoolHome, slot: &'static str| {
            let path = slot_path(&home.home, slot);
            move |args: &[&str]| {
                args.starts_with(&["worktree", "add"]).then(|| {
                    std::fs::create_dir_all(&path).unwrap();
                    std::fs::write(path.join(".git"), "gitdir: x\n").unwrap();
                    ok(0, "")
                })
            }
        };
        let git = FakeGit::new().on(make(&home, "work/R_1"));
        let owned = create_slot(&home.ctx(&git), &CreateSlot { owner_task: Some("t1"), ..create("R", "main") }).unwrap();
        assert_eq!((owned.state.as_str(), owned.session.as_str(), owned.role.as_str()), ("leased", "t1", "work"));
        let git = FakeGit::new().on(make(&home, "work/R_2"));
        let shared = create_slot(&home.ctx(&git), &CreateSlot { readonly: true, ..create("R", "main") }).unwrap();
        assert_eq!((shared.slot.as_str(), shared.state.as_str(), shared.session.as_str(), shared.role.as_str()), ("work/R_2", "leased", "", "readonly"));
        assert_eq!(
            pm_pycompat::pyjson::dumps(shared.git.as_ref().unwrap().get("base").unwrap(), pm_pycompat::pyjson::JsonLayout::OneLine),
            format!(r#"{{"branch": "main", "commit": "{HEAD_SHA}"}}"#)
        );
    }

    /// readonly 슬롯의 fetch 실패 경고 꼬리(`refresh` 안내).
    #[test]
    fn create_slot_readonly_fetch_warning_names_refresh() {
        let home = PoolHome::new();
        let git = FakeGit { fetch_rc: 1, ..FakeGit::new() }.on(|args| args.starts_with(&["worktree", "add"]).then(|| ok(1, "")));
        create_slot(&home.ctx(&git), &CreateSlot { readonly: true, ..create("R", "origin/main") }).unwrap_err();
        assert!(
            home.stderr().ends_with(
                "\n  stale remote-tracking `origin/main`(직전 fetch 시점 동결)에서 readonly 슬롯을 detach 한다 — 네트워크가 돌아오면 \
                 `pm worktree refresh work/R_1` 으로 맞춘다 (fail-soft).\n"
            ),
            "{}",
            home.stderr()
        );
    }

    /// 확정 쓰기와 임시 행 지우기가 함께 실패하면 원래 오류에 임시 행 지우기 실패가 원인 줄로 붙는다(설계 6.1절 마지막 행).
    /// 기록 파일 자리를 쓰기 중 폴더로 바꿔 두 쓰기를 실패시킨다.
    #[test]
    fn create_slot_final_and_cleanup_write_failures_keep_original() {
        let home = PoolHome::new();
        let leases_file = crate::paths::leases_file(&home.home);
        let path = slot_path(&home.home, "work/R_1");
        let git = one_submodule()
            .on(move |args| {
                args.starts_with(&["worktree", "add"]).then(|| {
                    std::fs::create_dir_all(&path).unwrap();
                    std::fs::write(path.join(".git"), "gitdir: x\n").unwrap();
                    ok(0, "")
                })
            })
            .on(move |args| {
                (args == ["submodule", "status"]).then(|| {
                    std::fs::remove_file(&leases_file).unwrap();
                    std::fs::create_dir_all(leases_file.with_extension("json.tmp")).unwrap();
                    ok(0, "")
                })
            });
        let error = engine(create_slot(&home.ctx(&git), &create("R", "main")).unwrap_err());
        let lines = error.lines().join("\n");
        assert!(lines.contains("임시 행(work/R_1, creating)을 지우지 못했다"), "{lines}");
        assert!(git.did(&["worktree", "remove"]), "되돌리기는 돈다");
    }

    // ── reconcile·prune·set_verify ──

    #[test]
    fn reconcile_flags_orphan_stale_incomplete() {
        let home = PoolHome::new();
        home.seed(&[
            lease("work/R_1", "R", "", "idle"),
            lease("work/R_2", "R", "", "leased"),
            lease("work/R_3", "R", "t1", "creating"),
            lease(".", "R", "", "idle"),
        ]);
        let git = FakeGit::new();
        *git.worktree_list.borrow_mut() = home.porcelain("R", &["work/R_1", "work/R_2", "work/R_9"]);
        // `work/R_2` 는 git 의 등록만 남고 폴더가 없다.
        std::fs::create_dir_all(slot_path(&home.home, "work/R_1")).unwrap();
        let result = reconcile_worktrees(&home.ctx(&git)).unwrap();
        assert_eq!(result.orphans.iter().map(|tree| tree.slot.as_deref().unwrap()).collect::<Vec<_>>(), ["work/R_9"]);
        assert_eq!(result.stale.iter().map(|lease| lease.slot.as_str()).collect::<Vec<_>>(), ["work/R_2"]);
        assert_eq!(result.incomplete.iter().map(|lease| lease.slot.as_str()).collect::<Vec<_>>(), ["work/R_3"]);
        let failing = FakeGit::new().on(|args| (args == ["worktree", "list", "--porcelain"]).then(|| ok(1, "")));
        assert_eq!(engine(reconcile_worktrees(&home.ctx(&failing)).unwrap_err()).kind, "명령 실패", "G20");
    }

    #[test]
    fn prune_stale_leases_removes_absent_worktree_entries() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[lease("work/R_1", "R", "", "idle"), lease("work/R_2", "R", "t1", "creating")]);
        let git = FakeGit::new();
        assert_eq!(prune_stale_leases(&home.ctx(&git)).unwrap(), ["work/R_2"]);
        assert_eq!(home.leases().iter().map(|lease| lease.slot.as_str()).collect::<Vec<_>>(), ["work/R_1"]);
        let before = std::fs::read(crate::paths::leases_file(&home.home)).unwrap();
        assert_eq!(prune_stale_leases(&home.ctx(&git)).unwrap(), Vec::<String>::new());
        assert_eq!(std::fs::read(crate::paths::leases_file(&home.home)).unwrap(), before);
        assert!(git.calls.borrow().is_empty());
    }

    #[test]
    fn set_verify_writes_rendered_value_and_none_removes() {
        let home = PoolHome::new();
        home.seed(&[lease("work/R_1", "R", "", "idle"), lease("work/R_2", "R", "", "idle")]);
        let git = FakeGit::new();
        let updated = set_verify(&home.ctx(&git), "work/R_1", Some(&VerifyValue::Command("make t".into()))).unwrap();
        assert_eq!(updated.verify.as_deref(), Some("command: make t"));
        assert_eq!(home.lease("work/R_2").unwrap().verify, None);
        assert_eq!(set_verify(&home.ctx(&git), "work/R_1", None).unwrap().verify, None);
        let error = refusal(set_verify(&home.ctx(&git), "work/R_9", Some(&VerifyValue::None)).unwrap_err());
        assert_eq!(error.type_name(), "키 없음");
    }

    /// 시간 제한 환경 변수: `PM_GIT_TIMEOUT=none` 이면 대화형 `worktree add` 는 끝까지 기다린다(갇힌 git 은 1,800초).
    #[test]
    fn worktree_add_unlimited_timeout_follows_env() {
        let mut home = PoolHome::new();
        home.env = crate::env::Env::from_pairs(vec![("PM_GIT_TIMEOUT", "none")]);
        let git = FakeGit::new().on(|args| args.starts_with(&["worktree", "add"]).then(|| ok(1, "")));
        let error = refusal(create_slot(&home.ctx(&git), &create("R", "main")).unwrap_err());
        assert_eq!(error.to_string(), "git worktree add failed for 'work/R_1' (rc=1, out='').");
        let add = git.calls.borrow().iter().find(|call| call.args.starts_with(&["worktree".into(), "add".into()])).cloned().unwrap();
        assert_eq!((add.interactive, add.timeout), (true, None));
        let _ = GitOutput { code: 0, stdout: String::new(), stderr: String::new() };
    }

    /// 다른 동작 D13(7장 G22): 슬롯 폴더 있음 확인의 OS 오류(고리 링크)는 "없음" 이 아니라 엔진 오류다(다음 후보로 넘어가지 않는다).
    #[cfg(unix)]
    #[test]
    fn alloc_slot_folder_os_error_is_engine_error() {
        let home = PoolHome::new();
        let looped = slot_path(&home.home, "work/R_1");
        std::os::unix::fs::symlink(&looped, &looped).unwrap();
        home.make_slot("work/R_2");
        home.seed(&[lease("work/R_1", "R", "", "idle"), lease("work/R_2", "R", "", "idle")]);
        let git = FakeGit::new();
        assert!(alloc(&home.ctx(&git), "R", "t1", None).unwrap_err().engine_error().is_some());
        assert_eq!(home.lease("work/R_2").unwrap().state, "idle");
        assert!(git.calls.borrow().is_empty());
    }

    // ── 지우기의 브랜치 판정(Python `RemoveFakeGit` 꼴) ──

    const BRANCH_TIP: &str = "1111111111111111111111111111111111111111";

    /// 슬롯 `work/R_1` 이 브랜치 `R_1`(부모 `develop`, 로컬에만 있음) 위에 있는 등록된 슬롯. `merged` 면 부모에 합쳐졌다.
    /// 공용 저장소 기본 브랜치는 `default` 이고 None 이면 조회가 실패한다.
    fn remove_home(merged: bool, default: Option<&'static str>) -> (PoolHome, FakeGit) {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[lease("work/R_1", "R", "", "idle")]);
        let git = FakeGit::new()
            .with_head("R_1")
            .on(|args| (args == ["rev-parse", "--git-common-dir"]).then(|| ok(0, ".\n")))
            .on(move |args| {
                (args.ends_with(&["rev-parse", "--symbolic-full-name", "HEAD"])).then(|| match default {
                    Some(branch) => ok(0, &format!("refs/heads/{branch}\n")),
                    None => ok(128, "fatal: ambiguous argument 'HEAD'\n"),
                })
            })
            .on(|args| args.starts_with(&["show-ref"]).then(|| ok(if args[3].starts_with("refs/heads/") { 0 } else { 1 }, "")))
            .on(|args| {
                (args.starts_with(&["rev-parse", "--verify", "--quiet"])).then(|| ok(0, &format!("{BRANCH_TIP}\n")))
            })
            .on(move |args| args.starts_with(&["merge-base", "--is-ancestor"]).then(|| ok(if merged { 0 } else { 1 }, "")))
            .on(|args| args.starts_with(&["log", "--format=%h %s"]).then(|| ok(0, "c0ffee0 wip\n")));
        git.config.borrow_mut().push(("branch.R_1.pm-parent".into(), "develop".into()));
        git.config.borrow_mut().push(("branch.R_1.pm-fork".into(), "f0".into()));
        *git.worktree_list.borrow_mut() = home.porcelain("R", &["work/R_1"]);
        (home, git)
    }

    /// Python `test_remove_slot_clean_idle_slot_removes_worktree_and_deletes_merged_branch`·
    /// `test_remove_slot_idle_removal_forced_state_none`: 합쳐진 브랜치는 `worktree remove --force` 뒤 `branch -D`, 행을 지운다.
    #[test]
    fn remove_slot_clean_idle_slot_removes_worktree_and_deletes_merged_branch() {
        let (home, git) = remove_home(true, Some("main"));
        let path = display(&slot_path(&home.home, "work/R_1"));
        let result = remove_slot(&home.ctx(&git), "work/R_1", false, &no_ack()).unwrap().unwrap();
        assert!(git.did(&["worktree", "remove", "--force", &path]));
        assert!(git.did(&["worktree", "prune"]));
        assert!(git.did(&["branch", "-D", "--", "R_1"]));
        let deletion = result.branch_deletion.unwrap();
        assert_eq!((deletion.action.as_str(), deletion.reason.as_str()), ("deleted", "merged"));
        assert_eq!((deletion.parent.as_deref(), deletion.parent_ref.as_deref()), (Some("develop"), Some("develop")));
        assert_eq!((result.branch.as_deref(), result.tree_cleaned, result.forced_state), (Some("R_1"), false, None));
        assert_eq!(home.leases(), Vec::<Lease>::new());
        assert!(!git.config.borrow().iter().any(|(key, _)| key.ends_with(".pm-slot")), "합쳐진 브랜치는 보존 기록이 없다");
    }

    /// Python `test_remove_slot_passes_acked_branches_to_judgement`: 안 합쳐진 브랜치는 승인값에 그 이름이 있을 때만 지운다(슬롯 이름은
    /// 승인이 아니다). 보존이면 보존 기록 셋을 쓴다.
    #[test]
    fn remove_slot_passes_acked_branches_to_judgement() {
        let (home, git) = remove_home(false, Some("main"));
        let slot_only: BTreeSet<String> = ["work/R_1".to_string()].into();
        let kept = remove_slot(&home.ctx(&git), "work/R_1", false, &slot_only).unwrap().unwrap().branch_deletion.unwrap();
        assert_eq!((kept.action.as_str(), kept.reason.as_str()), ("preserved", "unmerged"));
        assert!(!git.did(&["branch", "-D"]));
        let recorded: Vec<(String, String)> = git.config.borrow().iter().filter(|(key, _)| key.contains("pm-slot") || key.contains("pm-preserved")).cloned().collect();
        assert_eq!(
            recorded,
            [
                ("branch.R_1.pm-slot".to_string(), "work/R_1".to_string()),
                ("branch.R_1.pm-preserved-at".to_string(), "2026-12-10T00:00:00+00:00".to_string()),
                ("branch.R_1.pm-preserved-reason".to_string(), "unmerged".to_string()),
            ]
        );
        let (home, git) = remove_home(false, Some("main"));
        let acked: BTreeSet<String> = ["work/R_1".to_string(), "R_1".to_string()].into();
        let gone = remove_slot(&home.ctx(&git), "work/R_1", false, &acked).unwrap().unwrap().branch_deletion.unwrap();
        assert_eq!((gone.action.as_str(), gone.reason.as_str()), ("deleted", "acked"));
        assert_eq!(gone.unmerged_commits, ["c0ffee0 wip"]);
        assert!(git.did(&["branch", "-D", "--", "R_1"]));
    }

    /// Python `test_remove_slot_branch_lookup_failure_raises_without_deleting`: 공용 저장소 기본 브랜치를 읽지 못하면 보존으로 바꾸지
    /// 않고 `BranchParentError`. 지우기 시도는 없고 행은 멈춘 자리에 남는다.
    #[test]
    fn remove_slot_branch_lookup_failure_raises_without_deleting() {
        let (home, git) = remove_home(true, None);
        let error = refusal(remove_slot(&home.ctx(&git), "work/R_1", false, &no_ack()).unwrap_err());
        assert_eq!(error.type_name(), "BranchParentError");
        assert!(error.to_string().contains("기본 브랜치"), "{error}");
        assert!(!git.did(&["branch", "-D"]));
        assert_eq!(home.leases().iter().map(|lease| lease.slot.as_str()).collect::<Vec<_>>(), ["work/R_1"]);
    }

    /// Python `test_remove_slot_preserved_record_write_failure_raises_and_keeps_record_row`: 보존 기록 쓰기의 0 아닌 종료는
    /// `BranchParentError`(기록 없이 넘어가지 않는다)이고 행은 남는다.
    #[test]
    fn remove_slot_preserved_record_write_failure_raises_and_keeps_record_row() {
        let (home, git) = remove_home(false, Some("main"));
        let git = git.on(|args| (args.get(1) == Some(&"branch.R_1.pm-slot")).then(|| ok(255, "error: could not lock config file\n")));
        let error = refusal(remove_slot(&home.ctx(&git), "work/R_1", false, &no_ack()).unwrap_err());
        assert_eq!(error.type_name(), "BranchParentError");
        assert!(error.to_string().contains("보존 기록 쓰기 실패"), "{error}");
        assert_eq!(home.leases().iter().map(|lease| lease.slot.as_str()).collect::<Vec<_>>(), ["work/R_1"]);
    }

    // ── 대여 왕복·같은 task 의 두 대여·남은 폴더·검증 값 ──

    /// 바꿔 옮김: Python `test_the_round_trip_of_a_real_release_flips_the_record`(단언 도우미 `lease_is_open` 대신 행 값). 대여가 열고
    /// 반납이 닫으며, 잠금 파일은 홈의 `.local/worktree-leases.lock` 하나다.
    #[test]
    fn alloc_then_release_round_trip_flips_the_row() {
        let home = PoolHome::new();
        home.make_slot("work/proj_1");
        home.seed(&[lease("work/proj_1", "proj", "", "idle")]);
        let git = FakeGit::new();
        let leased = alloc(&home.ctx(&git), "proj", "proj_1", None).unwrap();
        assert_eq!((leased.state.as_str(), leased.session.as_str()), ("leased", "proj_1"));
        assert_eq!(home.lease("work/proj_1").unwrap(), leased);
        let released = release(&home.ctx(&git), "work/proj_1", None, None).unwrap();
        assert_eq!((released.state.as_str(), released.session.as_str(), released.git.is_none()), ("idle", "", true));
        assert_eq!(home.lease("work/proj_1").unwrap(), released);
        assert!(crate::paths::leases_lock(&home.home).is_file());
        assert_eq!(crate::paths::leases_lock(&home.home), home.root().join(".project_manager/.local/worktree-leases.lock"));
    }

    /// Python `test_task_alloc_always_new_lease_two_slots`: 같은 task 가 두 번 빌리면 서로 다른 두 슬롯을 받고 둘 다 그 task 의 슬롯이다.
    #[test]
    fn task_alloc_twice_leases_two_slots() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.make_slot("work/R_2");
        home.seed(&[lease("work/R_1", "R", "", "idle"), lease("work/R_2", "R", "", "idle")]);
        let git = FakeGit::new();
        let first = alloc(&home.ctx(&git), "R", "job", None).unwrap();
        let second = alloc(&home.ctx(&git), "R", "job", None).unwrap();
        assert_eq!((first.slot.as_str(), second.slot.as_str()), ("work/R_1", "work/R_2"));
        let held: Vec<String> = crate::pool_store::slots_for_task(&home.home, "job").unwrap().into_iter().map(|lease| lease.slot).collect();
        assert_eq!(held, ["work/R_1", "work/R_2"]);
        assert!(matches!(refusal(alloc(&home.ctx(&git), "R", "job", None).unwrap_err()), SlotRefusal::NeedsCreate(_)));
    }

    /// Python `test_prune_stale_leases_keeps_present_worktree`: 폴더가 있으면 state 가 `creating` 이어도 남긴다.
    #[test]
    fn prune_stale_leases_keeps_present_creating_row() {
        let home = PoolHome::new();
        std::fs::create_dir_all(slot_path(&home.home, "work/R_1")).unwrap();
        home.seed(&[lease("work/R_1", "R", "", "creating")]);
        let git = FakeGit::new();
        assert_eq!(prune_stale_leases(&home.ctx(&git)).unwrap(), Vec::<String>::new());
        assert_eq!(home.lease("work/R_1").unwrap().state, "creating");
    }

    /// Python `test_set_verify_empty_records_raises_keyerror`·`…_leaves_other_slots_untouched`·`…_missing_slot_raises_keyerror`.
    #[test]
    fn set_verify_keeps_other_slot_values_and_missing_rows_are_key_errors() {
        let home = PoolHome::new();
        let git = FakeGit::new();
        let empty = refusal(set_verify(&home.ctx(&git), "work/R_1", Some(&VerifyValue::None)).unwrap_err());
        assert_eq!((empty.type_name(), empty.to_string().as_str()), ("키 없음", "\"no lease for slot 'work/R_1'\""));
        assert!(!crate::paths::leases_file(&home.home).exists(), "빈 기록에서 거절하면 파일을 만들지 않는다");
        home.seed(&[lease("work/R_1", "R", "", "idle"), Lease { verify: Some("command: b".into()), ..lease("work/R_2", "R", "", "idle") }]);
        set_verify(&home.ctx(&git), "work/R_1", Some(&VerifyValue::None)).unwrap();
        let by_slot: Vec<(String, Option<String>)> = home.leases().into_iter().map(|lease| (lease.slot, lease.verify)).collect();
        assert_eq!(by_slot, [("work/R_1".to_string(), Some("none".to_string())), ("work/R_2".to_string(), Some("command: b".to_string()))]);
        let before = std::fs::read(crate::paths::leases_file(&home.home)).unwrap();
        assert_eq!(refusal(set_verify(&home.ctx(&git), "work/Z_9", Some(&VerifyValue::None)).unwrap_err()).type_name(), "키 없음");
        assert_eq!(std::fs::read(crate::paths::leases_file(&home.home)).unwrap(), before);
    }

    // ── 폴더 지정 만들기·대여(Python `test_worktree_sparse_folders.py` 의 `_RecordingGit` 시험) ──

    /// git 판 2.43, 트리 `a` 만 있는 가짜 git. `worktree add` 는 슬롯 폴더와 `.git` 을 만든다.
    fn sparse_git(home: &PoolHome, version: &'static str) -> FakeGit {
        let root = home.root().to_path_buf();
        FakeGit::new()
            .on(move |args| (args == ["version"]).then(|| ok(0, &format!("git version {version}\n"))))
            .on(|args| {
                args.starts_with(&["ls-tree", "-z"]).then(|| {
                    let folder = args[args.len() - 1];
                    ok(0, &if folder == "a" { format!("040000 tree {}\t{folder}\0", "0".repeat(40)) } else { String::new() })
                })
            })
            .on(move |args| {
                args.starts_with(&["worktree", "add"]).then(|| {
                    let path = root.join(args[args.len() - 2]);
                    std::fs::create_dir_all(&path).unwrap();
                    std::fs::write(path.join(".git"), "gitdir: x\n").unwrap();
                    ok(0, "")
                })
            })
    }

    fn call_index(git: &FakeGit, prefix: &[&str]) -> usize {
        git.calls.borrow().iter().position(|call| call.args.len() >= prefix.len() && call.args[..prefix.len()] == *prefix).unwrap_or_else(|| panic!("{prefix:?} 없음: {:?}", git.argvs()))
    }

    /// Python `test_create_slot_with_folders_never_writes_the_full_tree`: 판 확인 → 폴더 확인 → `worktree add --no-checkout` → 규칙 →
    /// 인자 없는 대화형 checkout. 폴더 없는 만들기의 인자 줄은 `create_slot_pool_slot_call_order_and_idle_row` 가 본다.
    #[test]
    fn create_slot_with_folders_never_writes_the_full_tree() {
        let home = PoolHome::new();
        let git = sparse_git(&home, "2.43.0");
        let folders = ["a".to_string()];
        let created = create_slot(&home.ctx(&git), &CreateSlot { folders: Some(&folders), ..create("R", "main") }).unwrap();
        assert_eq!((created.slot.as_str(), created.state.as_str()), ("work/R_1", "idle"));
        let order = [
            call_index(&git, &["version"]),
            call_index(&git, &["ls-tree", "-z", "--", "origin/main", "a"]),
            call_index(&git, &["worktree", "add", "--no-checkout"]),
            call_index(&git, &["sparse-checkout", "set", "--cone", "--", "a"]),
            call_index(&git, &["checkout", "--no-recurse-submodules"]),
        ];
        assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?} {:?}", git.argvs());
        let path = display(&slot_path(&home.home, "work/R_1"));
        let add = &git.calls.borrow()[order[2]];
        assert_eq!(add.args, ["worktree", "add", "--no-checkout", "--detach", "--", path.as_str(), "origin/main"]);
        assert!(add.interactive && git.calls.borrow()[order[4]].interactive);
        assert!(!git.did(&["submodule", "update"]), "꺼낸 gitlink 가 없으면 submodule 을 받지 않는다");
    }

    /// Python `test_folders_require_git_2_36_or_newer`: git 2.36 미만이면 만들기는 `worktree add` 없이, 대여는 폴더 규칙 호출 없이
    /// 거절하고 대여 기록이 그대로다.
    #[test]
    fn folders_require_git_2_36_or_newer() {
        let home = PoolHome::new();
        let folders = ["a".to_string()];
        let old = sparse_git(&home, "2.35.8");
        let error = refusal(create_slot(&home.ctx(&old), &CreateSlot { folders: Some(&folders), ..create("R", "main") }).unwrap_err());
        assert_eq!(error.type_name(), "SlotFoldersRefused");
        assert!(error.to_string().contains("2.36"), "{error}");
        assert!(!old.did(&["worktree", "add"]));
        assert_eq!(home.leases(), Vec::<Lease>::new());
        home.make_slot("work/R_1");
        home.seed(&[lease("work/R_1", "R", "", "idle")]);
        let before = std::fs::read(crate::paths::leases_file(&home.home)).unwrap();
        let old = sparse_git(&home, "2.35.8");
        let error = refusal(alloc(&home.ctx(&old), "R", "t", Some(&folders)).unwrap_err());
        assert!(error.to_string().contains("2.36"), "{error}");
        assert!(!old.did(&["sparse-checkout"]));
        assert_eq!(std::fs::read(crate::paths::leases_file(&home.home)).unwrap(), before);
    }

    /// Python `test_sparse_creation_failure_rolls_back_the_lease_and_worktree`(넷 펼침): 규칙·꺼내기·gitlink 조회·submodule 받기 중
    /// 어느 단계가 실패해도 만든 작업 폴더를 되돌리고 임시 행을 지운다.
    #[test]
    fn sparse_creation_failure_rolls_back_the_lease_and_worktree() {
        for stage in ["set", "checkout", "ls-files", "update"] {
            let home = PoolHome::new();
            let git = sparse_git(&home, "2.43.0").on(move |args| {
                let failing = (stage == "set" && args.first() == Some(&"sparse-checkout"))
                    || (stage == "checkout" && args == ["checkout", "--no-recurse-submodules"])
                    || (stage == "ls-files" && args.first() == Some(&"ls-files"))
                    || (stage == "update" && args.starts_with(&["submodule", "update"]));
                if failing {
                    return Some(ok(1, "failed"));
                }
                args.first().filter(|first| **first == "ls-files").map(|_| ok(0, &format!("H 160000 {} 0\ta/subm\0", "a".repeat(40))))
            });
            let folders = ["a".to_string()];
            create_slot(&home.ctx(&git), &CreateSlot { folders: Some(&folders), ..create("R", "main") }).unwrap_err();
            assert_eq!(home.leases(), Vec::<Lease>::new(), "{stage}");
            assert!(git.did(&["worktree", "remove"]), "{stage}: {:?}", git.argvs());
        }
    }

    /// 리뷰 F-001: 등록부 base 칸은 `worktree add` 와 `ls-tree` 에서 `--` 뒤에 간다. `-` 로 시작하는 base 도 git 옵션이 아니라 ref 로
    /// 넘어가고(가짜 git 이 기록한 인자), 바른 base 의 인자는 `--` 말고 그대로다(`create_slot_pool_slot_call_order_and_idle_row`).
    #[test]
    fn create_slot_passes_base_after_end_of_options() {
        let home = PoolHome::new();
        let mut git = sparse_git(&home, "2.43.0");
        git.origin_has_base = false;
        let folders = ["a".to_string()];
        create_slot(&home.ctx(&git), &CreateSlot { folders: Some(&folders), ..create("R", "--upload-pack=x") }).unwrap();
        let path = display(&home.root().join("work/R_1"));
        assert!(git.did(&["ls-tree", "-z", "--", "--upload-pack=x", "a"]), "{:?}", git.argvs());
        assert!(git.did(&["worktree", "add", "--no-checkout", "--detach", "--", &path, "--upload-pack=x"]), "{:?}", git.argvs());
    }

    // ── slot_worktree_at — `--cwd` 가 대여 슬롯을 가리킬 때의 `.git` 확인(R4-08 이 넘긴 것) ──

    /// `.git` 없는 슬롯 폴더.
    fn bare_folder(home: &PoolHome, slot: &str) -> PathBuf {
        let path = home.make_slot(slot);
        std::fs::remove_file(path.join(".git")).unwrap();
        path
    }

    fn leases_text(home: &PoolHome, text: &str) {
        std::fs::write(home.root().join(".project_manager/.local/worktree-leases.json"), text).unwrap();
    }

    /// 대여 슬롯 폴더와 그 아래 폴더에 `.git` 이 없으면 엔진 오류(RuntimeError, R3-04 글)다. git 은 부르지 않는다.
    #[test]
    fn slot_worktree_at_refuses_a_leased_slot_without_git() {
        let home = PoolHome::new();
        let slot = bare_folder(&home, "work/R_1");
        std::fs::create_dir_all(slot.join("src")).unwrap();
        leases_text(&home, r#"{"leases": [{"slot": "work/R_1", "repo": "R", "session": "t1", "state": "leased"}]}"#);
        for path in [slot.clone(), slot.join("src")] {
            let error = engine(slot_worktree_at(&path).unwrap_err());
            assert_eq!(error.kind, "실행 오류");
            assert_eq!(error.detail, slot_without_git_detail("work/R_1", &crate::paths::resolve_lenient(&slot).unwrap()));
        }
    }

    /// `.git` 이 있는 대여 슬롯, 대여 행 없는 work 폴더, PM 홈, work 밖 폴더, 없는 슬롯 폴더는 판정하지 않는다.
    #[test]
    fn slot_worktree_at_passes_other_folders() {
        let home = PoolHome::new();
        let slot = home.make_slot("work/R_1");
        let unleased = bare_folder(&home, "work/R_2");
        std::fs::create_dir_all(home.root().join("docs")).unwrap();
        leases_text(&home, r#"{"leases": [{"slot": "work/R_1", "repo": "R", "session": "t1", "state": "leased"}, {"slot": "work/R_3", "repo": "R", "session": "t1", "state": "leased"}]}"#);
        for path in [slot, unleased, home.root().to_path_buf(), home.root().join("docs"), home.root().join("work/R_3")] {
            slot_worktree_at(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        }
    }

    /// 대여 기록이 없으면 판정하지 않고, 손상이면 엔진 오류다.
    #[test]
    fn slot_worktree_at_reads_the_leases_strictly() {
        let home = PoolHome::new();
        let slot = bare_folder(&home, "work/R_1");
        slot_worktree_at(&slot).unwrap();
        leases_text(&home, "{broken");
        assert!(matches!(slot_worktree_at(&slot), Err(SlotOpError::Pm(PmError::Engine(_)))));
    }

    /// 대여 기록의 슬롯 값은 정규화해 견준다(역슬래시, 끝 빗금, 앞뒤 공백).
    #[test]
    fn slot_worktree_at_normalizes_the_slot_value() {
        let home = PoolHome::new();
        let slot = bare_folder(&home, "work/R_1");
        leases_text(&home, r#"{"leases": [{"slot": " work\\R_1/ ", "repo": "R", "session": "t1", "state": "leased"}]}"#);
        assert!(slot_worktree_at(&slot).is_err());
    }

}
