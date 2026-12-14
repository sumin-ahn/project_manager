//! 부트스트랩이 모으는 값 — 최신 맞추기(fetch·ff), board·Git 절, board git, 사용자 연속성, 차수·할 일, 다른 활성 PM, 검증 절, 다른
//! 창 글의 재료 (Python `cli/bootstrap.py` 의 `_sync_scope`·`_collect_*`·`_handover_*`, `app/bootstrap_history.py` 의 대여 목록).
//!
//! git 은 슬롯 확인을 지난 폴더(또는 PM 홈·board 폴더)의 갇힌 git(`SlotGit`)으로 부르고 값은 표준 출력에서만 읽는다(Python 은 표준
//! 오류를 붙여 읽는다, D9). 정한 종료 코드 밖은 엔진 오류다(D8). 예외는 최신 맞추기의 `git fetch origin` 하나로, 0 아닌 종료와
//! 20초 시간 초과를 그 범위의 "fetch 실패" 로 두고 계속한다(P7, PM 판단 K2). 뒤처진 깨끗한 범위는 `merge --ff-only @{u}` 로 맞추고
//! 실패는 엔진 오류다(K3).

use crate::board_git::path_exists;
use crate::ctx::Ctx;
use crate::fnmatch::glob_names;
use crate::fs::{is_dir, read_text};
use crate::lease_store::user_name;
use crate::paths::{dashboard_file, display, log_file, slot_path};
use crate::pool_store::{lease_owned_by_task, list_leases};
use crate::regression::{applied_command, slot_record_state, tree_verification, TreeVerificationError};
use crate::stores::areas_rows;
use crate::submodule_git::upstream_status;
use crate::worktree_git::{current_branch_at, SlotGit};
use crate::worktree_pool::{fetch_origin_or_warn, FetchFallback};
use pm_core::areas_rules::row_get;
use pm_core::bootstrap_history::parse_log_last_entry;
use pm_core::bootstrap_report::{posix_path_text, BoardGit, DashboardOthers, FreshnessScope, RecordView, VerifySlot, VerifySummary};
use pm_core::bootstrap_rules::{parse_git_branch, parse_git_log, parse_git_status};
use pm_core::exit::{EngineError, PmError};
use pm_core::git_freshness::{behind_warning, freshness_decision, parse_git_ahead_behind, Scope};
use pm_core::handoff_text::verify_state_text;
use pm_core::identity_args::Workspace;
use pm_core::slot_dashboard::parse_dashboard_sections;
use pm_core::verify_rules::{parse, render, Layer, Resolved, SlotRecord};
use pm_core::worktree_records::Lease;
use pm_pycompat::pyfmt::{py_repr_str, py_splitlines, py_strip};
use pm_pycompat::pyjson::JValue;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 최신 맞추기의 `git fetch origin` 시간 제한(Python `GIT_NETWORK_TIMEOUT`).
pub const GIT_NETWORK_TIMEOUT: Duration = Duration::from_secs(20);
/// `freshness_decision` 이 자동 동기를 고른 상태 글.
const STATE_SYNC: &str = "동기";
/// `rev-parse -q --verify HEAD` 가 커밋 없는 저장소에 내는 종료 코드.
const NO_COMMIT_RC: i32 = 1;
/// 위임 준비 사본의 라운드 단계가 없을 때의 글.
const NO_ROUND_FILE: &str = "(라운드 파일 없음 = 1라운드)";
/// 다른 창 글의 브랜치를 모를 때.
const UNKNOWN_BRANCH: &str = "(미상·detached)";
/// 대여 행 slot 에서 세션 이름을 끌어낼 때 떼는 앞부분(Python `_read_leased_sessions_slots`).
const WORK_PREFIX: &str = "work/";

/// board 폴더(`.project_manager/board`, Python `_board_dir`). `.git` 이 있을 때만 git 으로 읽는다(D11).
pub fn board_git_dir(ctx: &Ctx) -> Result<Option<PathBuf>, PmError> {
    let parent = ctx.home.local_dir.parent().unwrap_or(&ctx.home.local_dir);
    let board = parent.join("board");
    Ok(path_exists(&board.join(".git")).map_err(EngineError::from)?.then_some(board))
}

fn checked(git: &SlotGit, args: &[&str]) -> Result<String, PmError> {
    Ok(git.run_checked(args)?.stdout)
}

/// 브랜치(없으면 분리 HEAD)와 그 브랜치의 ahead/behind(upstream 이 풀리지 않으면 None).
fn branch_and_divergence(git: &SlotGit) -> Result<(Option<String>, Option<(i64, i64)>), PmError> {
    let Some(branch) = current_branch_at(git)? else { return Ok((None, None)) };
    let (_, resolved) = upstream_status(git)?;
    if !resolved {
        return Ok((Some(branch), None));
    }
    let args = ["rev-list", "--left-right", "--count", "HEAD...@{u}"];
    let counted = checked(git, &args)?;
    let parsed = parse_git_ahead_behind(&counted).ok_or_else(|| {
        EngineError::new("RuntimeError", format!("git {} 출력을 읽지 못했다: {}", args.join(" "), py_repr_str(&counted)))
    })?;
    Ok((Some(branch), Some(parsed)))
}

/// 최신 맞추기의 범위 하나가 어디인가.
pub enum ScopeKind<'a> {
    /// PM 홈(board 범위를 함께 돈다).
    Home,
    /// board 폴더.
    Board,
    /// 보유 슬롯(fetch·ff 바로 앞에서 소유를 다시 본다).
    Slot { slot: &'a str, task: &'a str },
}

