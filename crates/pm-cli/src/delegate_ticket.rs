//! `pm delegate ticket prepare|collect|abandon|copies` (Python `cli/delegate_cmd._cmd_ticket`·`_prepare_native_review`·
//! `_reject_cross_role_prepare`, `app/delegate_execute._ticket_cli_owner`).
//!
//! 차례: `--cwd` 확인(R4-08 `CopyCwd`) → 소유 PM 홈(`ticket_cli_owner`) → prepare 는 위임 스위치와 채널 확인 → 본체. 순수 검사는
//! 해석 단계에서 끝났다(D4). 기계 줄은 Python `json.dumps(…, sort_keys=True)` 와 같은 바이트(키 사전 차례, 비 ASCII 는 `\uXXXX`)이고
//! `verify_missing` 키는 없다(D5). 위임 거절은 `오류: ticket <하위> 실패: <글>` 종료 1, 엔진 오류는 멈춘다.

use crate::delegate_sub::{entry_owner, owner_home, rehomed};
use crate::delegate_sub_cli::{AbandonArgs, PrepareArgs, PrepareTarget};
use pm_core::delegate_errors::DelegateError;
use pm_core::delegate_rounds::ABANDON_ASSUME_DEAD_FLAG;
use pm_core::delegate_run_rules::{delegate_enabled, DELEGATE_ENABLED_KEY};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::review::INTERNAL_REVIEW_ROLE;
use pm_infra::ctx::Ctx;
use pm_infra::delegate_channel::{prepare_channel_check, PrepareChannel};
use pm_infra::delegate_cluster_review::{cluster_review_prompt, prepare_cluster_review};
use pm_infra::delegate_collect::{collect_cluster_copy, collect_ticket_copy};
use pm_infra::delegate_copy_store::{CopyCwd, CopyError};
use pm_infra::delegate_execute::{cwd_in_git_repo, local_conf_path};
use pm_infra::delegate_prepare::{abandon_ticket_copy, prepare_cluster_copy, prepare_ticket_copy, AbandonRequest, PrepareRequest};
use pm_infra::delegate_records::{record_path, ticket_copy_records, DelegateRecordsError};
use pm_infra::fs::FsError;
use pm_infra::harness::delegate_temp::{exclusive_write, ExclusiveWriteError, ExclusiveWriteFailure};
use pm_infra::paths::{display, owns_real_board, resolve_lenient, resolve_pm_home_for_repo, PathError};
use pm_infra::process::InterruptGuard;
use pm_infra::raw_output::raw_storage_paths;
use pm_pycompat::pyjson::{dumps_ascii, py_str_value, JValue, JsonLayout};
use std::path::{Path, PathBuf};

const PM_DIR_NAME: &str = ".project_manager";
const DELEGATE_SURFACE: &str = "delegate";

/// 처리 함수의 실패 — 위임 거절(머리말을 붙여 쓴다)과 엔진 오류.
enum TicketFailure {
    Refused(String),
    Pm(PmError),
}

impl From<PmError> for TicketFailure {
    fn from(error: PmError) -> Self {
        TicketFailure::Pm(error)
    }
}

impl From<EngineError> for TicketFailure {
    fn from(error: EngineError) -> Self {
        TicketFailure::Pm(error.into())
    }
}

impl From<CopyError> for TicketFailure {
    fn from(error: CopyError) -> Self {
        match error {
            CopyError::Delegate(error) => TicketFailure::Refused(error.message().to_string()),
            CopyError::Pm(error) => TicketFailure::Pm(error),
        }
    }
}

impl From<DelegateError> for TicketFailure {
    fn from(error: DelegateError) -> Self {
        TicketFailure::Refused(error.message().to_string())
    }
}

impl From<FsError> for TicketFailure {
    fn from(error: FsError) -> Self {
        TicketFailure::Pm(EngineError::from(error).into())
    }
}

