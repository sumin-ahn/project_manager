//! 묶음 종결. `pm finish` 가 부른다 (ADR-0117).
//!
//! 차례: 선검사 → 리뷰 지적의 처분 → [통합 브랜치 받기 → 재배치 → 전체 시험 → 합친 커밋 올리기] → 이 PC 맞추기 → 티켓, 묶음, log 를 함께 기록. 가운데는
//! 원격이 앞서 거절되면 되풀이한다. 살아 있는 멤버가 없으면 기록뿐이다. 처음부터 끝까지 묶음 슬롯의 잠금을 쥔다.
//!
//! 첫 부작용 앞에서 막는 조건을 모두 모아 한 번에 낸다. 진행은 적지 않는다. 단계마다 자기 부작용이 이미 있는지 git 과 board 에서 보므로 다시 부르면 멈춘
//! 데서 이어진다. 원격이 받아들이기 전에는 이 PC 의 통합 브랜치를 바꾸지 않는다(보호 브랜치라 사용자의 확인을 기다릴 때만 예외다). 슬롯의 변경은
//! 커밋하지 않고, 재배치 충돌은 그대로 두어 맡은 세션이 `pm session submit` 으로 잇는다.

use crate::assign_plan::slot_error;
use crate::board_regression::{changed_text, retry_commands};
use crate::board_ticket::{complete_edit, complete_problems, review_completion_of, review_resolution_input, round_completion_problems};
use crate::delegate_review::rounds_resolve;
use crate::log::body_problem;
use crate::session_assign::assign_lessons;
use crate::session_cmd::{confirmed, end_forks, problem_text, stop, watch_ci_of};
use pm_core::cluster_rules::cluster_name_of;
use pm_core::completion_rules::{dod_open_items, dropped_items, DOD_VALUE_FORMS};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::identity_args::{Identity, IdentityKind};
use pm_core::log_entries::build_log_entry;
use pm_core::regression_rules::{short, Verdict};
use pm_core::review_state::{implementation_review, PM_DIRECT_TIER};
use pm_core::session_rules::{submit_records, ReviewStage, SessionRole, REBASED_KEY};
use pm_core::shell_render::shlex_quote;
use pm_core::ticket_rules::ownership_rejection;
use pm_core::wiki_lint::status_rows_for;
use pm_infra::branch_checkout::after_rebase;
use pm_infra::clock::today_local;
use pm_infra::cluster_binding::cluster_complete_binding_problem;
use pm_infra::cluster_store::{cluster_field, cluster_members, find_code_tree, BRANCH_KEY};
use pm_infra::ctx::Ctx;
use pm_infra::finish_git::{current_branch, git_in_progress, FinishGitError};
use pm_infra::finish_store::{ticket_snapshot, ticket_title};
use pm_infra::fs::{exists, force_rmtree, read_text, read_text_keep_newlines};
use pm_infra::halted::{halted, halted_text, must_merge, rebase_onto, Rebased};
use pm_infra::integration::{Integration, Received};
use pm_infra::log_store::append_entry;
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::{display, log_file, slot_path, status_file, ticket_tmp_dir};
use pm_infra::pool_store::read_records;
use pm_infra::record_push::{push_board_and_home, receive, require_shared_ticket, Place, Planned, Pushed};
use pm_infra::rename::{share_names, Slots};
use pm_infra::regression::{full_tests, judged, subject, NoSubject, Ran, Shown, Subject};
use pm_infra::session_board::{committed_review_stage, records_of, TicketFacts};
use pm_infra::session_commit::{slot_changes, with_slot_lock};
use pm_infra::submitted_commits::{cluster_submitted, loose_commits, LooseCommit};
use pm_infra::submodule_git::push_inner_commits;
use pm_infra::test_copy;
use pm_infra::ticket_access::ticket_ownership;
use pm_infra::ticket_store::{cluster_record_path, find_ticket_exact, load_cluster, load_ticket_mapping, read_ticket, write_ticket};
use pm_infra::worktree_git::SlotGit;
use pm_infra::worktree_pool::slot_worktree_at;
use pm_pycompat::pyfmt::{py_rstrip, py_splitlines};
use pm_pycompat::pyyaml::Value;
use std::cell::RefCell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// 종결의 끝에 이름을 보이는 상태표 줄의 수.
const STATUS_ROWS_SHOWN: usize = 3;
const STATUS_KEY: &str = "status";
const CLUSTER_STATUS_CLOSED: &str = "closed";
const TICKET_STATUS_DONE: &str = "done";
const TICKET_STATUS_CLAIMED: &str = "claimed";
const TICKET_STATUS_DISCARDED: &str = "discarded";
/// 묶음 기록의 통합 브랜치 칸.
const BASE_BRANCH_KEY: &str = "base_branch";
/// 원격이 앞서 다시 받고 재배치하고 시험하는 수.
pub(crate) const PUBLISH_TRIES: usize = 5;
/// log 항목의 종류.
const LOG_KIND: &str = "finish";
/// 리뷰 없이 끝낸 티켓의 기록.
pub(crate) const NO_REVIEW: &str = "리뷰 없음(PM 이 직접 했다)";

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

/// git 관측의 실패. 글로 멈출 것과 엔진 오류를 가른다.
fn observed<T>(result: Result<T, FinishGitError>) -> Result<T, PmError> {
    result.map_err(|error| match error {
        FinishGitError::Close(failure) => stop(failure),
        FinishGitError::Engine(error) => error.into(),
    })
}

/// 커밋마다 한 줄.
pub(crate) fn commit_lines(commits: &[LooseCommit]) -> String {
    commits.iter().map(|commit| format!("\n  {}", commit.shown())).collect()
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
    /// 무엇을 왜 바꿨는지. log 항목의 본문이다.
    pub why: Option<&'a str>,
    /// 사용자가 확인한 묶음의 이름.
    pub user_ack: Option<&'a str>,
}

