//! 티켓 상태를 바꾸는 명령 — claim·complete·block·unclaim·unblock·discard·reopen (Python `cli/board_ticket.py` 1~570행).
//!
//! 상태 이동과 머리말 쓰기는 board 잠금 안에서만 한다. claim 은 board git 잠금 → board 잠금 순서로 둘 다 쥔 채 미리 받기부터
//! 확인·되돌리기와 대시보드까지 한다. 그 밖의 명령은 board 잠금을 놓은 뒤 대시보드를 다시 쓰고(자기 board 잠금) 이번 경로만
//! 동기한다(board git 잠금). 거절은 Python 과 같은 순서로 확인해 같은 첫 거절 글을 낸다.

use crate::cli::{BlockArgs, ClaimArgs, CompleteArgs, DiscardArgs, ReopenArgs, UnblockArgs, UnclaimArgs};
use crate::task_args::{actor_session_override, claim_head_rev, execution_actor, frontmatter_with_claimed_rev, task_required};
use pm_core::board_git_rules::{claim_block_message, mutation_state_suffix};
use pm_core::cluster_rules::{cluster_id_for_name, new_cluster_fm, CLUSTER_ID_PREFIX};
use pm_core::completion_rules::{dod_open_items, log_mentions};
use pm_core::design_rules::design_issues;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::review_state::{review_completion_problem, review_engine_error, review_resolution_input_problem};
use pm_core::round_rules::{PROBLEM_DUPLICATE, PROBLEM_GAP};
use pm_core::ticket_rules::{ownership_rejection, ACTIVE_STATUS_DIRS, TERMINAL_STATUS_DIRS};
use pm_infra::board_claim::{claim_confirm, claim_prefetch, ClaimFiles, Prefetch};
use pm_infra::board_dashboard::{refresh_board, refresh_board_locked};
use pm_infra::board_git::board_git_lock;
use pm_infra::board_sync::sync_best_effort;
use pm_infra::clock::{now_utc, today_local};
use pm_infra::cluster_binding::cluster_complete_binding_problem;
use pm_infra::ctx::Ctx;
use pm_infra::fs::{board_lock, read_bytes, read_text, read_text_keep_newlines, FsError};
use pm_infra::lease_store::identity_tag;
use pm_infra::paths::{rel_to_repo, tickets_dir, wiki_dir};
use pm_infra::round_maintenance::discard_round_pending_notice;
use pm_infra::stores::{load_rounds, verify_rounds, RoundsLoadError};
use pm_infra::ticket_access::ticket_ownership;
use pm_infra::ticket_store::{
    cluster_of_record, dump_cluster, dump_ticket, find_ticket_exact, find_ticket_for_mutation, load_cluster, load_error, load_ticket,
    load_ticket_mapping, move_ticket, require_mapping, FindTicketError, LoadError,
};
use pm_pycompat::pyfmt::{py_str, py_strip};
use pm_pycompat::pyyaml::Value;
use std::path::PathBuf;

/// unclaim 이 받는 출발 상태.
const UNCLAIM_SOURCE_STATUSES: [&str; 2] = ["claimed", "blocked"];
/// discard 가 받는 출발 상태(`ACTIVE_STATUS_DIRS` 와 draft).
const DRAFT_STATUS: &str = "draft";
/// draft 격리 폴더 이름(reopen 의 draft 복귀 자리).
const DRAFTS_DIR_NAME: &str = ".drafts";

// ── 공용 ────────────────────────────────────────────────────────────────

/// 머리말 키 하나를 바꾸거나 끝에 더한다(Python `fm[key] = value`, 있던 키는 제자리).
fn set_key(fm: &mut Value, key: &str, value: Value) {
    let Value::Map(entries) = fm else { unreachable!("매핑 확인을 지난 머리말") };
    match entries.iter_mut().find(|(name, _)| matches!(name, Value::Str(text) if text == key)) {
        Some((_, slot)) => *slot = value,
        None => entries.push((Value::Str(key.to_string()), value)),
    }
}

/// `fm.pop(key, None)`.
fn pop_key(fm: &mut Value, key: &str) {
    let Value::Map(entries) = fm else { unreachable!("매핑 확인을 지난 머리말") };
    entries.retain(|(name, _)| !matches!(name, Value::Str(text) if text == key));
}

fn text(value: &str) -> Value {
    Value::Str(value.to_string())
}