/// 위임 거절을 `오류: ticket <하위> 실패: <글>` 종료 1 로 쓴다.
fn finish(ctx: &Ctx, command: &str, result: Result<Exit, TicketFailure>) -> Result<Exit, PmError> {
    match result {
        Ok(exit) => Ok(exit),
        Err(TicketFailure::Refused(text)) => {
            ctx.out.err_line(&format!("오류: ticket {command} 실패: {text}"));
            Ok(Exit::Rejected)
        }
        Err(TicketFailure::Pm(error)) => Err(error),
    }
}

fn machine_line(ctx: &Ctx, pairs: Vec<(&str, JValue)>) {
    let mut pairs: Vec<(String, JValue)> = pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect();
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    ctx.out.machine_line(&dumps_ascii(&JValue::Obj(pairs), JsonLayout::OneLine));
}

fn path_value(path: &Path) -> JValue {
    JValue::Str(display(path))
}

/// `_ticket_cli_owner(home, cwd_repo)` — 뿌리·git 작업공간 아님 거절, 소유 PM 홈 해소 실패 거절, 진입 홈이 실제 board 를 가지면서
/// 소유 홈과 다르면 거절. 돌려주는 값은 링크를 푼 소유 PM 홈이다.
pub(crate) fn ticket_cli_owner(ctx: &Ctx, cwd_repo: &Path) -> Result<Result<PathBuf, DelegateError>, PmError> {
    if !cwd_repo.is_absolute() {
        return Ok(Err(DelegateError::new("--cwd 는 절대경로여야 합니다")));
    }
    let resolved = resolve_lenient(cwd_repo)?;
    if resolved.parent().is_none() || !cwd_in_git_repo(ctx.git, &resolved)? {
        return Ok(Err(DelegateError::new(format!("--cwd 는 파일시스템 루트가 아닌 git 작업공간이어야 합니다: {}", display(&resolved)))));
    }
    let owner = match resolve_pm_home_for_repo(&resolved) {
        Ok(owner) => resolve_lenient(&owner)?,
        Err(PathError::TargetRepo(error)) => return Ok(Err(DelegateError::new(format!("--cwd 소유 PM 홈 해소 실패: {}", error.0)))),
        Err(other) => return Err(crate::delegate_sub::path_error(other)),
    };
    let engine_root = resolve_lenient(&ctx.home.root)?;
    if owns_real_board(&ctx.home.root.join(PM_DIR_NAME))? && engine_root != owner {
        return Ok(Err(DelegateError::new(format!(
            "실행 엔진 board와 --cwd 소유 PM 홈이 달라 ticket 사본 좌표를 확정할 수 없습니다: engine={} · owner={}",
            display(&engine_root),
            display(&owner)
        ))));
    }
    Ok(Ok(owner))
}

/// `--cwd` 확인과 소유 PM 홈 — (확인된 작업 폴더, 소유 홈 맥락).
fn cwd_and_owner<'a>(ctx: &Ctx<'a>, cwd: &Path) -> Result<(CopyCwd, Ctx<'a>), TicketFailure> {
    let cwd_repo = CopyCwd::resolve(ctx, cwd)?;
    let owner = ticket_cli_owner(ctx, cwd_repo.repo_root())??;
    let home = owner_home(ctx, &owner)?;
    Ok((cwd_repo, rehomed(ctx, home)))
}

// ── prepare ─────────────────────────────────────────────────────────────

/// `pm delegate ticket prepare`.
pub(crate) fn prepare(ctx: &Ctx, args: &PrepareArgs, _guard: &InterruptGuard) -> Result<Exit, PmError> {
    finish(ctx, "prepare", prepare_steps(ctx, args))
}

