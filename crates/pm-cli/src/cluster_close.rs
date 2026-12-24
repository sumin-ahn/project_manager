//! 묶음 종결 (Python `cli/cluster_close.py` 의 `ClusterCloser`, 복구 문 빼고). `pm finish` 가 부른다.
//!
//! 고정 일곱 단계(살아 있는 멤버가 없으면 처분·board 둘): 리뷰 집계 처분(`rounds_resolve`) → 묶음 검증 → 티켓별 완료 기록
//! (`FinishRecord`) → 슬롯 커밋 → 통합 브랜치로 재배치 → 머지 → board·포인터 커밋. 첫 부작용 앞에서 단계마다 선언한 읽기 판정을
//! 모두 모아 한 번에 낸다(선검사). 단계는 자기 부작용이 이미 있는지 관측해 건너뛰므로 다시 실행이 곧 이어가기다. 관측 실패는
//! "됨" 이나 "안 됨" 으로 바꾸지 않고 멈춘다. 종결은 슬롯을 반납하지 않고 변경을 버리는 git 동작을 하지 않는다.
//!
//! Python 판과 다르게 가는 곳(설계 13장): 옛 인자·복구 문 없음(D1), open·전원 done 막음 없음(D2), `.git` 없는 대여 슬롯은 git 0회로
//! 엔진 오류(D3), 재배치 충돌·머지 실패를 그대로 둠(D4·D5), dry-run 재배치 판정이 4단계가 커밋할 경로를 뺌(D6), 커밋 단계가 남은
//! 경로를 올린 뒤 커밋(D7), `rounds resolve`·board 완료·조회의 엔진 오류는 그대로 올림(D9·D10·D13), Ctrl+C 는 단계 경계에서 130(D11),
//! 작업 트리·통합 트리에 git 이 도중에 멈춘 작업(진행 중 표지, 풀리지 않은 충돌 항목)이 있으면 선검사가 막음(D17, Python 판은 그
//! 위에서 커밋한다), 7단계가 엔진 오류에서도 진행 기록을 되돌림(D18).

use crate::board_ticket::{review_completion_of, review_resolution_input, round_completion_problems};
use crate::delegate_review::rounds_resolve;
use crate::finish_record::{CodeTree, FinishError, FinishRecord};
use crate::session_assign::assign_lessons;
use crate::session_cmd::{end_forks, problem_text};
use pm_core::cluster_rules::{cluster_name_of, CLUSTER_STATUSES};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::finish_rules::{close_tree_ambiguous, CloseObservationFailure};
use pm_core::identity_args::{Identity, IdentityKind};
use pm_core::session_rules::{ReviewStage, SessionRole};
use pm_core::ticket_rules::ownership_rejection;
use pm_core::verify_rules::{set_commands, Layer, Resolved, VerifyValue};
use pm_infra::bootstrap_collect::slot_op_error;
use pm_infra::record_push::require_shared_ticket;
use pm_infra::round_maintenance::rounds_mutation_sync_paths;
use pm_infra::cluster_binding::cluster_complete_binding_problem;
use pm_infra::cluster_store::{cluster_field, cluster_members, resolve_code_tree};
use pm_infra::ctx::Ctx;
use pm_infra::finish_context::RepoStagePlan;
use pm_infra::finish_git::{current_branch, git_in_progress, status_entries, unborn_baseline, worktree_list, FinishGitError};
use pm_infra::fs::{board_lock, is_absent, FsError};
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::display;
use pm_infra::pool_store::read_records;
use pm_infra::session_board::{committed_review_stage, TicketFacts};
use pm_infra::test_copy;
use pm_infra::ticket_access::ticket_ownership;
use pm_infra::ticket_store::{cluster_record_path, dump_cluster, find_ticket_exact, load_cluster, load_ticket_mapping};
use pm_infra::verification::{self, VerifyTargetError};
use pm_infra::worktree_pool::{SlotOpError, SlotRefusal};
use pm_pycompat::pyfmt::{py_rstrip, py_splitlines, py_strip};
use pm_pycompat::pyyaml::Value;
use std::cell::RefCell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// 묶음 기록의 진행 기록 키.
const CLOSE_STEP_KEY: &str = "close_step";
const STATUS_KEY: &str = "status";
const CLUSTER_STATUS_CLOSING: &str = "closing";
const CLUSTER_STATUS_CLOSED: &str = "closed";
const TICKET_STATUS_DONE: &str = "done";
const TICKET_STATUS_CLAIMED: &str = "claimed";
const TICKET_STATUS_DISCARDED: &str = "discarded";
/// PM 홈이 board 를 서브모듈로 둘 때의 포인터 경로와 `ls-files --stage` 의 gitlink 모드.
const BOARD_POINTER_PATH: &str = ".project_manager/board";
const SUBMODULE_MODE: &str = "160000";
/// `merge-base --is-ancestor` 의 "조상이 아니다" 종료 코드.
const NOT_ANCESTOR: i32 = 1;
/// 묶음 기록의 브랜치 칸.
const BRANCH_KEY: &str = "branch";
const BASE_BRANCH_KEY: &str = "base_branch";
/// `rounds resolve` 를 부르는 명령 줄.
const DELEGATE_SCRIPT: &str = "pm delegate";

/// 단계 키.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StepKey {
    Resolve,
    Verify,
    Record,
    Commit,
    Rebase,
    Merge,
    Board,
}

impl StepKey {
    fn name(self) -> &'static str {
        match self {
            StepKey::Resolve => "resolve",
            StepKey::Verify => "verify",
            StepKey::Record => "record",
            StepKey::Commit => "commit",
            StepKey::Rebase => "rebase",
            StepKey::Merge => "merge",
            StepKey::Board => "board",
        }
    }

    /// 멤버의 코드 산출을 전제하는 단계(`CODE_STEP_KEYS`).
    fn is_code_step(self) -> bool {
        matches!(self, StepKey::Verify | StepKey::Record | StepKey::Commit | StepKey::Rebase | StepKey::Merge)
    }
}

/// 단계 선언 — 키, 사람이 읽는 이름, 읽기 전용 선검사가 있는가(`STEPS`).
struct StepDef {
    key: StepKey,
    label: &'static str,
    has_precheck: bool,
}

const STEPS: [StepDef; 7] = [
    StepDef { key: StepKey::Resolve, label: "기계 확인 생성·리뷰 집계 티켓 처분", has_precheck: true },
    StepDef { key: StepKey::Verify, label: "묶음 검증", has_precheck: true },
    StepDef { key: StepKey::Record, label: "티켓별 완료 기록", has_precheck: true },
    StepDef { key: StepKey::Commit, label: "슬롯 커밋", has_precheck: false },
    StepDef { key: StepKey::Rebase, label: "통합 브랜치로 재배치", has_precheck: true },
    StepDef { key: StepKey::Merge, label: "통합 브랜치 머지", has_precheck: true },
    StepDef { key: StepKey::Board, label: "board·포인터 커밋", has_precheck: true },
];

/// 이번 종결이 밟는 단계 — 살아 있는 멤버가 없으면 코드 단계를 뺀다(`_steps`).
fn steps_for(has_live_members: bool) -> Vec<&'static StepDef> {
    STEPS.iter().filter(|step| has_live_members || !step.key.is_code_step()).collect()
}

/// 처분 종결 멤버 줄의 코드 단계 키(이름 차례, Python `sorted(CODE_STEP_KEYS)`).
fn sorted_code_step_names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = STEPS.iter().filter(|step| step.key.is_code_step()).map(|step| step.key.name()).collect();
    names.sort_unstable();
    names
}

/// 사유 본문이 같으면 처음 만난 라벨 하나만 남긴다(재배치·머지가 같은 조건을 각자 본다).
fn merge_reasons(labelled: &mut Vec<(String, String)>, label: &str, reasons: Vec<String>) {
    for reason in reasons {
        if !labelled.iter().any(|(known, _)| *known == reason) {
            let shown = format!("[{label}] {reason}");
            labelled.push((reason, shown));
        }
    }
}

/// 머리 줄 — `[close] <C> 종결 시작 (dry_run=<True|False>, 멤버 <n>: <ID들>)`.
fn header_line(cluster: &str, dry_run: bool, declared: &[String]) -> String {
    let flag = if dry_run { "True" } else { "False" };
    format!("[close] {cluster} 종결 시작 (dry_run={flag}, 멤버 {}: {})", declared.len(), declared.join(", "))
}

/// 받아 둔 출력을 두 칸 들여 줄마다(`out.rstrip().splitlines()`).
fn indented_lines(captured: &str) -> Vec<String> {
    py_splitlines(py_rstrip(captured), false).into_iter().map(|line| format!("  {line}")).collect()
}