/// `find_ticket_for_mutation` — 없으면 글과 종료 코드 2.
fn find(ctx: &Ctx, id: &str) -> Result<Result<(String, PathBuf), Exit>, PmError> {
    match find_ticket_for_mutation(&ctx.home, id) {
        Ok(found) => Ok(Ok(found)),
        Err(FindTicketError::NotFound(message)) => {
            ctx.out.err_line(&message);
            Ok(Err(Exit::UsageError))
        }
        Err(FindTicketError::Engine(error)) => Err(error.into()),
    }
}

fn reject_line(ctx: &Ctx, line: &str) -> Exit {
    ctx.out.err_line(line);
    Exit::Rejected
}

/// 소유 대조 — 아니면 거절 글을 쓰고 Some(종료).
fn ownership_problem(ctx: &Ctx, action: &str, id: &str, fm: &Value, task: Option<&str>) -> Result<Option<Exit>, PmError> {
    let verdict = ticket_ownership(&ctx.home, ctx.env, ctx.git, ctx.out, fm, task, None)?;
    Ok((!verdict.ok).then(|| reject_line(ctx, &ownership_rejection(action, id, &verdict))))
}

/// 잠금 밖 마무리 — 대시보드를 다시 쓰고 이번 경로만 동기한 뒤 성공 줄에 접미를 붙여 낸다.
fn publish(ctx: &Ctx, message: &str, paths: &[PathBuf], done_line: &str) -> Result<Exit, PmError> {
    refresh_board(&ctx.home, ctx.clock, ctx.out)?;
    let ready = sync_best_effort(ctx.git, &ctx.home, ctx.env, ctx.out, message, paths)?;
    ctx.out.line(&format!("{done_line}{}", mutation_state_suffix(ready)));
    Ok(Exit::Success)
}

fn fs_error(error: FsError) -> PmError {
    EngineError::from(error).into()
}

/// 잠금 안 단계의 결과 — 거절 종료이거나 잠금 밖으로 넘길 값.
enum Locked<T> {
    Stop(Exit),
    Go(T),
}

// ── claim ───────────────────────────────────────────────────────────────

/// claim 의 이동·쓰기 구간 실패 — 없음(`NotFound`)은 claim 경합에서 진 것, 그 밖은 엔진 오류.
enum RaceStep {
    Lost,
    Failed(PmError),
}

fn race_fs(error: FsError) -> RaceStep {
    match &error {
        FsError::Io { error: io, .. } if io.kind() == std::io::ErrorKind::NotFound => RaceStep::Lost,
        _ => RaceStep::Failed(fs_error(error)),
    }
}

fn race_load(error: LoadError) -> RaceStep {
    match error {
        LoadError::Read(error) => race_fs(error),
        other => RaceStep::Failed(load_error(other).into()),
    }
}

/// `fm.get("depends_on") or []` 의 원소(글은 글자마다, 매핑은 키). 순회가 안 되는 값은 `TypeError`.
fn dependency_ids(fm: &Value) -> Result<Vec<String>, PmError> {
    let Some(value) = fm.get("depends_on").filter(|v| v.truthy()) else { return Ok(Vec::new()) };
    Ok(match value {
        Value::Str(text) => text.chars().map(String::from).collect(),
        Value::Seq(items) => items.iter().map(py_str).collect(),
        Value::Map(entries) => entries.iter().map(|(key, _)| py_str(key)).collect(),
        other => {
            let name = match other {
                Value::Date { .. } => "datetime.date",
                Value::DateTime(_) => "datetime.datetime",
                other => other.type_name(),
            };
            return Err(EngineError::new("TypeError", format!("'{name}' object is not iterable")).into());
        }
    })
}

/// `cmd_claim`.
pub(crate) fn cmd_claim(ctx: &Ctx, args: &ClaimArgs) -> Result<Exit, PmError> {
    let Some(identity) = execution_actor(ctx, args.repo.as_deref(), args.slot, args.task.as_deref())? else {
        return Err(PmError::Reject(task_required("claim", &format!("board.py claim {}", args.id))));
    };
    let task = identity.task.clone().expect("실행 정체성은 task 를 가진다");
    let assignee = identity_tag(&ctx.home, ctx.env, ctx.git, Some(&task), args.user.as_deref())?
        .expect("task 가 있으면 소유 표기가 있다");
    // 코드 트리 HEAD — 잠금 밖(읽기 전용 git 조회)이라 board 쓰기 창을 넓히지 않는다.
    let claimed_rev = claim_head_rev(ctx, &identity)?;
    board_git_lock(&ctx.home, ctx.env, || board_lock(&ctx.home, || claim_locked(ctx, &args.id, &assignee, &claimed_rev)))
}