fn prepare_steps(ctx: &Ctx, args: &PrepareArgs) -> Result<Exit, TicketFailure> {
    let (cwd_repo, owner_ctx) = cwd_and_owner(ctx, &args.cwd)?;
    let ctx = &owner_ctx;
    let conf = crate::delegate_sub::conf_of(&ctx.home)?;
    if !delegate_enabled(&conf)? {
        ctx.out.err_line(&format!(
            "위임이 꺼져 있습니다 — 채널(native/cross) 무관 (local.conf: {} · {DELEGATE_ENABLED_KEY}=false).\n켜기: local.conf 에서 \
             `{DELEGATE_ENABLED_KEY}=true` (또는 그 줄을 지우면 기본 허용).",
            display(&local_conf_path(&ctx.home)?)
        ));
        return Ok(Exit::Unsuccessful);
    }
    match prepare_channel_check(&ctx.home.root, &args.role, &args.tier, &conf, ctx.env)? {
        PrepareChannel::Quiet => {}
        PrepareChannel::Warn(text) => ctx.out.err_line(&text),
        PrepareChannel::Refuse(error) => return Err(error.into()),
    }
    let request = PrepareRequest { role: &args.role, cwd: &cwd_repo, owner_pid: None, reopen_ordinal: args.reopen_ordinal };
    match &args.target {
        PrepareTarget::Cluster(cluster) if args.role == INTERNAL_REVIEW_ROLE => {
            prepare_native_review(ctx, cluster, &cwd_repo, args.focus.as_deref(), args.reopen_ordinal)
        }
        PrepareTarget::Cluster(cluster) => {
            let plan = prepare_cluster_copy(ctx, cluster, None, &request)?;
            for round in &plan.rounds {
                machine_line(
                    ctx,
                    vec![
                        ("cluster", JValue::Str(plan.cluster.clone())),
                        ("copy", path_value(&round.path)),
                        ("ordinal", JValue::Int(i128::from(round.ordinal))),
                        ("run_dir", path_value(&plan.run_dir)),
                        ("ticket", JValue::Str(round.ticket.clone())),
                    ],
                );
            }
            ctx.out.line(&format!("ticket prepare: {} 라운드 {}건 · run-dir={}", plan.cluster, plan.rounds.len(), display(&plan.run_dir)));
            Ok(Exit::Success)
        }
        PrepareTarget::Ticket(ticket) => {
            let plan = prepare_ticket_copy(ctx, ticket, &request)?;
            machine_line(
                ctx,
                vec![("copy", path_value(&plan.path)), ("ordinal", JValue::Int(i128::from(plan.ordinal))), ("run_dir", path_value(&plan.run_dir))],
            );
            Ok(Exit::Success)
        }
    }
}

/// 프롬프트 파일 쓰기 실패 글(Python `OSError` 의 `str`).
fn write_failure_text(error: &ExclusiveWriteError, path: &Path) -> String {
    match &error.failure {
        ExclusiveWriteFailure::Exists(io) | ExclusiveWriteFailure::Io(io) => match io.raw_os_error() {
            Some(code) => FsError::io(std::io::Error::from_raw_os_error(code), path).to_string(),
            None => error.to_string(),
        },
        _ => error.to_string(),
    }
}