/// 종결 본체. `interrupted` 는 Ctrl+C 깃발 읽기(진입은 `InterruptGuard::interrupted`, 시험은 closure). Success(0), Rejected(1), Interrupted(130). 깃발이
/// 선 뒤에는 어느 갈래로 끝나든 130 이다(끝까지 간 성공은 0).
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
    let mut _names = None;
    if !request.dry_run {
        let Some(held) = share_names(ctx, &names_of(ctx, request.cluster)?, interrupted)? else { return Ok(Exit::Interrupted) };
        _names = Some(held);
        // 다른 PC 가 적은 라운드와 시험의 실패를 받고 판정한다.
        receive(ctx, Place::Board)?;
    }
    let declared = cluster_members(&ctx.home, request.cluster, ctx.out)?;
    if declared.is_empty() {
        return Err(stop(format!("묶음을 찾지 못했다: {}. 멤버는 `pm board cluster show {}` 로 본다", request.cluster, request.cluster)));
    }
    let mut live = Vec::new();
    for ticket in &declared {
        if ticket_status(ctx, ticket)?.as_deref() != Some(TICKET_STATUS_DISCARDED) {
            live.push(ticket.clone());
        }
    }
    let closed = cluster_field(&ctx.home, request.cluster, STATUS_KEY, ctx.out)?.as_deref() == Some(CLUSTER_STATUS_CLOSED);
    // 작업 트리는 실행마다 git 에서 다시 찾는다. 살아 있는 멤버가 없으면 코드 단계가 없어 찾지 않는다.
    let code = if live.is_empty() { None } else { Some(find_code(ctx, request)) };
    if closed {
        ctx.out.line(&format!("이미 닫힌 묶음이다: {}", request.cluster));
        if !request.dry_run {
            // board 만 올라가고 끊겼으면 PM 홈의 log 가 이 PC 에서 기다린다.
            receive(ctx, Place::Home)?;
            // 닫은 바로 뒤에 끊겼으면 배운 점과 치우기가 남아 있다. 슬롯이 다른 일로 넘어갔으면 할 것이 없다.
            let code = code.and_then(Result::ok);
            Closer { ctx, request, interrupted, declared, live, code }.after_close();
        }
        return Ok(Exit::Success);
    }
    let code = code.transpose()?;
    Closer { ctx, request, interrupted, declared, live, code }.run()
}

/// 이름 잠금을 쥘 슬롯. 작업 트리를 찾지 못하는 까닭은 종결이 멤버를 읽은 뒤 스스로 말한다.
fn names_of(ctx: &Ctx, cluster: &str) -> Result<Slots, PmError> {
    let (quiet, _) = Out::capture();
    let slot = match find_code_tree(&ctx.home, ctx.git, cluster, &quiet) {
        Ok(Ok((tree, _))) => read_records(&ctx.home).map_err(EngineError::from)?.lease_at(&ctx.home, &tree)?.map(|lease| lease.slot.clone()),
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
    tree: PathBuf,
    /// 묶음 브랜치.
    branch: String,
    /// 작업 트리를 대여한 슬롯과 그 저장소.
    slot: String,
    repo: String,
    integration: Integration<'a>,
}

/// 묶음 브랜치를 든 대여 슬롯.
fn find_code<'a>(ctx: &'a Ctx<'a>, request: &CloseRequest) -> Result<Code<'a>, PmError> {
    let cluster = request.cluster;
    let (tree, branch) = observed(find_code_tree(&ctx.home, ctx.git, cluster, ctx.out))?.map_err(|problem| stop(format!("{problem}{}", held_elsewhere(ctx, request).unwrap_or_default())))?;
    // 고른 트리가 대여 슬롯인데 `.git` 이 없으면 그 폴더에서 git 을 부르지 않고 엔진 오류다.
    slot_worktree_at(&tree).map_err(slot_error)?;
    let records = read_records(&ctx.home).map_err(EngineError::from)?;
    let Some((slot, repo)) = records.lease_at(&ctx.home, &tree)?.map(|lease| (lease.slot.clone(), lease.repo.clone())) else {
        return Err(stop(format!("묶음 브랜치를 든 {} 는 대여한 슬롯이 아니다. 종결은 묶음 브랜치를 대여한 슬롯에서만 한다", display(&tree))));
    };
    let Some(base) = cluster_field(&ctx.home, cluster, BASE_BRANCH_KEY, ctx.out)? else {
        return Err(stop(format!("{cluster} 묶음 기록이 통합 브랜치(base_branch)를 선언하지 않았다. `pm board cluster show {cluster}` 로 묶음 기록을 확인하고 `base_branch` 를 채운 뒤 다시 부른다")));
    };
    let integration = Integration::open(ctx, &tree, &repo, &base)?;
    Ok(Code { tree, branch, slot, repo, integration })
}

/// 묶음 브랜치를 든 폴더가 없을 때, 이 task 의 슬롯마다 지금 든 브랜치와 바꾸는 명령.
fn held_elsewhere(ctx: &Ctx, request: &CloseRequest) -> Result<String, PmError> {
    let field = |key: &str| cluster_field(&ctx.home, request.cluster, key, ctx.out);
    let (wanted, base) = (field(BRANCH_KEY)?.unwrap_or_else(|| "<브랜치>".into()), field(BASE_BRANCH_KEY)?);
    let mut lines = String::new();
    for lease in records_of(ctx)?.leases.iter().filter(|lease| lease.session == request.task) {
        let tree = slot_path(&ctx.home, &lease.slot);
        if tree.is_dir() {
            let branch = observed(current_branch(ctx.git, &tree))?.unwrap_or_else(|| "브랜치 없음".into());
            let back = if base.as_ref() == Some(&branch) { String::new() } else { format!(": `pm worktree switch {} {wanted}`", lease.slot) };
            lines.push_str(&format!("\n  {} 는 {branch} 를 들고 있다{back}", lease.slot));
        }
    }
    Ok(lines)
}

// ── 본체 ───────────────────────────────────────────────────────────────

struct Closer<'a> {
    ctx: &'a Ctx<'a>,
    request: &'a CloseRequest<'a>,
    interrupted: &'a dyn Fn() -> bool,
    /// 묶음 기록이 선언한 멤버(기록·커밋 문안의 기준).
    declared: Vec<String>,
    /// 처분되지 않은 멤버(코드 단계의 대상).
    live: Vec<String>,
    /// 살아 있는 멤버가 있을 때만.
    code: Option<Code<'a>>,
}

impl<'a> Closer<'a> {
    fn out(&self) -> &Out {
        self.ctx.out
    }

    fn line(&self, text: impl AsRef<str>) {
        self.out().line(text.as_ref());
        self.out().flush();
    }