/// `_cmd_claim_locked` — board git 잠금과 board 잠금 보유 전제.
fn claim_locked(ctx: &Ctx, id: &str, assignee: &str, claimed_rev: &str) -> Result<Exit, PmError> {
    let ready = match claim_prefetch(ctx.git, &ctx.home, ctx.env, id)? {
        Prefetch::Blocked(blocked) => return Ok(reject_line(ctx, &claim_block_message(id, &blocked))),
        Prefetch::Disabled => None,
        Prefetch::Ready(ready) => Some(ready),
    };
    let (path, new_path, original) = match claim_write(ctx, id, assignee, claimed_rev) {
        Ok(Locked::Go(written)) => written,
        Ok(Locked::Stop(exit)) => return Ok(exit),
        Err(RaceStep::Lost) => return Ok(reject_line(ctx, &format!("claim race lost on {id}"))),
        Err(RaceStep::Failed(error)) => return Err(error),
    };
    if let Some(ready) = ready {
        let files = ClaimFiles { old: path, new: new_path, original };
        if !claim_confirm(ctx.git, &ctx.home, ctx.out, &ready, &files)? {
            ctx.out.err_line(&format!("claim race lost on {id} (board push 충돌·소유 미확정·롤백됨)"));
            refresh_board_locked(&ctx.home, ctx.clock, ctx.out)?;
            return Ok(Exit::Rejected);
        }
    }
    ctx.out.line(&format!("claimed {id} as {assignee}"));
    refresh_board_locked(&ctx.home, ctx.clock, ctx.out)?;
    Ok(Exit::Success)
}

/// claim 의 찾기·확인·이동·쓰기 — (옛 경로, 새 경로, 이동 전 원본 바이트).
fn claim_write(ctx: &Ctx, id: &str, assignee: &str, claimed_rev: &str) -> Result<Locked<(PathBuf, PathBuf, Vec<u8>)>, RaceStep> {
    let (status, path) = match find(ctx, id).map_err(RaceStep::Failed)? {
        Ok(found) => found,
        Err(exit) => return Ok(Locked::Stop(exit)),
    };
    if status != "open" {
        return Ok(Locked::Stop(reject_line(ctx, &format!("cannot claim {id}: currently in {status}/"))));
    }
    let (mut fm, body) = load_ticket(&path).map_err(race_load)?;
    require_mapping(&ctx.home, &path, &fm).map_err(|error| RaceStep::Failed(error.into()))?;
    for dep in dependency_ids(&fm).map_err(RaceStep::Failed)? {
        // 의존 티켓도 정확 일치만 — 다른 티켓의 done 으로 통과 조건이 열리면 안 된다.
        let dep_status = match find_ticket_for_mutation(&ctx.home, &dep) {
            Ok((dep_status, _)) => dep_status,
            Err(FindTicketError::NotFound(_)) => {
                return Ok(Locked::Stop(reject_line(ctx, &format!("dependency {dep} not found"))));
            }
            Err(FindTicketError::Engine(error)) => return Err(RaceStep::Failed(error.into())),
        };
        if dep_status != "done" {
            return Ok(Locked::Stop(reject_line(ctx, &format!("dependency {dep} is {dep_status}/, not done"))));
        }
    }
    let verdict = design_issues(id, &body, fm.get("design").unwrap_or(&Value::Null));
    if let Some((_, _, reason)) = verdict.first() {
        ctx.out.err_line(&format!("cannot claim {id}: 설계 단계 미완 — {reason}"));
        ctx.out.err_line("  → 설계 절(경계 실측·불변식·표면 상한·테스트 전략)을 채우고 설계 검토를 마친 뒤 frontmatter 를 승격하라.");
        return Ok(Locked::Stop(Exit::Rejected));
    }
    let original = read_bytes(&path).map_err(race_fs)?;
    let new_path = move_ticket(&ctx.home, &path, "claimed").map_err(race_fs)?;
    set_key(&mut fm, "status", text("claimed"));
    set_key(&mut fm, "claimed_by", text(assignee));
    set_key(&mut fm, "claimed_at", text(&now_utc(ctx.clock)));
    let fm = frontmatter_with_claimed_rev(fm, claimed_rev);
    dump_ticket(&new_path, &fm, &body).map_err(race_fs)?;
    Ok(Locked::Go((path, new_path, original)))
}

// ── complete ────────────────────────────────────────────────────────────

