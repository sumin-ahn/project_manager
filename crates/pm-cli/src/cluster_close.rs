//! 묶음 종결. `pm finish` 가 부른다.
//!
//! 차례: board 받기와 선검사 → 리뷰 지적의 처분(`rounds_resolve`) → 통합 브랜치로 재배치 → 전체 시험 → 합치기 → 완료 기록(티켓과 묶음을
//! board 커밋 하나로) → PM 홈 커밋. 살아 있는 멤버가 없으면 완료 기록과 PM 홈 커밋뿐이다. 선검사부터 합치기까지 슬롯 잠금을 쥔다.
//!
//! 첫 부작용 앞에서 막는 조건을 모두 모아 한 번에 낸다. 진행은 적지 않는다. 단계마다 자기 부작용이 이미 있는지 git 과 board 에서 보고 건너뛰므로
//! 다시 부르면 멈춘 데서 이어진다. 관측 실패는 "됨" 이나 "안 됨" 으로 바꾸지 않고 멈춘다. 슬롯의 변경은 커밋하지 않고(제출만 커밋한다),
//! 재배치 충돌과 합치기 실패는 그대로 둔다.

use crate::assign_plan::slot_error;
use crate::board_regression::{changed_text, retry_commands};
use crate::board_ticket::{complete_edit, complete_problems, review_completion_of, review_resolution_input, round_completion_problems};
use crate::delegate_review::rounds_resolve;
use crate::finish_record::{CodeTree, FinishError, FinishRecord};
use crate::session_assign::assign_lessons;
use crate::session_cmd::{end_forks, problem_text};
use pm_core::cluster_rules::cluster_name_of;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::finish_rules::{close_tree_ambiguous, CloseObservationFailure};
use pm_core::identity_args::{Identity, IdentityKind};
use pm_core::regression_rules::{short, Verdict};
use pm_core::review_state::{implementation_review, PM_DIRECT_TIER};
use pm_core::session_rules::{submit_records, ReviewStage, SessionRole};
use pm_core::ticket_rules::ownership_rejection;
use pm_infra::cluster_binding::cluster_complete_binding_problem;
use pm_infra::cluster_store::{cluster_field, cluster_members, resolve_code_tree};
use pm_infra::ctx::Ctx;
use pm_infra::finish_git::{current_branch, git_in_progress, status_entries, worktree_list, FinishGitError};
use pm_infra::fs::{exists, read_text_keep_newlines, FsError};
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::display;
use pm_infra::pool_store::read_records;
use pm_infra::record_push::{push_record, receive, require_shared_ticket, Place, Planned};
use pm_infra::rename::{share_names, Slots};
use pm_infra::regression::{full_tests, judged, subject, NoSubject, Ran, Shown, Subject};
use pm_infra::session_board::{committed_review_stage, TicketFacts};
use pm_infra::session_commit::with_slot_lock;
use pm_infra::session_store::lessons_handed;
use pm_infra::submitted_commits::{cluster_submitted, loose_commits};
use pm_infra::submodule_git::resync_submodules_selective;
use pm_infra::test_copy;
use pm_infra::ticket_access::ticket_ownership;
use pm_infra::ticket_store::{cluster_record_path, find_ticket_exact, load_cluster, load_ticket_mapping, read_ticket, write_ticket};
use pm_infra::worktree_git::SlotGit;
use pm_pycompat::pyfmt::{py_rstrip, py_splitlines, py_strip};
use pm_pycompat::pyyaml::Value;
use std::cell::RefCell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const STATUS_KEY: &str = "status";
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

/// 단계. 선언 차례대로 밟는다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Resolve,
    Rebase,
    Test,
    Merge,
    Record,
    Home,
}

const STEPS: [Step; 6] = [Step::Resolve, Step::Rebase, Step::Test, Step::Merge, Step::Record, Step::Home];

impl Step {
    fn label(self) -> &'static str {
        match self {
            Step::Resolve => "리뷰 지적의 처분",
            Step::Rebase => "통합 브랜치로 재배치",
            Step::Test => "전체 시험",
            Step::Merge => "통합 브랜치에 합치기",
            Step::Record => "완료 기록",
            Step::Home => "PM 홈 커밋",
        }
    }

    /// 살아 있는 멤버의 코드를 다루는 단계. 슬롯 잠금 안에서 밟는다.
    fn needs_code(self) -> bool {
        matches!(self, Step::Resolve | Step::Rebase | Step::Test | Step::Merge)
    }
}