/// 커밋 문안의 단위와 제목 — 선언 멤버가 하나면 그 티켓(제목이 비면 ID), 아니면 묶음 ID 와 이름(`_unit`).
fn commit_unit(cluster: &str, declared: &[String], single_title: Option<&str>) -> (String, String) {
    if let [ticket] = declared {
        let title = single_title.filter(|title| !title.is_empty()).unwrap_or(ticket.as_str());
        return (ticket.clone(), title.to_string());
    }
    (cluster.to_string(), cluster_name_of(cluster).to_string())
}

/// dry-run 재배치 판정 — 작업 트리 남은 변경에서 4단계 dry-run 이 커밋하겠다고 적은 경로를 뺀다(D6).
fn dirty_after_planned_commits(dirty: Vec<String>, planned: &[String]) -> Vec<String> {
    dirty.into_iter().filter(|path| !planned.contains(path)).collect()
}

/// 멈춤 글(PM 판단 8) 둘째 줄 — 이어가기 안내.
fn resume_line(index: usize, total: usize) -> String {
    format!("  · 종결은 [{index}/{total}] 에서 멈췄다 — 다시 실행하면 끝난 단계는 건너뛰고 이 단계부터 이어간다.")
}

// ── 실패 ────────────────────────────────────────────────────────────────

/// 단계와 선검사의 실패 — 관측 실패는 그 자리에서 멈추고, 그 밖은 엔진 오류(또는 거절)다.
enum CloseError {
    Observation(CloseObservationFailure),
    Pm(PmError),
}

type CloseResult<T> = Result<T, CloseError>;

impl From<PmError> for CloseError {
    fn from(error: PmError) -> Self {
        CloseError::Pm(error)
    }
}

impl From<EngineError> for CloseError {
    fn from(error: EngineError) -> Self {
        CloseError::Pm(PmError::Engine(error))
    }
}

impl From<FsError> for CloseError {
    fn from(error: FsError) -> Self {
        CloseError::Pm(PmError::Engine(error.into()))
    }
}

impl From<pm_infra::git::GitError> for CloseError {
    fn from(error: pm_infra::git::GitError) -> Self {
        CloseError::Pm(PmError::Engine(error.into()))
    }
}

impl From<FinishError> for CloseError {
    fn from(error: FinishError) -> Self {
        match error {
            FinishError::Observation(failure) => CloseError::Observation(failure),
            FinishError::Pm(error) => CloseError::Pm(error),
        }
    }
}

fn observation(text: String) -> CloseError {
    CloseError::Observation(CloseObservationFailure(text))
}

/// 종결 관측 실패는 그대로, 그 밖은 엔진 오류다.
fn finish_git_failure(error: FinishGitError) -> CloseError {
    match error {
        FinishGitError::Close(failure) => CloseError::Observation(failure),
        other => EngineError::from(other).into(),
    }
}

/// 단계가 끝난 뒤의 갈래 — 다음 단계로(None), 막힘 글, Ctrl+C 로 멈춤.
enum StepOutcome {
    Done,
    Blocked(String),
    Interrupted,
}

// ── 받아 두는 출력 ───────────────────────────────────────────────────────

#[derive(Clone, Default)]
struct Captured(Rc<RefCell<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Captured {
    fn sink(&self) -> Sink {
        Sink { writer: Box::new(self.clone()), terminal: false, encoding: Encoding::Utf8 }
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.borrow()).into_owned()
    }
}

// ── 공개 진입 ───────────────────────────────────────────────────────────

/// 종결 요청 — 인자 검사(`C-` 꼴, task 이름)를 지난 값.
pub struct CloseRequest<'a> {
    pub cluster: &'a str,
    pub task: &'a str,
    pub dry_run: bool,
}

/// 종결 본체. `interrupted` 는 Ctrl+C 깃발 읽기(진입은 `InterruptGuard::interrupted`, 시험은 closure). Success(0), Rejected(1: 막음·
/// 단계 실패·관측 실패), Interrupted(130). 엔진 오류는 Err. 깃발이 선 뒤에는 어느 갈래로 끝나든 130 이다(마지막 단계까지 끝난 성공은
/// 0).
pub fn close_cluster(ctx: &Ctx, request: &CloseRequest, interrupted: &dyn Fn() -> bool) -> Result<Exit, PmError> {
    settle(ctx, run_close(ctx, request, interrupted), interrupted)
}

/// 종료 코드를 정하는 한 자리 — 깃발이 서 있으면 실패 글(거절 글, 엔진 오류 줄)을 낸 뒤 130. `pm finish` 의 맨 바깥도 이것을 쓴다.
pub(crate) fn settle(ctx: &Ctx, result: Result<Exit, PmError>, interrupted: &dyn Fn() -> bool) -> Result<Exit, PmError> {
    if matches!(result, Ok(Exit::Success)) || !interrupted() {
        return result;
    }
    match &result {
        Err(PmError::Reject(text)) => ctx.out.err_line(text),
        Err(PmError::Engine(error)) => error.lines().iter().for_each(|line| ctx.out.err_line(line)),
        Ok(_) => {}
    }
    Ok(Exit::Interrupted)
}

/// 종결 본체(종료 코드는 `settle` 이 정한다).
pub(crate) fn run_close(ctx: &Ctx, request: &CloseRequest, interrupted: &dyn Fn() -> bool) -> Result<Exit, PmError> {
    let out = ctx.out;
    let declared = cluster_members(&ctx.home, request.cluster, out)?;
    if declared.is_empty() {
        out.err_line(&format!(
            "\n[중단] 묶음을 찾지 못했다: {} — 멤버 조회는 `pm board cluster show <ticket-group>` 이다.",
            request.cluster
        ));
        return Ok(Exit::Rejected);
    }
    // `closing` 이면 앞 실행이 완료로 옮긴 뒤 멈춘 종결을 잇는 것이다.
    let resumed = cluster_field(&ctx.home, request.cluster, STATUS_KEY, out)?.as_deref() == Some(CLUSTER_STATUS_CLOSING);
    let (mut live, mut closing) = (Vec::new(), Vec::new());
    for ticket in &declared {
        let status = ticket_status(ctx, ticket)?;
        if status.as_deref() == Some(TICKET_STATUS_DISCARDED) {
            continue;
        }
        live.push(ticket.clone());
        if resumed || status.as_deref() != Some(TICKET_STATUS_DONE) {
            closing.push(ticket.clone());
        }
    }
    out.line(&header_line(request.cluster, request.dry_run, &declared));
    let discarded: Vec<&String> = declared.iter().filter(|ticket| !live.contains(ticket)).collect();
    if !discarded.is_empty() {
        let shown: Vec<&str> = discarded.iter().map(|ticket| ticket.as_str()).collect();
        out.line(&format!(
            "  처분 종결 멤버 {}: {} — 코드 산출이 없어 코드 단계는 대상이 아니다({})",
            discarded.len(),
            shown.join(", "),
            sorted_code_step_names().join(", ")
        ));
    }
    // 작업 트리는 실행마다 git 에서 다시 찾는다(다시 실행이 곧 이어가기). 살아 있는 멤버가 없으면 코드 단계가 없어 찾지 않는다.
    let code = if live.is_empty() {
        None
    } else {
        let tree = match resolve_code_tree(&ctx.home, ctx.git, request.cluster, out) {
            Ok(Ok(tree)) => tree,
            Ok(Err(problem)) => return Ok(tree_problem(ctx, &problem)),
            Err(FinishGitError::Close(failure)) => return Ok(tree_problem(ctx, &format!("관측 실패 — {failure}"))),
            Err(FinishGitError::Status(error)) => return Err(EngineError::from(error).into()),
            Err(FinishGitError::Engine(error)) => return Err(error.into()),
        };
        // 고른 트리가 대여 슬롯인데 `.git` 이 없으면 그 폴더에서 git 을 부르지 않고 엔진 오류다(D3).
        let tree = CodeTree::checked(tree)?;
        let branches = declared_branches(ctx, request.cluster)?;
        let Some(branch) = branches.branch else {
            return Err(EngineError::new(
                "실행 오류",
                format!("{} 묶음 기록의 branch 가 작업 트리를 찾은 뒤 사라졌다 — 다시 실행하라.", request.cluster),
            )
            .into());
        };
        Some((tree, branch, branches.base_branch))
    };
    let base_branch = match &code {
        Some((_, _, base)) => base.clone(),
        None => declared_branches(ctx, request.cluster)?.base_branch,
    };
    let (finisher, tree, branch) = match &code {
        Some((tree, branch, _)) => (
            Some(FinishRecord::new(ctx, tree.clone(), request.task, request.cluster, interrupted)),
            Some(tree.path().to_path_buf()),
            Some(branch.clone()),
        ),
        None => (None, None, None),
    };
    let closer = Closer {
        ctx,
        cluster: request.cluster,
        task: request.task,
        dry_run: request.dry_run,
        interrupted,
        declared,
        live,
        closing,
        finisher,
        tree,
        branch,
        integration: base_branch,
        planned_commits: RefCell::new(Vec::new()),
    };
    closer.run()
}