/// `_round_completion_problems` — 순번 빈틈·중복만 막고 그 밖의 라운드 판정은 안내 줄.
pub(crate) fn round_completion_problems(ctx: &Ctx, tid: &str) -> Result<Vec<String>, PmError> {
    let problems = match verify_rounds(&tickets_dir(&ctx.home), tid) {
        Ok(problems) => problems,
        Err(RoundsLoadError::Rounds(error)) => return Err(EngineError::new("RoundsError", error.0).into()),
        Err(RoundsLoadError::Engine(error)) => return Err(error.into()),
    };
    let mut blocking = Vec::new();
    for item in problems {
        if item.code == PROBLEM_GAP || item.code == PROBLEM_DUPLICATE {
            blocking.push(format!("{}: {}", item.code, item.detail));
        } else {
            ctx.out.err_line(&format!("ⓘ  {}: {}", item.code, item.detail));
        }
    }
    Ok(blocking)
}

/// `_review_completion_problem` — 명세 전문과 리뷰 라운드로 남은 리뷰 지적 판정. 라운드 규약 위반은 판정 불능 사유다.
pub(crate) fn review_completion(ctx: &Ctx, tid: &str, spec_text: &str) -> Result<Option<String>, PmError> {
    let rounds = match load_rounds(&tickets_dir(&ctx.home), tid) {
        Ok(rounds) => rounds,
        Err(RoundsLoadError::Rounds(error)) => {
            return Ok(Some(format!("리뷰 라운드를 읽지 못해 남은 리뷰 항목을 판정할 수 없습니다: {error}")))
        }
        Err(RoundsLoadError::Engine(error)) => return Err(error.into()),
    };
    Ok(review_completion_problem(spec_text, &rounds).map_err(review_engine_error)?)
}

/// `log/current.md` 글 — 없으면(`NotFound`·`NotADirectory`) 빈 글, 그 밖의 읽기 실패는 엔진 오류.
fn log_text(ctx: &Ctx) -> Result<String, PmError> {
    let path = wiki_dir(&ctx.home).join("log").join("current.md");
    match read_text(&path) {
        Ok(text) => Ok(text),
        // "없음" 은 없는 경로와 중간이 폴더가 아닌 경로뿐이다(공통 규칙).
        Err(FsError::Io { error, .. })
            if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) =>
        {
            Ok(String::new())
        }
        Err(error) => Err(fs_error(error)),
    }
}

/// `_complete_check` — done 을 막는 사유 목록(비면 통과).
fn complete_check(ctx: &Ctx, args: &CompleteArgs, body: &str, spec_text: &str) -> Result<Vec<String>, PmError> {
    let tid = args.id.as_str();
    let mut problems = Vec::new();
    if !args.allow_missing_log {
        if !log_mentions(&log_text(ctx)?, tid) {
            let log = wiki_dir(&ctx.home).join("log").join("current.md");
            problems.push(format!(
                "no log/current.md entry mentions {tid} — append one to {} (or pass --allow-missing-log)",
                rel_to_repo(&ctx.home, &log)
            ));
        }
    }
    if !(args.tests_pass || args.allow_untested) {
        problems.push(
            "verification not confirmed — close the ticket through ticket_finish.py --cluster (its verify step passes --tests-pass), or pass --allow-untested for a verification-irrelevant ticket"
                .to_string(),
        );
    }
    problems.extend(dod_open_items(body));
    problems.extend(round_completion_problems(ctx, tid)?);
    if let Some(problem) = review_completion(ctx, tid, spec_text)? {
        problems.push(problem);
    }
    Ok(problems)
}

/// 묶음 연결 확인과 `--cluster-close` 의 closing 확인 — 거절 사유.
fn binding_problem(ctx: &Ctx, args: &CompleteArgs, fm: &Value) -> Result<Option<String>, PmError> {
    let binding = args.cluster_close.as_deref();
    let problem = cluster_complete_binding_problem(&ctx.home, ctx.out, &args.id, fm, binding)?;
    if problem.is_some() {
        return Ok(problem);
    }
    let Some(binding) = binding else { return Ok(None) };
    let Some(record) = load_cluster(&ctx.home, binding, ctx.out)? else { return Ok(None) };
    let status = match record.get("status") {
        Some(value) if value.truthy() => py_strip(&py_str(value)).to_string(),
        _ => String::new(),
    };
    if status == "closing" {
        return Ok(None);
    }
    let owner = cluster_id_for_name(binding);
    let shown = record.get("status").map(py_str).unwrap_or_else(|| "None".to_string());
    Ok(Some(format!(
        "묶음 멤버의 완료는 종결 파이프라인 안에서만 한다 — {owner} 묶음 기록이 종결 중(closing)이 아니다(현재 {shown}). `ticket_finish.py --cluster {owner}` 로 닫아라"
    )))
}