/// 이번 종결이 밟는 단계.
fn steps_for(has_live_members: bool) -> Vec<Step> {
    STEPS.into_iter().filter(|step| has_live_members || !step.needs_code()).collect()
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

/// 멈춘 자리와 이어 가는 방법.
fn resume_line(index: usize, total: usize) -> String {
    format!("  · 종결은 [{index}/{total}] 에서 멈췄다. 다시 부르면 끝난 단계는 건너뛰고 이어 간다.")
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

/// 단계가 끝난 뒤의 갈래.
enum StepOutcome {
    Done,
    /// 통합 브랜치에 새 커밋이 와서 다시 재배치해야 한다.
    Behind,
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
    let mut _names = None;
    if !request.dry_run {
        let Some(held) = share_names(ctx, &names_of(ctx, request.cluster)?, interrupted)? else { return Ok(Exit::Interrupted) };
        _names = Some(held);
        // 다른 PC 가 적은 라운드와 시험의 실패를 받고 판정한다.
        receive(ctx, Place::Board)?;
    }
    let declared = cluster_members(&ctx.home, request.cluster, out)?;
    if declared.is_empty() {
        out.err_line(&format!(
            "\n[중단] 묶음을 찾지 못했다: {} — 멤버 조회는 `pm board cluster show <ticket-group>` 이다.",
            request.cluster
        ));
        return Ok(Exit::Rejected);
    }
    let mut live = Vec::new();
    for ticket in &declared {
        if ticket_status(ctx, ticket)?.as_deref() != Some(TICKET_STATUS_DISCARDED) {
            live.push(ticket.clone());
        }
    }
    out.line(&header_line(request.cluster, request.dry_run, &declared));
    let discarded: Vec<&str> = declared.iter().filter(|ticket| !live.contains(ticket)).map(String::as_str).collect();
    if !discarded.is_empty() {
        out.line(&format!("  처분 종결 멤버 {}: {} — 코드 산출이 없다", discarded.len(), discarded.join(", ")));
    }
    // 작업 트리는 실행마다 git 에서 다시 찾는다. 살아 있는 멤버가 없으면 코드 단계가 없어 찾지 않는다.
    let code = if live.is_empty() {
        None
    } else {
        match find_code(ctx, request)? {
            Ok(code) => Some(code),
            Err(problem) => {
                out.err_line(&format!("\n[중단] 작업 트리 해소 — {problem}"));
                return Ok(Exit::Rejected);
            }
        }
    };
    Closer { ctx, cluster: request.cluster, task: request.task, dry_run: request.dry_run, interrupted, declared, live, code, tested: RefCell::default() }.run()
}

/// 이름 잠금을 쥘 슬롯. 작업 트리를 찾지 못하는 까닭은 종결이 멤버를 읽은 뒤 스스로 말한다.
fn names_of(ctx: &Ctx, cluster: &str) -> Result<Slots, PmError> {
    let (quiet, _) = Out::capture();
    let slot = match resolve_code_tree(&ctx.home, ctx.git, cluster, &quiet) {
        Ok(Ok(tree)) => slot_at(ctx, &tree)?.map(|(slot, _)| slot),
        _ => None,
    };
    Ok(Slots::from([slot]))
}

/// 그 티켓이 놓인 board 상태(없으면 None). 조회 실패는 엔진 오류다.
fn ticket_status(ctx: &Ctx, ticket: &str) -> Result<Option<String>, EngineError> {
    Ok(find_ticket_exact(&ctx.home, ticket)?.map(|(status, _)| status))
}

/// 살아 있는 멤버의 코드가 있는 곳.
struct Code<'a> {
    finisher: FinishRecord<'a>,
    tree: PathBuf,
    /// 묶음 브랜치.
    branch: String,
    /// 통합 브랜치.
    integration: String,
    /// 작업 트리를 대여한 슬롯과 그 저장소.
    slot: String,
    repo: String,
}

/// 묶음 브랜치를 든 대여 슬롯. 안쪽 Err 는 종결할 수 없는 까닭이다.
fn find_code<'a>(ctx: &'a Ctx<'a>, request: &CloseRequest) -> Result<Result<Code<'a>, String>, PmError> {
    let tree = match resolve_code_tree(&ctx.home, ctx.git, request.cluster, ctx.out) {
        Ok(Ok(tree)) => tree,
        Ok(Err(problem)) => return Ok(Err(problem)),
        Err(FinishGitError::Close(failure)) => return Ok(Err(format!("관측 실패 — {failure}"))),
        Err(FinishGitError::Status(error)) => return Err(EngineError::from(error).into()),
        Err(FinishGitError::Engine(error)) => return Err(error.into()),
    };
    // 고른 트리가 대여 슬롯인데 `.git` 이 없으면 그 폴더에서 git 을 부르지 않고 엔진 오류다.
    let tree = CodeTree::checked(tree)?;
    let Some((slot, repo)) = slot_at(ctx, tree.path())? else {
        return Ok(Err(format!("묶음 브랜치를 든 {} 는 대여한 슬롯이 아니다. 종결은 묶음 브랜치를 대여한 슬롯에서만 한다.", display(tree.path()))));
    };
    let record = load_cluster(&ctx.home, request.cluster, ctx.out)?;
    let text = |key: &str| match record.as_ref().and_then(|fm| fm.get(key)) {
        Some(Value::Str(value)) => Some(py_strip(value).to_string()).filter(|value| !value.is_empty()),
        _ => None,
    };
    let Some(branch) = text(BRANCH_KEY) else {
        return Ok(Err(format!("{} 묶음 기록의 branch 가 작업 트리를 찾은 뒤 사라졌다.", request.cluster)));
    };
    let Some(integration) = text(BASE_BRANCH_KEY) else {
        return Ok(Err(format!(
            "{} 묶음 기록이 통합 브랜치(base_branch)를 선언하지 않았다. `pm board cluster show {}` 로 묶음 기록을 확인하고 `base_branch` 를 채운 뒤 다시 부른다.",
            request.cluster, request.cluster
        )));
    };
    let path = tree.path().to_path_buf();
    Ok(Ok(Code { finisher: FinishRecord::new(ctx, tree, request.task), tree: path, branch, integration, slot, repo }))
}

/// 작업 트리의 (슬롯, 저장소). 대여한 슬롯이 아니면 None 이다.
fn slot_at(ctx: &Ctx, tree: &Path) -> Result<Option<(String, String)>, PmError> {
    let records = read_records(&ctx.home).map_err(EngineError::from)?;
    Ok(records.lease_at(&ctx.home, tree)?.map(|lease| (lease.slot.clone(), lease.repo.clone())))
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
    /// 살아 있는 멤버가 있을 때만.
    code: Option<Code<'a>>,
    /// 전체 시험이 통과한 커밋. 합치기가 브랜치의 끝과 견준다.
    tested: RefCell<Option<String>>,
}

/// 여러 단계를 이어 밟은 결과.
enum Walked {
    All,
    Ended(Exit),
}

impl<'a> Closer<'a> {
    fn out(&self) -> &Out {
        self.ctx.out
    }

    fn run(&self) -> Result<Exit, PmError> {
        let out = self.out();
        let closing = match self.closing() {
            Ok(closing) => closing,
            Err(CloseError::Observation(failure)) => return Ok(self.unobserved(&failure)),
            Err(CloseError::Pm(error)) => return Err(error),
        };
        let steps = steps_for(self.code.is_some());
        let (locked, open): (Vec<Step>, Vec<Step>) = steps.iter().partition(|step| step.needs_code());
        let total = steps.len();
        let first = || match self.preflight()? {
            Walked::All => self.walk(&locked, 1, total),
            ended => Ok(ended),
        };
        let walked = match &self.code {
            // 끝까지 읽기만 하므로 잠그지 않는다.
            Some(code) if !self.dry_run => with_slot_lock(self.ctx, &code.slot, &format!("{} 의 종결", self.cluster), self.interrupted, first)?,
            _ => Some(first()?),
        };
        match walked {
            None => return Ok(self.stopped(1, total)),
            Some(Walked::Ended(exit)) => return Ok(exit),
            Some(Walked::All) => {}
        }
        if let Walked::Ended(exit) = self.walk(&open, locked.len() + 1, total)? {
            return Ok(exit);
        }
        if self.dry_run {
            out.line(&format!("\n[dry-run] {} 종결 계획만 출력했다.", self.cluster));
            return Ok(Exit::Success);
        }
        self.after_close();
        out.line(&format!("\n[완료] {} 종결 완료.", self.cluster));
        if !closing.is_empty() {
            out.line("  PM 이 할 일: log/current.md 의 <!-- PM: 무엇을·왜 서술 --> 를 실제 내용으로 바꾼다.");
            out.line("  PM 이 할 일: 바뀐 모듈의 status.md 행을 판정해 고친다.");
        }
        Ok(if (self.interrupted)() { Exit::Interrupted } else { Exit::Success })
    }

    /// 이 종결이 완료로 옮기는 멤버. 앞 실행이 완료로 적은 뒤 배운 점을 맡기기 앞에서 멈췄으면 그 티켓도 든다.
    fn closing(&self) -> CloseResult<Vec<String>> {
        let closed = self.cluster_is_closed()?;
        let handed = lessons_handed(&self.ctx.home, &self.live)?;
        let mut closing = Vec::new();
        for ticket in &self.live {
            let done = ticket_status(self.ctx, ticket)?.as_deref() == Some(TICKET_STATUS_DONE);
            if !done || (closed && !handed.iter().any(|(of, _)| of == ticket)) {
                closing.push(ticket.clone());
            }
        }
        Ok(closing)
    }

    fn cluster_is_closed(&self) -> Result<bool, EngineError> {
        Ok(cluster_field(&self.ctx.home, self.cluster, STATUS_KEY, self.out())?.as_deref() == Some(CLUSTER_STATUS_CLOSED))
    }

    /// 살아 있는 멤버가 있을 때만 부르는 자리의 값.
    fn code(&self) -> &Code<'a> {
        self.code.as_ref().expect("코드 단계는 살아 있는 멤버가 있을 때만 밟는다(steps_for)")
    }

    fn unobserved(&self, failure: &CloseObservationFailure) -> Exit {
        self.out().err_line(&format!("\n[중단] 관측 실패 — {failure}"));
        Exit::Rejected
    }

    /// 선검사를 하고 막는 조건을 모두 낸다.
    fn preflight(&self) -> Result<Walked, PmError> {
        let out = self.out();
        let reasons = match self.blocking_reasons() {
            Ok(reasons) => reasons,
            Err(CloseError::Observation(failure)) => return Ok(Walked::Ended(self.unobserved(&failure))),
            Err(CloseError::Pm(error)) => return Err(error),
        };
        if reasons.is_empty() {
            return Ok(Walked::All);
        }
        out.err_line(&format!("\n[중단] 종결 선검사 — 막는 조건 {}건. 아직 아무것도 바꾸지 않았다. 모두 푼 뒤 다시 부른다:", reasons.len()));
        for (index, reason) in reasons.iter().enumerate() {
            out.err_line(&format!("  {}. {reason}", index + 1));
        }
        Ok(Walked::Ended(Exit::Rejected))
    }

    /// 단계들을 차례대로 밟는다. 시험하는 동안 통합 브랜치에 새 커밋이 왔으면 재배치로 돌아간다.
    fn walk(&self, steps: &[Step], first: usize, total: usize) -> Result<Walked, PmError> {
        let out = self.out();
        let mut offset = 0;
        while let Some(step) = steps.get(offset) {
            let index = first + offset;
            if (self.interrupted)() {
                return Ok(Walked::Ended(self.stopped(index, total)));
            }
            out.line(&format!("\n[{index}/{total}] {}...", step.label()));
            let outcome = match self.step(*step) {
                Ok(outcome) => outcome,
                Err(CloseError::Observation(failure)) => StepOutcome::Blocked(format!("관측 실패 — {failure}")),
                Err(CloseError::Pm(error)) => return Err(error),
            };
            match outcome {
                StepOutcome::Done => offset += 1,
                StepOutcome::Behind => {
                    out.line(&format!("  시험하는 동안 {} 에 새 커밋이 왔다. 다시 재배치한다", self.code().integration));
                    offset = steps.iter().position(|step| *step == Step::Rebase).expect("합치기 앞에 재배치가 있다");
                }
                StepOutcome::Blocked(block) => {
                    out.err_line(&format!("\n[중단] {block}"));
                    out.err_line(&resume_line(index, total));
                    return Ok(Walked::Ended(Exit::Rejected));
                }
                StepOutcome::Interrupted => return Ok(Walked::Ended(self.stopped(index, total))),
            }
        }
        Ok(Walked::All)
    }

    /// 종결이 끝난 뒤의 일 — 배운 점 맡기기, 나눈 세션 끝내기, 시험 사본 지우기. 종결은 이미 끝났으므로 실패는 까닭과 남은 자리의 줄이다.
    fn after_close(&self) {
        let (ctx, out) = (self.ctx, self.out());
        end_forks(ctx, &self.declared);
        let Some(code) = &self.code else { return };
        match assign_lessons(ctx, self.task, &self.live, &code.repo, &code.tree, self.interrupted) {
            Ok(lines) => lines.iter().for_each(|line| out.line(line)),
            Err(error) => out.err_line(&format!("배운 점을 맡기지 못함 ({}). 구현 라운드의 `## 배운 점` 에 남아 있다: {}", problem_text(&error), self.live.join(", "))),
        }
        if let Err(error) = test_copy::remove(&ctx.home, &code.slot) {
            out.err_line(&format!("시험 사본을 지우지 못함: {} ({})", display(&test_copy::copy_path(&ctx.home, &code.slot)), problem_text(&error)));
        }
    }

    /// Ctrl+C 로 멈춘 자리의 글 두 줄과 130.
    fn stopped(&self, index: usize, total: usize) -> Exit {
        self.out().err_line("\n[중단] Ctrl+C 로 멈췄다.");
        self.out().err_line(&resume_line(index, total));
        Exit::Interrupted
    }

    fn step(&self, step: Step) -> CloseResult<StepOutcome> {
        match step {
            Step::Resolve => self.step_resolve(),
            Step::Rebase => self.step_rebase(),
            Step::Test => self.step_test(),
            Step::Merge => self.step_merge(),
            Step::Record => self.step_record(),
            Step::Home => self.step_home(),
        }
    }

    // ── 선검사 ──────────────────────────────────────────────────────

    /// 막는 조건을 모두 모은다. 쓰는 함수는 부르지 않는다.
    fn blocking_reasons(&self) -> CloseResult<Vec<String>> {
        let mut reasons = Vec::new();
        self.board_paths()?;
        if self.code.is_some() {
            reasons.extend(self.open_work()?);
            reasons.extend(self.review_reasons()?);
            reasons.extend(self.completion_reasons()?);
            reasons.extend(self.code_reasons()?);
        }
        Ok(reasons)
    }

    /// 이 묶음의 열린 일과 기다리는 리뷰.
    fn open_work(&self) -> CloseResult<Vec<String>> {
        let records = read_records(&self.ctx.home).map_err(EngineError::from)?;
        let mut reasons = Vec::new();
        for row in &records.sessions {
            let mine = |ticket: &str| self.declared.iter().any(|declared| declared == ticket);
            let open: Vec<&str> = row.work.iter().filter(|work| work.doc.is_none()).filter(|work| work.cluster.as_deref() == Some(self.cluster) || work.ticket.as_deref().is_some_and(mine)).map(|work| work.target()).collect();
            if !open.is_empty() {
                reasons.push(format!("{} 의 일이 끝나지 않았다: {}. 제출을 기다리거나 `pm session end {} --force` 로 거둔다", row.name, open.join(", "), row.name));
            }
        }
        for waiting in records.leases.iter().filter_map(|lease| lease.waiting.as_ref()).filter(|waiting| waiting.cluster == self.cluster) {
            reasons.push(format!("리뷰를 맡겨 전체 시험이 도는 중이다. 거두려면 `pm session end {} --force`", waiting.name));
        }
        Ok(reasons)
    }

    /// 멤버마다 리뷰 지적의 처분, 구현을 본 리뷰, 배운 점의 대조.
    fn review_reasons(&self) -> CloseResult<Vec<String>> {
        let mut reasons = Vec::new();
        for id in &self.live {
            let ticket = match TicketFacts::load(self.ctx, id)? {
                Ok(ticket) => ticket,
                Err(problem) => {
                    reasons.push(problem);
                    continue;
                }
            };
            if let Some(problem) = review_resolution_input(self.ctx, id)? {
                reasons.push(format!("리뷰 확인 입력 미충족 — {id}: {problem}"));
            } else if ticket.tier.as_deref() != Some(PM_DIRECT_TIER) && implementation_review(&ticket.rounds).is_none() {
                reasons.push(format!("{id}: 구현을 본 리뷰가 없다. 마지막 설계 뒤의 구현을 리뷰해야 종결한다: `pm session assign code-reviewer {} '<글>'`", self.cluster));
            }
            let Some(review) = ticket.last_round(SessionRole::CodeReviewer.as_str()) else { continue };
            if committed_review_stage(self.ctx, &format!("{id}/{}", review.file_name))? == ReviewStage::Verdict {
                reasons.push(format!(
                    "{id}: 리뷰 라운드 {} 이 판정만 내고 배운 점의 대조를 내지 않았다. 리뷰한 세션이 `pm session submit {}` 로 낸다. 그 세션이 없으면 `pm session assign code-reviewer {} '<글>'` 로 잇는다",
                    review.file_name, self.cluster, self.cluster
                ));
            }
        }
        Ok(reasons)
    }

    /// 완료 기록의 읽기 전용 막는 사유. 이미 done 인 멤버는 보지 않는다.
    fn completion_reasons(&self) -> CloseResult<Vec<String>> {
        let code = self.code();
        let mut reasons = Vec::new();
        for ticket in &self.live {
            let status = ticket_status(self.ctx, ticket)?;
            if status.as_deref() == Some(TICKET_STATUS_DONE) {
                continue;
            }
            if status.as_deref() != Some(TICKET_STATUS_CLAIMED) {
                reasons.push(format!("{ticket} 가 claimed 가 아니다({}) — 완료 기록은 claimed 티켓만 done 으로 옮긴다.", status.as_deref().unwrap_or("board 에 없음")));
            }
            reasons.extend(code.finisher.preflight_blocks(ticket)?);
            reasons.extend(self.ownership_reasons(ticket)?);
            reasons.extend(round_completion_problems(self.ctx, ticket)?.into_iter().map(|problem| format!("{ticket}: {problem}")));
            reasons.extend(require_shared_ticket(self.ctx, ticket)?.err());
        }
        Ok(reasons)
    }

    /// 묶음 연결과 소유.
    fn ownership_reasons(&self, ticket: &str) -> CloseResult<Vec<String>> {
        let ctx = self.ctx;
        let (frontmatter, _body) = load_ticket_mapping(&ctx.home, &self.spec_path(ticket)?.1)?;
        let mut problems = Vec::new();
        if let Some(binding) = cluster_complete_binding_problem(&ctx.home, self.out(), ticket, &frontmatter, Some(self.cluster))? {
            problems.push(format!("{ticket}: {binding}"));
        }
        let verdict = ticket_ownership(&ctx.home, ctx.env, ctx.git, ctx.out, &frontmatter, Some(self.task), None)?;
        if !verdict.ok {
            problems.push(ownership_rejection("complete", ticket, &verdict));
        }
        Ok(problems)
    }

    /// 코드 트리와 통합 트리의 막는 사유.
    fn code_reasons(&self) -> CloseResult<Vec<String>> {
        let Code { tree, branch, integration, .. } = self.code();
        let mut reasons = Vec::new();
        let dirty = self.dirty_paths(tree)?;
        if !dirty.is_empty() {
            reasons.push(format!("{} 에 커밋하지 않은 변경이 있다: {}. 맡은 세션이 제출하거나 치운다", display(tree), dirty.join(", ")));
        }
        reasons.extend(self.in_progress_reason(tree)?);
        reasons.extend(self.wrong_branch_reason(tree, branch)?);
        for (name, kind) in [(integration, "통합 브랜치"), (branch, "묶음 브랜치")] {
            let (rc, _) = self.git_stdout(tree, &["rev-parse", "--verify", "--quiet", &format!("{name}^{{commit}}")])?;
            if rc != 0 {
                reasons.push(format!("{kind} {name} 를 이 코드 트리에서 찾지 못했다 ({}) — 묶음 기록이 선언한 이름과 이 트리의 브랜치를 견준다.", display(tree)));
                return Ok(reasons);
            }
        }
        if self.merged()? {
            return Ok(reasons);
        }
        reasons.extend(self.integration_reasons()?);
        reasons.extend(self.unreviewed_commits()?);
        reasons.extend(self.test_subject()?.err());
        for ticket in &self.live {
            self.code().finisher.warn_pm_direct(ticket, integration)?;
        }
        Ok(reasons)
    }

    /// 통합 브랜치를 든 트리에 합칠 수 없는 까닭.
    fn integration_reasons(&self) -> CloseResult<Vec<String>> {
        let integration = &self.code().integration;
        let Some(target) = self.integration_worktree()? else {
            return Ok(vec![format!("{integration} 를 체크아웃한 작업 트리를 찾지 못했다. 합치기는 그 트리에서만 된다. 통합 브랜치를 든 트리를 열어 두고 다시 부른다.")]);
        };
        let mut reasons = Vec::new();
        let dirty = self.dirty_paths(target.path())?;
        if !dirty.is_empty() {
            reasons.push(format!("{integration} 트리에 남은 변경이 있어 머지하지 않는다 ({}건 · {}).", dirty.len(), display(target.path())));
        }
        reasons.extend(self.in_progress_reason(target.path())?);
        Ok(reasons)
    }

    /// 제출도 마지막 구현 리뷰도 거치지 않은 커밋. 리뷰 뒤에 생겨 아무도 보지 않은 코드다. 모두 `pm-direct` 면 리뷰가 없으므로 보지 않는다.
    fn unreviewed_commits(&self) -> CloseResult<Option<String>> {
        let mut submitted = match cluster_submitted(self.ctx, self.cluster)? {
            Ok(submitted) => submitted,
            Err(problem) => return Ok(Some(problem)),
        };
        let mut all_direct = true;
        for id in &self.live {
            // 읽지 못하는 티켓은 바로 위에서 까닭이 났다.
            let Ok(ticket) = TicketFacts::load(self.ctx, id)? else { continue };
            all_direct &= ticket.tier.as_deref() == Some(PM_DIRECT_TIER);
            let seen = implementation_review(&ticket.rounds).map(|review| submit_records(&review.text)).unwrap_or_default();
            submitted.extend(seen.iter().flat_map(|record| record.unsubmitted()));
        }
        if all_direct {
            return Ok(None);
        }
        let Code { tree, branch, integration, .. } = self.code();
        let loose = loose_commits(self.ctx, tree, integration, branch, &submitted)?;
        if loose.is_empty() {
            return Ok(None);
        }
        let shown: Vec<String> = loose.iter().map(|commit| format!("  {}", commit.shown())).collect();
        let names: Vec<String> = loose.iter().map(|commit| short(&commit.sha)).collect();
        Ok(Some(format!(
            "리뷰 뒤에 제출을 거치지 않은 커밋이 있다.\n{}\n리뷰를 다시 맡긴다: `pm session assign code-reviewer {} '추가된 커밋 {} 을 본다.'`",
            shown.join("\n"),
            self.cluster,
            names.join(", ")
        )))
    }

    /// 지금의 묶음 브랜치를 시험하는 것. 안쪽 Err 는 시험할 수 없는 까닭이다.
    fn test_subject(&self) -> CloseResult<Result<Subject, String>> {
        let tree = &self.code().tree;
        Ok(match subject(self.ctx, tree, "HEAD")? {
            Ok(subject) => Ok(subject),
            Err(NoSubject::NotATarget) => Err(format!("{} 의 검증 저장소를 정하지 못했다. PM 홈이 담은 등록 저장소가 없다(areas.md 의 git 칸)", display(tree))),
            Err(NoSubject::Refused(reason)) => Err(reason),
        })
    }

    /// 그 트리에 git 이 도중에 멈춘 작업이 있는가. 있으면 표지 이름을 든 막는 사유. 되돌리지 않는다(푸는 것은 사람이 한다).
    fn in_progress_reason(&self, tree: &Path) -> CloseResult<Option<String>> {
        let found = git_in_progress(self.ctx.git, tree).map_err(finish_git_failure)?;
        if found.is_empty() {
            return Ok(None);
        }
        Ok(Some(format!(
            "{} 에 git 이 도중에 멈춘 작업이 있다({}) — 종결은 그 위에서 재배치·머지를 하지 않는다. 그 트리에서 마치거나 되돌린 뒤 다시 실행하라.",
            display(tree),
            found.join(", ")
        )))
    }

    // ── 관측 ────────────────────────────────────────────────────────

    /// 기계 판독 git. 표준 출력만 본다. 실행 실패는 엔진 오류.
    fn git_stdout(&self, cwd: &Path, args: &[&str]) -> CloseResult<(i32, String)> {
        let output = self.ctx.git.run(cwd, args, &[], None)?;
        Ok((output.code, output.stdout))
    }

    /// 바꾸는 git. 진단(표준 오류)을 합쳐 돌려준다.
    fn git_mutate(&self, cwd: &Path, args: &[&str]) -> CloseResult<(i32, String)> {
        let output = self.ctx.git.run(cwd, args, &[], None)?;
        Ok((output.code, format!("{}{}", output.stdout, output.stderr)))
    }

    /// 묶음 브랜치의 끝이 통합 브랜치에 들었는가. 이미 합쳤거나 합칠 커밋이 없다.
    fn merged(&self) -> CloseResult<bool> {
        let Code { tree, branch, integration, .. } = self.code();
        self.is_ancestor(tree, branch, integration)
    }

    /// `ancestor` 가 `descendant` 의 조상인가. 0·1 밖은 관측 실패다.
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

    /// 그 트리에 남은 변경 전체. 상태 조회 실패는 관측 실패다.
    fn dirty_paths(&self, cwd: &Path) -> CloseResult<Vec<String>> {
        match status_entries(self.ctx.git, cwd) {
            Ok(entries) => Ok(entries.into_iter().map(|(_, path)| path).collect()),
            Err(FinishGitError::Status(error)) => Err(observation(format!("작업 트리 상태를 관측하지 못했다 ({}) — {error}", display(cwd)))),
            Err(error) => Err(finish_git_failure(error)),
        }
    }

    /// 통합 브랜치를 체크아웃한 작업 트리(없으면 None, 둘 이상이면 관측 실패). 고른 트리는 대여 슬롯 확인을 거친다.
    fn integration_worktree(&self) -> CloseResult<Option<CodeTree>> {
        let Code { tree, integration, .. } = self.code();
        let target = format!("refs/heads/{integration}");
        let listed = worktree_list(self.ctx.git, tree).map_err(finish_git_failure)?;
        let holders: Vec<PathBuf> =
            listed.into_iter().filter(|(_, reference)| reference.as_deref() == Some(target.as_str())).map(|(path, _)| path).collect();
        match holders.as_slice() {
            [] => Ok(None),
            [holder] => Ok(Some(CodeTree::checked(holder.clone())?)),
            several => {
                let trees: Vec<String> = several.iter().map(|tree| display(tree)).collect();
                Err(observation(close_tree_ambiguous(integration, several.len(), &trees.join(", "))))
            }
        }
    }

    /// 이 코드 트리가 묶음 브랜치를 들고 있는가. 아니면 사유.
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

    /// 커밋 문안 `<단위> board — <제목>` 의 단위와 제목.
    fn unit(&self) -> CloseResult<(String, String)> {
        let title = match self.declared.as_slice() {
            [ticket] => Some(pm_infra::finish_store::ticket_title(&pm_infra::finish_store::ticket_snapshot(&self.ctx.home, ticket)?)),
            _ => None,
        };
        Ok(commit_unit(self.cluster, &self.declared, title.as_deref()))
    }

    /// 선언 멤버의 명세(상태, 경로). 못 찾으면 관측 실패다.
    fn spec_path(&self, ticket: &str) -> CloseResult<(String, PathBuf)> {
        find_ticket_exact(&self.ctx.home, ticket)?.ok_or_else(|| observation(format!("{ticket} 명세 파일을 board 에서 찾지 못했다 — 기록 대상이 확정되지 않는다.")))
    }

    fn board_paths(&self) -> CloseResult<Vec<(String, PathBuf)>> {
        self.declared.iter().map(|ticket| self.spec_path(ticket)).collect()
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

    /// 통합 브랜치로 재배치. 충돌은 그대로 두고 알린다.
    fn step_rebase(&self) -> CloseResult<StepOutcome> {
        let out = self.out();
        let Code { tree, integration, .. } = self.code();
        if self.merged()? {
            out.line(&format!("  이 작업은 이미 {integration} 안에 있다 — 건너뜀"));
            return Ok(StepOutcome::Done);
        }
        if self.is_ancestor(tree, integration, "HEAD")? {
            out.line(&format!("  이미 {integration} 위에 있다 — 건너뜀"));
            return Ok(StepOutcome::Done);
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
        // 재배치는 안쪽 저장소의 폴더를 옮기지 않는다. 그대로 두면 통합 브랜치가 올린 것이 고치던 변경으로 보인다.
        resync_submodules_selective(self.ctx, &SlotGit::new(self.ctx.git, self.ctx.env, tree)?).map_err(|error| slot_error(error.into()))?;
        out.line(&format!("  ✓ {integration} 위로 재배치"));
        Ok(StepOutcome::Done)
    }

    /// 합칠 내용의 전체 시험. 통과한 기록이 있으면 돌리지 않는다. dry-run 은 재배치한 내용이 없어 지금 내용의 기록만 보인다.
    fn step_test(&self) -> CloseResult<StepOutcome> {
        let out = self.out();
        if self.merged()? {
            out.line("  이미 합친 내용이다 — 건너뜀");
            return Ok(StepOutcome::Done);
        }
        let subject = match self.test_subject()? {
            Ok(subject) => subject,
            Err(reason) => return Ok(StepOutcome::Blocked(reason)),
        };
        if self.dry_run {
            out.line(&format!("  [dry-run] 지금 내용의 기록: {}", subject.verdict_text(&judged(self.ctx, &subject)?)));
            return Ok(StepOutcome::Done);
        }
        if !subject.dirty.is_empty() {
            return Ok(StepOutcome::Blocked(format!("{} 에 커밋하지 않은 변경이 있다: {}", display(&subject.folder), subject.dirty.join(", "))));
        }
        match full_tests(self.ctx, &subject, None, Shown::Screen, self.interrupted)? {
            Ran::Stopped => Ok(StepOutcome::Interrupted),
            Ran::Changed(files) => Ok(StepOutcome::Blocked(changed_text(&files))),
            Ran::Unrecorded(_) => unreachable!("커밋하지 않은 변경이 있으면 돌리지 않는다"),
            Ran::Kept(Verdict::Failed(row)) | Ran::Judged(Verdict::Failed(row)) => Ok(StepOutcome::Blocked(format!(
                "전체 시험이 실패했다: {}\n고치거나, 코드 밖의 원인이면 QA 가 까닭을 적고 다시 돌린다.\n  pm session assign developer {} '<글>'\n{}",
                subject.verdict_text(&Verdict::Failed(row)),
                self.live.join(" "),
                retry_commands(&subject).join("\n")
            ))),
            Ran::Kept(verdict) | Ran::Judged(verdict) => {
                out.line(&format!("  ✓ {}", subject.verdict_text(&verdict)));
                self.tested.replace(Some(subject.head.clone()));
                Ok(StepOutcome::Done)
            }
        }
    }

    /// 통합 브랜치를 든 트리에서 `--no-ff` 로 합친다. 그 트리가 슬롯이면 다시 보기와 합치기를 그 슬롯 잠금 안에서 한다.
    fn step_merge(&self) -> CloseResult<StepOutcome> {
        let Code { branch, integration, .. } = self.code();
        if self.merged()? {
            self.out().line(&format!("  {branch} 는 이미 {integration} 에 있다 — 건너뜀"));
            return Ok(StepOutcome::Done);
        }
        let target = self.integration_worktree()?;
        let slot = target.as_ref().map(|target| slot_at(self.ctx, target.path())).transpose()?.flatten();
        let Some((slot, _)) = slot.filter(|_| !self.dry_run) else { return self.merge() };
        let doing = format!("{} 의 합치기", self.cluster);
        let mut outcome = Ok(StepOutcome::Interrupted);
        with_slot_lock(self.ctx, &slot, &doing, self.interrupted, || {
            outcome = self.merge();
            Ok(())
        })?;
        outcome
    }

    fn merge(&self) -> CloseResult<StepOutcome> {
        let out = self.out();
        let Code { tree, branch, integration, .. } = self.code();
        let blocks = self.integration_reasons()?;
        if !blocks.is_empty() {
            return Ok(StepOutcome::Blocked(blocks.join("\n")));
        }
        let target = self.integration_worktree()?.expect("방금 있는 것을 보았다");
        let (unit, title) = self.unit()?;
        let message = format!("{unit} merge — {title}");
        if self.dry_run {
            out.line(&format!("  [dry-run] cwd={} git merge --no-ff -m \"{message}\" {branch}", display(target.path())));
            return Ok(StepOutcome::Done);
        }
        let (rc, tip) = self.git_stdout(tree, &["rev-parse", "--verify", "-q", branch])?;
        if rc != 0 {
            return Err(observation(format!("{branch} 의 끝을 읽지 못했다 ({} · git rev-parse rc={rc})", display(tree))));
        }
        if self.tested.borrow().as_deref() != Some(tip.trim()) {
            return Ok(StepOutcome::Blocked(format!("전체 시험을 마친 뒤 {branch} 에 커밋이 더해졌다. 합치지 않았다. 같은 명령을 다시 부르면 그 커밋부터 본다")));
        }
        if !self.is_ancestor(tree, integration, branch)? {
            return Ok(StepOutcome::Behind);
        }
        let (rc, text) = self.git_mutate(target.path(), &["merge", "--no-ff", "-m", &message, branch])?;
        if rc != 0 {
            return Ok(StepOutcome::Blocked(format!(
                "머지 실패 — 그대로 두었다({}). 그 트리에서 충돌을 해소해 커밋하거나 `git merge --abort` 로 되돌린 뒤 다시 실행하라: {}",
                display(target.path()),
                py_rstrip(&text)
            )));
        }
        out.line(&format!("  ✓ {branch} → {integration} ({message})"));
        Ok(StepOutcome::Done)
    }

    /// log 머리 기록 뒤, 티켓의 완료와 묶음의 닫힘을 board 커밋 하나로 올린다.
    fn step_record(&self) -> CloseResult<StepOutcome> {
        let (ctx, out) = (self.ctx, self.out());
        let mut left = Vec::new();
        for ticket in &self.live {
            if ticket_status(ctx, ticket)?.as_deref() != Some(TICKET_STATUS_DONE) {
                left.push(ticket);
            }
        }
        if left.is_empty() && self.cluster_is_closed()? {
            out.line("  이미 완료로 적었다 — 건너뜀");
            return Ok(StepOutcome::Done);
        }
        if !left.is_empty() {
            self.code().finisher.append_skeletons(&left, self.dry_run)?;
        }
        let (unit, title) = self.unit()?;
        let message = format!("{unit} board — {title}");
        if self.dry_run {
            out.line(&format!("  [dry-run] board 기록: {message}"));
            return Ok(StepOutcome::Done);
        }
        let mut unobserved = None;
        let pushed = push_record(ctx, Place::Board, &mut |edits| {
            for ticket in &self.declared {
                let (status, path) = match self.spec_path(ticket) {
                    Ok(found) => found,
                    Err(CloseError::Pm(error)) => return Err(error),
                    Err(CloseError::Observation(failure)) => {
                        let text = failure.to_string();
                        unobserved = Some(failure);
                        return Err(PmError::Reject(text));
                    }
                };
                if status != TICKET_STATUS_CLAIMED {
                    edits.include(&path)?;
                    continue;
                }
                let text = read_text_keep_newlines(&path).map_err(EngineError::from)?;
                let (_, body) = read_ticket(edits, &ctx.home, &path)?;
                let mut problems = complete_problems(ctx, ticket, &body, &text)?;
                problems.extend(self.ownership_reasons(ticket).map_err(|error| match error {
                    CloseError::Pm(error) => error,
                    CloseError::Observation(failure) => PmError::Reject(failure.to_string()),
                })?);
                if !problems.is_empty() {
                    return Err(PmError::Reject(format!("{ticket} 를 완료로 옮길 수 없다: {}", problems.join("\n"))));
                }
                complete_edit(ctx, edits, &path)?;
            }
            if load_cluster(&ctx.home, self.cluster, out)?.is_some() {
                let path = cluster_record_path(&ctx.home, self.cluster);
                let (mut record, body) = read_ticket(edits, &ctx.home, &path)?;
                let Value::Map(entries) = &mut record else { unreachable!("매핑인지 읽을 때 보았다") };
                let closed = Value::Str(CLUSTER_STATUS_CLOSED.into());
                match entries.iter_mut().find(|(name, _)| name.as_str() == Some(STATUS_KEY)) {
                    Some(entry) => entry.1 = closed,
                    None => entries.push((Value::Str(STATUS_KEY.into()), closed)),
                }
                write_ticket(edits, &path, &record, &body)?;
            }
            Ok(Planned::Go { message: message.clone(), done: () })
        });
        ctx.git.forget_remembered();
        match (pushed, unobserved) {
            (Err(_), Some(failure)) => Err(CloseError::Observation(failure)),
            (Err(PmError::Reject(text)), None) => Ok(StepOutcome::Blocked(format!("완료 기록을 올리지 못했다: {}", text.trim_start_matches("멈춤: ")))),
            (Err(error), None) => Err(error.into()),
            (Ok(_), _) => {
                out.line(&format!("  ✓ board 기록 ({message})"));
                Ok(StepOutcome::Done)
            }
        }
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

    /// PM 홈이 board 를 서브모듈로 가리키면 그 포인터 경로(`_board_pointer_path`). 조회 실패는 관측 실패다.
    fn board_pointer_path(&self) -> CloseResult<Option<&'static str>> {
        let root = &self.ctx.home.root;
        let (rc, out) = self.git_stdout(root, &["ls-files", "--stage", "--", BOARD_POINTER_PATH])?;
        if rc != 0 {
            return Err(observation(format!("board 포인터를 관측하지 못했다 ({} · rc={rc}): {}", display(root), py_rstrip(&out))));
        }
        Ok((out.split_whitespace().next() == Some(SUBMODULE_MODE)).then_some(BOARD_POINTER_PATH))
    }

    /// PM 홈 커밋. 이 실행이 쓴 홈 산출물과 board 서브모듈 포인터.
    fn step_home(&self) -> CloseResult<StepOutcome> {
        let out = self.out();
        let root = self.ctx.home.root.clone();
        let mut pathspec: Vec<String> = Vec::new();
        for ticket in &self.live {
            for path in self.code().finisher.home_paths(ticket)? {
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
            return Ok(StepOutcome::Done);
        }
        let (unit, title) = self.unit()?;
        let message = format!("{unit} board — {title}");
        if self.dry_run {
            out.line(&format!("  [dry-run] cwd={} git commit -m \"{message}\" -- {}", display(&root), pathspec.join(" ")));
            return Ok(StepOutcome::Done);
        }
        let pending = self.pending_paths(&root, &pathspec)?;
        if pending.is_empty() {
            out.line("  PM 홈에 커밋할 변경 없음 — 건너뜀");
            return Ok(StepOutcome::Done);
        }
        // 새 파일은 색인에 있어야 경로로 커밋된다. 색인에서 이미 지운 파일은 작업 트리에 없어 더할 것이 없다.
        let mut present = Vec::new();
        for path in &pathspec {
            if exists(&root.join(path)).map_err(EngineError::from)? {
                present.push(path.as_str());
            }
        }
        if !present.is_empty() {
            let mut args = vec!["add", "-A", "--"];
            args.extend(&present);
            let (rc, text) = self.git_mutate(&root, &args)?;
            if rc != 0 {
                return Ok(StepOutcome::Blocked(format!("PM 홈 stage 실패 (rc={rc}): {}", py_rstrip(&text))));
            }
        }
        let mut args = vec!["commit", "-m", message.as_str(), "--"];
        args.extend(pathspec.iter().map(String::as_str));
        let (rc, text) = self.git_mutate(&root, &args)?;
        if rc != 0 {
            return Ok(StepOutcome::Blocked(format!("PM 홈 커밋 실패 (rc={rc}): {}", py_rstrip(&text))));
        }
        out.line(&format!("  ✓ PM 홈 커밋 ({message})"));
        for path in pending.iter().filter(|path| !path.starts_with(".project_manager/")) {
            out.line(&format!("  기록 폴더 밖의 파일도 PM 홈에 커밋했다: {path}. 코드 저장소의 파일이면 잘못 만든 것이니 슬롯으로 옮긴다"));
        }
        Ok(StepOutcome::Done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 살아 있는 멤버가 없으면 기록과 커밋뿐이고, 있으면 시험이 재배치와 합치기 사이다.
    #[test]
    fn steps_drop_code_steps_without_live_members() {
        assert_eq!(steps_for(true), [Step::Resolve, Step::Rebase, Step::Test, Step::Merge, Step::Record, Step::Home]);
        assert_eq!(steps_for(false), [Step::Record, Step::Home]);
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

    /// 머리 줄의 dry_run 은 Python 표기, 받은 출력은 끝 공백을 떼고 줄마다 두 칸.
    #[test]
    fn header_and_captured_lines_follow_python() {
        let members = vec!["T-0007".to_string(), "T-0008".to_string()];
        assert_eq!(header_line("C-rc", false, &members), "[close] C-rc 종결 시작 (dry_run=False, 멤버 2: T-0007, T-0008)");
        assert_eq!(header_line("C-rc", true, &members[..1]), "[close] C-rc 종결 시작 (dry_run=True, 멤버 1: T-0007)");
        assert_eq!(indented_lines("  작업 트리 → x\nT-0007: 기입\r\n\n"), ["    작업 트리 → x", "  T-0007: 기입"]);
        assert!(indented_lines("\n \n").is_empty());
    }
}