/// `_require_task_slot_ownership(slot, action)` — 그 슬롯이 지금도 이 task 의 leased 행인가. 아니면 `[중단·소유권 재검증]` 거절.
fn require_slot_ownership(ctx: &Ctx, slot: &str, task: &str, action: &str) -> Result<(), PmError> {
    match lease_owned_by_task(&ctx.home, slot, task) {
        Ok(true) => Ok(()),
        Ok(false) => Err(PmError::Reject(format!(
            "[중단·소유권 재검증] task 슬롯 {}은 더 이상 state=leased && session={}가 아닙니다 — {action}을 중단합니다. 새 소유자의 작업공간을 변경하거나 검증하지 않습니다.",
            py_repr_str(slot),
            py_repr_str(task)
        ))),
        Err(error) => Err(PmError::Reject(format!(
            "[중단·소유권 재검증] task 슬롯 {} 대여 기록 조회 실패 — {}. {action}을 실행하지 않습니다.",
            py_repr_str(slot),
            error_text(&error)
        ))),
    }
}

/// 슬롯 조작 오류를 명령 끝 오류로(거절이면 그 형 이름의 엔진 오류).
pub fn slot_op_error(error: crate::worktree_pool::SlotOpError) -> PmError {
    match error {
        crate::worktree_pool::SlotOpError::Pm(error) => error,
        crate::worktree_pool::SlotOpError::Refused(refusal) => PmError::Engine(EngineError::new(refusal.type_name(), refusal.to_string())),
    }
}

/// Python `str(exc)` 자리 — 엔진 오류는 그 글, 거절은 그 글.
pub fn error_text(error: &PmError) -> String {
    match error {
        PmError::Reject(text) => text.clone(),
        PmError::Engine(error) => error.detail.clone(),
    }
}

/// `_sync_scope(label, dir)` — fetch → 브랜치·dirty·ahead/behind → 동기면 ff. PM 홈이면 board 범위를 `board_sync` 에 단다.
pub fn sync_scope(ctx: &Ctx, label: &str, dir: &Path, kind: ScopeKind) -> Result<FreshnessScope, PmError> {
    if let ScopeKind::Slot { slot, task } = kind {
        require_slot_ownership(ctx, slot, task, "git fetch/pull 실행")?;
    }
    let git = SlotGit::new(ctx.git, ctx.env, dir)?;
    let fetch_git = SlotGit { runner: ctx.git, cwd: dir.to_path_buf(), timeout: GIT_NETWORK_TIMEOUT };
    let fetched = fetch_origin_or_warn(ctx, &fetch_git, FetchFallback::Freshness).map_err(slot_op_error)?;
    let branch = current_branch_at(&git)?;
    let dirty = !py_strip(&checked(&git, &["status", "-s"])?).is_empty();
    let divergence = match branch {
        Some(_) => branch_and_divergence(&git)?.1,
        None => None,
    };
    let mut scope = FreshnessScope {
        label: label.to_string(),
        dir: display(dir),
        fetched,
        detached: branch.is_none(),
        branch,
        dirty,
        ahead: divergence.map(|(ahead, _)| ahead),
        behind: divergence.map(|(_, behind)| behind),
        pulled: false,
        note: None,
        state: "",
        board_sync: None,
    };
    let judged = scope.judged();
    let (state, _) = freshness_decision(&judged);
    scope.state = state;
    if state == STATE_SYNC {
        if let ScopeKind::Slot { slot, task } = kind {
            require_slot_ownership(ctx, slot, task, "git pull 실행")?;
        }
        let was_behind = scope.behind.unwrap_or(0);
        git.run_checked(&["merge", "--ff-only", "@{u}"])?;
        scope.pulled = true;
        scope.behind = Some(0);
        scope.note = Some(match kind {
            ScopeKind::Board => format!("board ff-pull 동기 완료 (branch 유지·behind {was_behind}→0)"),
            _ => format!("ff-pull 동기 완료 (behind {was_behind}→0)"),
        });
    } else if scope.behind.is_some_and(|behind| behind > 0) {
        scope.note = Some(behind_warning(&Scope { note: None, ..judged }));
    }
    if let ScopeKind::Home = kind {
        let board = match board_git_dir(ctx)? {
            Some(board) => Some(Box::new(sync_scope(ctx, "board 서브모듈", &board, ScopeKind::Board)?)),
            None => None,
        };
        scope.board_sync = Some(board);
    }
    Ok(scope)
}

/// `_collect_freshness` — PM 홈(과 board), 보유 슬롯(정렬 차례, PM 홈과 같은 폴더는 뺀다).
pub fn collect_freshness(ctx: &Ctx, task: &str, slots: &[(Lease, PathBuf)]) -> Result<Vec<FreshnessScope>, PmError> {
    let mut scopes = vec![sync_scope(ctx, "PM 홈", &ctx.home.root, ScopeKind::Home)?];
    for (lease, path) in slots {
        if path == &ctx.home.root {
            continue;
        }
        let label = format!("작업 폴더 {}", lease.slot);
        scopes.push(sync_scope(ctx, &label, path, ScopeKind::Slot { slot: &lease.slot, task })?);
    }
    Ok(scopes)
}