    fn run(&self) -> Result<Exit, PmError> {
        let Some(code) = &self.code else {
            self.preflight()?;
            if !self.request.dry_run {
                self.step_record(None)?;
                self.after_close();
            }
            return Ok(Exit::Success);
        };
        if self.request.dry_run {
            // 끝까지 읽기만 하므로 잠그지 않는다.
            self.preflight()?;
            return self.show_plan(code).map(|()| Exit::Success);
        }
        let doing = format!("{} 의 종결", self.request.cluster);
        let done = with_slot_lock(self.ctx, &code.slot, &doing, self.interrupted, || {
            self.preflight()?;
            if (self.interrupted)() || !self.step_resolve()? {
                return Ok(false);
            }
            let Some(merged) = self.step_publish(code)? else { return Ok(false) };
            self.step_record(Some(&merged))?;
            self.tell_status_rows(code, &merged);
            Ok(true)
        })?;
        if done != Some(true) {
            self.out().err_line("멈춤: Ctrl+C 로 멈췄다. 같은 명령을 다시 부르면 멈춘 데서 이어 간다");
            return Ok(Exit::Interrupted);
        }
        self.after_close();
        Ok(Exit::Success)
    }

    /// 이번에 고친 파일을 적은 상태표의 줄을 알린다. 종결은 끝났으므로 실패는 까닭 한 줄이다.
    fn tell_status_rows(&self, code: &Code, merged: &str) {
        let path = status_file(&self.ctx.home);
        let rows = || -> Result<Vec<String>, PmError> {
            if !exists(&path).map_err(EngineError::from)? {
                return Ok(Vec::new());
            }
            let Some(files) = code.integration.merged_files(merged, &self.tip(code)?)? else { return Ok(Vec::new()) };
            Ok(status_rows_for(&read_text(&path).map_err(EngineError::from)?, &files))
        };
        match rows() {
            Ok(rows) if rows.is_empty() => {}
            Ok(rows) => {
                let more = rows.len().saturating_sub(STATUS_ROWS_SHOWN);
                let mut names = rows[..rows.len() - more].join(", ");
                if more > 0 {
                    names.push_str(&format!(" 외 {more}"));
                }
                self.line(format!("상태표: {names} 줄이 이번에 고친 파일을 적고 있다. 판정이 달라졌으면 고쳐 `pm session submit '<제목>'` 으로 올린다 (.project_manager/wiki/status.md)"));
            }
            Err(error) => self.out().err_line(&format!("상태표를 견주지 못함 ({}). 종결은 끝났다", problem_text(&error))),
        }
    }

    /// 종결이 끝난 뒤의 일 — 배운 점 맡기기, 나눈 세션 끝내기, 시험 사본과 임시 폴더 지우기. 종결은 이미 끝났으므로 실패는 까닭과 남은 자리의 줄이다.
    fn after_close(&self) {
        let (ctx, out) = (self.ctx, self.out());
        end_forks(ctx, &self.declared);
        for ticket in &self.declared {
            let folder = ticket_tmp_dir(&ctx.home, ticket);
            if let Err(error) = force_rmtree(&folder) {
                out.err_line(&format!("임시 폴더를 지우지 못함: {} ({error})", display(&folder)));
            }
        }
        let Some(code) = &self.code else { return };
        match assign_lessons(ctx, self.request.task, &self.live, &code.repo, &code.tree, self.interrupted) {
            Ok(lines) => lines.iter().for_each(|line| out.line(line)),
            Err(error) => out.err_line(&format!("배운 점을 맡기지 못함 ({}). 구현 라운드의 `## 배운 점` 에 남아 있다: {}", problem_text(&error), self.live.join(", "))),
        }
        if let Err(error) = test_copy::remove(&ctx.home, &code.slot) {
            out.err_line(&format!("시험 사본을 지우지 못함: {} ({})", display(&test_copy::copy_path(&ctx.home, &code.slot)), problem_text(&error)));
        }
    }

    // ── 선검사 ──────────────────────────────────────────────────────

    /// 막는 조건을 모두 모아 한 번에 낸다. 쓰는 함수는 부르지 않는다. 하다 만 재배치가 있으면 다른 까닭 없이 그 글만 낸다.
    fn preflight(&self) -> Result<(), PmError> {
        let mut reasons = Vec::new();
        for ticket in &self.declared {
            self.spec_path(ticket)?;
        }
        if let Some(code) = &self.code {
            let git = SlotGit::new(self.ctx.git, self.ctx.env, &code.tree)?;
            if let Some(found) = halted(&git)? {
                return Err(stop(halted_text(self.ctx, &git, &code.slot, &found)?));
            }
            reasons.extend(self.why_reason());
            reasons.extend(self.dropped_reason()?);
            reasons.extend(self.open_work()?);
            reasons.extend(self.review_reasons()?);
            reasons.extend(self.completion_reasons()?);
            reasons.extend(self.code_reasons(code)?);
        }
        if reasons.is_empty() {
            return Ok(());
        }
        Err(stop(format!("종결할 수 없다. 아직 아무것도 바꾸지 않았다.\n- {}", reasons.join("\n- "))))
    }

    /// 다시 부를 명령.
    fn command(&self, more: &str) -> String {
        let CloseRequest { cluster, task, why, .. } = self.request;
        let why = why.map_or("'<까닭>'".to_string(), shlex_quote);
        format!("pm finish --cluster {cluster} --task {task} --why {why}{more}")
    }

    fn why_reason(&self) -> Option<String> {
        let ask = |reason: &str| format!("{reason}. 무엇을 왜 바꿨는지 적는다: `pm finish --cluster {} --task {} --why '<까닭>'`", self.request.cluster, self.request.task);
        match self.request.why {
            None => Some(ask("까닭이 없다")),
            Some(why) => body_problem(why).map(|problem| ask(&problem)),
        }
    }

    /// 까닭을 적고 뺀 완료 조건이 있으면 사용자가 확인해야 한다.
    fn dropped_reason(&self) -> Result<Option<String>, PmError> {
        let mut dropped = Vec::new();
        for ticket in &self.live {
            dropped.extend(dropped_items(&ticket_snapshot(&self.ctx.home, ticket)?.body).into_iter().map(|item| format!("\n    {ticket}: {item}")));
        }
        let cluster = self.request.cluster;
        if dropped.is_empty() || confirmed(self.ctx, self.request.user_ack, cluster)? {
            return Ok(None);
        }
        Ok(Some(format!(
            "뺀 완료 조건이 있다. 사용자에게 물을 것: \"아래 조건을 빼고 {cluster} 을 닫을까?\" 그러라고 하면 `{}` 로 부른다.{}",
            self.command(&format!(" --user-ack {cluster}")),
            dropped.concat()
        )))
    }

