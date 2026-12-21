//! 티켓 완료 기록 (Python `cli/finish_record.py` 의 `TicketFinisher`). 묶음 종결(R4-13)이 멤버마다 부른다.
//!
//! 차례: PM-direct 재검 경고 → 선검사(DoD, 남은 변경) → domain 알림 계산 → `[1/4]` log 머리 기록 → `[2/4]` board 완료(같은
//! 프로세스의 `cmd_complete`, 출력은 받아 두었다가 Python 과 같은 바이트로 낸다) → `[3/4]` 선언 경로 stage → `[4/4]` 남은 일 →
//! domain 알림. 선검사가 막으면 log·board·두 저장소의 index 와 작업 트리가 그대로다. 판정을 얻지 못하면 통과하지 않는다(관측
//! 실패 또는 엔진 오류).
//!
//! Python 판과 다르게 가는 곳(설계 12장): touches 의 글이 아닌 값은 엔진 오류(D1), 사설 참조 판정 없음(D2), board 완료의 엔진
//! 오류는 받아 둔 출력을 낸 뒤 그대로 올림(D3), domain 알림 계산을 첫 부작용 앞으로(D4·D5), 정확 일치 티켓이 없으면 엔진
//! 오류(D6), PM-direct 재검·다른 멤버 touches 의 좌표 오류는 엔진 오류(D7·D8), 경로 풀기 OS 오류는 엔진 오류(D9), `.git` 없는 대여
//! 슬롯은 git 0회로 엔진 오류(D11), Ctrl+C 깃발은 두 단계 경계에서 보고 130(D12).

use crate::board_ticket::cmd_complete;
use crate::cli::CompleteArgs;
use pm_core::completion_rules::{dod_open_items, DOD_VALUE_FORMS};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::finish_rules::{
    dirty_entry_path, integration_tip_undeclared, integration_tip_unresolved, is_local_runtime_path, pm_direct_finish_warnings,
    residual_population_unresolved, scope_covers, touch_claims_path, unborn_skeleton_note, CloseObservationFailure,
    COMMITTED_ENTRY_CODE,
};
use pm_infra::bootstrap_collect::slot_op_error;
use pm_infra::clock::today_local;
use pm_infra::ctx::Ctx;
use pm_infra::finish_context::{affected_domain_titles, stage_scope, RepoStagePlan, ScopeInput, StageScope};
use pm_infra::finish_git::{path_exists_in, split_dirty, status_entries, unborn_baseline, FinishGitError};
use pm_infra::finish_store::{
    cluster_integration_branch, cluster_member_ids, count_board_done, in_window_ticket_touches, ticket_claimed_at, ticket_snapshot,
    ticket_touches, TicketSnapshot,
};
use pm_infra::fs::{is_absent, read_text, FsError};
use pm_infra::log_store::{append_log_locked, log_write_lock};
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::{display, resolve_lenient, wiki_dir};
use pm_infra::repo_coordinates::{normalize_repo_path_in, RepoCoordError};
use pm_infra::tier_signals::expand_touch_files;
use pm_infra::worktree_pool::slot_worktree_at;
use pm_pycompat::pyfmt::{py_rstrip, py_splitlines, py_strip};
use pm_pycompat::pyyaml::Value;
use std::cell::{Cell, RefCell};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// task 꼬리표 머리(`_TASK_TAG_PREFIX`).
const TASK_TAG_PREFIX: &str = "task:";
/// 머리 기록의 종류 칸(`build_log_skeleton` 의 기본 `entry_type`).
const LOG_ENTRY_TYPE: &str = "<!-- feat/fix/verify/… -->";
/// 남은 변경 보고·막는 글의 최대 줄 수(`_RESIDUAL_DIRTY_PREVIEW_LINES`). 넘으면 `… 외 N건` 으로 접는다.
const RESIDUAL_DIRTY_PREVIEW_LINES: usize = 20;
/// 머리 기록 헤딩 줄의 머리.
const LOG_HEADING_PREFIX: &str = "## ";
/// PM-direct 재검의 tier 값.
const PM_DIRECT_TIER: &str = "pm-direct";
/// 임베디드 구성의 계획 이름.
const PLAN_HOME: &str = "PM 홈";
/// 분리 구성의 PM 홈 계획 이름.
const PLAN_HOME_OUTPUTS: &str = "PM 홈 산출물";
/// 분리 구성의 코드 트리 계획 이름.
const PLAN_SLOT: &str = "slot worktree touches";
const PATHSPEC_MAGIC_PREFIX: &str = ":(";
const GLOB_CHARACTERS: [char; 3] = ['*', '?', '['];

/// `build_log_skeleton(ticket, title, before, after, date=, task=)` — log 에 덧붙일 머리 기록(헤딩 한 줄과 불릿 둘, 끝 줄바꿈 포함).
/// task 가 비지 않으면 헤딩 끝에 ` (task:<task>)` 를 단다.
pub fn build_log_skeleton(ticket: &str, title: &str, board_before: usize, board_after: usize, date: &str, task: Option<&str>) -> String {
    let task_tag = match task.filter(|task| !task.is_empty()) {
        Some(task) => format!(" ({TASK_TAG_PREFIX}{task})"),
        None => String::new(),
    };
    format!(
        "## [{date}] {LOG_ENTRY_TYPE} | [[{ticket}]] — {title}{task_tag}\n\n- <!-- PM: 무엇을·왜 서술 -->\n- board: done {board_before}→{board_after}.\n"
    )
}

/// log 글에 그 티켓의 머리 기록이 있는가 — `## ` 로 시작하는 줄에 `| [[T]] — `(지금 표기) 또는 `| T — `(손으로 먼저 쓴 옛 raw-ID
/// 표기)가 있으면 참.
pub fn log_text_has_entry(text: &str, ticket: &str) -> bool {
    let markers = [format!("| [[{ticket}]] — "), format!("| {ticket} — ")];
    py_splitlines(text, false)
        .into_iter()
        .any(|line| line.starts_with(LOG_HEADING_PREFIX) && markers.iter().any(|marker| line.contains(marker.as_str())))
}

/// board 완료의 받아 둔 출력 — 표준 출력 다음 표준 오류를 잇고 끝 공백을 뗀 뒤 두 칸을 들인다(첫 줄만 들인다, Python
/// `print(f"  {board_out.rstrip()}")`).
pub fn board_output_block(stdout: &str, stderr: &str) -> String {
    format!("  {}", py_rstrip(&format!("{stdout}{stderr}")))
}

/// 남은 변경 줄 목록을 접는다 — 앞 20줄은 `    <줄>`, 나머지는 `    … 외 N건` 한 줄.
fn fold_residual_lines(lines: &[String]) -> Vec<String> {
    let mut folded: Vec<String> = lines.iter().take(RESIDUAL_DIRTY_PREVIEW_LINES).map(|line| format!("    {line}")).collect();
    let hidden = lines.len().saturating_sub(RESIDUAL_DIRTY_PREVIEW_LINES);
    if hidden > 0 {
        folded.push(format!("    … 외 {hidden}건"));
    }
    folded
}