/// `_collect_git` — cwd 의 브랜치·최근 커밋(다섯)·작업 트리. 커밋 없는 저장소는 `symbolic-ref --short HEAD` 와 빈 목록이다.
pub fn collect_git(ctx: &Ctx, cwd: &Path) -> Result<(String, Vec<(String, String)>, bool, String), PmError> {
    let git = SlotGit::new(ctx.git, ctx.env, cwd)?;
    let probe_args = ["rev-parse", "-q", "--verify", "HEAD"];
    let probe = git.run(&probe_args).map_err(EngineError::from)?;
    let (branch, commits) = match probe.code {
        0 => {
            let branch = parse_git_branch(&checked(&git, &["rev-parse", "--abbrev-ref", "HEAD"])?).to_string();
            let log = checked(&git, &["log", "--oneline", "-5"])?;
            let commits = parse_git_log(&log).into_iter().map(|(sha, subject)| (sha.to_string(), subject.to_string())).collect();
            (branch, commits)
        }
        NO_COMMIT_RC => (parse_git_branch(&checked(&git, &["symbolic-ref", "--short", "HEAD"])?).to_string(), Vec::new()),
        _ => return Err(crate::git::called_process_error(&git.cwd, &probe_args, &probe).into()),
    };
    let no_commits = commits.is_empty();
    let working_tree = parse_git_status(&checked(&git, &["status", "--short"])?);
    Ok((branch, commits, no_commits, working_tree))
}

/// `_collect_board_git` — board 폴더의 HEAD(짧은)·dirty·ahead/behind. `.git` 없는 board 는 None(D11).
pub fn collect_board_git(ctx: &Ctx) -> Result<Option<BoardGit>, PmError> {
    let Some(board) = board_git_dir(ctx)? else { return Ok(None) };
    let git = SlotGit::new(ctx.git, ctx.env, &board)?;
    let head = py_strip(&checked(&git, &["rev-parse", "--short", "HEAD"])?).to_string();
    let dirty = !py_strip(&checked(&git, &["status", "-s"])?).is_empty();
    let divergence = branch_and_divergence(&git)?.1;
    Ok(Some(BoardGit { head, dirty, ahead: divergence.map(|(ahead, _)| ahead), behind: divergence.map(|(_, behind)| behind) }))
}

/// `_collect_user_continuity` — 이 task 의 마지막 handoff 머리를 더한 커밋 작성자(`git log -S`)와 지금 사용자. 머리·작성자·사용자 가운데
/// 하나라도 없으면 None.
pub fn collect_user_continuity(ctx: &Ctx, header: Option<&str>) -> Result<Option<String>, PmError> {
    let Some(header) = header else { return Ok(None) };
    let git = SlotGit::new(ctx.git, ctx.env, &ctx.home.root)?;
    let needle = format!("-S{header}");
    let log = display(&log_file(&ctx.home));
    let found = checked(&git, &["log", "-1", "--format=%ae", &needle, "--", &log])?;
    let Some(author) = py_splitlines(py_strip(&found), false).first().map(|line| py_strip(line).to_string()).filter(|a| !a.is_empty()) else {
        return Ok(None);
    };
    let Some(current) = user_name(&ctx.home, ctx.git, None)?.filter(|name| !name.is_empty()) else { return Ok(None) };
    Ok(Some(if current == author {
        format!("사용자: {current} (직전 handoff 작성자와 동일 — 연속)")
    } else {
        format!("⚠ 직전 handoff 는 다른 사용자({author}) — pending intent 는 프로젝트 상태로 취급")
    }))
}

/// 있으면 UTF-8 로 읽은 글(없으면 None). 읽기 실패는 엔진 오류다.
pub fn read_optional_text(path: &Path) -> Result<Option<String>, PmError> {
    if !path_exists(path).map_err(EngineError::from)? {
        return Ok(None);
    }
    Ok(Some(read_text(path).map_err(EngineError::from)?))
}

/// 대여 기록의 leased 행 `(세션, slot)`. 세션 칸이 비면 slot 의 `work/` 뒤(Python `_read_leased_sessions_slots`).
fn leased_sessions(ctx: &Ctx) -> Result<Vec<(String, String)>, PmError> {
    Ok(list_leases(&ctx.home)?
        .into_iter()
        .filter(|lease| lease.state == crate::worktree_pool::STATE_LEASED)
        .map(|lease| {
            let session = if lease.session.is_empty() {
                lease.slot.strip_prefix(WORK_PREFIX).unwrap_or(&lease.slot).to_string()
            } else {
                lease.session.clone()
            };
            (session, lease.slot)
        })
        .filter(|(session, _)| !session.is_empty())
        .collect())
}

/// `_collect_dashboard_others` — 대시보드가 있으면 열린 대여를 가진 다른 task 의 절, 없으면 다른 task 의 leased 행. 비면 None.
/// 대여 기록은 엄격히 읽는다(Python 은 깨진 기록을 "판정 불가" 로 두고 거르지 않는다, C3).
pub fn collect_dashboard_others(ctx: &Ctx, task: &str) -> Result<Option<DashboardOthers>, PmError> {
    let leased = leased_sessions(ctx)?;
    if let Some(text) = read_optional_text(&dashboard_file(&ctx.home))? {
        let others: Vec<(String, String)> = parse_dashboard_sections(&text)
            .into_iter()
            .filter(|(key, _)| *key != task && leased.iter().any(|(session, _)| session == key))
            .map(|(key, body)| (key.to_string(), body.to_string()))
            .collect();
        return Ok((!others.is_empty()).then_some(DashboardOthers::Dashboard(others)));
    }
    let others: Vec<(String, String)> = leased.into_iter().filter(|(session, _)| session != task).collect();
    Ok((!others.is_empty()).then_some(DashboardOthers::Lease(others)))
}

// ── 검증 절 ──────────────────────────────────────────────────────────────