    /// 이 묶음의 열린 일과 기다리는 리뷰.
    fn open_work(&self) -> Result<Vec<String>, PmError> {
        let records = read_records(&self.ctx.home).map_err(EngineError::from)?;
        let mut reasons = Vec::new();
        for row in &records.sessions {
            let mine = |ticket: &str| self.declared.iter().any(|declared| declared == ticket);
            let open: Vec<&str> = row.work.iter().filter(|work| work.doc.is_none()).filter(|work| work.cluster.as_deref() == Some(self.request.cluster) || work.ticket.as_deref().is_some_and(mine)).map(|work| work.target()).collect();
            if !open.is_empty() {
                reasons.push(format!("{} 의 일이 끝나지 않았다: {}. 제출을 기다리거나 `pm session end {} --force` 로 거둔다", row.name, open.join(", "), row.name));
            }
        }
        for waiting in records.leases.iter().filter_map(|lease| lease.waiting.as_ref()).filter(|waiting| waiting.cluster == self.request.cluster) {
            reasons.push(format!("리뷰를 맡겨 전체 시험이 도는 중이다. 거두려면 `pm session end {} --force`", waiting.name));
        }
        Ok(reasons)
    }

    /// 멤버마다 리뷰 지적의 처분, 구현을 본 리뷰, 배운 점의 대조. PM 이 직접 한 티켓은 리뷰가 없어도 된다.
    fn review_reasons(&self) -> Result<Vec<String>, PmError> {
        let cluster = self.request.cluster;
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
            } else if !is_direct(&ticket) && implementation_review(&ticket.rounds).is_none() {
                reasons.push(format!("{id}: 구현을 본 리뷰가 없다. 마지막 설계 뒤의 구현을 리뷰해야 종결한다: `pm session assign code-reviewer {cluster} '<글>'`"));
            }
            let Some(review) = ticket.last_round(SessionRole::CodeReviewer.as_str()) else { continue };
            if committed_review_stage(self.ctx, &format!("{id}/{}", review.file_name))? == ReviewStage::Verdict {
                reasons.push(format!(
                    "{id}: 리뷰 라운드 {} 이 판정만 내고 배운 점의 대조를 내지 않았다. 리뷰한 세션이 `pm session submit {cluster}` 로 낸다. 그 세션이 없으면 `pm session assign code-reviewer {cluster} '<글>'` 로 잇는다",
                    review.file_name
                ));
            }
        }
        Ok(reasons)
    }

    /// 완료 기록의 읽기 전용 막는 사유. 이미 done 인 멤버는 보지 않는다.
    fn completion_reasons(&self) -> Result<Vec<String>, PmError> {
        let mut reasons = Vec::new();
        for ticket in &self.live {
            let status = ticket_status(self.ctx, ticket)?;
            if status.as_deref() == Some(TICKET_STATUS_DONE) {
                continue;
            }
            if status.as_deref() != Some(TICKET_STATUS_CLAIMED) {
                reasons.push(format!("{ticket} 가 claimed 가 아니다({}) — 완료 기록은 claimed 티켓만 done 으로 옮긴다.", status.as_deref().unwrap_or("board 에 없음")));
            }
            let open = dod_open_items(&ticket_snapshot(&self.ctx.home, ticket)?.body);
            if !open.is_empty() {
                let shown: String = open.iter().map(|problem| format!("\n    {problem}")).collect();
                reasons.push(format!("완료 조건(DoD) 미마감 — {ticket} ({}건). 티켓 파일의 각 항목을 {DOD_VALUE_FORMS} 로 마감한다.{shown}", open.len()));
            }
            reasons.extend(self.ownership_reasons(ticket)?);
            reasons.extend(round_completion_problems(self.ctx, ticket)?.into_iter().map(|problem| format!("{ticket}: {problem}")));
            reasons.extend(require_shared_ticket(self.ctx, ticket)?.err());
        }
        Ok(reasons)
    }

    /// 묶음 연결과 소유.
    fn ownership_reasons(&self, ticket: &str) -> Result<Vec<String>, PmError> {
        let ctx = self.ctx;
        let (frontmatter, _body) = load_ticket_mapping(&ctx.home, &self.spec_path(ticket)?.1)?;
        let mut problems = Vec::new();
        if let Some(binding) = cluster_complete_binding_problem(&ctx.home, self.out(), ticket, &frontmatter, Some(self.request.cluster))? {
            problems.push(format!("{ticket}: {binding}"));
        }
        let verdict = ticket_ownership(&ctx.home, ctx.env, ctx.git, ctx.out, &frontmatter, Some(self.request.task), None)?;
        if !verdict.ok {
            problems.push(ownership_rejection("complete", ticket, &verdict));
        }
        Ok(problems)
    }

    /// 묶음 슬롯과 통합 폴더의 막는 사유.
    fn code_reasons(&self, code: &Code) -> Result<Vec<String>, PmError> {
        let mut reasons = Vec::new();
        let dirty = self.dirty_paths(&code.tree)?;
        if !dirty.is_empty() {
            reasons.push(format!("{} 에 커밋하지 않은 변경이 있다: {}. 맡은 세션이 `pm session submit` 으로 제출하거나 되돌린다", code.slot, dirty.join(", ")));
        }
        reasons.extend(self.in_progress_reason(&code.slot, &code.tree)?);
        let open = &code.integration;
        let Some(base) = open.base()? else {
            // 원격에도 이 PC 에도 없으면 새 저장소다. 원격을 받은 뒤에 가린다.
            return Ok(reasons);
        };
        let holder = open.holder()?;
        if open.contains(&base, &self.tip(code)?)? {
            return Ok(reasons);
        }
        if let Some((folder, slot)) = holder.filter(|(folder, _)| *folder != code.tree) {
            let name = slot.unwrap_or_else(|| display(&folder));
            let dirty = self.dirty_paths(&folder)?;
            if !dirty.is_empty() {
                reasons.push(format!("통합 브랜치 {} 를 든 {name} 에 남은 변경이 있다: {}. 고친 세션이 `pm session submit` 으로 내거나 되돌린다. 사용자의 것이면 사용자가 정한다", open.branch, dirty.join(", ")));
            }
            reasons.extend(self.in_progress_reason(&name, &folder)?);
        }
        reasons.extend(self.unreviewed_commits(code, &base)?);
        reasons.extend(self.test_subject(code)?.err());
        Ok(reasons)
    }

    /// 제출도 마지막 구현 리뷰도 거치지 않은 커밋. 리뷰 뒤에 생겨 아무도 보지 않은 코드다. 모두 PM 이 직접 한 티켓이면 리뷰가 없으므로 보지 않는다.
    fn unreviewed_commits(&self, code: &Code, base: &str) -> Result<Option<String>, PmError> {
        let mut submitted = match cluster_submitted(self.ctx, self.request.cluster)? {
            Ok(submitted) => submitted,
            Err(problem) => return Ok(Some(problem)),
        };
        let mut all_direct = true;
        for id in &self.live {
            // 읽지 못하는 티켓은 바로 위에서 까닭이 났다.
            let Ok(ticket) = TicketFacts::load(self.ctx, id)? else { continue };
            all_direct &= is_direct(&ticket);
            let seen = implementation_review(&ticket.rounds).map(|review| submit_records(&review.text)).unwrap_or_default();
            submitted.extend(seen.iter().flat_map(|record| record.unsubmitted()));
        }
        if all_direct {
            return Ok(None);
        }
        let loose = loose_commits(self.ctx, &code.tree, base, &code.branch, &submitted)?;
        if loose.is_empty() {
            return Ok(None);
        }
        let names: Vec<String> = loose.iter().map(|commit| short(&commit.sha)).collect();
        Ok(Some(format!(
            "리뷰 뒤에 제출을 거치지 않은 커밋이 있다.{}\n리뷰를 다시 맡긴다: `pm session assign code-reviewer {} '추가된 커밋 {} 을 본다.'`",
            commit_lines(&loose),
            self.request.cluster,
            names.join(", ")
        )))
    }

    /// 지금의 묶음 브랜치를 시험하는 것. 안쪽 Err 는 시험할 수 없는 까닭이다.
    fn test_subject(&self, code: &Code) -> Result<Result<Subject, String>, PmError> {
        Ok(match subject(self.ctx, &code.tree, "HEAD")? {
            Ok(subject) => Ok(subject),
            Err(NoSubject::NotATarget) => Err(format!("{} 의 검증 저장소를 정하지 못했다. PM 홈이 담은 등록 저장소가 없다(areas.md 의 git 칸)", display(&code.tree))),
            Err(NoSubject::Refused(reason)) => Err(reason),
        })
    }

    /// 그 폴더에 git 이 도중에 멈춘 작업이 있는가. 되돌리지 않는다(시작한 쪽이 마친다).
    fn in_progress_reason(&self, name: &str, tree: &Path) -> Result<Option<String>, PmError> {
        let found = observed(git_in_progress(self.ctx.git, tree))?;
        Ok((!found.is_empty()).then(|| format!("{name} 에 git 이 도중에 멈춘 작업이 있다({}). 시작한 쪽이 마치거나 되돌린 뒤 다시 부른다", found.join(", "))))
    }

    /// 그 트리에 남은 변경 전체.
    fn dirty_paths(&self, tree: &Path) -> Result<Vec<String>, PmError> {
        Ok(slot_changes(self.ctx.git, tree)?.into_iter().map(|change| change.path).collect())
    }

    /// 묶음 브랜치의 끝.
    fn tip(&self, code: &Code) -> Result<String, PmError> {
        let reference = format!("refs/heads/{}", code.branch);
        let args = ["rev-parse", "--verify", "-q", &reference];
        let output = self.ctx.git.run_fresh(&code.tree, &args, &[], None).map_err(EngineError::from)?;
        if output.code != 0 {
            return Err(stop(format!("묶음 브랜치 {} 의 끝을 읽지 못했다 ({})", code.branch, display(&code.tree))));
        }
        Ok(output.stdout.trim().to_string())
    }

    /// 커밋 문안 `<단위> board — <제목>` 의 단위와 제목.
    fn unit(&self) -> Result<(String, String), PmError> {
        let title = match self.declared.as_slice() {
            [ticket] => Some(ticket_title(&ticket_snapshot(&self.ctx.home, ticket)?)),
            _ => None,
        };
        Ok(commit_unit(self.request.cluster, &self.declared, title.as_deref()))
    }

    /// 선언 멤버의 명세(상태, 경로). 못 찾으면 멈춘다.
    fn spec_path(&self, ticket: &str) -> Result<(String, PathBuf), PmError> {
        find_ticket_exact(&self.ctx.home, ticket)?.ok_or_else(|| stop(format!("{ticket} 명세 파일을 board 에서 찾지 못했다. 기록할 것이 정해지지 않는다")))
    }

    // ── 단계 ────────────────────────────────────────────────────────

    /// 남은 리뷰 지적이 있는 멤버가 있으면 `rounds resolve` 를 한 번 부른다. 끊기면 거짓이다.
    fn step_resolve(&self) -> Result<bool, PmError> {
        let mut pending = false;
        for ticket in &self.live {
            if review_completion_of(self.ctx, ticket)?.is_some() {
                pending = true;
                break;
            }
        }
        if !pending {
            return Ok(true);
        }
        let CloseRequest { cluster, task, .. } = self.request;
        let argv = format!("rounds resolve --cluster {cluster} --pm-verified --task {task}");
        self.line("처분: 남은 리뷰 지적의 확인을 적는다");
        let (stdout, stderr) = (Captured::default(), Captured::default());
        let captured = Out::new(stdout.sink(), stderr.sink());
        let inner = Ctx { home: self.ctx.home.clone(), cwd: &self.ctx.home.root, env: self.ctx.env, git: self.ctx.git, out: &captured, clock: self.ctx.clock };
        let identity = Identity { kind: IdentityKind::None, repo: None, slot: None, task: Some(task.to_string()) };
        let result = rounds_resolve(&inner, cluster, Some(&identity), self.interrupted);
        captured.finish()?;
        self.ctx.git.forget_remembered();
        let mut stderr_text = stderr.text();
        if let Err(PmError::Reject(text)) = &result {
            stderr_text.push_str(&format!("{text}\n"));
        }
        for line in indented_lines(&format!("{}{stderr_text}", stdout.text())) {
            self.line(line);
        }
        let code = match result {
            Ok(Exit::Success) => return Ok(true),
            Ok(Exit::Interrupted) => return Ok(false),
            Ok(exit) => exit.code(),
            Err(PmError::Reject(_)) => Exit::Rejected.code(),
            Err(error @ PmError::Engine(_)) => return Err(error),
        };
        Err(stop(format!("리뷰 지적의 처분이 실패했다 (rc={code}, `pm delegate {argv}`). 위의 까닭을 푼 뒤 같은 명령을 다시 부른다")))
    }

    /// 받기, 재배치, 시험, 올리기를 원격이 받아들일 때까지. 통합 브랜치에 든 커밋을 돌려준다. 끊기면 None 이다.
    fn step_publish(&self, code: &Code) -> Result<Option<String>, PmError> {
        let open = &code.integration;
        for _ in 0..PUBLISH_TRIES {
            if (self.interrupted)() {
                return Ok(None);
            }
            let tip = self.step_receive(code)?;
            let local = open.local()?;
            if let Some(merged) = open.merged(&self.tip(code)?)? {
                self.line(format!("올리기: {} 는 이미 {} 에 있다 ({})", code.branch, open.shown(), short(&merged)));
                watch_ci_of(self.ctx, self.request.task, &code.repo, &merged, &open.branch)?;
                return Ok(Some(merged));
            }
            // 앞 종결이 이 PC 에만 합쳐 두었다(보호 브랜치의 확인을 기다린다).
            let waiting = match &tip {
                Some(tip) => open.contains(tip, &self.tip(code)?)? && open.same_tree(tip, &self.tip(code)?)?,
                None => false,
            };
            if let Some(tip) = tip.as_deref().filter(|_| !waiting) {
                if !self.step_rebase(code, tip)? {
                    return Ok(None);
                }
            }
            if (self.interrupted)() {
                return Ok(None);
            }
            let Some(tested) = self.step_test(code)? else { return Ok(None) };
            if (self.interrupted)() {
                return Ok(None);
            }
            let mine = self.tip(code)?;
            if mine != tested {
                return Err(stop(format!("전체 시험을 마친 뒤 {} 에 커밋이 더해졌다. 합치지 않았다. 같은 명령을 다시 부르면 그 커밋부터 본다", code.branch)));
            }
            let commit = match &tip {
                // 사용자가 이미 합쳐 둔 것이거나 앞에서 합친 것이다.
                Some(tip) if open.contains(tip, &mine)? => tip.clone(),
                tip => {
                    let (unit, title) = self.unit()?;
                    let made = open.merged_commit(tip.as_deref(), &mine, &format!("{unit} merge — {title}"))?;
                    made.map_err(|why| stop(format!("합친 커밋을 만들지 못했다: {why}\n설정을 고친 뒤 같은 명령을 다시 부른다")))?
                }
            };
            let base = open.tracked()?;
            if open.has_remote() {
                match push_inner_commits(self.ctx.git, &code.tree, base.as_deref(), &commit, &code.branch)? {
                    Ok(paths) => paths.iter().for_each(|path| self.line(format!("올리기: 안쪽 저장소 {path} 의 커밋을 origin/{} 에 올렸다", code.branch))),
                    Err(why) => return Err(stop(format!("안쪽 저장소의 커밋을 올리지 못했다. {why}\n까닭을 푼 뒤 같은 명령을 다시 부른다"))),
                }
            }
            if !open.has_remote() || open.protected {
                if open.local()? != local {
                    self.line(format!("합치기: 시험하는 동안 {} 에 새 커밋이 왔다. 다시 재배치한다", open.branch));
                    continue;
                }
                if let Err(why) = open.advance(local.as_deref(), &commit)? {
                    return Err(stop(format!("이 PC 의 {} 를 합친 커밋으로 옮기지 못했다: {why}\n까닭을 푼 뒤 같은 명령을 다시 부른다", open.branch)));
                }
                if !open.has_remote() {
                    self.line(format!("합치기: {} 에 합쳤다 ({}). 원격이 없어 올리지 않았다", open.branch, short(&commit)));
                    return Ok(Some(commit));
                }
                return Err(stop(format!(
                    "{} 은 보호 브랜치라 사용자의 확인을 받아 올린다. 이 PC 에는 합쳤다 ({}).\n  pm release push {} --repo {} --commit {}\n올라간 뒤 같은 종결을 다시 부른다.",
                    open.branch, short(&commit), open.branch, code.repo, short(&commit)
                )));
            }
            match open.send(&commit)? {
                Pushed::Accepted => {
                    self.line(format!("올리기: {} 를 {} 에 올렸다", short(&commit), open.shown()));
                    if let Err(why) = open.advance(local.as_deref(), &commit)? {
                        self.out().err_line(&format!("이 PC 의 {} 를 원격에 맞추지 못했다. 다음에 받을 때 맞춘다. {why}", open.branch));
                    }
                    watch_ci_of(self.ctx, self.request.task, &code.repo, &commit, &open.branch)?;
                    return Ok(Some(commit));
                }
                Pushed::Behind => self.line("올리기: 그 사이 원격이 앞섰다. 다시 받는다"),
                Pushed::Refused(why) => return Err(stop(format!("{} 의 원격이나 push 훅이 거절했다. 이 PC 의 통합 브랜치는 그대로다.\n{why}\n까닭을 푼 뒤 같은 명령을 다시 부른다", open.shown()))),
                Pushed::Unknown => return Err(stop(format!("{} 에 올라갔는지 모른다. 같은 명령을 다시 부르면 원격을 보고 이어 간다", short(&commit)))),
                Pushed::Unreachable(why) => return Err(stop(format!("{} 에 닿지 못했다 ({why}). 같은 명령을 다시 부른다", open.shown()))),
            }
        }
        Err(stop(format!("{} 이 계속 앞서 {PUBLISH_TRIES}번 만에 멈췄다. 같은 명령을 다시 부른다", open.shown())))
    }

    /// 원격의 통합 브랜치를 받는다. 합칠 바탕을 돌려준다.
    fn step_receive(&self, code: &Code) -> Result<Option<String>, PmError> {
        let open = &code.integration;
        match open.receive()? {
            Received::Ready { tip, fresh, unsent } => {
                if open.has_remote() {
                    self.line(if fresh == 0 { format!("받기: {}. 새 커밋 없음", open.shown()) } else { format!("받기: {} 의 새 커밋 {fresh}개", open.shown()) });
                }
                if !unsent.is_empty() {
                    self.line(format!("함께 올라갈 이 PC 의 커밋:{}", commit_lines(&unsent)));
                }
                Ok(tip)
            }
            Received::Unreachable(why) => Err(stop(format!("{} 에 닿지 못했다 ({why}). 바뀐 것은 없다. 같은 명령을 다시 부른다", open.shown()))),
            Received::Split(own) => Err(stop(split_text(open, &own)?)),
        }
    }

    /// 묶음 브랜치를 `tip` 위로 옮긴다. 이미 그 위면 할 것이 없다. 끊겼으면 되돌리고 거짓이다.
    fn step_rebase(&self, code: &Code, tip: &str) -> Result<bool, PmError> {
        let open = &code.integration;
        let mine = self.tip(code)?;
        if open.contains(&mine, tip)? {
            return Ok(true);
        }
        let git = SlotGit::new(self.ctx.git, self.ctx.env, &code.tree)?;
        let merging = must_merge(self.ctx, &git, tip)?;
        match rebase_onto(self.ctx, &git, tip, self.interrupted)? {
            Rebased::Done => {}
            Rebased::Halted(found) => return Err(stop(halted_text(self.ctx, &git, &code.slot, &found)?)),
            Rebased::Refused(why) => return Err(stop(format!("git 이 {}. 바뀐 것은 없다.\n{why}", if merging { "통합 브랜치를 합치지 못했다" } else { "재배치를 시작하지 못했다" }))),
            Rebased::Interrupted => return Ok(false),
        }
        after_rebase(self.ctx, &code.slot, &git, tip).map_err(slot_error)?;
        if merging {
            self.line(format!("합치기: {} 의 새 커밋을 {} 에 합쳤다. 고침이 든 합친 커밋이 있어 재배치하지 않는다", open.branch, code.branch));
            return Ok(true);
        }
        let moved = open.commits_between(tip, &self.tip(code)?)?.len();
        self.line(format!("재배치: 커밋 {moved}개를 {} 위로 옮겼다", open.branch));
        Ok(true)
    }

    /// 합칠 내용의 전체 시험. 통과한 기록이 있으면 돌리지 않는다. 시험한 커밋을 돌려준다. 끊기면 None 이다.
    fn step_test(&self, code: &Code) -> Result<Option<String>, PmError> {
        let subject = self.test_subject(code)?.map_err(stop)?;
        if !subject.dirty.is_empty() {
            return Err(stop(format!("{} 에 커밋하지 않은 변경이 있다: {}", code.slot, subject.dirty.join(", "))));
        }
        match full_tests(self.ctx, &subject, None, Shown::Screen, self.interrupted)? {
            Ran::Stopped => Ok(None),
            Ran::Changed(files) => Err(stop(changed_text(&files))),
            Ran::Unrecorded(_) => unreachable!("커밋하지 않은 변경이 있으면 돌리지 않는다"),
            Ran::Kept(Verdict::Failed(row)) | Ran::Judged(Verdict::Failed(row)) => Err(stop(format!(
                "전체 시험이 실패했다: {}\n고치거나, 코드 밖의 원인이면 QA 가 까닭을 적고 다시 돌린다.\n  pm session assign developer {} '<글>'\n{}",
                subject.verdict_text(&Verdict::Failed(row)),
                self.live.join(" "),
                retry_commands(&subject).join("\n")
            ))),
            Ran::Kept(verdict) | Ran::Judged(verdict) => {
                self.line(format!("시험: {}", subject.verdict_text(&verdict)));
                Ok(Some(subject.head))
            }
        }
    }

    /// 티켓의 완료, 묶음의 닫힘, log 항목을 함께 올린다. 어디서 끊겨도 셋이 함께 새것이거나 함께 옛것이다.
    fn step_record(&self, merged: Option<&str>) -> Result<(), PmError> {
        let ctx = self.ctx;
        let mut finished = Vec::new();
        for ticket in &self.live {
            if ticket_status(ctx, ticket)?.as_deref() != Some(TICKET_STATUS_DONE) {
                finished.push(ticket.clone());
            }
        }
        let entries = self.log_entries(&finished, merged)?;
        let (unit, title) = self.unit()?;
        let message = format!("{unit} board — {title}");
        let log = log_file(&ctx.home);
        let recorded = push_board_and_home(
            ctx,
            &mut |edits| {
                for ticket in &self.declared {
                    let (status, path) = self.spec_path(ticket)?;
                    if status != TICKET_STATUS_CLAIMED {
                        edits.include(&path)?;
                        continue;
                    }
                    let text = read_text_keep_newlines(&path).map_err(EngineError::from)?;
                    let (_, body) = read_ticket(edits, &ctx.home, &path)?;
                    let mut problems = complete_problems(ctx, ticket, &body, &text)?;
                    problems.extend(self.ownership_reasons(ticket)?);
                    if !problems.is_empty() {
                        return Err(stop(format!("{ticket} 를 완료로 옮길 수 없다: {}", problems.join("\n"))));
                    }
                    complete_edit(ctx, edits, &path)?;
                }
                if load_cluster(&ctx.home, self.request.cluster, self.out())?.is_some() {
                    let path = cluster_record_path(&ctx.home, self.request.cluster);
                    let (mut record, body) = read_ticket(edits, &ctx.home, &path)?;
                    let Value::Map(fields) = &mut record else { unreachable!("매핑인지 읽을 때 보았다") };
                    let closed = Value::Str(CLUSTER_STATUS_CLOSED.into());
                    match fields.iter_mut().find(|(name, _)| name.as_str() == Some(STATUS_KEY)) {
                        Some(field) => field.1 = closed,
                        None => fields.push((Value::Str(STATUS_KEY.into()), closed)),
                    }
                    write_ticket(edits, &path, &record, &body)?;
                }
                Ok(Planned::Go { message: message.clone(), done: () })
            },
            &mut |(), edits| {
                for entry in &entries {
                    append_entry(edits, &log, entry)?;
                }
                edits.include_board_pointer(ctx)
            },
        );
        ctx.git.forget_remembered();
        match recorded {
            Ok(_) => {}
            Err(PmError::Reject(text)) => {
                let kept = merged.map(|_| "통합 브랜치는 이미 올라갔고 ").unwrap_or_default();
                return Err(PmError::Reject(format!("{text}\n{kept}티켓과 묶음은 열린 채다. 까닭을 푼 뒤 같은 명령을 다시 부르면 기록부터 잇는다")));
            }
            Err(error) => return Err(error),
        }
        let done = if finished.is_empty() { String::new() } else { format!("{} 을 끝내고 ", finished.join(", ")) };
        self.line(format!("기록: {done}{} 을 닫았다", self.request.cluster));
        for (ticket, round, files) in self.solved_after_review()? {
            self.line(format!("리뷰 뒤에 푼 충돌: {ticket} ({round}) {}. 리뷰를 다시 맡길지는 PM 이 정한다", files.join(", ")));
        }
        Ok(())
    }

    /// 끝낸 티켓마다의 log 항목. 첫 항목에 까닭과 합친 커밋을 적고 나머지는 그 항목을 가리킨다.
    fn log_entries(&self, finished: &[String], merged: Option<&str>) -> Result<Vec<String>, PmError> {
        let ctx = self.ctx;
        let (Some((first, rest)), Some(why)) = (finished.split_first(), self.request.why) else { return Ok(Vec::new()) };
        let date = today_local(ctx.clock)?;
        let entry = |ticket: &str, mut body: String| -> Result<String, PmError> {
            if TicketFacts::load(ctx, ticket)?.is_ok_and(|facts| implementation_review(&facts.rounds).is_none()) {
                body.push_str(&format!("\n\n{NO_REVIEW}"));
            }
            let title = ticket_title(&ticket_snapshot(&ctx.home, ticket)?);
            Ok(build_log_entry(LOG_KIND, None, &format!("[[{ticket}]] — {title} (task:{})", self.request.task), &body, &date))
        };
        let mut body = why.trim_matches('\n').to_string();
        if let (Some(code), Some(merged)) = (&self.code, merged) {
            let others = if rest.is_empty() { String::new() } else { format!(" 함께 끝난 티켓: {}.", rest.join(", ")) };
            body.push_str(&format!("\n\n묶음 {} 을 {} 에 합쳤다: {}.{others}", self.request.cluster, code.integration.branch, short(merged)));
        }
        let mut entries = vec![entry(first, body)?];
        for ticket in rest {
            entries.push(entry(ticket, format!("[[{first}]] 와 함께 끝났다. 까닭은 그 항목에 있다."))?);
        }
        Ok(entries)
    }

    /// 구현을 본 리뷰보다 뒤의 라운드에서 푼 충돌 — (티켓, 라운드, 파일들).
    fn solved_after_review(&self) -> Result<Vec<(String, String, Vec<String>)>, PmError> {
        let mut found = Vec::new();
        for id in &self.live {
            let Ok(ticket) = TicketFacts::load(self.ctx, id)? else { continue };
            let Some(reviewed) = implementation_review(&ticket.rounds).map(|review| review.ordinal) else { continue };
            for round in ticket.rounds.iter().filter(|round| round.ordinal > reviewed) {
                let files: Vec<String> = submit_records(&round.text).iter().flat_map(|record| record.texts(REBASED_KEY)).collect();
                if !files.is_empty() {
                    found.push((id.clone(), format!("rounds/{id}/{}", round.file_name), files));
                }
            }
        }
        Ok(found)
    }

    /// `--dry-run` 이 보이는 것. 원격을 받지 않으므로 이 PC 가 마지막으로 본 것이 기준이다.
    fn show_plan(&self, code: &Code) -> Result<(), PmError> {
        let open = &code.integration;
        let subject = self.test_subject(code)?.map_err(stop)?;
        self.line(format!("[dry-run] {} 의 {} 를 {} 에 합친다", code.slot, code.branch, open.shown()));
        self.line(format!("[dry-run] 지금 내용의 시험 기록: {}", subject.verdict_text(&judged(self.ctx, &subject)?)));
        for entry in self.log_entries(&self.live, Some(&subject.head))? {
            self.line(format!("[dry-run] log 에 적을 항목:\n{}", indented_lines(entry.trim_start_matches('\n')).join("\n")));
        }
        Ok(())
    }
}