/// `[중단] 작업 트리 해소 — <글>` 과 1.
fn tree_problem(ctx: &Ctx, problem: &str) -> Exit {
    ctx.out.err_line(&format!("\n[중단] 작업 트리 해소 — {problem}"));
    Exit::Rejected
}

/// 그 티켓이 놓인 board 상태(없으면 None). 조회 실패는 엔진 오류다(D13).
fn ticket_status(ctx: &Ctx, ticket: &str) -> Result<Option<String>, EngineError> {
    Ok(find_ticket_exact(&ctx.home, ticket)?.map(|(status, _)| status))
}

/// 묶음 기록이 선언한 두 브랜치(`_declared_branch` — 글이 아니거나 다듬어 비면 없음).
struct DeclaredBranches {
    branch: Option<String>,
    base_branch: Option<String>,
}

fn declared_branches(ctx: &Ctx, cluster: &str) -> Result<DeclaredBranches, EngineError> {
    let record = load_cluster(&ctx.home, cluster, ctx.out)?;
    let text = |key: &str| match record.as_ref().and_then(|fm| fm.get(key)) {
        Some(Value::Str(value)) => Some(py_strip(value).to_string()).filter(|value| !value.is_empty()),
        _ => None,
    };
    Ok(DeclaredBranches { branch: text(BRANCH_KEY), base_branch: text(BASE_BRANCH_KEY) })
}

// ── 본체 ───────────────────────────────────────────────────────────────

struct Closer<'a> {
    ctx: &'a Ctx<'a>,
    cluster: &'a str,
    task: &'a str,
    dry_run: bool,
    interrupted: &'a dyn Fn() -> bool,
    /// 묶음 기록이 선언한 멤버(기록·커밋 문안의 기준).
    declared: Vec<String>,
    /// 처분되지 않은 멤버(코드 단계의 대상).
    live: Vec<String>,
    /// 이 종결이 완료로 옮기는 멤버(도중에 멈춘 앞 실행이 옮긴 것 포함). 앞서 끝난 종결의 멤버는 없다. 배운 점은 이 티켓들의 것만 맡긴다.
    closing: Vec<String>,
    /// 살아 있는 멤버가 있을 때만: 완료 기록, 작업 트리, 묶음 브랜치.
    finisher: Option<FinishRecord<'a>>,
    tree: Option<PathBuf>,
    branch: Option<String>,
    /// 통합 브랜치 선언(없으면 재배치·머지 선검사가 막는다).
    integration: Option<String>,
    /// dry-run 의 4단계가 커밋하겠다고 적은 경로(D6).
    planned_commits: RefCell<Vec<String>>,
}

impl<'a> Closer<'a> {
    fn out(&self) -> &Out {
        self.ctx.out
    }

    /// 살아 있는 멤버가 있을 때만 부르는 자리의 값(코드 단계와 그 선검사).
    fn code_parts(&self) -> (&FinishRecord<'a>, &Path, &str) {
        match (&self.finisher, &self.tree, &self.branch) {
            (Some(finisher), Some(tree), Some(branch)) => (finisher, tree, branch),
            _ => unreachable!("코드 단계는 살아 있는 멤버가 있을 때만 밟는다(steps_for)"),
        }
    }

    fn run(&self) -> Result<Exit, PmError> {
        let out = self.out();
        let steps = steps_for(!self.live.is_empty());
        let reasons = match self.preflight(&steps) {
            Ok(reasons) => reasons,
            Err(CloseError::Observation(failure)) => {
                out.err_line(&format!("\n[중단] 관측 실패 — {failure}"));
                return Ok(Exit::Rejected);
            }
            Err(CloseError::Pm(error)) => return Err(error),
        };
        if !reasons.is_empty() {
            out.err_line(&format!(
                "\n[중단] 종결 선검사 — 막는 조건 {}건. 아직 아무 부작용도 내지 않았다. 전부 해소한 뒤 다시 실행하라:",
                reasons.len()
            ));
            for (index, reason) in reasons.iter().enumerate() {
                out.err_line(&format!("  {}. {reason}", index + 1));
            }
            return Ok(Exit::Rejected);
        }
        let total = steps.len();
        for (offset, step) in steps.iter().enumerate() {
            let index = offset + 1;
            if (self.interrupted)() {
                return Ok(self.stopped(index, total));
            }
            out.line(&format!("\n[{index}/{total}] {}...", step.label));
            let outcome = match self.step(step.key) {
                Ok(outcome) => outcome,
                Err(CloseError::Observation(failure)) => StepOutcome::Blocked(format!("관측 실패 — {failure}")),
                Err(CloseError::Pm(error)) => return Err(error),
            };
            match outcome {
                StepOutcome::Done => {}
                StepOutcome::Blocked(block) => {
                    out.err_line(&format!("\n[중단] {block}"));
                    out.err_line(&resume_line(index, total));
                    return Ok(Exit::Rejected);
                }
                StepOutcome::Interrupted => return Ok(self.stopped(index, total)),
            }
            self.record_progress(step.key)?;
        }
        if self.dry_run {
            out.line(&format!("\n[dry-run] {} 종결 계획만 출력했다.", self.cluster));
        } else {
            self.after_close();
            out.line(&format!("\n[완료] {} 종결 완료.", self.cluster));
            if (self.interrupted)() {
                return Ok(Exit::Interrupted);
            }
        }
        Ok(Exit::Success)
    }

    /// 종결이 끝난 뒤의 일 — 배운 점 맡기기, 나눈 세션 끝내기, 시험 사본 지우기. 종결은 이미 끝났으므로 실패는 까닭과 남은 자리의 줄이다.
    fn after_close(&self) {
        let (ctx, out) = (self.ctx, self.out());
        let slot = self.leased_slot();
        if let (Ok(slot), Some(tree)) = (&slot, &self.tree) {
            let repo = slot.as_ref().map(|(_, repo)| repo.as_str());
            match assign_lessons(ctx, self.task, &self.closing, repo, tree, self.interrupted) {
                Ok(lines) => lines.iter().for_each(|line| out.line(line)),
                Err(error) => out.err_line(&format!("배운 점을 맡기지 못함 ({}). 구현 라운드의 `## 배운 점` 에 남아 있다: {}", problem_text(&error), self.closing.join(", "))),
            }
        }
        end_forks(ctx, &self.declared);
        match slot {
            Ok(Some((slot, _))) => {
                if let Err(error) = test_copy::remove(&ctx.home, &slot) {
                    out.err_line(&format!("시험 사본을 지우지 못함: {} ({})", display(&test_copy::copy_path(&ctx.home, &slot)), problem_text(&error)));
                }
            }
            Ok(None) => {}
            Err(error) => out.err_line(&format!("배운 점을 맡기지 못하고 시험 사본도 지우지 못함: {}", problem_text(&error))),
        }
    }

    /// 작업 트리의 (슬롯, 저장소). 작업 트리가 없거나 대여한 슬롯이 아니면 None 이다.
    fn leased_slot(&self) -> Result<Option<(String, String)>, PmError> {
        let Some(tree) = &self.tree else { return Ok(None) };
        let records = read_records(&self.ctx.home).map_err(EngineError::from)?;
        Ok(records.lease_at(&self.ctx.home, tree)?.map(|lease| (lease.slot.clone(), lease.repo.clone())))
    }

    /// 판정만 내고 배운 점의 대조를 내지 않은 리뷰.
    fn unfinished_reviews(&self) -> CloseResult<Vec<String>> {
        let mut problems = Vec::new();
        for id in &self.live {
            let Ok(ticket) = TicketFacts::load(self.ctx, id)? else { continue };
            let Some(review) = ticket.last_round(SessionRole::CodeReviewer.as_str()) else { continue };
            if committed_review_stage(self.ctx, &format!("{id}/{}", review.file_name))? == ReviewStage::Verdict {
                problems.push(format!(
                    "{id}: 리뷰 라운드 {} 이 판정만 내고 배운 점의 대조를 내지 않았다. 리뷰한 세션이 `pm session submit {}` 로 낸다. 그 세션이 없으면 `pm session assign code-reviewer {} '<글>'` 로 잇는다",
                    review.file_name, self.cluster, self.cluster
                ));
            }
        }
        Ok(problems)
    }