/// 검증 절을 모으다 멈춘 까닭 — `[중단] <글>`(대상·표기) 또는 엔진 오류.
pub enum VerifyStop {
    Refused(String),
    Pm(PmError),
}

impl From<PmError> for VerifyStop {
    fn from(error: PmError) -> Self {
        VerifyStop::Pm(error)
    }
}

impl From<EngineError> for VerifyStop {
    fn from(error: EngineError) -> Self {
        VerifyStop::Pm(error.into())
    }
}

/// areas 의 검증 값이 없는 저장소(저장소 이름 빈 행은 뺀다). 표기 오류는 그 저장소를 붙인 `[중단]`.
fn unset_repos(ctx: &Ctx) -> Result<Vec<String>, VerifyStop> {
    let mut unset = Vec::new();
    for row in areas_rows(&ctx.home)? {
        let repo = row_get(&row, "repo").unwrap_or_default();
        if repo.is_empty() {
            continue;
        }
        match parse(row_get(&row, "verify"), Layer::Repo) {
            Ok(None) => unset.push(repo.to_string()),
            Ok(Some(_)) => {}
            Err(error) => return Err(VerifyStop::Refused(error.with_target(repo).to_string())),
        }
    }
    Ok(unset)
}

/// 슬롯 하나의 검증 대상과 적용 값. 대상 아님·표기 오류는 `[중단]`.
fn slot_verification(ctx: &Ctx, slot: &str) -> Result<(String, Resolved), VerifyStop> {
    match tree_verification(ctx, &slot_path(&ctx.home, slot)) {
        Ok(judged) => match (judged.target, judged.resolved) {
            (Some((repo, _)), Some(resolved)) => Ok((repo, resolved)),
            _ => Err(VerifyStop::Pm(EngineError::new("RuntimeError", format!("보유 슬롯 {} 이 검증 대상 트리가 아니다", py_repr_str(slot))).into())),
        },
        Err(TreeVerificationError::Target(error)) => Err(VerifyStop::Refused(error.to_string())),
        Err(TreeVerificationError::Notation(error)) => Err(VerifyStop::Refused(error.to_string())),
        Err(TreeVerificationError::Pm(error)) => Err(VerifyStop::Pm(error)),
    }
}

/// 계획 단계의 검증 미리 확인 — 저장소 값 표기와 보유 슬롯의 대상·표기만 본다(기록은 최신 맞추기 뒤에 읽는다).
pub fn verify_precheck(ctx: &Ctx, leases: &[Lease]) -> Result<(), VerifyStop> {
    unset_repos(ctx)?;
    for lease in leases {
        slot_verification(ctx, &lease.slot)?;
    }
    Ok(())
}

fn record_view(record: &SlotRecord) -> RecordView {
    match record {
        SlotRecord::Green { rc, .. } => RecordView { state: "green", rc: rc.clone(), reason: None },
        SlotRecord::Red { rc, .. } => RecordView { state: "red", rc: rc.clone(), reason: None },
        SlotRecord::Stale { rc, reason, .. } => RecordView { state: "stale", rc: rc.clone(), reason: Some(reason.clone()) },
        SlotRecord::Missing => RecordView { state: "missing", rc: JValue::Null, reason: None },
    }
}

/// `_collect_verify(leases)` — 정하지 않은 저장소와 보유 슬롯마다 적용 값·출처·최근 기록 판정. 실행하지 않는다.
pub fn collect_verify(ctx: &Ctx, task: &str, leases: &[Lease]) -> Result<VerifySummary, VerifyStop> {
    let unset_repos = unset_repos(ctx)?;
    let mut slots = Vec::new();
    for lease in leases {
        let (repo, resolved) = slot_verification(ctx, &lease.slot)?;
        let record = match applied_command(Some(&resolved)) {
            Some(command) => {
                let workspace =
                    Workspace { slot: lease.slot.clone(), repo: Some(repo.clone()), session: Some(task.to_string()), readonly: false };
                Some(slot_record_state(ctx, &workspace, command)?)
            }
            None => None,
        };
        slots.push(VerifySlot {
            slot: lease.slot.clone(),
            repo,
            value: resolved.value.as_ref().map(render),
            source: resolved.source.map(Layer::name),
            record: record.as_ref().map(record_view),
            text: verify_state_text(&resolved, record.as_ref()),
        });
    }
    Ok(VerifySummary { unset_repos, slots })
}

// ── 다른 창 글의 재료 ────────────────────────────────────────────────────

/// 폴더 안 숨김 아닌 이름(이름 순).
fn child_names(dir: &Path) -> Result<Vec<String>, PmError> {
    let mut names = glob_names(dir, "*")?;
    names.sort();
    Ok(names)
}