/// `_prepare_native_review` — 교차 실행과 같은 준비·조립으로 프롬프트 파일을 소유 홈 `.local/delegate/review-prompt-<run_id>.md` 에
/// 새 파일로(소유자 전용) 한 번 쓴다. 쓰기 실패는 예약을 남긴 채 놓기 안내 글로 거절한다.
fn prepare_native_review(ctx: &Ctx, cluster: &str, cwd_repo: &CopyCwd, focus: Option<&Path>, reopen_ordinal: Option<u64>) -> Result<Exit, TicketFailure> {
    let (sources, plan) = prepare_cluster_review(ctx, cluster, cwd_repo, focus, None, reopen_ordinal)?;
    let tree = cwd_repo.repo_root();
    let prompt = cluster_review_prompt(ctx, &sources, tree, Some(&plan))?;
    let (delegate_dir, _record) = raw_storage_paths(&crate::delegate_sub::entry_root(&ctx.home), DELEGATE_SURFACE, None)?;
    let prompt_path = delegate_dir.join(format!("review-prompt-{}.md", plan.run_id));
    let written = std::fs::create_dir_all(&delegate_dir)
        .map_err(|error| FsError::io(error, &delegate_dir).to_string())
        .and_then(|()| exclusive_write(&prompt_path, &prompt, ctx.env, ctx.out).map_err(|error| write_failure_text(&error, &prompt_path)));
    if let Err(text) = written {
        return Err(TicketFailure::Refused(format!(
            "리뷰 프롬프트 파일 쓰기 실패: {}: {text} — 준비한 run-dir 은 `ticket abandon --copy <사본> --cwd {} {ABANDON_ASSUME_DEAD_FLAG}` 로 닫습니다: {}",
            display(&prompt_path),
            display(tree),
            display(&plan.run_dir)
        )));
    }
    for round in &plan.rounds {
        machine_line(
            ctx,
            vec![
                ("cluster", JValue::Str(plan.cluster.clone())),
                ("copy", path_value(&round.path)),
                ("ordinal", JValue::Int(i128::from(round.ordinal))),
                ("prompt", path_value(&prompt_path)),
                ("run_dir", path_value(&plan.run_dir)),
                ("ticket", JValue::Str(round.ticket.clone())),
            ],
        );
    }
    ctx.out.line(&format!(
        "ticket prepare: {} 리뷰 라운드 {}건 · run-dir={} · 프롬프트={}",
        plan.cluster,
        plan.rounds.len(),
        display(&plan.run_dir),
        display(&prompt_path)
    ));
    ctx.out.line(&format!("  돌려받기: pm_delegate.py ticket collect --copy {} --cwd {}", display(&plan.run_dir), display(tree)));
    Ok(Exit::Success)
}

// ── collect·abandon ─────────────────────────────────────────────────────

/// `pm delegate ticket collect` — `--copy` 가 폴더면 run-dir 전체, 파일이면 사본 하나.
pub(crate) fn collect(ctx: &Ctx, copy: &Path, cwd: &Path) -> Result<Exit, PmError> {
    finish(ctx, "collect", collect_steps(ctx, copy, cwd))
}

fn collect_steps(ctx: &Ctx, copy: &Path, cwd: &Path) -> Result<Exit, TicketFailure> {
    let (cwd_repo, owner_ctx) = cwd_and_owner(ctx, cwd)?;
    let ctx = &owner_ctx;
    if pm_infra::fs::is_dir(copy)? {
        let outcomes = collect_cluster_copy(ctx, copy, &cwd_repo)?;
        let (mut replaced, mut unedited, mut refused) = (0usize, 0usize, 0usize);
        for outcome in &outcomes {
            match &outcome.result {
                Err(refusal) => {
                    refused += 1;
                    ctx.out.err_line(&format!("오류: ticket collect 실패: {refusal}"));
                }
                Ok(result) => {
                    if result.changed {
                        replaced += 1;
                    } else {
                        unedited += 1;
                    }
                    machine_line(
                        ctx,
                        vec![
                            ("changed", JValue::Bool(result.changed)),
                            ("copy", path_value(&outcome.copy)),
                            ("sync_ready", JValue::Bool(result.sync_ready)),
                            ("ticket", JValue::Str(outcome.ticket.clone())),
                        ],
                    );
                }
            }
        }
        ctx.out.line(&format!("ticket collect: 교체 {replaced} · 산출 없음 {unedited} · 거부 {refused} (run-dir={})", display(copy)));
        return Ok(if refused > 0 { Exit::Rejected } else { Exit::Success });
    }
    let result = collect_ticket_copy(ctx, copy, &cwd_repo)?;
    machine_line(
        ctx,
        vec![("changed", JValue::Bool(result.changed)), ("copy", path_value(&resolve_lenient(copy)?)), ("sync_ready", JValue::Bool(result.sync_ready))],
    );
    Ok(Exit::Success)
}