/// `cmd_complete`.
pub(crate) fn cmd_complete(ctx: &Ctx, args: &CompleteArgs) -> Result<Exit, PmError> {
    let id = args.id.as_str();
    let locked = board_lock(&ctx.home, || {
        let (status, path) = match find(ctx, id)? {
            Ok(found) => found,
            Err(exit) => return Ok(Locked::Stop(exit)),
        };
        if status != "claimed" {
            return Ok(Locked::Stop(reject_line(ctx, &format!("cannot complete {id}: in {status}/, must be claimed"))));
        }
        let spec_text = read_text_keep_newlines(&path).map_err(fs_error)?;
        let (mut fm, body) = load_ticket_mapping(&ctx.home, &path)?;
        if let Some(problem) = binding_problem(ctx, args, &fm)? {
            return Ok(Locked::Stop(reject_line(ctx, &format!("cannot complete {id}: {problem}"))));
        }
        if let Some(exit) = ownership_problem(ctx, "complete", id, &fm, args.task.as_deref())? {
            return Ok(Locked::Stop(exit));
        }
        let problems = complete_check(ctx, args, &body, &spec_text)?;
        if !problems.is_empty() {
            ctx.out.err_line(&format!("cannot complete {id}: sync check failed —"));
            for problem in problems {
                ctx.out.err_line(&format!("  ✗ {problem}"));
            }
            return Ok(Locked::Stop(Exit::Rejected));
        }
        let new_path = move_ticket(&ctx.home, &path, "done").map_err(fs_error)?;
        set_key(&mut fm, "status", text("done"));
        set_key(&mut fm, "completed_at", text(&now_utc(ctx.clock)));
        dump_ticket(&new_path, &fm, &body).map_err(fs_error)?;
        Ok(Locked::Go(vec![path, new_path]))
    })?;
    match locked {
        Locked::Stop(exit) => Ok(exit),
        Locked::Go(paths) => publish(ctx, &format!("complete {id}"), &paths, &format!("completed {id}")),
    }
}

// ── block · unclaim · unblock ──────────────────────────────────────────

/// `cmd_block`. 사유는 다듬지 않는다(빈 사유도 받는다).
pub(crate) fn cmd_block(ctx: &Ctx, args: &BlockArgs) -> Result<Exit, PmError> {
    let id = args.id.as_str();
    let locked = board_lock(&ctx.home, || {
        let (status, path) = match find(ctx, id)? {
            Ok(found) => found,
            Err(exit) => return Ok(Locked::Stop(exit)),
        };
        if status != "open" && status != "claimed" {
            return Ok(Locked::Stop(reject_line(ctx, &format!("cannot block from {status}/"))));
        }
        let (mut fm, body) = load_ticket_mapping(&ctx.home, &path)?;
        if let Some(exit) = ownership_problem(ctx, "block", id, &fm, args.task.as_deref())? {
            return Ok(Locked::Stop(exit));
        }
        let new_path = move_ticket(&ctx.home, &path, "blocked").map_err(fs_error)?;
        set_key(&mut fm, "status", text("blocked"));
        let note = format!("\n## Blocked\n{} — {}\n", args.reason, today_local(ctx.clock)?);
        dump_ticket(&new_path, &fm, &format!("{body}{note}")).map_err(fs_error)?;
        Ok(Locked::Go(vec![path, new_path]))
    })?;
    match locked {
        Locked::Stop(exit) => Ok(exit),
        Locked::Go(paths) => publish(ctx, &format!("block {id}"), &paths, &format!("blocked {id}: {}", args.reason)),
    }
}