/// `_handover_delegate_runs(slots)` — 보유 슬롯 폴더 아래 위임 준비 사본(`TICKET_COPY_REL_ROOT/*/*/*` 의 폴더)마다
/// `<posix 경로> · 라운드 단계: <마지막 rounds/*.md 이름>`.
pub fn handover_delegate_runs(ctx: &Ctx, slots: &[&str]) -> Result<Vec<String>, PmError> {
    let mut rows = Vec::new();
    for slot in slots {
        let root: PathBuf = crate::delegate_records::TICKET_COPY_REL_ROOT.iter().fold(slot_path(&ctx.home, slot), |path, part| path.join(part));
        if !is_dir(&root).map_err(EngineError::from)? {
            continue;
        }
        let mut tickets: Vec<PathBuf> = Vec::new();
        for first in child_names(&root)? {
            let first_dir = root.join(&first);
            if !is_dir(&first_dir).map_err(EngineError::from)? {
                continue;
            }
            for second in child_names(&first_dir)? {
                let second_dir = first_dir.join(&second);
                if !is_dir(&second_dir).map_err(EngineError::from)? {
                    continue;
                }
                for third in child_names(&second_dir)? {
                    let ticket = second_dir.join(&third);
                    if is_dir(&ticket).map_err(EngineError::from)? {
                        tickets.push(ticket);
                    }
                }
            }
        }
        for ticket in tickets {
            let rounds_dir = ticket.join("rounds");
            let mut rounds: Vec<String> = if is_dir(&rounds_dir).map_err(EngineError::from)? {
                glob_names(&rounds_dir, "*.md")?
            } else {
                Vec::new()
            };
            rounds.sort();
            let stage = rounds.last().cloned().unwrap_or_else(|| NO_ROUND_FILE.to_string());
            rows.push(format!("{} · 라운드 단계: {stage}", posix_path_text(&ticket)));
        }
    }
    Ok(rows)
}

/// `_handover_slots` — 보유 슬롯과 그 갈래(폴더 없음·분리 HEAD 는 `(미상·detached)`).
pub fn handover_slots(ctx: &Ctx, slots: &[(Lease, Option<PathBuf>)]) -> Result<Vec<String>, PmError> {
    let mut rows = Vec::new();
    for (lease, path) in slots {
        let branch = match path {
            Some(path) => current_branch_at(&SlotGit::new(ctx.git, ctx.env, path)?)?,
            None => None,
        };
        rows.push(format!("{} (갈래: {})", lease.slot, branch.as_deref().unwrap_or(UNKNOWN_BRANCH)));
    }
    Ok(rows)
}

/// `_handover_last_log` — log 마지막 항목 머리 `[날짜] 종류 | 제목`(log 가 없거나 머리가 없으면 None).
pub fn handover_last_log(ctx: &Ctx) -> Result<Option<String>, PmError> {
    let Some(text) = read_optional_text(&log_file(&ctx.home))? else { return Ok(None) };
    Ok(parse_log_last_entry(&text).map(|entry| format!("[{}] {} | {}", entry.date, entry.kind, entry.title)))
}

#[cfg(test)]
mod tests {
    //! Python `test_pm_bootstrap_parsers.py`(board git·사용자 연속성·최신 맞추기)·`test_pm_bootstrap_task_slot_set.py`(소유 다시 확인)·
    //! `test_slot_dashboard.py`(대여 목록) 의 몫과 새 시험 N05·N06·N11(설계 19장). git 은 폴더와 인자로 답하는 가짜다.
    use super::*;
    use crate::git::{GitError, GitOutput, GitRunner};
    use crate::worktree_pool::fake::{lease, PoolHome};
    use std::cell::RefCell;

    type Answer = Box<dyn Fn(&str, &[&str]) -> Option<Result<GitOutput, GitError>>>;

    /// 폴더 이름표(`home`·`board`·`slot`)와 인자로 답하고 호출을 적는 git. 답이 없는 호출은 패닉한다.
    struct DirGit {
        home: PathBuf,
        answers: Vec<Answer>,
        calls: RefCell<Vec<(String, Vec<String>, Option<Duration>)>>,
    }

    fn out(code: i32, stdout: &str) -> Option<Result<GitOutput, GitError>> {
        Some(Ok(GitOutput { code, stdout: stdout.to_string(), stderr: String::new() }))
    }

    impl DirGit {
        fn new(home: &PoolHome) -> DirGit {
            DirGit { home: home.root().to_path_buf(), answers: Vec::new(), calls: RefCell::new(Vec::new()) }
        }

        fn on(mut self, answer: impl Fn(&str, &[&str]) -> Option<Result<GitOutput, GitError>> + 'static) -> DirGit {
            self.answers.push(Box::new(answer));
            self
        }

        fn label(&self, cwd: &Path) -> String {
            if cwd == self.home {
                "home".into()
            } else if cwd.ends_with(".project_manager/board") {
                "board".into()
            } else {
                "slot".into()
            }
        }

        fn did(&self, label: &str, args: &[&str]) -> bool {
            self.calls.borrow().iter().any(|(at, called, _)| at == label && called == args)
        }
    }

    impl GitRunner for DirGit {
        fn run(&self, cwd: &Path, args: &[&str], _env: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
            let label = self.label(cwd);
            self.calls.borrow_mut().push((label.clone(), args.iter().map(|arg| arg.to_string()).collect(), timeout));
            self.answers.iter().find_map(|answer| answer(&label, args)).unwrap_or_else(|| panic!("답이 없는 git 호출: {label} {args:?}"))
        }
    }

    /// 깨끗한 브랜치 `main` 이 upstream 보다 `behind` 만큼 뒤처진 범위(ahead 0). fetch 는 `fetch_rc`.
    fn scope_git(git: DirGit, fetch_rc: i32, dirty: bool, ahead: i64, behind: i64) -> DirGit {
        git.on(move |_, args| match args {
            ["fetch", "origin"] => out(fetch_rc, ""),
            ["symbolic-ref", "-q", "HEAD"] => out(0, "refs/heads/main\n"),
            ["status", "-s"] => out(0, if dirty { " M a.txt\n" } else { "" }),
            ["rev-parse", "--abbrev-ref", "@{upstream}"] => out(0, "origin/main\n"),
            ["rev-list", "--left-right", "--count", "HEAD...@{u}"] => out(0, &format!("{ahead}\t{behind}\n")),
            ["merge", "--ff-only", "@{u}"] => out(0, ""),
            _ => None,
        })
    }