/// `pm delegate ticket abandon` — 결과가 아직 일치하지 않으면(`converged` 거짓) 다시 부르라는 줄과 종료 1.
pub(crate) fn abandon(ctx: &Ctx, args: &AbandonArgs) -> Result<Exit, PmError> {
    finish(ctx, "abandon", abandon_steps(ctx, args))
}

fn abandon_steps(ctx: &Ctx, args: &AbandonArgs) -> Result<Exit, TicketFailure> {
    let (cwd_repo, owner_ctx) = cwd_and_owner(ctx, &args.cwd)?;
    let ctx = &owner_ctx;
    let request = AbandonRequest {
        copy: &args.copy,
        cwd: &cwd_repo,
        assume_dead: args.assume_dead,
        superseded_by: args.superseded_by,
        discard_reason: args.discard_reason.as_deref(),
    };
    let result = abandon_ticket_copy(ctx, &request)?;
    machine_line(
        ctx,
        vec![
            ("board_removed", JValue::Bool(result.board_removed)),
            ("changed", JValue::Bool(result.changed)),
            ("converged", JValue::Bool(result.converged)),
            ("copy", path_value(&resolve_lenient(&args.copy)?)),
            ("run_dir_removed", JValue::Bool(result.run_dir_removed)),
            ("sync_ready", JValue::Bool(result.sync_ready)),
        ],
    );
    if !result.converged {
        ctx.out.err_line(&format!("오류: ticket abandon 결과가 아직 일치하지 않음 — 같은 명령을 다시 실행하세요: copy={}", display(&args.copy)));
        return Ok(Exit::Rejected);
    }
    Ok(Exit::Success)
}

// ── copies ──────────────────────────────────────────────────────────────

/// `pm delegate ticket copies` — 소유 홈 위임 라운드 기록의 copy 별 마지막 행(준비 시각 최신순).
pub(crate) fn copies(ctx: &Ctx, ticket: Option<&str>, uncollected: bool) -> Result<Exit, PmError> {
    finish(ctx, "copies", copies_steps(ctx, ticket, uncollected))
}

fn copies_steps(ctx: &Ctx, ticket: Option<&str>, uncollected: bool) -> Result<Exit, TicketFailure> {
    let (owner, _home) = entry_owner(ctx)?;
    ctx.out.line(&format!("조회 기록 파일: {}", display(&record_path(&owner))));
    let rows = match ticket_copy_records(&owner, ctx.out, ticket, uncollected) {
        Ok(rows) => rows,
        Err(DelegateRecordsError::Delegate(error)) => return Err(error.into()),
        Err(DelegateRecordsError::Engine(error)) => return Err(error.into()),
    };
    let label = if uncollected { "돌려받지 않은 라운드 준비" } else { "최근 라운드 준비" };
    if rows.is_empty() {
        ctx.out.line(&format!("{label} 없음"));
        return Ok(Exit::Success);
    }
    ctx.out.line(&format!("{label} {}건", rows.len()));
    for row in &rows {
        let field = |key: &str| py_str_value(row.get(key));
        let status = if !matches!(row.get("collected_at"), None | Some(JValue::Null)) {
            format!("돌려받음({})", field("collected_at"))
        } else if row.get("abandoned_at").is_some() {
            format!("포기({})", field("abandoned_at"))
        } else {
            "돌려받지 않음".to_string()
        };
        ctx.out.line(&format!(
            "{} · {status} · {} · role={} · ordinal={} · run_id={} · copy={}",
            field("prepared_at"),
            field("ticket"),
            field("role"),
            field("ordinal"),
            field("run_id"),
            field("copy")
        ));
    }
    Ok(Exit::Success)
}