/// `cmd_unclaim`. `--takeover` 는 소유 대조 없이 소유를 푸는 유일한 문이다(`--task`·`--reason` 필수).
pub(crate) fn cmd_unclaim(ctx: &Ctx, args: &UnclaimArgs) -> Result<Exit, PmError> {
    let id = args.id.as_str();
    let takeover = args.takeover;
    let reason = py_strip(args.reason.as_deref().unwrap_or("")).to_string();
    let takeover_task = if takeover { actor_session_override(ctx, args.task.as_deref())? } else { None };
    if takeover && takeover_task.is_none() {
        let command = format!("board.py unclaim {id} --takeover --reason <사유>");
        return Ok(reject_line(ctx, &task_required(&format!("unclaim {id} --takeover"), &command)));
    }
    if takeover && reason.is_empty() {
        return Ok(reject_line(
            ctx,
            &format!("[중단] unclaim {id}: `--takeover` 는 `--reason <사유>` 가 필수다 — 소유자 부재 이전의 근거가 티켓 본문과 board-git 에 남아야 한다."),
        ));
    }
    let locked = board_lock(&ctx.home, || {
        let (status, path) = match find(ctx, id)? {
            Ok(found) => found,
            Err(exit) => return Ok(Locked::Stop(exit)),
        };
        if !UNCLAIM_SOURCE_STATUSES.contains(&status.as_str()) {
            let allowed = UNCLAIM_SOURCE_STATUSES.join("/");
            return Ok(Locked::Stop(reject_line(ctx, &format!("cannot unclaim {id}: in {status}/, must be {allowed}"))));
        }
        let (mut fm, mut body) = load_ticket_mapping(&ctx.home, &path)?;
        let verdict = ticket_ownership(&ctx.home, ctx.env, ctx.git, ctx.out, &fm, args.task.as_deref(), None)?;
        if !verdict.ok && !takeover {
            return Ok(Locked::Stop(reject_line(ctx, &ownership_rejection("unclaim", id, &verdict))));
        }
        // blocked 는 상태를 유지한다 — unclaim 은 소유 해제이지 차단 해제가 아니다.
        let dest = if status == "claimed" { "open".to_string() } else { status.clone() };
        let new_path = if dest != status { move_ticket(&ctx.home, &path, &dest).map_err(fs_error)? } else { path.clone() };
        set_key(&mut fm, "status", text(&dest));
        let previous_owner = fm.get("claimed_by").map(py_str).unwrap_or_else(|| "None".to_string());
        set_key(&mut fm, "claimed_by", Value::Null);
        set_key(&mut fm, "claimed_at", Value::Null);
        pop_key(&mut fm, "claimed_rev");
        if let Some(task) = &takeover_task {
            body.push_str(&format!(
                "\n## Takeover\n{reason} — {} (소유 `{previous_owner}` 해제 · 실행 task `{task}`)\n",
                now_utc(ctx.clock)
            ));
        }
        dump_ticket(&new_path, &fm, &body).map_err(fs_error)?;
        Ok(Locked::Go((vec![path, new_path], dest)))
    })?;
    let (paths, dest) = match locked {
        Locked::Stop(exit) => return Ok(exit),
        Locked::Go(done) => done,
    };
    let message = if takeover { format!("unclaim {id} (takeover: {reason})") } else { format!("unclaim {id}") };
    let detail = if dest != "open" { format!(" → {dest}/") } else { String::new() };
    let note = if takeover { format!(" (takeover: {reason})") } else { String::new() };
    publish(ctx, &message, &paths, &format!("unclaimed {id}{detail}{note}"))
}

/// `cmd_unblock` — 소유자가 있으면 claimed, 없으면 open 으로.
pub(crate) fn cmd_unblock(ctx: &Ctx, args: &UnblockArgs) -> Result<Exit, PmError> {
    let id = args.id.as_str();
    let locked = board_lock(&ctx.home, || {
        let (status, path) = match find(ctx, id)? {
            Ok(found) => found,
            Err(exit) => return Ok(Locked::Stop(exit)),
        };
        if status != "blocked" {
            return Ok(Locked::Stop(reject_line(ctx, &format!("cannot unblock {id}: in {status}/, must be blocked"))));
        }
        let (mut fm, body) = load_ticket_mapping(&ctx.home, &path)?;
        if let Some(exit) = ownership_problem(ctx, "unblock", id, &fm, args.task.as_deref())? {
            return Ok(Locked::Stop(exit));
        }
        let dest = if fm.get("claimed_by").is_some_and(Value::truthy) { "claimed" } else { "open" };
        let new_path = move_ticket(&ctx.home, &path, dest).map_err(fs_error)?;
        set_key(&mut fm, "status", text(dest));
        dump_ticket(&new_path, &fm, &body).map_err(fs_error)?;
        Ok(Locked::Go((vec![path, new_path], dest)))
    })?;
    match locked {
        Locked::Stop(exit) => Ok(exit),
        Locked::Go((paths, dest)) => publish(ctx, &format!("unblock {id}"), &paths, &format!("unblocked {id} → {dest}/")),
    }
}

// ── discard · reopen ───────────────────────────────────────────────────