    fn board_dir(home: &PoolHome) -> PathBuf {
        let board = home.root().join(".project_manager/board");
        std::fs::create_dir_all(&board).unwrap();
        std::fs::write(board.join(".git"), "gitdir: x\n").unwrap();
        board
    }

    fn slot_scope(home: &PoolHome, git: &DirGit, task: &str) -> Result<FreshnessScope, PmError> {
        let path = home.make_slot("work/R_1");
        sync_scope(&home.ctx(git), "작업 폴더 work/R_1", &path, ScopeKind::Slot { slot: "work/R_1", task })
    }

    #[test]
    fn collect_board_git_absent_dir_is_none() {
        let home = PoolHome::new();
        let git = DirGit::new(&home);
        assert_eq!(collect_board_git(&home.ctx(&git)).unwrap(), None);
        // `.git` 없는 board 폴더도 git 을 부르지 않는다(D11).
        std::fs::create_dir_all(home.root().join(".project_manager/board")).unwrap();
        assert_eq!(collect_board_git(&home.ctx(&git)).unwrap(), None);
        assert!(git.calls.borrow().is_empty());
    }

    #[test]
    fn collect_board_git_present_reports_head_dirty_ahead_behind() {
        let home = PoolHome::new();
        board_dir(&home);
        let git = scope_git(DirGit::new(&home), 0, true, 1, 2).on(|_, args| (args == ["rev-parse", "--short", "HEAD"]).then(|| out(0, "abc1234\n")).flatten());
        let board = collect_board_git(&home.ctx(&git)).unwrap().unwrap();
        assert_eq!(board, BoardGit { head: "abc1234".into(), dirty: true, ahead: Some(1), behind: Some(2) });
    }

    #[test]
    fn collect_board_git_no_upstream_ahead_behind_none() {
        let home = PoolHome::new();
        board_dir(&home);
        let git = DirGit::new(&home).on(|_, args| match args {
            ["rev-parse", "--short", "HEAD"] => out(0, "abc1234\n"),
            ["status", "-s"] => out(0, ""),
            ["symbolic-ref", "-q", "HEAD"] => out(0, "refs/heads/main\n"),
            ["rev-parse", "--abbrev-ref", "@{upstream}"] => out(128, ""),
            _ => None,
        });
        let board = collect_board_git(&home.ctx(&git)).unwrap().unwrap();
        assert_eq!((board.dirty, board.ahead, board.behind), (false, None, None));
        assert!(!git.calls.borrow().iter().any(|(_, args, _)| args[0] == "rev-list"));
    }

    fn continuity(author: &'static str, email: &'static str) -> DirGit {
        let home = PoolHome::new();
        DirGit::new(&home).on(move |_, args| match args {
            ["log", "-1", "--format=%ae", ..] => out(0, author),
            ["config", "user.email"] => out(if email.is_empty() { 1 } else { 0 }, email),
            _ => None,
        })
    }

    #[test]
    fn collect_user_continuity_match() {
        let home = PoolHome::new();
        let git = continuity("me@example.com\n", "me@example.com\n");
        let git = DirGit { home: home.root().to_path_buf(), ..git };
        let line = collect_user_continuity(&home.ctx(&git), Some("## [2026-12-11] handoff | PM 1차 (task:t1) → 다음")).unwrap();
        assert_eq!(line.as_deref(), Some("사용자: me@example.com (직전 handoff 작성자와 동일 — 연속)"));
        let calls = git.calls.borrow();
        let log = &calls[0].1;
        assert_eq!(&log[..3], ["log", "-1", "--format=%ae"]);
        assert_eq!(log[3], "-S## [2026-12-11] handoff | PM 1차 (task:t1) → 다음");
        assert_eq!(log[5], display(&crate::paths::log_file(&home.home)));
    }

    #[test]
    fn collect_user_continuity_mismatch() {
        let home = PoolHome::new();
        let git = DirGit { home: home.root().to_path_buf(), ..continuity("other@example.com\n", "me@example.com\n") };
        let line = collect_user_continuity(&home.ctx(&git), Some("## h")).unwrap();
        assert_eq!(line.as_deref(), Some("⚠ 직전 handoff 는 다른 사용자(other@example.com) — pending intent 는 프로젝트 상태로 취급"));
    }

    /// 머리가 없거나 작성자를 못 찾거나(빈 출력) 지금 사용자를 모르면 줄이 없다.
    #[test]
    fn collect_user_continuity_unresolved_is_none() {
        let home = PoolHome::new();
        let git = DirGit { home: home.root().to_path_buf(), ..continuity("", "me@example.com\n") };
        assert_eq!(collect_user_continuity(&home.ctx(&git), None).unwrap(), None);
        assert!(git.calls.borrow().is_empty());
        assert_eq!(collect_user_continuity(&home.ctx(&git), Some("## h")).unwrap(), None);
        let git = DirGit { home: home.root().to_path_buf(), ..continuity("a@b\n", "") };
        assert_eq!(collect_user_continuity(&home.ctx(&git), Some("## h")).unwrap(), None);
    }

    fn owned_home() -> PoolHome {
        let home = PoolHome::new();
        home.seed(&[lease("work/R_1", "R", "t1", "leased")]);
        home
    }