    /// Ctrl+C 로 멈춘 자리의 글 두 줄(PM 판단 8)과 130.
    fn stopped(&self, index: usize, total: usize) -> Exit {
        self.out().err_line("\n[중단] Ctrl+C 로 멈췄다.");
        self.out().err_line(&resume_line(index, total));
        Exit::Interrupted
    }

    fn step(&self, key: StepKey) -> CloseResult<StepOutcome> {
        match key {
            StepKey::Resolve => self.step_resolve(),
            StepKey::Verify => self.step_verify(),
            StepKey::Record => self.step_record(),
            StepKey::Commit => self.step_commit(),
            StepKey::Rebase => self.step_rebase(),
            StepKey::Merge => self.step_merge(),
            StepKey::Board => self.step_board(),
        }
    }

    // ── 선검사 ──────────────────────────────────────────────────────

    /// 단계 선언 차례로 막는 조건을 모두 모은다(`preflight`). 쓰는 함수는 부르지 않는다.
    fn preflight(&self, steps: &[&StepDef]) -> CloseResult<Vec<String>> {
        let mut labelled: Vec<(String, String)> = Vec::new();
        for step in steps.iter().filter(|step| step.has_precheck) {
            let reasons = match step.key {
                StepKey::Resolve => self.pre_resolve()?,
                StepKey::Verify => self.pre_verify()?,
                StepKey::Record => self.pre_record()?,
                StepKey::Rebase => self.pre_rebase()?,
                StepKey::Merge => self.pre_merge()?,
                StepKey::Board => {
                    self.board_git_paths()?;
                    let mut unshared = Vec::new();
                    for ticket in &self.live {
                        unshared.extend(require_shared_ticket(self.ctx, ticket)?.err());
                    }
                    unshared
                }
                StepKey::Commit => Vec::new(),
            };
            merge_reasons(&mut labelled, step.label, reasons);
        }
        Ok(labelled.into_iter().map(|(_, shown)| shown).collect())
    }

    /// 멤버마다 돌려받은 리뷰와 처분이 소비할 확인 입력(`_pre_resolve`).
    fn pre_resolve(&self) -> CloseResult<Vec<String>> {
        let mut problems = Vec::new();
        for ticket in &self.live {
            match review_resolution_input(self.ctx, ticket)? {
                None => self.out().line(&format!("  ✓ {ticket} 리뷰 판정 입력 complete")),
                Some(problem) => problems.push(format!("리뷰 확인 입력 미충족 — {ticket}: {problem}")),
            }
        }
        problems.extend(self.unfinished_reviews()?);
        Ok(problems)
    }