/// `cmd_discard` — 처분 종결(merged·dropped).
pub(crate) fn cmd_discard(ctx: &Ctx, args: &DiscardArgs) -> Result<Exit, PmError> {
    let id = args.id.as_str();
    let reason = py_strip(&args.reason).to_string();
    if reason.is_empty() {
        return Ok(reject_line(
            ctx,
            &format!("[중단] discard {id}: `--reason <사유>` 가 필수다 — 처분 근거 없이 티켓을 닫지 않는다."),
        ));
    }
    let disposition = args.disposition.as_str();
    let locked = board_lock(&ctx.home, || {
        let (status, path) = match find(ctx, id)? {
            Ok(found) => found,
            Err(exit) => return Ok(Locked::Stop(exit)),
        };
        let allowed: Vec<&str> = ACTIVE_STATUS_DIRS.iter().copied().chain([DRAFT_STATUS]).collect();
        if !allowed.contains(&status.as_str()) {
            return Ok(Locked::Stop(reject_line(
                ctx,
                &format!(
                    "cannot discard {id}: in {status}/, must be {} (이미 종결된 티켓은 `reopen` 후 다시 처분하라)",
                    allowed.join("/")
                ),
            )));
        }
        let (mut fm, body) = load_ticket_mapping(&ctx.home, &path)?;
        if let Some(exit) = ownership_problem(ctx, "discard", id, &fm, args.task.as_deref())? {
            return Ok(Locked::Stop(exit));
        }
        discard_round_pending_notice(&ctx.home, ctx.out, id)?;
        let new_path = move_ticket(&ctx.home, &path, "discarded").map_err(fs_error)?;
        set_key(&mut fm, "status", text("discarded"));
        set_key(&mut fm, "disposition", text(disposition));
        set_key(&mut fm, "disposition_reason", text(&reason));
        set_key(&mut fm, "discarded_from", text(&status));
        let note = format!("\n## Discarded\n{disposition} — {reason} — {}\n", now_utc(ctx.clock));
        dump_ticket(&new_path, &fm, &format!("{body}{note}")).map_err(fs_error)?;
        Ok(Locked::Go(vec![path, new_path]))
    })?;
    match locked {
        Locked::Stop(exit) => Ok(exit),
        Locked::Go(paths) => publish(
            ctx,
            &format!("discard {id} ({disposition}: {reason})"),
            &paths,
            &format!("discarded {id} as {disposition}: {reason}"),
        ),
    }
}

/// `_cluster_auto_attach(home, tid)` 의 reopen 갈래 — 크기 1 묶음 기록 `C-<티켓>`(기준 브랜치 없음)을 쓴다.
fn cluster_auto_attach(ctx: &Ctx, tid: &str) -> Result<(String, PathBuf), PmError> {
    let fm = new_cluster_fm(&format!("{CLUSTER_ID_PREFIX}{tid}"), &[tid.to_string()], None, None, None);
    let id = fm.get("id").map(py_str).expect("새 묶음 기록은 id 를 가진다");
    let path = dump_cluster(&ctx.home, &fm).map_err(fs_error)?;
    Ok((id, path))
}

/// `cmd_reopen` — 종결(done·discarded)을 open(또는 draft)으로 되돌린다. 소유 대조는 하지 않는다.
pub(crate) fn cmd_reopen(ctx: &Ctx, args: &ReopenArgs) -> Result<Exit, PmError> {
    let id = args.id.as_str();
    let reason = py_strip(&args.reason).to_string();
    if reason.is_empty() {
        return Ok(reject_line(
            ctx,
            &format!("[중단] reopen {id}: `--reason <사유>` 가 필수다 — 종결을 되돌린 근거가 남아야 한다."),
        ));
    }
    let locked = board_lock(&ctx.home, || {
        let (status, path) = match find(ctx, id)? {
            Ok(found) => found,
            Err(exit) => return Ok(Locked::Stop(exit)),
        };
        if !TERMINAL_STATUS_DIRS.contains(&status.as_str()) {
            return Ok(Locked::Stop(reject_line(
                ctx,
                &format!("cannot reopen {id}: in {status}/, must be {}", TERMINAL_STATUS_DIRS.join("/")),
            )));
        }
        let (mut fm, body) = load_ticket_mapping(&ctx.home, &path)?;
        let to_draft = fm.get("discarded_from") == Some(&text(DRAFT_STATUS));
        let dest = if to_draft { DRAFT_STATUS } else { "open" };
        let new_path = move_ticket(&ctx.home, &path, if to_draft { DRAFTS_DIR_NAME } else { "open" }).map_err(fs_error)?;
        set_key(&mut fm, "status", text(dest));
        for field in ["completed_at", "claimed_by", "claimed_at"] {
            set_key(&mut fm, field, Value::Null);
        }
        for field in ["claimed_rev", "disposition", "disposition_reason", "discarded_from"] {
            pop_key(&mut fm, field);
        }
        // open 복귀는 묶음에 귀속한다 — 그 티켓을 담은 묶음 기록이 있으면 그 id, 없으면 새 크기 1 기록.
        let mut record_path: Option<PathBuf> = None;
        let declared = match fm.get("cluster") {
            Some(value) if value.truthy() => py_strip(&py_str(value)).to_string(),
            _ => String::new(),
        };
        if dest == "open" && declared.is_empty() {
            match cluster_of_record(&ctx.home, id, ctx.out)? {
                Some(owner) => set_key(&mut fm, "cluster", text(&owner)),
                None => {
                    let (cluster, written) = cluster_auto_attach(ctx, id)?;
                    set_key(&mut fm, "cluster", text(&cluster));
                    record_path = Some(written);
                }
            }
        }
        let note = format!("\n## Reopened\n{reason} — {} (이전 상태 {status}/)\n", now_utc(ctx.clock));
        dump_ticket(&new_path, &fm, &format!("{body}{note}")).map_err(fs_error)?;
        let mut touched = vec![path, new_path];
        touched.extend(record_path);
        Ok(Locked::Go((touched, status)))
    })?;
    match locked {
        Locked::Stop(exit) => Ok(exit),
        Locked::Go((paths, status)) => publish(
            ctx,
            &format!("reopen {id} (from {status}: {reason})"),
            &paths,
            &format!("reopened {id} (was {status}/): {reason}"),
        ),
    }
}