    #[test]
    fn sync_scope_fetch_failure_behind_no_pull() {
        let home = owned_home();
        let git = scope_git(DirGit::new(&home), 128, false, 0, 2);
        let scope = slot_scope(&home, &git, "t1").unwrap();
        assert_eq!((scope.fetched, scope.state, scope.pulled), (false, "수동 동기 필요", false));
        assert_eq!(scope.note.as_deref(), Some("⚠ behind 2 — 수동 동기 필요 (fetch 실패)"));
        assert!(!git.did("slot", &["merge", "--ff-only", "@{u}"]));
        assert!(home.stderr().is_empty(), "부트스트랩 fetch 실패는 경고 줄을 쓰지 않는다");
    }

    /// 같은 이름의 태그가 있어도 브랜치는 `symbolic-ref` 의 `refs/heads/` 뒤 이름이다.
    #[test]
    fn collect_scope_git_tag_collision_yields_pure_branch() {
        let home = owned_home();
        let git = DirGit::new(&home)
            .on(|_, args| (args == ["symbolic-ref", "-q", "HEAD"]).then(|| out(0, "refs/heads/v1\n")).flatten())
            .on(|_, args| (args == ["rev-parse", "--abbrev-ref", "@{upstream}"]).then(|| out(128, "")).flatten());
        let git = scope_git(git, 0, false, 0, 0);
        let scope = slot_scope(&home, &git, "t1").unwrap();
        assert_eq!((scope.branch.as_deref(), scope.detached, scope.state), (Some("v1"), false, "upstream 없음"));
    }

    #[test]
    fn sync_scope_behind_clean_ff_performs_pull() {
        let home = owned_home();
        let git = scope_git(DirGit::new(&home), 0, false, 0, 3);
        let scope = slot_scope(&home, &git, "t1").unwrap();
        assert_eq!((scope.state, scope.pulled, scope.behind), ("동기", true, Some(0)));
        assert_eq!(scope.note.as_deref(), Some("ff-pull 동기 완료 (behind 3→0)"));
        assert!(git.did("slot", &["merge", "--ff-only", "@{u}"]));
    }

    #[test]
    fn sync_scope_behind_dirty_surfaces_no_pull() {
        let home = owned_home();
        let git = scope_git(DirGit::new(&home), 0, true, 0, 1);
        let scope = slot_scope(&home, &git, "t1").unwrap();
        assert_eq!(scope.note.as_deref(), Some("⚠ behind 1 — 수동 동기 필요 (dirty)"));
        assert!(!git.did("slot", &["merge", "--ff-only", "@{u}"]));
    }

    #[test]
    fn sync_scope_diverged_surfaces_no_pull() {
        let home = owned_home();
        let git = scope_git(DirGit::new(&home), 0, false, 2, 1);
        let scope = slot_scope(&home, &git, "t1").unwrap();
        assert_eq!(scope.note.as_deref(), Some("⚠ behind 1 — 수동 동기 필요 (ahead 2 diverged)"));
        assert!(!git.did("slot", &["merge", "--ff-only", "@{u}"]));
    }

    #[test]
    fn sync_board_submodule_absent_is_none() {
        let home = PoolHome::new();
        let git = scope_git(DirGit::new(&home), 1, false, 0, 0);
        let scope = sync_scope(&home.ctx(&git), "PM 홈", home.root(), ScopeKind::Home).unwrap();
        assert_eq!(scope.board_sync, Some(None));
        assert!(git.calls.borrow().iter().all(|(label, _, _)| label == "home"));
    }

    /// board 범위는 브랜치를 바꾸지 않고(`checkout` 없음) `merge --ff-only @{u}` 로 맞춘다(K3).
    #[test]
    fn sync_board_submodule_branch_preserving_pull() {
        let home = PoolHome::new();
        board_dir(&home);
        let git = scope_git(DirGit::new(&home), 0, false, 0, 2);
        let scope = sync_scope(&home.ctx(&git), "PM 홈", home.root(), ScopeKind::Home).unwrap();
        let board = scope.board_sync.unwrap().unwrap();
        assert_eq!((board.label.as_str(), board.pulled), ("board 서브모듈", true));
        assert_eq!(board.note.as_deref(), Some("board ff-pull 동기 완료 (branch 유지·behind 2→0)"));
        assert!(git.did("board", &["merge", "--ff-only", "@{u}"]));
        assert!(!git.calls.borrow().iter().any(|(_, args, _)| args[0] == "checkout"));
    }

    /// 펼침 2 — fetch 앞과 ff 앞에서 소유를 다시 본다. fetch 중 대여 행이 다른 task 로 바뀌면 ff 를 하지 않고 `[중단·소유권 재검증]`.
    #[test]
    fn task_pull_rechecks_owner_before_mutation() {
        let home = owned_home();
        home.seed(&[lease("work/R_1", "R", "other", "leased")]);
        let git = scope_git(DirGit::new(&home), 0, false, 0, 1);
        let PmError::Reject(text) = slot_scope(&home, &git, "t1").unwrap_err() else { panic!() };
        assert!(text.contains("git fetch/pull 실행을 중단합니다") && git.calls.borrow().is_empty(), "{text}");
        let home = owned_home();
        let root = home.root().to_path_buf();
        let swap = DirGit::new(&home).on(move |_, args| {
            if args == ["fetch", "origin"] {
                let home = crate::paths::home_at(&root, None, None).unwrap();
                crate::pool_store::with_lease_lock(&home, || Ok(crate::pool_store::write_leases(&home, &[lease("work/R_1", "R", "other", "leased")])?))
                    .unwrap();
                return out(0, "");
            }
            None
        });
        let git = scope_git(swap, 0, false, 0, 1);
        let PmError::Reject(text) = slot_scope(&home, &git, "t1").unwrap_err() else { panic!() };
        assert!(text.starts_with("[중단·소유권 재검증] task 슬롯 'work/R_1'은 더 이상 state=leased && session='t1'가 아닙니다 — git pull 실행을 중단합니다."), "{text}");
        assert!(!git.did("slot", &["merge", "--ff-only", "@{u}"]));
    }