    /// 완료 기록이 남은 살아 있는 멤버가 있는가(`_verify_pending`).
    fn verify_pending(&self) -> CloseResult<bool> {
        for ticket in &self.live {
            if ticket_status(self.ctx, ticket)?.as_deref() != Some(TICKET_STATUS_DONE) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// 작업 트리의 `(저장소, 슬롯, 적용 값)` 또는 판정 불능 사유(`_verify_resolution`).
    fn verify_resolution(&self) -> CloseResult<Result<(String, Option<String>, Resolved), String>> {
        let (_, tree, _) = self.code_parts();
        let target = match verification::tree_target(self.ctx, tree).map_err(slot_op_error)? {
            Ok(Some(target)) => target,
            Ok(None) => {
                return Ok(Err(format!(
                    "묶음 작업 트리 {} 의 검증 저장소를 정하지 못했다 — PM 홈이 담은 등록 저장소가 없다(areas.md git 칸 대조). 검증 값을 읽을 저장소가 없어 종결하지 않는다.",
                    display(tree)
                )))
            }
            Err(VerifyTargetError(text)) => return Ok(Err(format!("검증 값을 읽지 못했다 — {text}"))),
        };
        let (repo, slot) = target;
        match verification::resolve(self.ctx, &repo, slot.as_deref()) {
            Ok(resolved) => Ok(Ok((repo, slot, resolved))),
            Err(SlotOpError::Refused(refusal @ SlotRefusal::VerifyNotation(_))) => Ok(Err(format!("검증 값을 읽지 못했다 — {refusal}"))),
            Err(error) => Err(slot_op_error(error).into()),
        }
    }

    /// `_verify_unset` — 정하지 않은 검증 값의 막는 글.
    fn verify_unset(repo: &str, slot: Option<&str>) -> String {
        let slot_note = match slot {
            Some(slot) => format!(", 작업 트리 {slot}(이 슬롯만 정하려면 대상을 {slot} 로)"),
            None => String::new(),
        };
        format!("검증 방법이 정해지지 않았다 — 저장소 {repo}{slot_note}. 정하는 명령: {}. 정한 뒤 다시 실행하라.", set_commands(repo))
    }

    fn pre_verify(&self) -> CloseResult<Vec<String>> {
        if !self.verify_pending()? {
            return Ok(Vec::new());
        }
        Ok(match self.verify_resolution()? {
            Err(reason) => vec![reason],
            Ok((repo, slot, resolved)) if resolved.value.is_none() => vec![Self::verify_unset(&repo, slot.as_deref())],
            Ok(_) => Vec::new(),
        })
    }

    /// 완료 기록의 읽기 전용 막는 사유 전부 — 이미 done 인 멤버는 세지 않는다(`_pre_record`).
    fn pre_record(&self) -> CloseResult<Vec<String>> {
        let (finisher, _, _) = self.code_parts();
        let mut reasons = Vec::new();
        for ticket in &self.live {
            let status = ticket_status(self.ctx, ticket)?;
            if status.as_deref() == Some(TICKET_STATUS_DONE) {
                continue;
            }
            if status.as_deref() != Some(TICKET_STATUS_CLAIMED) {
                reasons.push(format!(
                    "{ticket} 가 claimed 가 아니다({}) — 완료 기록은 claimed 티켓만 done 으로 옮긴다.",
                    status.as_deref().unwrap_or("board 에 없음")
                ));
            }
            reasons.extend(finisher.preflight_blocks(ticket)?);
            reasons.extend(self.board_complete_problems(ticket)?);
        }
        Ok(reasons)
    }

    /// `board complete` 가 첫 거절에서 멈추는 판정 셋(묶음 연결, 소유, 라운드)을 모두 모은다(`_board_complete_problems`).
    fn board_complete_problems(&self, ticket: &str) -> CloseResult<Vec<String>> {
        let Some((_status, path)) = find_ticket_exact(&self.ctx.home, ticket)? else {
            return Err(observation(format!("{ticket} 명세 파일을 board 에서 찾지 못했다 — 차단 사유를 관측할 수 없다.")));
        };
        let (frontmatter, _body) = load_ticket_mapping(&self.ctx.home, &path)?;
        let mut problems = Vec::new();
        if let Some(binding) = cluster_complete_binding_problem(&self.ctx.home, self.out(), ticket, &frontmatter, Some(self.cluster))? {
            problems.push(format!("{ticket}: {binding}"));
        }
        let ctx = self.ctx;
        let verdict = ticket_ownership(&ctx.home, ctx.env, ctx.git, ctx.out, &frontmatter, Some(self.task), None)?;
        if !verdict.ok {
            problems.push(ownership_rejection("complete", ticket, &verdict));
        }
        problems.extend(round_completion_problems(ctx, ticket)?.into_iter().map(|problem| format!("{ticket}: {problem}")));
        Ok(problems)
    }

    /// 통합 브랜치 선언 없음 글.
    fn integration_undeclared(&self) -> String {
        format!(
            "{} 묶음 기록이 통합 브랜치(base_branch)를 선언하지 않았다 — 재배치·머지의 대상이 그 선언이다. `pm board cluster show {}` 로 묶음 기록을 확인하고 `base_branch` 를 채운 뒤 다시 실행하라.",
            self.cluster, self.cluster
        )
    }

    /// 재배치의 읽기 전용 선행 조건 — 선언·존재·이 트리가 든 브랜치(`_pre_rebase`).
    fn pre_rebase(&self) -> CloseResult<Vec<String>> {
        let Some(integration) = self.integration.as_deref() else { return Ok(vec![self.integration_undeclared()]) };
        let (_, tree, source) = self.code_parts();
        let mut reasons = Vec::new();
        let commit = format!("{integration}^{{commit}}");
        let (rc, _) = self.git_stdout(tree, &["rev-parse", "--verify", "--quiet", &commit])?;
        if rc != 0 && !unborn_baseline(self.ctx.git, tree, integration)? {
            reasons.push(format!(
                "통합 브랜치 {integration} 를 이 코드 트리에서 찾지 못했다 ({}) — 묶음 기록이 선언한 이름과 이 트리의 브랜치를 대조하라.",
                display(tree)
            ));
        }
        if let Some(wrong) = self.wrong_branch_reason(tree, source)? {
            reasons.push(wrong);
        }
        reasons.extend(self.in_progress_reason(tree)?);
        Ok(reasons)
    }

    /// 머지의 읽기 전용 선행 조건 — 선언·존재·현재 브랜치·통합 트리(`_pre_merge`). 이미 머지됐다는 관측은 낼 부작용이 없을 때만
    /// 믿는다.
    fn pre_merge(&self) -> CloseResult<Vec<String>> {
        let Some(integration) = self.integration.as_deref() else { return Ok(vec![self.integration_undeclared()]) };
        let (_, tree, source) = self.code_parts();
        let commit = format!("{source}^{{commit}}");
        let (rc, _) = self.git_stdout(tree, &["rev-parse", "--verify", "--quiet", &commit])?;
        if rc != 0 {
            return Ok(vec![format!("묶음 브랜치 {source} 를 이 코드 트리에서 찾지 못했다 ({}).", display(tree))]);
        }
        if !self.has_pipeline_work()? && self.is_ancestor(tree, source, integration)? {
            return Ok(Vec::new());
        }
        let mut reasons = Vec::new();
        if let Some(wrong) = self.wrong_branch_reason(tree, source)? {
            reasons.push(wrong);
        }
        let Some(target) = self.integration_worktree(integration)? else {
            reasons.push(integration_tree_missing(integration));
            return Ok(reasons);
        };
        let dirty = self.dirty_paths(target.path())?;
        if !dirty.is_empty() {
            reasons.push(format!(
                "{integration} 트리에 남은 변경이 있어 머지하지 않는다 ({}건 · {}).",
                dirty.len(),
                display(target.path())
            ));
        }
        reasons.extend(self.in_progress_reason(target.path())?);
        Ok(reasons)
    }

    /// 그 트리에 git 이 도중에 멈춘 작업이 있는가 — 있으면 표지 이름을 든 막는 사유(D17). 되돌리지 않는다(푸는 것은 사람이 한다).
    fn in_progress_reason(&self, tree: &Path) -> CloseResult<Option<String>> {
        let found = git_in_progress(self.ctx.git, tree).map_err(finish_git_failure)?;
        if found.is_empty() {
            return Ok(None);
        }
        Ok(Some(format!(
            "{} 에 git 이 도중에 멈춘 작업이 있다({}) — 종결은 그 위에서 커밋·재배치·머지를 하지 않는다. 그 트리에서 마치거나 되돌린 뒤 다시 실행하라.",
            display(tree),
            found.join(", ")
        )))
    }

    // ── 관측 ────────────────────────────────────────────────────────

    /// 기계 판독 git — 표준 출력만 본다(`_git_stdout`). 실행 실패는 엔진 오류.
    fn git_stdout(&self, cwd: &Path, args: &[&str]) -> CloseResult<(i32, String)> {
        let output = self.ctx.git.run(cwd, args, &[], None)?;
        Ok((output.code, output.stdout))
    }

    /// 바꾸는 git — 진단(표준 오류)을 합쳐 돌려준다(`_git`).
    fn git_mutate(&self, cwd: &Path, args: &[&str]) -> CloseResult<(i32, String)> {
        let output = self.ctx.git.run(cwd, args, &[], None)?;
        Ok((output.code, format!("{}{}", output.stdout, output.stderr)))
    }

    /// 그 pathspec 안에 아직 커밋되지 않은 경로(`_pending_paths`). 0 밖의 종료 코드는 관측 실패다.
    fn pending_paths(&self, cwd: &Path, pathspec: &[String]) -> CloseResult<Vec<String>> {
        if pathspec.is_empty() {
            return Ok(Vec::new());
        }
        let mut args = vec!["status", "--porcelain", "-z", "--untracked-files=all", "--ignore-submodules=dirty", "--"];
        args.extend(pathspec.iter().map(String::as_str));
        let (rc, out) = self.git_stdout(cwd, &args)?;
        if rc != 0 {
            return Err(observation(format!(
                "남은 변경을 관측하지 못했다 ({} · git status rc={rc}): {}",
                display(cwd),
                py_rstrip(&out)
            )));
        }
        Ok(pm_core::board_git_rules::parse_porcelain_z(&out).into_iter().map(|(_, path)| path).collect())
    }

    /// `ancestor` 가 `descendant` 의 조상인가(`_is_ancestor`). 0·1 밖은 관측 실패다.
    fn is_ancestor(&self, cwd: &Path, ancestor: &str, descendant: &str) -> CloseResult<bool> {
        let (rc, out) = self.git_stdout(cwd, &["merge-base", "--is-ancestor", ancestor, descendant])?;
        match rc {
            0 => Ok(true),
            NOT_ANCESTOR => Ok(false),
            _ => Err(observation(format!(
                "{ancestor} 가 {descendant} 의 조상인지 판정하지 못했다 ({} · rc={rc}): {}",
                display(cwd),
                py_rstrip(&out)
            ))),
        }
    }

    /// 그 트리에 남은 변경 전체(`_dirty_paths`). 상태 조회 실패는 관측 실패다.
    fn dirty_paths(&self, cwd: &Path) -> CloseResult<Vec<String>> {
        match status_entries(self.ctx.git, cwd) {
            Ok(entries) => Ok(entries.into_iter().map(|(_, path)| path).collect()),
            Err(FinishGitError::Status(error)) => Err(observation(format!(
                "작업 트리 상태를 관측하지 못했다 ({}) — StatusObservationError: {error}",
                display(cwd)
            ))),
            Err(FinishGitError::Close(failure)) => Err(CloseError::Observation(failure)),
            Err(FinishGitError::Engine(error)) => Err(error.into()),
        }
    }

    /// 그 브랜치를 체크아웃한 작업 트리(없으면 None, 둘 이상이면 관측 실패). 고른 트리는 대여 슬롯 확인을 거친다(D3).
    fn integration_worktree(&self, branch: &str) -> CloseResult<Option<CodeTree>> {
        let (_, tree, _) = self.code_parts();
        let target = format!("refs/heads/{branch}");
        let listed = match worktree_list(self.ctx.git, tree) {
            Ok(listed) => listed,
            Err(error) => return Err(finish_git_failure(error)),
        };
        let holders: Vec<PathBuf> =
            listed.into_iter().filter(|(_, reference)| reference.as_deref() == Some(target.as_str())).map(|(path, _)| path).collect();
        match holders.as_slice() {
            [] => Ok(None),
            [holder] => Ok(Some(CodeTree::checked(holder.clone())?)),
            several => {
                let trees: Vec<String> = several.iter().map(|tree| display(tree)).collect();
                Err(observation(close_tree_ambiguous(branch, several.len(), &trees.join(", "))))
            }
        }
    }

    /// 이 코드 트리가 묶음 브랜치를 들고 있는가 — 아니면 사유(`_wrong_branch_reason`).
    fn wrong_branch_reason(&self, tree: &Path, source: &str) -> CloseResult<Option<String>> {
        let current = current_branch(self.ctx.git, tree).map_err(finish_git_failure)?;
        if current.as_deref() == Some(source) {
            return Ok(None);
        }
        let shown = current.as_deref().unwrap_or("detached HEAD");
        Ok(Some(format!(
            "이 코드 트리가 든 브랜치({shown})가 묶음 기록이 선언한 묶음 브랜치 {source} 와 다르다 ({}) — 종결은 묶음 브랜치를 체크아웃한 슬롯에서 돈다(다른 브랜치를 옮기지 않는다).",
            display(tree)
        )))
    }

    /// 그 티켓의 `(PM 홈 계획, 코드 트리 계획)` — 단일 트리 구성은 같은 계획을 둘 다 준다(`_plans`).
    fn plans(&self, ticket: &str) -> CloseResult<(Option<RepoStagePlan>, Option<RepoStagePlan>)> {
        let (finisher, _, _) = self.code_parts();
        let plans = finisher.stage_plans(ticket)?;
        let root = &self.ctx.home.root;
        let home = plans.iter().find(|plan| plan.cwd == *root).cloned();
        let code = plans.iter().find(|plan| plan.cwd != *root).cloned().or_else(|| home.clone());
        Ok((home, code))
    }

    /// 아직 낼 커밋이 남았는가 — "이미 머지됨" 관측을 믿을지의 조건(`_has_pipeline_work`).
    fn has_pipeline_work(&self) -> CloseResult<bool> {
        for ticket in &self.live {
            let (_, code) = self.plans(ticket)?;
            let Some(code) = code else { continue };
            if !code.scope.pathspec.is_empty() && !self.pending_paths(&code.cwd, &code.scope.pathspec)?.is_empty() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// 커밋 문안의 단위와 제목(`_unit`).
    fn unit(&self) -> CloseResult<(String, String)> {
        let title = match self.declared.as_slice() {
            [ticket] => Some(pm_infra::finish_store::ticket_title(&pm_infra::finish_store::ticket_snapshot(&self.ctx.home, ticket)?)),
            _ => None,
        };
        Ok(commit_unit(self.cluster, &self.declared, title.as_deref()))
    }

    // ── 단계 ────────────────────────────────────────────────────────

    /// 리뷰 통과 조건 처분 — 남은 리뷰 지적이 있는 멤버가 있으면 `rounds resolve` 를 한 번 부른다(`_step_resolve`).
    fn step_resolve(&self) -> CloseResult<StepOutcome> {
        let out = self.out();
        let mut pending = false;
        for ticket in &self.live {
            if review_completion_of(self.ctx, ticket)?.is_some() {
                pending = true;
                break;
            }
        }
        if !pending {
            out.line("  처분할 남은 리뷰 항목 없음 — 건너뜀");
            return Ok(StepOutcome::Done);
        }
        let argv = format!("rounds resolve --cluster {} --pm-verified --task {}", self.cluster, self.task);
        if self.dry_run {
            out.line(&format!("  [dry-run] {DELEGATE_SCRIPT} {argv}"));
            return Ok(StepOutcome::Done);
        }
        let (stdout, stderr) = (Captured::default(), Captured::default());
        let captured = Out::new(stdout.sink(), stderr.sink());
        let inner = Ctx { home: self.ctx.home.clone(), cwd: &self.ctx.home.root, env: self.ctx.env, git: self.ctx.git, out: &captured, clock: self.ctx.clock };
        let identity = Identity { kind: IdentityKind::None, repo: None, slot: None, task: Some(self.task.to_string()) };
        let result = rounds_resolve(&inner, self.cluster, Some(&identity), self.interrupted);
        captured.finish()?;
        self.ctx.git.forget_remembered();
        let mut stderr_text = stderr.text();
        if let Err(PmError::Reject(text)) = &result {
            stderr_text.push_str(&format!("{text}\n"));
        }
        for line in indented_lines(&format!("{}{stderr_text}", stdout.text())) {
            out.line(&line);
        }
        let code = match result {
            Ok(Exit::Success) => return Ok(StepOutcome::Done),
            Ok(Exit::Interrupted) => return Ok(StepOutcome::Interrupted),
            Ok(exit) => exit.code(),
            Err(PmError::Reject(_)) => Exit::Rejected.code(),
            Err(error @ PmError::Engine(_)) => return Err(error.into()),
        };
        Ok(StepOutcome::Blocked(format!(
            "리뷰 집계 티켓 처분 실패 (rc={code}) — `{argv}`. 위 사유를 해소한 뒤 다시 실행하라(앞 단계는 반복하지 않는다)."
        )))
    }

    /// 묶음 검증 — 작업 트리에서 적용 명령을 한 번 실행한다(`_step_verify`). dry-run 에서도 실행한다.
    fn step_verify(&self) -> CloseResult<StepOutcome> {
        let out = self.out();
        if !self.verify_pending()? {
            out.line("  완료 기록이 남은 멤버가 없다 — 검증 건너뜀");
            return Ok(StepOutcome::Done);
        }
        let (repo, slot, resolved) = match self.verify_resolution()? {
            Ok(resolution) => resolution,
            Err(reason) => return Ok(StepOutcome::Blocked(reason)),
        };
        let Some(value) = resolved.value else { return Ok(StepOutcome::Blocked(Self::verify_unset(&repo, slot.as_deref()))) };
        let from_slot = resolved.source == Some(Layer::Slot);
        let slot_name = slot.clone().unwrap_or_default();
        let target = if from_slot { slot_name.clone() } else { repo.clone() };
        let origin = if from_slot { format!("슬롯 {slot_name}") } else { format!("저장소 {repo}") };
        let command = match value {
            VerifyValue::None => {
                out.line(&format!("  검증 없음 (출처: {origin})"));
                return Ok(StepOutcome::Done);
            }
            VerifyValue::Command(command) => command,
        };
        let (_, tree, _) = self.code_parts();
        out.line(&format!("  검증 실행 (출처: {origin}) cwd={}: {command}", display(tree)));
        let rc = verification::run(self.ctx, tree, &command)?;
        if rc != 0 {
            return Ok(StepOutcome::Blocked(format!(
                "검증 실패 (rc={rc}) — `{command}` (출처: {origin}). 완료 기록 전에 멈췄다(멤버는 claimed 그대로). 고친 뒤 다시 실행하라. 검증 방법을 바꾸려면 `pm config verify {target} <값>`."
            )));
        }
        out.line("  ✓ 검증 통과 (rc=0)");
        Ok(StepOutcome::Done)
    }

    /// 티켓별 완료 기록 — done 이 아닌 멤버마다 `FinishRecord::run`(`_step_record`). 멤버 사이에서 깃발을 본다.
    fn step_record(&self) -> CloseResult<StepOutcome> {
        let (finisher, _, _) = self.code_parts();
        for ticket in &self.live {
            if ticket_status(self.ctx, ticket)?.as_deref() == Some(TICKET_STATUS_DONE) {
                self.out().line(&format!("  {ticket} 이미 done — 완료 기록 건너뜀"));
                continue;
            }
            if (self.interrupted)() {
                return Ok(StepOutcome::Interrupted);
            }
            let exit = finisher.run(ticket, self.dry_run)?;
            self.ctx.git.forget_remembered();
            match exit {
                Exit::Success => {}
                Exit::Interrupted => return Ok(StepOutcome::Interrupted),
                other => {
                    return Ok(StepOutcome::Blocked(format!(
                        "{ticket} 완료 기록이 중단됐다 (rc={}) — 위 사유를 해소한 뒤 다시 실행하라(이미 끝난 티켓은 다시 기록하지 않는다).",
                        other.code()
                    )))
                }
            }
        }
        Ok(StepOutcome::Done)
    }

    /// 슬롯 커밋 — 티켓마다 코드 계획 pathspec 의 남은 변경을 제목 문안으로 커밋한다(`_step_commit`). 남은 경로 가운데 작업 트리에
    /// 있는 것을 먼저 올린다(D7). 멤버 사이에서 깃발을 본다.
    fn step_commit(&self) -> CloseResult<StepOutcome> {
        let out = self.out();
        for ticket in &self.live {
            if (self.interrupted)() {
                return Ok(StepOutcome::Interrupted);
            }
            let (_, code) = self.plans(ticket)?;
            let (cwd, pathspec) = match &code {
                Some(plan) if !plan.scope.pathspec.is_empty() => (plan.cwd.clone(), plan.scope.pathspec.clone()),
                _ => {
                    out.line(&format!("  {ticket} 커밋할 선언 경로 없음"));
                    continue;
                }
            };
            let pending = self.pending_paths(&cwd, &pathspec)?;
            if pending.is_empty() {
                out.line(&format!("  {ticket} 커밋할 변경 없음 — 건너뜀"));
                continue;
            }
            let title = match pm_infra::finish_store::ticket_title(&pm_infra::finish_store::ticket_snapshot(&self.ctx.home, ticket)?) {
                title if title.is_empty() => ticket.clone(),
                title => title,
            };
            if self.dry_run {
                out.line(&format!("  [dry-run] cwd={} git commit -m \"{title}\" -- {}", display(&cwd), pathspec.join(" ")));
                self.planned_commits.borrow_mut().extend(pending);
                continue;
            }
            let present = present_paths(&cwd, &pending)?;
            if !present.is_empty() {
                let mut args = vec!["add", "-A", "--"];
                args.extend(present.iter().map(String::as_str));
                let (rc, text) = self.git_mutate(&cwd, &args)?;
                if rc != 0 {
                    return Ok(StepOutcome::Blocked(format!("{ticket} 커밋 실패 (rc={rc}): {}", py_rstrip(&text))));
                }
            }
            let mut args = vec!["commit", "-m", title.as_str(), "--"];
            args.extend(pathspec.iter().map(String::as_str));
            let (rc, text) = self.git_mutate(&cwd, &args)?;
            if rc != 0 {
                return Ok(StepOutcome::Blocked(format!("{ticket} 커밋 실패 (rc={rc}): {}", py_rstrip(&text))));
            }
            out.line(&format!("  ✓ {ticket} 커밋 — {}개 경로 ({title})", pending.len()));
        }
        Ok(StepOutcome::Done)
    }

    /// 통합 브랜치로 재배치(`_step_rebase`). 충돌은 그대로 두고 알린다(D4).
    fn step_rebase(&self) -> CloseResult<StepOutcome> {
        let out = self.out();
        let blocks = self.pre_rebase()?;
        if !blocks.is_empty() {
            return Ok(StepOutcome::Blocked(blocks.join("\n")));
        }
        let (_, tree, _) = self.code_parts();
        let Some(integration) = self.integration.as_deref() else { return Ok(StepOutcome::Blocked(self.integration_undeclared())) };
        if unborn_baseline(self.ctx.git, tree, integration)? {
            out.line(&format!("  {integration} 에 커밋이 없다 — 재배치할 것 없음"));
            return Ok(StepOutcome::Done);
        }
        if self.is_ancestor(tree, integration, "HEAD")? {
            out.line(&format!("  이미 {integration} 위에 있다 — 건너뜀"));
            return Ok(StepOutcome::Done);
        }
        if self.is_ancestor(tree, "HEAD", integration)? {
            out.line(&format!("  이 작업은 이미 {integration} 안에 있다 — 건너뜀"));
            return Ok(StepOutcome::Done);
        }
        let mut dirty = self.dirty_paths(tree)?;
        if self.dry_run {
            dirty = dirty_after_planned_commits(dirty, &self.planned_commits.borrow());
        }
        if !dirty.is_empty() {
            return Ok(StepOutcome::Blocked(format!(
                "작업 트리에 남은 변경이 있어 재배치하지 않는다 ({}건 · {}) — 앞 단계가 커밋하지 못한 경로를 확인하라.",
                dirty.len(),
                display(tree)
            )));
        }
        if self.dry_run {
            out.line(&format!("  [dry-run] cwd={} git rebase {integration}", display(tree)));
            return Ok(StepOutcome::Done);
        }
        let (rc, text) = self.git_mutate(tree, &["rebase", integration])?;
        if rc != 0 {
            return Ok(StepOutcome::Blocked(format!(
                "재배치 충돌 — 그대로 두었다({}). 그 트리에서 충돌을 해소해 `git rebase --continue` 로 끝내거나 `git rebase --abort` 로 되돌린 뒤 다시 실행하라: {}",
                display(tree),
                py_rstrip(&text)
            )));
        }
        out.line(&format!("  ✓ {integration} 위로 재배치"));
        Ok(StepOutcome::Done)
    }

    /// 통합 브랜치 머지 — 통합 브랜치를 든 트리에서 `--no-ff`(`_step_merge`). 실패는 그대로 두고 알린다(D5).
    fn step_merge(&self) -> CloseResult<StepOutcome> {
        let out = self.out();
        let blocks = self.pre_merge()?;
        if !blocks.is_empty() {
            return Ok(StepOutcome::Blocked(blocks.join("\n")));
        }
        let (_, tree, source) = self.code_parts();
        let Some(integration) = self.integration.as_deref() else { return Ok(StepOutcome::Blocked(self.integration_undeclared())) };
        if self.is_ancestor(tree, source, integration)? {
            out.line(&format!("  {source} 는 이미 {integration} 에 있다 — 건너뜀"));
            return Ok(StepOutcome::Done);
        }
        let Some(target) = self.integration_worktree(integration)? else {
            return Ok(StepOutcome::Blocked(integration_tree_missing(integration)));
        };
        let (unit, title) = self.unit()?;
        let message = format!("{unit} merge — {title}");
        if self.dry_run {
            out.line(&format!("  [dry-run] cwd={} git merge --no-ff -m \"{message}\" {source}", display(target.path())));
            return Ok(StepOutcome::Done);
        }
        let (rc, text) = self.git_mutate(target.path(), &["merge", "--no-ff", "-m", &message, source])?;
        if rc != 0 {
            return Ok(StepOutcome::Blocked(format!(
                "머지 실패 — 그대로 두었다({}). 그 트리에서 충돌을 해소해 커밋하거나 `git merge --abort` 로 되돌린 뒤 다시 실행하라: {}",
                display(target.path()),
                py_rstrip(&text)
            )));
        }
        out.line(&format!("  ✓ {source} → {integration} ({message})"));
        Ok(StepOutcome::Done)
    }

    /// board-git 기록과 PM 홈 커밋(`_step_board`). 종결 표시(`closed`)를 먼저 쓰고 두 커밋 가운데 하나라도 막히거나 오류로 끝나면
    /// 이 단계 직전 값으로 되돌린 뒤 원래의 막는 글이나 오류를 그대로 올린다. Python 판은 막힘과 관측 실패에서만 되돌리고 그 밖의
    /// 예외에서는 `closed` 를 남긴다(D18). 되돌리기 자체가 실패하면 그 오류가 원래 글을 대신하고 `closed` 가 남는다(Python 판과 같다).
    fn step_board(&self) -> CloseResult<StepOutcome> {
        let paths = self.board_git_paths()?;
        let previous = load_cluster(&self.ctx.home, self.cluster, self.out())?;
        let prior = (
            previous.as_ref().and_then(|fm| fm.get(CLOSE_STEP_KEY)).cloned(),
            previous.as_ref().and_then(|fm| fm.get(STATUS_KEY)).cloned(),
        );
        self.record_progress(StepKey::Board)?;
        let result = match self.sync_board_git(&paths) {
            Ok(None) => self.commit_pm_home(),
            other => other,
        };
        match result {
            Ok(None) => Ok(StepOutcome::Done),
            Ok(Some(block)) => {
                self.write_progress(prior.0, prior.1)?;
                Ok(StepOutcome::Blocked(block))
            }
            Err(error) => {
                self.write_progress(prior.0, prior.1)?;
                Err(error)
            }
        }
    }

    /// board-git 에 기록할 경로 — 묶음 기록과 선언 멤버 명세(`_board_git_paths`). 못 찾으면 관측 실패다.
    fn board_git_paths(&self) -> CloseResult<Vec<PathBuf>> {
        let mut paths = Vec::new();
        if load_cluster(&self.ctx.home, self.cluster, self.out())?.is_some() {
            paths.push(cluster_record_path(&self.ctx.home, self.cluster));
        }
        for ticket in &self.declared {
            let Some((_status, path)) = find_ticket_exact(&self.ctx.home, ticket)? else {
                return Err(observation(format!("{ticket} 명세 파일을 board 에서 찾지 못했다 — 기록 대상이 확정되지 않는다.")));
            };
            paths.push(path);
        }
        if paths.is_empty() {
            return Err(observation(format!("{} 기록 대상 경로가 하나도 없다 — 멤버 해소를 확인하라.", self.cluster)));
        }
        Ok(paths)
    }

    /// 이번 종결이 만진 board 경로를 올린다(`_sync_board_git`). 올리지 못하면 막는다.
    fn sync_board_git(&self, paths: &[PathBuf]) -> CloseResult<Option<String>> {
        let (unit, title) = self.unit()?;
        let message = format!("{unit} board — {title}");
        if self.dry_run {
            self.out().line(&format!("  [dry-run] board-git 기록: {message}"));
            return Ok(None);
        }
        let ctx = self.ctx;
        match rounds_mutation_sync_paths(ctx, &message, paths) {
            Err(PmError::Reject(text)) => return Ok(Some(text)),
            result => result?,
        }
        self.out().line(&format!("  ✓ board-git 기록 ({message})"));
        Ok(None)
    }

    /// PM 홈이 board 를 서브모듈로 가리키면 그 포인터 경로(`_board_pointer_path`). 조회 실패는 관측 실패다.
    fn board_pointer_path(&self) -> CloseResult<Option<&'static str>> {
        let root = &self.ctx.home.root;
        let (rc, out) = self.git_stdout(root, &["ls-files", "--stage", "--", BOARD_POINTER_PATH])?;
        if rc != 0 {
            return Err(observation(format!("board 포인터를 관측하지 못했다 ({} · rc={rc}): {}", display(root), py_rstrip(&out))));
        }
        Ok((out.split_whitespace().next() == Some(SUBMODULE_MODE)).then_some(BOARD_POINTER_PATH))
    }

    /// PM 홈 커밋 — 이 실행이 쓴 홈 산출물과 board 서브모듈 포인터(`_commit_pm_home`).
    fn commit_pm_home(&self) -> CloseResult<Option<String>> {
        let out = self.out();
        let root = self.ctx.home.root.clone();
        let mut pathspec: Vec<String> = Vec::new();
        for ticket in &self.live {
            let (home, _) = self.plans(ticket)?;
            let Some(home) = home else { continue };
            for path in home.scope.pathspec {
                if !pathspec.contains(&path) {
                    pathspec.push(path);
                }
            }
        }
        let pointer = self.board_pointer_path()?;
        if let Some(pointer) = pointer {
            if !pathspec.iter().any(|path| path == pointer) {
                pathspec.push(pointer.to_string());
            }
        }
        if pathspec.is_empty() {
            out.line("  PM 홈에 커밋할 경로 없음");
            return Ok(None);
        }
        let (unit, title) = self.unit()?;
        let message = format!("{unit} board — {title}");
        if self.dry_run {
            out.line(&format!("  [dry-run] cwd={} git add -- {}", display(&root), pointer.unwrap_or("")));
            out.line(&format!("  [dry-run] cwd={} git commit -m \"{message}\" -- {}", display(&root), pathspec.join(" ")));
            return Ok(None);
        }
        if let Some(pointer) = pointer {
            let (rc, text) = self.git_mutate(&root, &["add", "--", pointer])?;
            if rc != 0 {
                return Ok(Some(format!("board 포인터 stage 실패 (rc={rc}): {}", py_rstrip(&text))));
            }
        }
        if self.pending_paths(&root, &pathspec)?.is_empty() {
            out.line("  PM 홈에 커밋할 변경 없음 — 건너뜀");
            return Ok(None);
        }
        let mut args = vec!["commit", "-m", message.as_str(), "--"];
        args.extend(pathspec.iter().map(String::as_str));
        let (rc, text) = self.git_mutate(&root, &args)?;
        if rc != 0 {
            return Ok(Some(format!("PM 홈 커밋 실패 (rc={rc}): {}", py_rstrip(&text))));
        }
        out.line(&format!("  ✓ PM 홈 커밋 ({message})"));
        Ok(None)
    }

    // ── 진행 기록 ───────────────────────────────────────────────────

    /// 단계 진행을 묶음 기록에 남긴다 — 마지막 단계면 `closed`, 아니면 `closing`(`_record_progress`).
    fn record_progress(&self, key: StepKey) -> Result<(), PmError> {
        let status = if key == StepKey::Board { CLUSTER_STATUS_CLOSED } else { CLUSTER_STATUS_CLOSING };
        self.write_progress(Some(Value::Str(key.name().to_string())), Some(Value::Str(status.to_string())))
    }

    /// 진행 기록 두 값을 board 잠금 안에서 쓴다(`_write_progress`). dry-run 은 쓰지 않고, 묶음 기록이 없으면 쓰지 않는다. 단계 칸이
    /// 없음(또는 null)이면 지우고, 상태는 없음이거나 묶음 상태 열거 안의 글일 때만 쓴다(없음은 null 로 되돌린다).
    fn write_progress(&self, step: Option<Value>, status: Option<Value>) -> Result<(), PmError> {
        if self.dry_run {
            return Ok(());
        }
        let ctx = self.ctx;
        board_lock(&ctx.home, || {
            let Some(mut record) = load_cluster(&ctx.home, self.cluster, ctx.out)? else { return Ok(()) };
            let Value::Map(entries) = &mut record else {
                return Err(EngineError::new("형식 오류", format!("{} 묶음 기록 머리말이 매핑이 아니다", self.cluster)).into());
            };
            match step.filter(|value| !matches!(value, Value::Null)) {
                None => entries.retain(|(key, _)| key.as_str() != Some(CLOSE_STEP_KEY)),
                Some(value) => set_entry(entries, CLOSE_STEP_KEY, value),
            }
            match status.filter(|value| !matches!(value, Value::Null)) {
                None => set_entry(entries, STATUS_KEY, Value::Null),
                Some(Value::Str(text)) if CLUSTER_STATUSES.contains(&text.as_str()) => set_entry(entries, STATUS_KEY, Value::Str(text)),
                Some(_) => {}
            }
            dump_cluster(&ctx.home, &record).map_err(|error| PmError::Engine(error.into()))?;
            Ok(())
        })
    }
}

/// 매핑의 키 값을 바꾸거나 끝에 더한다(Python `dict[key] = value`).
fn set_entry(entries: &mut Vec<(Value, Value)>, key: &str, value: Value) {
    match entries.iter_mut().find(|(name, _)| name.as_str() == Some(key)) {
        Some(entry) => entry.1 = value,
        None => entries.push((Value::Str(key.to_string()), value)),
    }
}

/// 통합 트리 없음 글.
fn integration_tree_missing(integration: &str) -> String {
    format!(
        "{integration} 를 체크아웃한 작업 트리를 찾지 못했다 — 같은 브랜치를 두 트리가 동시에 체크아웃할 수 없으므로 머지는 그 트리에서만 된다. 통합 브랜치를 가진 트리를 열어 두고 다시 실행하라."
    )
}

/// 남은 경로 가운데 작업 트리에 있는 것(링크 자신 포함). 없음·중간이 폴더 아님 밖의 OS 오류는 엔진 오류다.
fn present_paths(cwd: &Path, paths: &[String]) -> CloseResult<Vec<String>> {
    let mut present = Vec::new();
    for relative in paths {
        let path = cwd.join(relative);
        match std::fs::symlink_metadata(&path) {
            Ok(_) => present.push(relative.clone()),
            Err(error) if is_absent(&error) => {}
            Err(error) => return Err(FsError::Io { error, path: Some(display(&path)), path2: None }.into()),
        }
    }
    Ok(present)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 살아 있는 멤버가 없으면 처분·board 두 단계, 있으면 일곱 단계(선언 차례).
    #[test]
    fn steps_drop_code_steps_without_live_members() {
        let keys = |live: bool| steps_for(live).iter().map(|step| step.key.name()).collect::<Vec<_>>();
        assert_eq!(keys(true), ["resolve", "verify", "record", "commit", "rebase", "merge", "board"]);
        assert_eq!(keys(false), ["resolve", "board"]);
        assert_eq!(sorted_code_step_names(), ["commit", "merge", "rebase", "record", "verify"]);
        assert!(steps_for(true).iter().all(|step| step.has_precheck != (step.key == StepKey::Commit)));
    }

    /// 같은 본문 사유는 처음 만난 라벨 하나만 남고 차례는 처음 나온 차례다.
    #[test]
    fn preflight_reasons_merge_by_body_and_keep_the_first_label() {
        let mut labelled = Vec::new();
        merge_reasons(&mut labelled, "통합 브랜치로 재배치", vec!["A".into(), "B".into()]);
        merge_reasons(&mut labelled, "통합 브랜치 머지", vec!["B".into(), "C".into()]);
        let shown: Vec<&str> = labelled.iter().map(|(_, shown)| shown.as_str()).collect();
        assert_eq!(shown, ["[통합 브랜치로 재배치] A", "[통합 브랜치로 재배치] B", "[통합 브랜치 머지] C"]);
    }

    /// 크기 1 묶음은 티켓 ID 와 제목(빈 제목은 ID), 그 밖은 묶음 ID 와 이름.
    #[test]
    fn commit_unit_is_the_ticket_for_a_single_member() {
        let one = vec!["T-0007".to_string()];
        assert_eq!(commit_unit("C-rc", &one, Some("종결 대상 하나")), ("T-0007".into(), "종결 대상 하나".into()));
        assert_eq!(commit_unit("C-rc", &one, Some("")), ("T-0007".into(), "T-0007".into()));
        let two = vec!["T-0007".to_string(), "T-0008".to_string()];
        assert_eq!(commit_unit("C-rc", &two, None), ("C-rc".into(), "rc".into()));
    }

    /// dry-run 재배치 판정은 4단계가 커밋하겠다고 적은 경로만 뺀다.
    #[test]
    fn dry_run_rebase_ignores_paths_the_commit_step_planned() {
        let dirty = vec!["src/b.py".to_string(), "other.txt".to_string()];
        assert_eq!(dirty_after_planned_commits(dirty.clone(), &["src/b.py".into()]), ["other.txt"]);
        assert!(dirty_after_planned_commits(vec!["src/b.py".into()], &["src/b.py".into()]).is_empty());
        assert_eq!(dirty_after_planned_commits(dirty.clone(), &[]), dirty);
    }

    /// 머리 줄의 dry_run 은 Python 표기, 받은 출력은 끝 공백을 떼고 줄마다 두 칸.
    #[test]
    fn header_and_captured_lines_follow_python() {
        let members = vec!["T-0007".to_string(), "T-0008".to_string()];
        assert_eq!(header_line("C-rc", false, &members), "[close] C-rc 종결 시작 (dry_run=False, 멤버 2: T-0007, T-0008)");
        assert_eq!(header_line("C-rc", true, &members[..1]), "[close] C-rc 종결 시작 (dry_run=True, 멤버 1: T-0007)");
        assert_eq!(indented_lines("  작업 트리 → x\nT-0007: 기입\r\n\n"), ["    작업 트리 → x", "  T-0007: 기입"]);
        assert!(indented_lines("\n \n").is_empty());
        assert_eq!(resume_line(3, 7), "  · 종결은 [3/7] 에서 멈췄다 — 다시 실행하면 끝난 단계는 건너뛰고 이 단계부터 이어간다.");
    }
}