/// `_residual_lines` — 남은 변경 목록(세 갈래, 20줄 접기)과 해결 방법. 헤더 없는 본문.
pub fn residual_lines(staged_out: &[String], unstaged: &[String], committed: &[String]) -> String {
    let mut lines: Vec<String> = Vec::new();
    if !unstaged.is_empty() {
        lines.push("  남은 미스테이지 변경 (이 커밋에 안 실린다):".into());
        lines.extend(fold_residual_lines(unstaged));
    }
    if !staged_out.is_empty() {
        lines.push("  스코프 밖 staged (내 변경이 아닌데 커밋에 실린다):".into());
        lines.extend(fold_residual_lines(staged_out));
    }
    if !committed.is_empty() {
        lines.push("  통합 미반영 커밋 (커밋됐지만 어느 티켓도 선언하지 않았다):".into());
        lines.extend(fold_residual_lines(committed));
    }
    lines.push(
        "  해결 방법: (1) 내 작업 누락이면 ticket `touches` 를 보강해 재실행하고, (2) 남의 변경이면 그 변경을 소유한 티켓의 `touches` 에 선언하라 — 커밋은 회피 수단이 아니다(커밋된 변경도 같은 인구로 판정한다)."
            .into(),
    );
    lines.join("\n")
}

/// `_residual_block_message` — 남은 변경 막는 글(원인 헤더와 본문).
pub fn residual_block_message(ticket: &str, staged_out: &[String], unstaged: &[String], committed: &[String]) -> String {
    let mut detail = format!("미스테이지 {}건 · 스코프 밖 staged {}건", unstaged.len(), staged_out.len());
    if !committed.is_empty() {
        detail.push_str(&format!(" · 통합 미반영 커밋 {}건", committed.len()));
    }
    format!(
        "완료 기록 거부 — {ticket} 코드 트리에 선언 스코프 밖 변경이 남아 있다 ({detail}).\n{}",
        residual_lines(staged_out, unstaged, committed)
    )
}

/// 확인을 거친 코드 트리. 대여 슬롯이면 `.git` 이 있다(R4-04 `slot_worktree_at`, git 0회).
#[derive(Debug, Clone)]
pub struct CodeTree(PathBuf);