    /// `test_active_leased_sessions_none_when_record_absent`(바꿔 옮김) — 대여 기록이 없으면 다른 활성 PM 이 없다(절 생략).
    #[test]
    fn active_leased_sessions_none_when_record_absent() {
        let home = PoolHome::new();
        let git = DirGit::new(&home);
        assert_eq!(collect_dashboard_others(&home.ctx(&git), "t1").unwrap(), None);
        home.seed(&[lease("work/R_1", "R", "t1", "leased"), lease("work/R_2", "R", "t2", "leased"), lease("work/R_3", "R", "", "idle")]);
        assert_eq!(collect_dashboard_others(&home.ctx(&git), "t1").unwrap(), Some(DashboardOthers::Lease(vec![("t2".into(), "work/R_2".into())])));
    }

    /// N05 — `symbolic-ref` 128, `status` 실패, upstream 이 있는데 `rev-list` 실패, board git 실패, `log -S` 실패, merge 실패는 값이 아니라
    /// 엔진 오류다(D7·D8).
    #[test]
    fn git_failures_are_engine_errors() {
        let failing = |bad: &'static [&'static str]| {
            let home = owned_home();
            board_dir(&home);
            let git = DirGit::new(&home)
                .on(move |_, args| (args == bad).then(|| out(128, "")).flatten())
                .on(|_, args| (args == ["rev-parse", "--short", "HEAD"]).then(|| out(0, "abc\n")).flatten())
                .on(|_, args| (args[0] == "log").then(|| out(0, "")).flatten());
            let git = scope_git(git, 0, false, 0, 1);
            let ctx = home.ctx(&git);
            let path = home.make_slot("work/R_1");
            let results = [
                sync_scope(&ctx, "s", &path, ScopeKind::Slot { slot: "work/R_1", task: "t1" }).err(),
                collect_board_git(&ctx).err(),
                collect_user_continuity(&ctx, Some("## h")).err(),
            ];
            results.into_iter().flatten().any(|error| matches!(error, PmError::Engine(_)))
        };
        for bad in [
            &["symbolic-ref", "-q", "HEAD"][..],
            &["status", "-s"],
            &["rev-list", "--left-right", "--count", "HEAD...@{u}"],
            &["rev-parse", "--short", "HEAD"],
            &["merge", "--ff-only", "@{u}"],
        ] {
            assert!(failing(Box::leak(bad.to_vec().into_boxed_slice())), "{bad:?}");
        }
        let home = PoolHome::new();
        let git = DirGit::new(&home).on(|_, args| (args[0] == "log").then(|| out(128, "")).flatten());
        assert!(matches!(collect_user_continuity(&home.ctx(&git), Some("## h")), Err(PmError::Engine(_))));
    }

    /// N06 — fetch 0 아닌 종료와 20초 시간 초과는 그 범위를 "fetch 실패" 로 두고 계속한다(PM 판단 K2). fetch 만 20초 제한이다.
    #[test]
    fn fetch_nonzero_and_timeout_continue() {
        let home = owned_home();
        let timeout = DirGit::new(&home).on(|_, args| {
            (args == ["fetch", "origin"]).then(|| Err(GitError::Timeout { argv: vec!["git".into()], after: GIT_NETWORK_TIMEOUT }))
        });
        let git = scope_git(timeout, 0, false, 0, 0);
        let scope = slot_scope(&home, &git, "t1").unwrap();
        assert_eq!((scope.fetched, scope.state), (false, "최신"));
        let calls = git.calls.borrow();
        assert_eq!(calls.iter().find(|(_, args, _)| args[0] == "fetch").unwrap().2, Some(GIT_NETWORK_TIMEOUT));
        assert!(calls.iter().filter(|(_, args, _)| args[0] != "fetch").all(|(_, _, timeout)| *timeout != Some(GIT_NETWORK_TIMEOUT)));
        let missing = DirGit::new(&home).on(|_, args| (args == ["fetch", "origin"]).then(|| Err(GitError::Missing)));
        assert!(matches!(slot_scope(&home, &missing, "t1"), Err(PmError::Engine(_))));
    }

    /// N11 — git 표준 오류의 경고 줄(Windows `core.autocrlf` 경고 꼴)은 `status`·`log` 해석에 들지 않는다(D9).
    #[test]
    fn git_stderr_is_not_output() {
        let home = PoolHome::new();
        let warning = "warning: in the working copy of 'a.txt', LF will be replaced by CRLF the next time Git touches it\n";
        let git = DirGit::new(&home).on(move |_, args| {
            let answer = |stdout: &str| Some(Ok(GitOutput { code: 0, stdout: stdout.to_string(), stderr: warning.to_string() }));
            match args {
                ["rev-parse", "-q", "--verify", "HEAD"] => answer("abc\n"),
                ["rev-parse", "--abbrev-ref", "HEAD"] => answer("main\n"),
                ["log", "--oneline", "-5"] => answer("abc1234 first\n"),
                ["status", "--short"] => answer(""),
                _ => None,
            }
        });
        let (branch, commits, no_commits, working_tree) = collect_git(&home.ctx(&git), home.root()).unwrap();
        assert_eq!((branch.as_str(), commits.len(), no_commits, working_tree.as_str()), ("main", 1, false, "clean"));
    }
}