// ── 종결(R4-13)이 부르는 리뷰 판정 ─────────────────────────────────────

/// `_review_problem(home, tid, checker, None)` 의 명세 읽기 — 티켓이 없으면 안쪽 `Err(판정 불능 사유)`. 명세 읽기 실패는 엔진 오류다
/// (Python 은 막는 사유로 바꿨다, R4-13 D13).
fn review_spec_text(ctx: &Ctx, tid: &str) -> Result<Result<String, String>, PmError> {
    let Some((_status, path)) = find_ticket_exact(&ctx.home, tid)? else {
        return Ok(Err(format!("티켓을 찾지 못해 남은 리뷰 항목을 판정할 수 없습니다: {tid}")));
    };
    Ok(Ok(read_text_keep_newlines(&path).map_err(fs_error)?))
}

/// `_review_completion_problem(home, tid)` — 남은 리뷰 지적이 완료를 막으면 사유(종결 1단계의 처분 대상 판정).
pub(crate) fn review_completion_of(ctx: &Ctx, tid: &str) -> Result<Option<String>, PmError> {
    match review_spec_text(ctx, tid)? {
        Ok(spec_text) => review_completion(ctx, tid, &spec_text),
        Err(reason) => Ok(Some(reason)),
    }
}

/// `_review_resolution_input_problem(home, tid)` — 종결 선검사의 리뷰 입력(돌려받은 리뷰가 없거나 확인 입력이 모자라면 사유).
pub(crate) fn review_resolution_input(ctx: &Ctx, tid: &str) -> Result<Option<String>, PmError> {
    let spec_text = match review_spec_text(ctx, tid)? {
        Ok(spec_text) => spec_text,
        Err(reason) => return Ok(Some(reason)),
    };
    let rounds = match load_rounds(&tickets_dir(&ctx.home), tid) {
        Ok(rounds) => rounds,
        Err(RoundsLoadError::Rounds(error)) => {
            return Ok(Some(format!("리뷰 라운드를 읽지 못해 남은 리뷰 항목을 판정할 수 없습니다: {error}")))
        }
        Err(RoundsLoadError::Engine(error)) => return Err(error.into()),
    };
    Ok(review_resolution_input_problem(&spec_text, &rounds)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Python `claim_load_window_race_lost_cleanly` 의 창 — 조회 뒤 읽기 전에 승자가 파일을 옮겼을 때 읽기의 NotFound 는
    /// `claim race lost`(종료 코드 1)로 가는 `Lost` 이고, 그 밖의 읽기 실패는 엔진 오류로 남는다.
    #[test]
    fn claim_load_window_race_lost_cleanly() {
        struct Dir(std::path::PathBuf);
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = Dir(std::env::temp_dir().join(format!("pm-cli-race-{}", std::process::id())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let missing = load_ticket(&dir.0.join("T-0001-gone.md")).unwrap_err();
        assert!(matches!(race_load(missing), RaceStep::Lost));
        let directory = load_ticket(&dir.0).unwrap_err();
        assert!(matches!(race_load(directory), RaceStep::Failed(_)));
    }
}