impl CodeTree {
    /// 대여 기록에 있는 슬롯 폴더인데 `.git` 이 없으면 git 을 부르지 않고 엔진 오류다. 대여 기록 손상도 엔진 오류다.
    pub fn checked(path: PathBuf) -> Result<CodeTree, PmError> {
        slot_worktree_at(&path).map_err(slot_op_error)?;
        Ok(CodeTree(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// 완료 기록의 실패. 관측 실패는 종결이 `[중단] 관측 실패 — <글>` 로 알린다.
#[derive(Debug)]
pub enum FinishError {
    Observation(CloseObservationFailure),
    Pm(PmError),
}

impl From<PmError> for FinishError {
    fn from(error: PmError) -> Self {
        FinishError::Pm(error)
    }
}

impl From<EngineError> for FinishError {
    fn from(error: EngineError) -> Self {
        FinishError::Pm(PmError::Engine(error))
    }
}

impl From<CloseObservationFailure> for FinishError {
    fn from(error: CloseObservationFailure) -> Self {
        FinishError::Observation(error)
    }
}

impl From<FsError> for FinishError {
    fn from(error: FsError) -> Self {
        FinishError::Pm(PmError::Engine(error.into()))
    }
}

impl From<pm_infra::git::GitError> for FinishError {
    fn from(error: pm_infra::git::GitError) -> Self {
        FinishError::Pm(PmError::Engine(error.into()))
    }
}

fn observation(text: String) -> FinishError {
    FinishError::Observation(CloseObservationFailure(text))
}

/// 받아 두는 출력 버퍼(board 완료).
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

/// domain 알림 계산 중 받아 둔 출력(`[domain]` 단계에서 낸다).
struct DomainNotices {
    stdout: String,
    stderr: String,
}

impl DomainNotices {
    fn replay(&self, out: &Out) {
        self.stdout.lines().for_each(|line| out.line(line));
        self.stderr.lines().for_each(|line| out.err_line(line));
    }
}

/// 한 묶음 종결 안의 완료 기록. 같은 값으로 멤버마다 `run` 을 부른다.
pub struct FinishRecord<'a> {
    ctx: &'a Ctx<'a>,
    code_tree: CodeTree,
    task: String,
    cluster: String,
    interrupted: &'a dyn Fn() -> bool,
    log_file: PathBuf,
    /// 이 실행에서 이미 낸 경고 키(`_warn_once`).
    warned: RefCell<Vec<String>>,
    /// (스코프 밖 staged, stage 안 된 남은 변경) 건수 — `[완료]` 줄 재고지. `run` 이 시작할 때 0 으로 둔다.
    dirty_summary: Cell<(usize, usize)>,
}

impl<'a> FinishRecord<'a> {
    /// `task`·`cluster` 는 종결이 검증한 값(board 완료의 `--task`·`--cluster-close` 자리). `interrupted` 는 종결이 건 Ctrl+C 깃발
    /// 읽기다.
    pub fn new(ctx: &'a Ctx<'a>, code_tree: CodeTree, task: &str, cluster: &str, interrupted: &'a dyn Fn() -> bool) -> FinishRecord<'a> {
        FinishRecord {
            ctx,
            code_tree,
            task: task.to_string(),
            cluster: cluster.to_string(),
            interrupted,
            log_file: wiki_dir(&ctx.home).join("log").join("current.md"),
            warned: RefCell::new(Vec::new()),
            dirty_summary: Cell::new((0, 0)),
        }
    }

    fn code_tree(&self) -> &Path {
        self.code_tree.path()
    }

    fn home_root(&self) -> &Path {
        &self.ctx.home.root
    }

    fn snapshot(&self, ticket: &str) -> Result<TicketSnapshot, FinishError> {
        Ok(ticket_snapshot(&self.ctx.home, ticket)?)
    }

    fn touches(&self, ticket: &str) -> Result<Vec<String>, FinishError> {
        Ok(ticket_touches(&self.snapshot(ticket)?)?)
    }

    /// `_warn_once` — 같은 사유는 한 실행에서 한 번만 표준 오류에 낸다.
    fn warn_once(&self, key: String, message: &str) {
        if self.warned.borrow().contains(&key) {
            return;
        }
        self.warned.borrow_mut().push(key);
        self.ctx.out.err_line(&format!("  ⚠ {message}"));
    }

    /// 티켓 제목(제목 키가 없거나 글이 아니면 빈 글). 종결의 커밋 문안이 쓴다.
    pub fn ticket_title(&self, ticket: &str) -> Result<String, FinishError> {
        Ok(pm_infra::finish_store::ticket_title(&self.snapshot(ticket)?))
    }

    // ── 좌표·트리 ──────────────────────────────────────────────────────

    /// `_normalize_measured_touches` — touches 를 코드 트리 좌표로(슬롯 접두가 있을 때만 옮긴다). 안쪽 Err 는 좌표 오류 글이고 처리는
    /// 부르는 쪽이 정한다. 대여 기록·폴더 읽기 실패는 엔진 오류다.
    fn measured_touches(&self, touches: &[String]) -> Result<Result<Vec<String>, String>, FinishError> {
        if !touches.iter().any(|touch| pm_core::finish_rules::has_worktree_touch_prefix(touch)) {
            return Ok(Ok(touches.to_vec()));
        }
        let mut normalized = Vec::with_capacity(touches.len());
        for touch in touches {
            match normalize_repo_path_in(touch, self.home_root(), self.code_tree()) {
                Ok(path) => normalized.push(path.as_str().to_string()),
                Err(RepoCoordError::Coordinate(reason)) => return Ok(Err(reason)),
                Err(RepoCoordError::Engine(error)) => return Err(error.into()),
            }
        }
        Ok(Ok(normalized))
    }

    /// `_is_separated_code_tree` — 코드 트리가 PM 홈과 다른 폴더인가(두 경로를 풀어 비교). 경로 풀기 실패는 엔진 오류(D9).
    fn separated(&self, tree: &Path) -> Result<bool, FinishError> {
        Ok(resolve_lenient(tree)? != resolve_lenient(self.home_root())?)
    }

    /// `_home_state_prefixes(tree)` — `tree` 안에 board 뿌리·wiki 뿌리가 있으면 그 트리 기준 접두. 경로 풀기 실패는 엔진 오류(D9).
    fn home_state_prefixes(&self, tree: &Path) -> Result<Vec<String>, FinishError> {
        let tree = resolve_lenient(tree)?;
        let mut prefixes = Vec::new();
        for candidate in [self.ctx.home.board_root.clone(), wiki_dir(&self.ctx.home)] {
            let candidate = resolve_lenient(&candidate)?;
            if let Ok(relative) = candidate.strip_prefix(&tree) {
                prefixes.push(posix(relative));
            }
        }
        Ok(prefixes)
    }

    /// `_integration_tip(ticket, tree)` — 묶음 기록이 선언한 통합 브랜치가 이 트리에 있으면 그 이름. 빈 기준선(그 브랜치에 커밋 0)은
    /// None. 선언 없음·트리에 없음은 관측 실패다.
    fn integration_tip(&self, ticket: &str, tree: &Path) -> Result<Option<String>, FinishError> {
        let Some(branch) = cluster_integration_branch(&self.ctx.home, ticket, self.ctx.out)? else {
            return Err(observation(integration_tip_undeclared(ticket)));
        };
        let commit = format!("{branch}^{{commit}}");
        let output = self.ctx.git.run(tree, &["rev-parse", "--verify", "--quiet", &commit], &[], None)?;
        if output.code == 0 {
            return Ok(Some(branch));
        }
        if unborn_baseline(self.ctx.git, tree, &branch)? {
            return Ok(None);
        }
        Err(observation(integration_tip_unresolved(ticket, &branch, &display(tree))))
    }

    /// `_observed_status_entries(cwd)` — 그 트리의 상태. 조회 실패는 관측 실패다(clean 으로 바꾸지 않는다).
    fn observed_status(&self, cwd: &Path) -> Result<Vec<(String, String)>, FinishError> {
        match status_entries(self.ctx.git, cwd) {
            Ok(entries) => Ok(entries),
            Err(FinishGitError::Status(error)) => Err(observation(format!("작업 트리 상태를 관측하지 못했다 ({}) — {error}", display(cwd)))),
            Err(FinishGitError::Close(error)) => Err(error.into()),
            Err(FinishGitError::Engine(error)) => Err(error.into()),
        }
    }

    /// `git diff --name-only -z <tip>...HEAD` — 통합 브랜치 이후 커밋된 경로. 0 밖은 관측 실패다.
    fn committed_paths(&self, ticket: &str, cwd: &Path, tip: &str) -> Result<Vec<String>, FinishError> {
        let range = format!("{tip}...HEAD");
        let output = self.ctx.git.run(cwd, &["diff", "--name-only", "-z", &range], &[], None)?;
        if output.code != 0 {
            return Err(observation(residual_population_unresolved(ticket, tip)));
        }
        Ok(output.stdout.split('\0').filter(|path| !path.is_empty()).map(str::to_string).collect())
    }

    /// `_tracked_in(tree, relative)` — 작업 트리에 없는 선언 경로를 그 트리가 추적하는가(지운 추적 경로의 몫). 조회 실패는 관측 실패다.
    fn tracked_in(&self, tree: &Path, relative: &str) -> Result<bool, FinishError> {
        let candidate = py_strip(relative);
        if candidate.is_empty() || candidate.starts_with(PATHSPEC_MAGIC_PREFIX) || candidate.contains(GLOB_CHARACTERS) {
            return Ok(false);
        }
        let output = self.ctx.git.run(tree, &["status", "--porcelain", "-z", "--untracked-files=no", "--", candidate], &[], None)?;
        if output.code != 0 {
            return Err(observation(format!(
                "{} 에서 선언 경로 {candidate} 의 추적 여부를 관측하지 못했다 (git status rc={})",
                display(tree),
                output.code
            )));
        }
        Ok(!py_strip(output.stdout.trim_matches('\0')).is_empty())
    }

    /// `_split_touches_by_tree(ticket, code_tree)` — touches 를 (코드 트리 몫, PM 홈 몫)으로. 코드 트리에 있거나 추적되면 코드, 아니고
    /// 홈에 있으면 홈, 어디에도 없으면 둘 다. 좌표 오류면 모두 코드 몫(뒤 stage 계산이 같은 오류를 스코프 오류로 낸다).
    fn split_touches_by_tree(&self, ticket: &str, code_tree: &Path) -> Result<(Vec<String>, Vec<String>), FinishError> {
        let touches = self.touches(ticket)?;
        if touches.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        let Ok(in_code_tree) = self.measured_touches(&touches)? else { return Ok((touches, Vec::new())) };
        let mut code = Vec::new();
        let mut home = Vec::new();
        for (declared, normalized) in touches.iter().zip(&in_code_tree) {
            let in_code = path_exists_in(code_tree, normalized)? || self.tracked_in(code_tree, normalized)?;
            if in_code {
                code.push(declared.clone());
            } else if path_exists_in(self.home_root(), declared)? {
                home.push(declared.clone());
            } else {
                code.push(declared.clone());
                home.push(declared.clone());
            }
        }
        Ok((code, home))
    }

    /// `_stage_plans(ticket)` — 실제 stage 와 dry-run 이 함께 쓰는 저장소별 계획. 임베디드는 `[PM 홈]` 하나, 분리 구성은
    /// `[PM 홈 산출물, slot worktree touches]`.
    pub fn stage_plans(&self, ticket: &str) -> Result<Vec<RepoStagePlan>, FinishError> {
        let code_tree = self.code_tree().to_path_buf();
        let home_root = self.home_root().to_path_buf();
        if !self.separated(&code_tree)? {
            let input = ScopeInput { repo: &home_root, include_touches: true, include_engine_outputs: true, touches_workspace: None, touches: None };
            return Ok(vec![RepoStagePlan { label: PLAN_HOME, cwd: home_root.clone(), scope: self.scope(ticket, &input)? }]);
        }
        let (code_touches, home_touches) = self.split_touches_by_tree(ticket, &code_tree)?;
        let home_input = ScopeInput {
            repo: &home_root,
            include_touches: !home_touches.is_empty(),
            include_engine_outputs: true,
            touches_workspace: None,
            touches: Some(&home_touches),
        };
        let code_input = ScopeInput {
            repo: &code_tree,
            include_touches: true,
            include_engine_outputs: false,
            touches_workspace: Some(&code_tree),
            touches: Some(&code_touches),
        };
        Ok(vec![
            RepoStagePlan { label: PLAN_HOME_OUTPUTS, cwd: home_root.clone(), scope: self.scope(ticket, &home_input)? },
            RepoStagePlan { label: PLAN_SLOT, cwd: code_tree.clone(), scope: self.scope(ticket, &code_input)? },
        ])
    }

    fn scope(&self, ticket: &str, input: &ScopeInput) -> Result<StageScope, FinishError> {
        Ok(stage_scope(self.ctx, ticket, &self.log_file, input)?)
    }

    // ── 선검사 ────────────────────────────────────────────────────────

    /// 선검사 사유(DoD, 남은 변경 차례). 비면 통과. 종결이 멤버마다 부른다(막는 조건을 모두 센다).
    pub fn preflight_blocks(&self, ticket: &str) -> Result<Vec<String>, FinishError> {
        let mut blocks = Vec::new();
        blocks.extend(self.dod_block(ticket)?);
        blocks.extend(self.residual_block(ticket)?);
        Ok(blocks)
    }

    /// `_default_dod_block` — board 완료와 같은 DoD 판정(`dod_open_items`)을 log 머리 기록 앞에서 한 번 더 묻는다.
    fn dod_block(&self, ticket: &str) -> Result<Option<String>, FinishError> {
        let snapshot = self.snapshot(ticket)?;
        let problems = dod_open_items(&snapshot.body);
        if problems.is_empty() {
            return Ok(None);
        }
        let mut lines = vec![format!("완료 조건(DoD) 미마감 — {ticket} ({}건)", problems.len())];
        lines.extend(problems.iter().map(|problem| format!("  ✗ {problem}")));
        lines.push(format!("  · 각 항목을 {DOD_VALUE_FORMS} 로 마감하라."));
        lines.push("  · pm board complete 의 통과 조건과 **같은 판정**이다 — log/current.md 스켈레톤을 남기기 전에 미리 묻는다.".into());
        Ok(Some(lines.join("\n")))
    }

    /// `_default_residual_block` — 코드 트리 변경 가운데 누구도 선언하지 않은 것이 있거나(남은 변경), 선언한 코드 경로의 변경이 이번
    /// 종결 인구에 없으면 막는 글. 스코프 산출 실패(좌표 오류 등)도 막는다.
    fn residual_block(&self, ticket: &str) -> Result<Option<String>, FinishError> {
        let code_tree = self.code_tree().to_path_buf();
        let home_prefixes = self.home_state_prefixes(&code_tree)?;
        for plan in self.stage_plans(ticket)? {
            if plan.cwd != code_tree {
                continue;
            }
            if let Some(scope_error) = &plan.scope.error {
                let cause = format!(
                    "완료 기록 거부 — {ticket} stage 스코프를 산출하지 못했다 ({scope_error}). 이 실행은 코드 트리에서 아무것도 stage 하지 못하므로 변경 전량이 미머지로 남는다 — 먼저 원인(board 사본·PyYAML 등)을 해소하라."
                );
                let (staged_out, unstaged, committed) = self.residual_split(&plan.cwd, &[], &home_prefixes, ticket)?;
                if staged_out.is_empty() && unstaged.is_empty() && committed.is_empty() {
                    return Ok(Some(cause));
                }
                return Ok(Some(format!("{cause}\n{}", residual_lines(&staged_out, &unstaged, &committed))));
            }
            let (staged_out, unstaged, committed) = self.residual_split(&plan.cwd, &plan.scope.pathspec, &home_prefixes, ticket)?;
            if !staged_out.is_empty() || !unstaged.is_empty() || !committed.is_empty() {
                return Ok(Some(residual_block_message(ticket, &staged_out, &unstaged, &committed)));
            }
            if let Some(problem) = self.declared_change_problem(ticket, &plan.cwd)? {
                return Ok(Some(problem));
            }
        }
        Ok(None)
    }

    /// `_residual_split` — 남은 변경 인구(통합 브랜치 이후 커밋분과 작업 트리)를 (스코프 밖 staged, stage 안 된 변경, 통합 미반영
    /// 커밋)으로. 홈 상태 접두와 같은 묶음 다른 멤버의 선언은 뺀다. 빈 기준선이면 경고 한 번 뒤 빈 인구다.
    fn residual_split(
        &self,
        cwd: &Path,
        scope: &[String],
        home_prefixes: &[String],
        ticket: &str,
    ) -> Result<(Vec<String>, Vec<String>, Vec<String>), FinishError> {
        let (mut staged_out, mut unstaged) = split_dirty(&self.observed_status(cwd)?, scope)?;
        let Some(tip) = self.integration_tip(ticket, cwd)? else {
            self.warn_once(format!("unborn-skeleton:{ticket}"), &unborn_skeleton_note(ticket, staged_out.len() + unstaged.len()));
            return Ok((Vec::new(), Vec::new(), Vec::new()));
        };
        let mut excluded: Vec<String> = home_prefixes.to_vec();
        excluded.extend(self.sibling_member_scopes(ticket)?);
        if !excluded.is_empty() {
            staged_out.retain(|line| !scope_covers(&excluded, dirty_entry_path(line)));
            unstaged.retain(|line| !scope_covers(&excluded, dirty_entry_path(line)));
        }
        let dirty_paths: Vec<&str> = staged_out.iter().chain(&unstaged).map(|line| dirty_entry_path(line)).collect();
        let committed: Vec<String> = self
            .committed_out_of_scope(cwd, ticket, &tip, scope, &excluded)?
            .into_iter()
            .filter(|path| !dirty_paths.contains(&path.as_str()))
            .map(|path| format!("{COMMITTED_ENTRY_CODE} {path}"))
            .collect();
        Ok((staged_out, unstaged, committed))
    }

    /// `_sibling_member_scopes` — 같은 묶음 다른 멤버가 선언한 경로(귀속 창 안 멤버만, 코드 트리 좌표). 좌표 오류는 멤버 ID 와 함께
    /// 엔진 오류(D8).
    fn sibling_member_scopes(&self, ticket: &str) -> Result<Vec<String>, FinishError> {
        let members: Vec<String> =
            cluster_member_ids(&self.ctx.home, ticket, self.ctx.out)?.into_iter().filter(|member| member != ticket).collect();
        if members.is_empty() {
            return Ok(Vec::new());
        }
        let since = ticket_claimed_at(&self.snapshot(ticket)?);
        let window = in_window_ticket_touches(&self.ctx.home, since.as_deref())?;
        let mut scopes: Vec<String> = Vec::new();
        for member in &members {
            let Some((_, touches)) = window.iter().find(|(id, _)| id == member) else { continue };
            let normalized = self.measured_touches(touches)?.map_err(|reason| {
                EngineError::new("RepoCoordinateError", format!("{ticket} 같은 묶음 멤버 {member} 의 touches 를 코드 트리 좌표로 옮기지 못했다 — {reason}"))
            })?;
            for path in normalized {
                if !scopes.contains(&path) {
                    scopes.push(path);
                }
            }
        }
        Ok(scopes)
    }

    /// `_committed_out_of_scope` — 통합 브랜치 이후 커밋된 경로 가운데 누구도 선언하지 않은 것. 선언은 stage pathspec 과 이 티켓
    /// touches(코드 트리 좌표)다. 이 티켓 touches 의 좌표 오류는 선언 없음으로 센다(그 실행은 이미 스코프 오류로 막힌다).
    fn committed_out_of_scope(&self, cwd: &Path, ticket: &str, tip: &str, scope: &[String], excluded: &[String]) -> Result<Vec<String>, FinishError> {
        let committed = self.committed_paths(ticket, cwd, tip)?;
        let mut declared: Vec<String> = scope.to_vec();
        declared.extend(self.measured_touches(&self.touches(ticket)?)?.unwrap_or_default());
        Ok(committed
            .into_iter()
            .filter(|path| !is_local_runtime_path(path) && !scope_covers(&declared, path) && !scope_covers(excluded, path))
            .collect())
    }

    /// `_declared_change_problem(ticket, cwd)` — 선언한 코드 경로의 변경이 이번 종결이 머지할 변경(통합 브랜치 이후 커밋분과 작업
    /// 트리)에 하나도 없으면 막는 글.
    fn declared_change_problem(&self, ticket: &str, cwd: &Path) -> Result<Option<String>, FinishError> {
        let mut touches = self.touches(ticket)?;
        let mut home_share: Vec<String> = Vec::new();
        if !touches.is_empty() && self.separated(cwd)? {
            let (code, home) = self.split_touches_by_tree(ticket, cwd)?;
            let home_only: Vec<String> = home.iter().filter(|touch| !code.contains(touch)).cloned().collect();
            let home_new = self.home_new_paths(&home_only)?;
            touches = code;
            touches.extend(home_new.iter().cloned());
            home_share = home.into_iter().filter(|touch| !home_new.contains(touch)).collect();
        }
        if touches.is_empty() {
            return Ok(None);
        }
        let Ok(declared) = self.measured_touches(&touches)? else {
            return Err(observation(format!("{ticket} 선언 경로를 코드 트리 좌표로 옮기지 못했다 — 선언 변경의 머지 여부를 판정할 수 없다")));
        };
        let unresolved_home: Vec<&String> = touches.iter().filter(|touch| home_share.contains(touch)).collect();
        if !unresolved_home.is_empty() {
            let home_paths: Vec<String> = self.observed_status(self.home_root())?.into_iter().map(|(_, path)| path).collect();
            if unresolved_home.iter().any(|touch| home_paths.iter().any(|path| touch_claims_path(touch, path))) {
                return Ok(None);
            }
        }
        let mut population: Vec<String> = self.observed_status(cwd)?.into_iter().map(|(_, path)| path).collect();
        let tip = self.integration_tip(ticket, cwd)?;
        if let Some(tip) = &tip {
            population.extend(self.committed_paths(ticket, cwd, tip)?);
        }
        if declared.iter().any(|touch| population.iter().any(|path| touch_claims_path(touch, path))) {
            return Ok(None);
        }
        Ok(Some(format!(
            "완료 기록 거부 — {ticket} 가 선언한 코드 경로({})의 변경이 이번 종결이 머지할 변경(통합 브랜치 {} 이후 {} 의 커밋·미커밋)에 하나도 없다. 다른 폴더·브랜치에서 고쳤다면 그 변경을 이 작업 트리로 가져오고(커밋했다면 `git cherry-pick`), 고칠 코드가 없는 티켓이면 touches 에서 그 경로를 뺀다.",
            touches.join(", "),
            tip.as_deref().unwrap_or("(첫 커밋 전)"),
            display(cwd)
        )))
    }

    /// `_home_new_paths(home_only)` — 홈에만 있는 선언 가운데 홈 git 이 추적하지 않는 새 경로이고 board·wiki 뿌리 밖인 것. 조회
    /// 실패는 관측 실패다.
    fn home_new_paths(&self, home_only: &[String]) -> Result<Vec<String>, FinishError> {
        let state_roots = self.home_state_prefixes(self.home_root())?;
        let candidates: Vec<&String> = home_only.iter().filter(|touch| !scope_covers(&state_roots, touch)).collect();
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        let mut args = vec!["ls-files", "-z", "--"];
        args.extend(candidates.iter().map(|touch| touch.as_str()));
        let output = self.ctx.git.run(self.home_root(), &args, &[], None)?;
        if output.code != 0 {
            return Err(observation(format!(
                "{} 에서 선언 경로의 추적 여부를 관측하지 못했다 (git ls-files rc={})",
                display(self.home_root()),
                output.code
            )));
        }
        let tracked: Vec<&str> = output.stdout.split('\0').filter(|path| !path.is_empty()).collect();
        Ok(candidates.into_iter().filter(|touch| !tracked.iter().any(|path| touch_claims_path(touch, path))).cloned().collect())
    }

    /// `_warn_pm_direct_conditions` — tier `pm-direct` 이면 조건 (a)·(b) 를 다시 보고 경고만 낸다(막지 않는다). 좌표 오류는 엔진
    /// 오류(D7), 상태 조회 실패도 엔진 오류다.
    fn warn_pm_direct(&self, ticket: &str) -> Result<(), FinishError> {
        let snapshot = self.snapshot(ticket)?;
        if snapshot.frontmatter.get("tier") != Some(&Value::Str(PM_DIRECT_TIER.to_string())) {
            return Ok(());
        }
        let touches = ticket_touches(&snapshot)?;
        let measured = self.measured_touches(&touches)?.map_err(|reason| {
            EngineError::new("RepoCoordinateError", format!("{ticket} PM-direct 재검 — touches 좌표를 코드 트리로 옮기지 못했다: {reason}"))
        })?;
        let code_tree = self.code_tree().to_path_buf();
        let expanded = expand_touch_files(self.ctx.git, self.ctx.out, &code_tree, &measured)?;
        let status_tree = if self.separated(&code_tree)? { code_tree.clone() } else { self.home_root().to_path_buf() };
        let entries = status_entries(self.ctx.git, &status_tree).map_err(EngineError::from)?;
        let changed: Vec<String> =
            entries.into_iter().map(|(_, path)| path).filter(|path| measured.iter().any(|touch| touch_claims_path(touch, path))).collect();
        for warning in pm_direct_finish_warnings(Some(PM_DIRECT_TIER), &touches, &changed, Some(expanded.paths.len()), &expanded.unresolved_directories) {
            self.ctx.out.err_line(&format!("  ⚠ {warning}"));
        }
        Ok(())
    }

    // ── 실행 ──────────────────────────────────────────────────────────

    /// 한 티켓의 완료 기록. Success(0), Rejected(1: 선검사 막힘·board 완료 거절·git add 실패), Interrupted(130). 깃발이 선 뒤에는
    /// 어느 갈래로 끝나든 130 이다(실패면 그 글을 먼저 낸다).
    pub fn run(&self, ticket: &str, dry_run: bool) -> Result<Exit, FinishError> {
        self.dirty_summary.set((0, 0));
        let result = self.run_steps(ticket, dry_run);
        if !(self.interrupted)() {
            return result;
        }
        match &result {
            Err(FinishError::Observation(failure)) => self.ctx.out.err_line(&format!("[중단] 관측 실패 — {failure}")),
            Err(FinishError::Pm(PmError::Reject(text))) => self.ctx.out.err_line(text),
            Err(FinishError::Pm(PmError::Engine(error))) => error.lines().iter().for_each(|line| self.ctx.out.err_line(line)),
            Ok(_) => {}
        }
        Ok(Exit::Interrupted)
    }

    fn stopped(&self, ticket: &str, after_log: bool) -> Option<Exit> {
        if !(self.interrupted)() {
            return None;
        }
        let state = if after_log { "log 머리 기록은 남았다 — 다시 실행하면 board 완료부터 잇는다" } else { "아무것도 바꾸지 않았다" };
        self.ctx.out.err_line(&format!("\n[중단] Ctrl+C — {ticket} 완료 기록을 멈췄다 ({state})."));
        Some(Exit::Interrupted)
    }

    fn run_steps(&self, ticket: &str, dry_run: bool) -> Result<Exit, FinishError> {
        let out = self.ctx.out;
        out.line(&format!("[ticket_finish] {ticket} 완료 기록 시작 (dry_run={})", if dry_run { "True" } else { "False" }));
        self.warn_pm_direct(ticket)?;
        if let Some(block) = self.dod_block(ticket)? {
            out.err_line(&format!("\n[중단] {block}"));
            return Ok(Exit::Rejected);
        }
        if let Some(block) = self.residual_block(ticket)? {
            out.err_line(&format!("\n[중단] {block}"));
            return Ok(Exit::Rejected);
        }
        // domain 알림은 첫 부작용 앞에서 계산하고(D5), 계산 중 나는 안내 줄은 받아 두었다가 `[domain]` 단계에서 낸다(Python 판은 그
        // 단계에서야 계산한다. 그 단계에 닿지 못한 실행은 안내를 내지 않는다).
        let (affected, notices) = self.affected_domain(ticket)?;
        if let Some(exit) = self.stopped(ticket, false) {
            return Ok(exit);
        }

        out.line("\n[1/4] log/current.md 스켈레톤 append...");
        self.append_skeleton(ticket, dry_run)?;

        if let Some(exit) = self.stopped(ticket, !dry_run) {
            return Ok(exit);
        }
        out.line("\n[2/4] pm board complete...");
        let argv = format!("complete {ticket} --tests-pass --cluster-close {} --task {}", self.cluster, self.task);
        if dry_run {
            out.line(&format!("  [dry-run] pm board {argv}"));
        } else if let Some(exit) = self.board_complete(ticket)? {
            return Ok(exit);
        }

        out.line("\n[3/4] git stage (선언 경로 스코프)...");
        let plans = self.stage_plans(ticket)?;
        if let Some(exit) = self.stage(&plans, dry_run)? {
            return Ok(exit);
        }

        out.line("\n[4/4] PM 이 손으로 할 남은 일:");
        out.line("  log/current.md 서술 불릿 채우기 — <!-- PM: 무엇을·왜 서술 --> 를 실제 내용으로 교체");
        out.line("  status.md 모듈 행(상태 + 비고) — 변경된 모듈 행 판정을 architect/PM 이 직접 갱신 (테스트 수는 기록하지 않음)");
        out.line("  git commit — 종결 파이프라인이 실행한다(커밋·재배치·머지·board 기록까지 · 손 git 없음)");

        out.line("\n[domain] 영향받는 domain 페이지 (soft):");
        notices.replay(out);
        if affected.is_empty() {
            out.line("  (영향 domain 페이지 없음)");
        } else {
            let labels: Vec<String> =
                affected.iter().map(|(title, stale)| if *stale == Some(true) { format!("⚠ {title}") } else { title.clone() }).collect();
            out.line(&format!("  📝 이 ticket 이 건드린 영역 domain 페이지: [{}] — 갱신 확인(soft)", labels.join(", ")));
        }

        if dry_run {
            out.line("\n[dry-run] 완료 — 실제 편집·board·git 는 실행하지 않았다.");
        } else {
            let (staged_out, unstaged) = self.dirty_summary.get();
            let tail = if unstaged > 0 || staged_out > 0 {
                format!(" ⚠ 남은 미스테이지 변경 {unstaged}건 · 스코프 밖 staged {staged_out}건 — 위 [3/4] 목록 확인.")
            } else {
                String::new()
            };
            out.line(&format!("\n[완료] {ticket} 기록 완료.{tail}"));
        }
        Ok(Exit::Success)
    }

    /// 영향 domain 페이지를 받아 두는 출력으로 계산한다. 계산이 실패하면 받아 둔 안내를 낸 뒤 그 오류를 올린다.
    fn affected_domain(&self, ticket: &str) -> Result<(Vec<(String, Option<bool>)>, DomainNotices), FinishError> {
        let (stdout, stderr) = (Captured::default(), Captured::default());
        let captured = Out::new(stdout.sink(), stderr.sink());
        let inner = Ctx { home: self.ctx.home.clone(), cwd: self.ctx.cwd, env: self.ctx.env, git: self.ctx.git, out: &captured, clock: self.ctx.clock };
        let result = affected_domain_titles(&inner, ticket);
        captured.finish()?;
        let notices = DomainNotices { stdout: stdout.text(), stderr: stderr.text() };
        match result {
            Ok(affected) => Ok((affected, notices)),
            Err(error) => {
                notices.replay(self.ctx.out);
                Err(error.into())
            }
        }
    }

    /// `[1/4]` — 머리 기록 덧붙이기. 실제 실행은 머리 기록 유무 확인과 덧붙이기를 log 잠금 안에서 함께 한다. dry-run 은 잠그지 않고
    /// 읽기만 한다.
    fn append_skeleton(&self, ticket: &str, dry_run: bool) -> Result<(), FinishError> {
        let out = self.ctx.out;
        let board_before = count_board_done(&self.ctx.home)?;
        let title = match self.ticket_title(ticket)? {
            title if title.is_empty() => format!("<{ticket} 제목을 읽지 못했습니다>"),
            title => title,
        };
        let date = today_local(self.ctx.clock)?;
        let skeleton = build_log_skeleton(ticket, &title, board_before, board_before + 1, &date, Some(&self.task));
        if dry_run {
            if self.log_has_entry(ticket)? {
                out.line(&format!("  [dry-run] {ticket} 스켈레톤 이미 있음 — append 건너뜀"));
            } else {
                out.line("  [dry-run] log/current.md 에 append 할 스켈레톤:");
                out.line(&format!("  {}", skeleton.replace('\n', "\n  ")));
            }
            return Ok(());
        }
        let log_file = self.log_file.clone();
        let existed = log_write_lock(&log_file, || {
            if self.log_has_entry(ticket).map_err(finish_to_pm)? {
                return Ok(true);
            }
            append_log_locked(&log_file, &format!("\n{skeleton}")).map_err(|error| PmError::Engine(error.into()))?;
            Ok(false)
        })?;
        if existed {
            out.line(&format!("  {ticket} 스켈레톤 이미 있음 — append 건너뜀"));
        } else {
            out.line(&format!("  ✓ log/current.md 스켈레톤 append ({ticket})"));
        }
        Ok(())
    }

    /// `_log_has_entry` — log 에 그 티켓의 머리 기록이 있는가. 파일 없음은 없음이고, 그 밖의 읽기 실패와 UTF-8 이 아닌 log 는 엔진
    /// 오류다(빈 log 로 읽지 않는다).
    fn log_has_entry(&self, ticket: &str) -> Result<bool, FinishError> {
        match read_text(&self.log_file) {
            Ok(text) => Ok(log_text_has_entry(&text, ticket)),
            Err(FsError::Io { error, .. }) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// `[2/4]` — board 완료를 같은 프로세스에서 부르고 받아 둔 출력을 한 덩이로 낸다. 거절이면 중단 글과 Rejected, 엔진 오류는 받아
    /// 둔 출력을 낸 뒤 그대로 올린다(D3).
    fn board_complete(&self, ticket: &str) -> Result<Option<Exit>, FinishError> {
        let (stdout, stderr) = (Captured::default(), Captured::default());
        let captured = Out::new(stdout.sink(), stderr.sink());
        let inner = Ctx {
            home: self.ctx.home.clone(),
            cwd: &self.ctx.home.root,
            env: self.ctx.env,
            git: self.ctx.git,
            out: &captured,
            clock: self.ctx.clock,
        };
        let args = CompleteArgs {
            id: ticket.to_string(),
            tests_pass: true,
            allow_missing_log: false,
            allow_untested: false,
            cluster_close: Some(self.cluster.clone()),
            task: Some(self.task.clone()),
        };
        let result = cmd_complete(&inner, &args);
        captured.finish()?;
        let mut stderr_text = stderr.text();
        let code = match &result {
            Ok(exit) => exit.code(),
            Err(PmError::Reject(text)) => {
                stderr_text.push_str(&format!("{text}\n"));
                Exit::Rejected.code()
            }
            Err(PmError::Engine(_)) => 0,
        };
        self.ctx.out.line(&board_output_block(&stdout.text(), &stderr_text));
        if let Err(PmError::Engine(error)) = result {
            return Err(error.into());
        }
        if code != 0 {
            self.ctx.out.err_line(&format!("\n[중단] pm board complete 실패 (rc={code}). log/current.md 는 이미 편집됐다."));
            return Ok(Some(Exit::Rejected));
        }
        self.ctx.out.line(&format!("  ✓ board: {ticket} → done"));
        Ok(None)
    }

    /// `[3/4]` — 계획마다 작업 트리에 있는 선언 경로만 `git add -A --` 하고(선언 삭제는 커밋이 경로로 기록), 뒤 상태를 보고한다.
    fn stage(&self, plans: &[RepoStagePlan], dry_run: bool) -> Result<Option<Exit>, FinishError> {
        let out = self.ctx.out;
        let multi_repo = plans.len() > 1;
        for plan in plans {
            let label = if multi_repo { format!("[{}] ", plan.label) } else { String::new() };
            if multi_repo {
                out.line(&format!("  [{}] cwd={}", plan.label, display(&plan.cwd)));
            }
            if let Some(scope_error) = &plan.scope.error {
                out.err_line(&format!(
                    "\n  ⚠ {label}stage 스코프를 산출하지 못했다 — {scope_error}. 이번 repo에서는 아무것도 stage 하지 않는다. 아래 남은 변경 목록을 보고 PM 이 직접 `git add <경로>` 하라."
                ));
            }
            let mut additions: Vec<&String> = Vec::new();
            let mut deletions: Vec<&String> = Vec::new();
            for relative in &plan.scope.pathspec {
                if lexists(&plan.cwd.join(relative))? {
                    additions.push(relative);
                } else {
                    deletions.push(relative);
                }
            }
            if dry_run {
                if !additions.is_empty() || deletions.is_empty() {
                    let preview = if additions.is_empty() {
                        "(선언 경로 없음)".to_string()
                    } else {
                        additions.iter().map(|path| path.as_str()).collect::<Vec<_>>().join(" ")
                    };
                    let cwd = if multi_repo { format!("cwd={} ", display(&plan.cwd)) } else { String::new() };
                    out.line(&format!("  [dry-run] {cwd}git add -A -- {preview} (실제 실행 생략)"));
                }
            } else if !additions.is_empty() {
                let mut args = vec!["add", "-A", "--"];
                args.extend(additions.iter().map(|path| path.as_str()));
                let output = self.ctx.git.run(&plan.cwd, &args, &[], None)?;
                if output.code != 0 {
                    let text = format!("{}{}", output.stdout, output.stderr);
                    out.err_line(&format!("\n[중단] {label}git add 실패 (rc={}): {}", output.code, py_rstrip(&text)));
                    return Ok(Some(Exit::Rejected));
                }
                out.line(&format!("  ✓ {label}git add — 선언 경로 {}개만 stage (commit 은 아직 안 했다):", additions.len()));
                for path in &additions {
                    out.line(&format!("      {path}"));
                }
            } else if plan.scope.error.is_none() && deletions.is_empty() {
                out.line(&format!("  {label}stage 할 선언 경로 없음"));
            }
            if !deletions.is_empty() {
                out.line(&format!("  {label}선언 삭제 {}개 — stage 하지 않고 커밋이 경로로 기록한다:", deletions.len()));
                for path in &deletions {
                    out.line(&format!("      {path}"));
                }
            }
            if !dry_run {
                self.report_dirty_after_stage(&plan.scope.pathspec, &plan.cwd, if multi_repo { plan.label } else { "" })?;
            }
        }
        Ok(None)
    }

    /// `_report_dirty_after_stage` — stage 뒤 남은 변경을 두 방향(stage 안 된 변경, 스코프 밖 staged)으로 보고한다(막지 않는다).
    fn report_dirty_after_stage(&self, scope: &[String], cwd: &Path, label: &str) -> Result<(), FinishError> {
        let out = self.ctx.out;
        let (staged_out, unstaged) = split_dirty(&self.observed_status(cwd)?, scope)?;
        let (old_staged, old_unstaged) = self.dirty_summary.get();
        self.dirty_summary.set((old_staged + staged_out.len(), old_unstaged + unstaged.len()));
        let prefix = if label.is_empty() { String::new() } else { format!("[{label}] ") };
        if staged_out.is_empty() && unstaged.is_empty() {
            out.line(&format!("  ✓ {prefix}스코프 밖 남은 변경 없음 (staged·미스테이지 모두)"));
            return Ok(());
        }
        if !unstaged.is_empty() {
            self.print_dirty_block(
                &format!(
                    "\n  ⚠ {prefix}남은 미스테이지 변경 {}건 — **이 커밋에 안 실린다**. 내 작업 누락이면 ticket `touches` 를 보강해 다시 stage 하라(남의 WIP 면 그대로 둔다):",
                    unstaged.len()
                ),
                &unstaged,
            );
        }
        if !staged_out.is_empty() {
            self.print_dirty_block(
                &format!(
                    "\n  ⚠ {prefix}스코프 밖 staged {}건 — 내 변경이 아닌데 **PM 커밋에 실린다**. 빼려면 `git restore --staged <경로>`:",
                    staged_out.len()
                ),
                &staged_out,
            );
        }
        Ok(())
    }

    /// `_print_dirty_block` — 머리 줄과 최대 20줄, 넘으면 접기.
    fn print_dirty_block(&self, header: &str, lines: &[String]) {
        let out = self.ctx.out;
        out.line(header);
        for line in lines.iter().take(RESIDUAL_DIRTY_PREVIEW_LINES) {
            out.line(&format!("      {line}"));
        }
        let hidden = lines.len().saturating_sub(RESIDUAL_DIRTY_PREVIEW_LINES);
        if hidden > 0 {
            out.line(&format!("      … 외 {hidden}건"));
        }
    }
}

/// 잠금 몸통 안의 실패를 잠금 함수의 오류 꼴로.
fn finish_to_pm(error: FinishError) -> PmError {
    match error {
        FinishError::Pm(error) => error,
        FinishError::Observation(failure) => PmError::Engine(failure.into()),
    }
}

/// `os.path.lexists` — 링크 자신이라도 있으면 참. 없음·중간이 폴더 아님만 거짓이고 그 밖의 OS 오류는 엔진 오류다.
fn lexists(path: &Path) -> Result<bool, FinishError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(FsError::Io { error, path: Some(display(path)), path2: None }.into()),
    }
}

/// 상대 경로의 `/` 표기(Python `PurePath.as_posix()`, 빈 경로는 `.`).
fn posix(relative: &Path) -> String {
    let parts: Vec<String> = relative.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect();
    if parts.is_empty() { ".".to_string() } else { parts.join("/") }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── 머리 기록 (test_ticket_finish.py) ──

    #[test]
    fn log_skeleton_adds_task_tag_when_task_is_resolved() {
        let skeleton = build_log_skeleton("T-0002", "제목", 0, 1, "2026-12-10", Some("t1"));
        assert_eq!(
            skeleton,
            "## [2026-12-10] <!-- feat/fix/verify/… --> | [[T-0002]] — 제목 (task:t1)\n\n- <!-- PM: 무엇을·왜 서술 -->\n- board: done 0→1.\n"
        );
    }

    #[test]
    fn log_skeleton_without_task_uses_canonical_ticket_wikilink() {
        for task in [None, Some("")] {
            let skeleton = build_log_skeleton("T-0002", "제목", 4, 5, "2026-12-10", task);
            assert_eq!(skeleton.lines().next().unwrap(), "## [2026-12-10] <!-- feat/fix/verify/… --> | [[T-0002]] — 제목");
            assert!(skeleton.ends_with("- board: done 4→5.\n"), "{skeleton}");
        }
    }

    #[test]
    fn log_skeleton_has_no_test_line() {
        let skeleton = build_log_skeleton("T-0002", "제목", 0, 1, "2026-12-10", Some("t"));
        assert!(!skeleton.contains("test") && !skeleton.contains("테스트") && !skeleton.contains("회귀"), "{skeleton}");
        assert_eq!(skeleton.lines().count(), 4);
    }

    /// 지금 표기(`| [[T]] — `)와 손으로 먼저 쓴 옛 raw-ID 표기(`| T — `)를 헤딩 줄에서만 본다. 다른 티켓 ID 의 앞부분은 아니다.
    #[test]
    fn log_entry_detection_accepts_canonical_and_legacy_ticket_markers() {
        let canonical = "# log\n\n## [2026-12-10] fix | [[T-0002]] — 제목\n- x\n";
        let legacy = "# log\n\n## [2026-12-10] fix | T-0002 — 제목\n";
        assert!(log_text_has_entry(canonical, "T-0002") && log_text_has_entry(legacy, "T-0002"));
        assert!(!log_text_has_entry("- 본문 | [[T-0002]] — 제목\n", "T-0002"), "헤딩 아닌 줄의 언급");
        assert!(!log_text_has_entry("## [d] fix | [[T-00021]] — x\n", "T-0002"));
        assert!(!log_text_has_entry("## [d] fix | T-0002-001 — x\n", "T-0002"));
        assert!(log_text_has_entry("x\r\n## [d] fix | [[T-0002]] — y\r\n", "T-0002"));
    }

    // ── 남은 변경 글 ──

    fn lines(prefix: &str, count: usize) -> Vec<String> {
        (0..count).map(|n| format!("{prefix} f{n:02}.py")).collect()
    }

    /// 세 갈래 머리 줄 차례(미스테이지, 스코프 밖 staged, 커밋)와 건수 머리, 해결 방법 줄.
    #[test]
    fn residual_message_lists_three_directions_in_order() {
        let message = residual_block_message("T-0002", &["A  z.py".into()], &["?? y.py".into()], &["CM c.py".into()]);
        assert_eq!(
            message,
            "완료 기록 거부 — T-0002 코드 트리에 선언 스코프 밖 변경이 남아 있다 (미스테이지 1건 · 스코프 밖 staged 1건 · 통합 미반영 커밋 1건).\n  남은 미스테이지 변경 (이 커밋에 안 실린다):\n    ?? y.py\n  스코프 밖 staged (내 변경이 아닌데 커밋에 실린다):\n    A  z.py\n  통합 미반영 커밋 (커밋됐지만 어느 티켓도 선언하지 않았다):\n    CM c.py\n  해결 방법: (1) 내 작업 누락이면 ticket `touches` 를 보강해 재실행하고, (2) 남의 변경이면 그 변경을 소유한 티켓의 `touches` 에 선언하라 — 커밋은 회피 수단이 아니다(커밋된 변경도 같은 인구로 판정한다)."
        );
        let header = residual_block_message("T-0002", &[], &["?? y.py".into()], &[]);
        assert!(header.starts_with("완료 기록 거부 — T-0002 코드 트리에 선언 스코프 밖 변경이 남아 있다 (미스테이지 1건 · 스코프 밖 staged 0건).\n"), "{header}");
    }

    /// 20줄은 접지 않고 21줄부터 `… 외 N건`.
    #[test]
    fn residual_lines_fold_after_twenty() {
        let twenty = residual_lines(&[], &lines("??", 20), &[]);
        assert!(!twenty.contains("… 외"), "{twenty}");
        assert_eq!(twenty.lines().filter(|line| line.starts_with("    ?? ")).count(), 20);
        let many = residual_lines(&[], &lines("??", 23), &[]);
        assert_eq!(many.lines().filter(|line| line.starts_with("    ?? ")).count(), 20);
        assert!(many.contains("\n    … 외 3건\n"), "{many}");
    }

    // ── board 완료 출력 잇기 ──

    /// 표준 출력 다음 표준 오류, 끝 공백 떼기, 첫 줄만 두 칸, 빈 출력은 `  `.
    #[test]
    fn board_output_joins_stdout_then_stderr() {
        assert_eq!(board_output_block("completed T-0002\n", ""), "  completed T-0002");
        assert_eq!(
            board_output_block("", "cannot complete T-0004: sync check failed —\n  ✗ no log\n"),
            "  cannot complete T-0004: sync check failed —\n  ✗ no log"
        );
        assert_eq!(board_output_block("a\n", "b\n \n"), "  a\nb");
        assert_eq!(board_output_block("", ""), "  ");
    }

    /// R5-02 로 넘긴 왕복 시험 가운데 완료 기록 생산자 몫: 이 머리 기록 헤딩은 핸드오프의 세션 항목 수집이 그대로 받는다.
    #[test]
    fn log_skeleton_heading_round_trips_session_collection() {
        let task = "orch-dev-T0549-r3";
        let finish = build_log_skeleton("T-service-a-001", "수집기 실 round-trip", 1, 2, "2026-08-06", Some(task));
        let log_text = format!("## [2026-08-05] handoff | PM 2차 (task:{task}) → 다음 PM 세션\n\n{finish}");
        let (entries, _) = pm_core::handoff_text::collect_session_entries(&log_text, task);
        assert_eq!(entries, [finish.lines().next().unwrap()]);
    }
}