/// PM 이 직접 한 티켓인가.
fn is_direct(ticket: &TicketFacts) -> bool {
    ticket.tier.as_deref() == Some(PM_DIRECT_TIER)
}

/// 이 PC 와 원격의 통합 브랜치가 갈라졌을 때의 글. PM 의 제출도 쓴다.
pub(crate) fn split_text(open: &Integration, own: &[LooseCommit]) -> Result<String, PmError> {
    let head = format!("이 PC 의 {} 에 원격에 없는 커밋이 있고 원격도 앞섰다.{}", open.branch, commit_lines(own));
    let todo = if open.protected {
        "보호 브랜치라 여기서 옮기지 않는다. 사용자가 그 커밋을 어떻게 할지 정한다".to_string()
    } else {
        match open.holder()? {
            Some((_, Some(_))) => "그 커밋을 원격 위로 옮겨 시험하고 올린다: `pm session submit`. 그 뒤 같은 명령을 다시 부른다".to_string(),
            _ => format!("그 브랜치를 든 슬롯에서 올린다: `pm worktree switch <슬롯> {}` 뒤에 `pm session submit`. 그 뒤 같은 명령을 다시 부른다", open.branch),
        }
    };
    Ok(format!("{head}\n{todo}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 크기 1 묶음은 티켓 ID 와 제목(빈 제목은 ID), 그 밖은 묶음 ID 와 이름.
    #[test]
    fn commit_unit_is_the_ticket_for_a_single_member() {
        let one = vec!["T-0007".to_string()];
        assert_eq!(commit_unit("C-rc", &one, Some("종결 대상 하나")), ("T-0007".into(), "종결 대상 하나".into()));
        assert_eq!(commit_unit("C-rc", &one, Some("")), ("T-0007".into(), "T-0007".into()));
        let two = vec!["T-0007".to_string(), "T-0008".to_string()];
        assert_eq!(commit_unit("C-rc", &two, None), ("C-rc".into(), "rc".into()));
    }
}
