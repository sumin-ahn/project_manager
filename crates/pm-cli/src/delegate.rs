//! `pm delegate` 평면 실행 본체 (Python `cli/delegate_run.main` 의 위임 갈래).
//!
//! 차례: 인자 → `--cwd` 실경로·뿌리 → Ctrl+C 처리기 → 슬롯 `.git` 확인(git 0) → `--cwd` 저장소 확인 → 소유 PM 홈 → 진입 홈 대조 →
//! local.conf → 위임 스위치 → 매핑·대체·추론 값 → cold 재투입 → 대체 건너뜀 → 프롬프트 파일 → 첨부 → 준비 → (넘김 경계) 프롬프트
//! 합성 → 이어 가기 계획 → 출처 줄 → argv·시간 예산·상한 안내 → touches 겹침 → dry-run → 범위 감시 시작 → 넘김 → 시도 흐름 → 끝
//! 정리(범위 판정 보고, 돌려받기). 넘김 앞에서 끝나는 길은 모두 예약을 환불한다. Ctrl+C 깃발이 섰으면 어느 갈래로 끝나든 종료는
//! 130 이고 이 판단은 맨 바깥(`run_delegate`) 한 곳에서 한다.
//!
//! Python 판과 다른 점(설계 12장): 모르는 `delegate.enabled` 값은 dry-run 에서도 오류(D1), `.git` 없는 대여 슬롯은 git 앞에서
//! 엔진 오류(D2), 프롬프트 파일 상태 확인의 없음 밖 실패는 엔진 오류(D4), Ctrl+C 는 한 줄 글과 종료 130(D5), 이어 가기 기록 손상은
//! 오류(D8), 끝 범위 판정이 실패해도 돌려받기를 한 뒤 그 오류로 끝(D9), 재지정 확인과 local.conf 분기 경고는 없음(D10·D11),
//! touches 꼴 오류와 겹침 계산 실패는 오류(D15).

use crate::delegate_cli::{usage_error, DelegateCommand, RunArgs};
use crate::report_parse_error;
use pm_core::conf_schema::TIERED_ROLES;
use pm_core::delegate_errors::DelegateError;
use pm_core::delegate_rounds::{ClusterCopyPlan, TicketCopyPlan};
use pm_core::delegate_run_rules::{
    delegate_enabled, read_tmp_harness, AttachedRaw, ResumePlan, DELEGATE_ENABLED_KEY, READ_ROLES, WRITE_ROLES,
};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::git_policy::has_grant_line;
use pm_infra::ctx::Ctx;
use pm_infra::delegate_cluster_review::{
    build_cluster_review_prompt, cluster_review_prompt, cluster_review_sources, prepare_cluster_review, ClusterReviewSources,
};
use pm_infra::delegate_collect::{collect_cluster_copy, collect_ticket_copy};
use pm_infra::delegate_config::{
    resolve_delegate, resolve_fallback, resolved_delegate_profile, runnable, validate_reasoning, Resolved,
};
use pm_infra::delegate_copy_store::{CopyCwd, CopyError};
use pm_infra::delegate_execute::{
    cwd_in_git_repo, delegation_collect_failure_message, execute_and_collect, fail_loud, harness_cap_advisory, local_conf_path,
    native_advisory, refund_unhanded_copy, report_cluster_collect, resolve_resume_plan, resolve_timeout, Execution, FlowEnd, Target,
};
use pm_infra::delegate_prepare::{prepare_ticket_copy, PrepareRequest};
use pm_infra::delegate_prompt::{role_preamble, round_copy_preamble};
use pm_infra::delegate_raw::{append_attached_raw, cold_reinjection_record, cold_reinjection_rejection, resolve_attached_raw};
use pm_infra::delegate_scope_audit::{
    begin_scope_audit, claimed_touch_overlaps, format_touch_overlap_warning, overlap_touch_paths, report_scope_audit,
};
use pm_infra::harness::contract::{perm_kind, ListingCtx, ModelListings};
use pm_infra::harness::delegate_env::harness_timeout_budget;
use pm_infra::harness::delegate_run::{RealLaunchers, Runtime};
use pm_infra::harness::delegate_transport::{
    apply_workspace_git_dirs, build_target_argv, predict_read_tmp_paths, retarget_exec_root_preamble,
};
use pm_infra::harness::watchdog::HARNESS_CAP_MARGIN_SEC;
use pm_infra::out::Out;
use pm_infra::paths::{display, display_typed, home_at, owns_real_board, resolve_lenient, resolve_pm_home_for_repo};
use pm_infra::process::{InterruptGuard, SystemClock};
use pm_infra::stores::local_config;
use pm_infra::worktree_pool::slot_worktree_at;
use pm_core::platform::Os;
use pm_pycompat::pyfmt::py_strip;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const PM_DIR_NAME: &str = ".project_manager";
const OPENCODE: &str = "opencode";
const CLI_OVERRIDE_SOURCE: &str = "cli-override";
const LOCAL_CONF_SOURCE: &str = "local-conf";
/// 위임 라운드 사본을 준비하는 역할(묶음 밖). 추가 리뷰어와 researcher 는 사본을 쓰지 않고, code-reviewer 는 묶음으로만 온다.
const COPY_PREPARE_ROLES: [&str; 2] = ["developer", "architect"];
const INTERRUPTED_BEFORE_LAUNCH: &str = "오류: 위임 중단(Ctrl+C) — 하네스를 띄우기 전에 멈췄습니다.";

/// `pm delegate …` 실행.
pub(crate) fn run_delegate(ctx: &Ctx, command: &DelegateCommand) -> Result<Exit, PmError> {
    match command {
        DelegateCommand::Run(args) => run_flat(ctx, args),
        DelegateCommand::Sub(sub) => crate::delegate_sub::run_delegate_sub(ctx, sub),
    }
}

/// 엔진 오류·거절 글을 표준 오류에.
fn print_error(out: &Out, error: &PmError) {
    match error {
        PmError::Reject(text) => out.err_line(text),
        PmError::Engine(error) => {
            out.flush();
            for line in error.lines() {
                out.err_line(&line);
            }
        }
    }
}

/// 첫 단계(`--cwd` 실경로·뿌리)와 처리기 걸기, 그리고 깃발이 섰으면 어느 갈래든 130 으로 끝내는 맨 바깥 판단.
fn run_flat(ctx: &Ctx, args: &RunArgs) -> Result<Exit, PmError> {
    let cwd = match resolve_lenient(&args.cwd) {
        Ok(cwd) => cwd,
        Err(error) => {
            ctx.out.err_line(&format!("오류: --cwd 실경로 해소 실패: {}: {}: {}", display(&args.cwd), error.kind, error.detail));
            return Ok(Exit::Rejected);
        }
    };
    if cwd.parent().is_none() {
        return Ok(report_parse_error(
            &usage_error("--cwd 는 파일시스템 루트일 수 없다(작업공간 절대경로 요구·containment 우회 차단)."),
            ctx.out,
        ));
    }
    let guard = InterruptGuard::install().map_err(|error| EngineError::new(pm_infra::fs::OS_ERROR_KIND, error.to_string()))?;
    let result = run_checked(ctx, args, &cwd, &guard);
    if !guard.interrupted() {
        return result;
    }
    if let Err(error) = &result {
        print_error(ctx.out, error);
    }
    Ok(Exit::Interrupted)
}

/// 넘김 앞에서 정한 값.
struct Plan {
    role: String,
    tier: &'static str,
    primary: Target,
    fallback: Option<Target>,
    fallback_skip: Option<String>,
    profile_source: &'static str,
    conf: Vec<(String, String)>,
    conf_path: PathBuf,
    config_repo: PathBuf,
    output_dir: Option<PathBuf>,
    prompt_file: PathBuf,
    task_text: String,
    attached: Option<AttachedRaw>,
}

/// 준비 단계의 자리.
#[derive(Default)]
struct Seats {
    ticket_copy: Option<TicketCopyPlan>,
    cluster_plan: Option<ClusterCopyPlan>,
    cluster_sources: Option<ClusterReviewSources>,
}

impl Seats {
    fn refund_targets(&self) -> Vec<&TicketCopyPlan> {
        match (&self.cluster_plan, &self.ticket_copy) {
            (Some(plan), _) => plan.rounds.iter().collect(),
            (None, Some(seat)) => vec![seat],
            (None, None) => Vec::new(),
        }
    }
}

fn target(resolved: &Resolved) -> Target {
    Target { harness: resolved.harness.clone(), model: resolved.model.clone(), reasoning: resolved.reasoning.clone() }
}

fn conf_failure(out: &Out, error: &DelegateError, conf_path: &Path) -> Exit {
    out.err_line(&format!("오류: {error}\n  · local.conf: {}", display(conf_path)));
    Exit::Rejected
}

/// 단계 3~26.
fn run_checked(ctx: &Ctx, args: &RunArgs, cwd: &Path, guard: &InterruptGuard) -> Result<Exit, PmError> {
    let out = ctx.out;
    // 슬롯 `.git` 확인은 git 앞(git 0). 그다음 저장소 확인과 뿌리 해소가 같은 git 조회를 한 번 쓴다.
    slot_worktree_at(cwd).map_err(CopyError::from)?;
    if !cwd_in_git_repo(ctx.git, cwd)? {
        out.err_line(&format!(
            "오류: --cwd 는 git 저장소 루트이거나 그 하위여야 합니다: {}\n  광범위 경로(홈 디렉토리 등 non-repo)는 신뢰 작업공간이 아닙니다 — worktree/repo 를 \
             지정하세요.",
            display(cwd)
        ));
        return Ok(Exit::Rejected);
    }
    let cwd_repo = CopyCwd::resolve(ctx, cwd)?;
    let config_repo = match resolve_pm_home_for_repo(cwd_repo.repo_root()) {
        Ok(path) => path,
        Err(pm_infra::paths::PathError::TargetRepo(error)) => {
            out.err_line(&format!("오류: --cwd 소유 PM 홈 해소 실패 — {}", error.0));
            return Ok(Exit::Rejected);
        }
        Err(pm_infra::paths::PathError::Engine(error)) => return Err(error.into()),
        Err(pm_infra::paths::PathError::PmHome(_)) => unreachable!("resolve_pm_home_for_repo 는 PM 홈 해소 실패를 TargetRepo 로 바꾼다"),
    };
    let owner_board = home_at(&config_repo, None, None)?.board_root;
    let home = home_at(&ctx.home.root, Some(&config_repo), Some(&owner_board))?;
    let ctx = &Ctx { home, cwd: ctx.cwd, env: ctx.env, git: ctx.git, out: ctx.out, clock: ctx.clock };
    let engine_root = resolve_lenient(&ctx.home.root)?;
    let owner_root = resolve_lenient(&config_repo)?;
    if args.ticket.is_some() && owns_real_board(&ctx.home.root.join(PM_DIR_NAME))? && engine_root != owner_root {
        out.err_line(&format!(
            "오류: 실행 엔진 board와 --cwd 소유 PM 홈이 다릅니다 — 같은 ticket id를 다른 board에서 읽을 수 없어 중단합니다: engine={} owner={}",
            display(&engine_root),
            display(&owner_root)
        ));
        return Ok(Exit::Rejected);
    }
    let conf_path = local_conf_path(&ctx.home)?;
    let conf = match local_config(&ctx.home) {
        Ok(conf) => conf,
        Err(error) => {
            out.err_line(&format!(
                "오류: 해소된 local.conf 읽기 실패 — 호출 전에 중단합니다: {} ({}: {error})",
                display(&conf_path),
                error.type_name()
            ));
            return Ok(Exit::Rejected);
        }
    };
    match delegate_enabled(&conf) {
        Err(error) => return Ok(conf_failure(out, &error, &conf_path)),
        Ok(false) if !args.dry_run => {
            out.err_line(&format!(
                "위임이 꺼져 있습니다 — 채널(native/cross) 무관 (local.conf: {} · {DELEGATE_ENABLED_KEY}=false).\n켜기: local.conf 에서 \
                 `{DELEGATE_ENABLED_KEY}=true` (또는 그 줄을 지우면 기본 허용). 미리보기는 `--dry-run`.",
                display(&conf_path)
            ));
            return Ok(Exit::Unsuccessful);
        }
        Ok(_) => {}
    }
    let tier = match args.tier.as_deref() {
        Some("hard") if TIERED_ROLES.contains(&args.role.as_str()) => "hard",
        _ => "normal",
    };
    let cli_override = args.harness.as_deref().is_some_and(|value| !value.is_empty()) && args.model.as_deref().is_some_and(|value| !value.is_empty());
    let profile_source = if cli_override { CLI_OVERRIDE_SOURCE } else { LOCAL_CONF_SOURCE };
    let primary = match resolve_delegate(&conf, &args.role, tier, args.harness.as_deref(), args.model.as_deref(), args.reasoning.as_deref()).and_then(runnable) {
        Ok(resolved) => resolved,
        Err(error) => return Ok(conf_failure(out, &error, &conf_path)),
    };
    let mut fallback = match resolve_fallback(&conf, &args.role, tier).and_then(|fallback| fallback.map(runnable).transpose()) {
        Ok(fallback) => fallback,
        Err(error) => return Ok(conf_failure(out, &error, &conf_path)),
    };
    let mut listings = ModelListings::new();
    let pathext = ctx.env.get("PATHEXT")?.map(str::to_string);
    let listing = ListingCtx { listings: RefCell::new(&mut listings), env: ctx.env, base: ctx.cwd, clock: Arc::new(SystemClock), interrupt: Some(guard) };
    let mut checks = vec![&primary];
    checks.extend(fallback.as_ref());
    for resolved in checks {
        if let Err(error) = validate_reasoning(ctx, &resolved.harness, resolved.reasoning.as_deref(), &resolved.model, cwd, &listing)? {
            return Ok(conf_failure(out, &error, &conf_path));
        }
    }
    let output_dir = args.output_dir.clone();
    if let Some(ticket) = args.ticket.as_deref() {
        if WRITE_ROLES.contains(&args.role.as_str()) && args.resume_from.is_none() && !args.dry_run && args.fresh.is_none() {
            if let Some(record) = cold_reinjection_record(&ctx.home, ticket, &args.role, output_dir.as_deref(), out)? {
                let record_id = pm_pycompat::pyjson::py_str_value(record.get("id"));
                return Ok(fail_loud(out, &cold_reinjection_rejection(ticket, &args.role, &primary.harness, &record_id)));
            }
        }
    }
    let mut fallback_skip = None;
    if let Some(candidate) = &fallback {
        if cli_override {
            fallback_skip = Some("CLI 완전지정(--harness/--model)은 설정 미참조 원자 override — 설정한 대체 하네스·모델을 쓰지 않는다".to_string());
        } else if (candidate.harness.as_str(), candidate.model.as_str()) == (primary.harness.as_str(), primary.model.as_str()) {
            fallback_skip = Some(format!(
                "대체 하네스·모델 tuple 이 primary 와 동일({}/{}) — 한도 소진된 같은 채널 재타격 금지",
                primary.harness, primary.model
            ));
        }
        if fallback_skip.is_some() {
            fallback = None;
        }
    }
    let prompt_file = args.prompt_file.clone().unwrap_or_default();
    let mut task_text = String::new();
    if args.cluster.is_none() {
        let located = ctx.cwd.join(&prompt_file);
        if !pm_infra::fs::is_file(&located).map_err(EngineError::from)? {
            out.err_line(&format!("오류: --prompt-file 이 없음: {}", display_typed(&prompt_file)));
            return Ok(Exit::Rejected);
        }
        let read_target = resolve_lenient(&located)?;
        task_text = match pm_infra::fs::read_text(&read_target) {
            Ok(text) => text,
            Err(error) => {
                out.err_line(&format!("오류: --prompt-file 읽기 실패: {error}"));
                return Ok(Exit::Rejected);
            }
        };
    }
    let attached = match resolve_attached_raw(&ctx.home, args.attach_raw.as_deref(), output_dir.as_deref())? {
        Ok(attached) => attached,
        Err(error) => return Ok(fail_loud(out, &format!("오류: {error}"))),
    };
    if has_grant_line(&task_text) || attached.as_ref().is_some_and(|attached| has_grant_line(&attached.reply)) {
        out.err_line("오류: 넘길 글에 1회 허용 줄이 들어 있다. 허용은 사용자가 PM 세션의 입력창에 직접 적는다. 그 줄을 빼고 다시 부른다.");
        return Ok(Exit::Rejected);
    }
    if args.cluster.is_none() {
        task_text = append_attached_raw(&task_text, attached.as_ref());
    }
    let plan = Plan {
        role: args.role.clone(),
        tier,
        primary: target(&primary),
        fallback: fallback.as_ref().map(target),
        fallback_skip,
        profile_source,
        conf,
        conf_path,
        config_repo: owner_root,
        output_dir,
        prompt_file,
        task_text,
        attached,
    };
    let launch = Launch { pathext: pathext.as_deref(), guard };
    if guard.interrupted() {
        return Ok(interrupted_before_launch(out));
    }
    let seats = match prepare(ctx, args, &plan, &cwd_repo)? {
        Ok(seats) => seats,
        Err(exit) => return Ok(exit),
    };
    let mut handed_off = false;
    let result = run_prepared(ctx, args, &plan, cwd, &cwd_repo, &seats, &launch, &mut handed_off);
    if handed_off {
        return result;
    }
    refund_unhanded(ctx, &seats, &cwd_repo, result)
}

/// 실제 실행기 값.
struct Launch<'a> {
    pathext: Option<&'a str>,
    guard: &'a InterruptGuard,
}

fn interrupted_before_launch(out: &Out) -> Exit {
    fail_loud(out, INTERRUPTED_BEFORE_LAUNCH);
    Exit::Interrupted
}

/// 넘김 앞에서 끝난 길의 환불. 원래 실패가 엔진 오류면 그 줄을 먼저 쓰고, 환불이 실패하면 그 실패로 끝난다.
fn refund_unhanded(ctx: &Ctx, seats: &Seats, cwd_repo: &CopyCwd, result: Result<Exit, PmError>) -> Result<Exit, PmError> {
    let targets = seats.refund_targets();
    if targets.is_empty() {
        return result;
    }
    let mut pending = Some(result);
    for seat in targets {
        if let Err(refund) = refund_unhanded_copy(ctx, seat, cwd_repo) {
            if let Some(Err(original)) = pending.take() {
                print_error(ctx.out, &original);
            }
            return Err(refund);
        }
    }
    pending.expect("환불 전 결과")
}

/// 단계 14 — 준비. 거절이면 `fail_loud` 의 종료 값(예약 없음).
fn prepare(ctx: &Ctx, args: &RunArgs, plan: &Plan, cwd_repo: &CopyCwd) -> Result<Result<Seats, Exit>, PmError> {
    let out = ctx.out;
    let mut seats = Seats::default();
    if let Some(cluster) = args.cluster.as_deref() {
        let focus = args.focus.as_deref();
        let prepared = if args.dry_run {
            let owner = home_at(&plan.config_repo, None, None)?;
            let owner_ctx = Ctx { home: owner, cwd: ctx.cwd, env: ctx.env, git: ctx.git, out: ctx.out, clock: ctx.clock };
            cluster_review_sources(&owner_ctx, cluster, cwd_repo, focus).map(|sources| (sources, None))
        } else {
            prepare_cluster_review(ctx, cluster, cwd_repo, focus, Some(std::process::id()), None).map(|(sources, plan)| (sources, Some(plan)))
        };
        match prepared {
            Ok((sources, cluster_plan)) => {
                seats.ticket_copy = cluster_plan.as_ref().and_then(|plan| plan.rounds.first().cloned());
                seats.cluster_plan = cluster_plan;
                seats.cluster_sources = Some(sources);
            }
            Err(CopyError::Delegate(error)) => return Ok(Err(fail_loud(out, &format!("오류: 묶음 리뷰 준비 실패: {error}")))),
            Err(CopyError::Pm(error)) => return Err(error),
        }
    } else if let (false, Some(ticket)) = (args.dry_run, args.ticket.as_deref()) {
        if COPY_PREPARE_ROLES.contains(&args.role.as_str()) {
            let request = PrepareRequest { role: &args.role, cwd: cwd_repo, owner_pid: Some(std::process::id()), reopen_ordinal: None };
            match prepare_ticket_copy(ctx, ticket, &request) {
                Ok(seat) => seats.ticket_copy = Some(seat),
                Err(CopyError::Delegate(error)) => return Ok(Err(fail_loud(out, &format!("오류: 위임 티켓 라운드 준비 실패: {error}")))),
                Err(CopyError::Pm(error)) => return Err(error),
            }
        }
    }
    Ok(Ok(seats))
}

/// 단계 15~26(넘김 경계 안). `handed_off` 는 시도 흐름 바로 앞 한 곳에서만 참이 된다.
#[allow(clippy::too_many_arguments)]
fn run_prepared(
    ctx: &Ctx,
    args: &RunArgs,
    plan: &Plan,
    cwd: &Path,
    cwd_repo: &CopyCwd,
    seats: &Seats,
    launch: &Launch,
    handed_off: &mut bool,
) -> Result<Exit, PmError> {
    let out = ctx.out;
    let role = plan.role.as_str();
    let (harness, model, reasoning) = (plan.primary.harness.as_str(), plan.primary.model.as_str(), plan.primary.reasoning.as_deref());
    let tree = cwd_repo.repo_root();
    let (task_text, prompt) = match &seats.cluster_sources {
        Some(sources) => (
            append_attached_raw(&build_cluster_review_prompt(ctx, sources, tree)?, plan.attached.as_ref()),
            append_attached_raw(&cluster_review_prompt(ctx, sources, tree, seats.cluster_plan.as_ref())?, plan.attached.as_ref()),
        ),
        None => {
            let mut preamble = role_preamble(role).map_err(EngineError::from)?;
            if let Some(note) = round_copy_preamble(seats.ticket_copy.as_ref(), None) {
                preamble.push('\n');
                preamble.push_str(&note);
            }
            (plan.task_text.clone(), format!("{preamble}\n\n{}", plan.task_text))
        }
    };
    let resume = resolve_resume_plan(ctx, args.resume_from.as_deref(), harness, role, &task_text, plan.output_dir.as_deref())?;
    out.err_line(&format!(
        "[pm-delegate] config provenance: local_conf={} · pm_home={} · source={} · resolved_profile={}",
        display(&plan.conf_path),
        display(&plan.config_repo),
        plan.profile_source,
        resolved_delegate_profile(harness, model, reasoning)
    ));
    let session = resume.as_ref().map(|resume| resume.session_id.as_str());
    let argv_display = build_target_argv(harness, model, reasoning, role, cwd, Some(&plan.prompt_file), session).map_err(EngineError::from)?;
    let timeout = resolve_timeout(&ctx.home, args.timeout, &plan.conf, harness)?;
    let fallback_timeout = match &plan.fallback {
        Some(fallback) => resolve_timeout(&ctx.home, args.timeout, &plan.conf, &fallback.harness)?,
        None => timeout,
    };
    let primary_budget = harness_timeout_budget(&ctx.home, ctx.env, harness, timeout)?;
    let mut execution_budget = primary_budget;
    if resume.is_some() {
        execution_budget += primary_budget;
    }
    let fallback_budget = match &plan.fallback {
        Some(fallback) => Some(harness_timeout_budget(&ctx.home, ctx.env, &fallback.harness, fallback_timeout)?),
        None => None,
    };
    execution_budget += fallback_budget.unwrap_or(0);
    if let Some(warning) = harness_cap_advisory(ctx, execution_budget)? {
        out.err_line(&warning);
    }
    let mut overlaps = Vec::new();
    if let (Some(ticket), true) = (args.ticket.as_deref(), WRITE_ROLES.contains(&role)) {
        overlaps = claimed_touch_overlaps(ctx, ticket, &plan.config_repo, tree)?;
        if let Some(warning) = format_touch_overlap_warning(ticket, &overlaps) {
            out.err_line(&warning);
        }
    }
    if args.dry_run {
        let preview = Preview { plan, seats, cwd, primary_budget, fallback_budget, resume: resume.as_ref(), prompt: &prompt };
        return dry_run(ctx, args, &preview, argv_display);
    }
    let mut audit = begin_scope_audit(ctx, args.ticket.as_deref(), cwd, &plan.config_repo)?;
    if !overlaps.is_empty() {
        audit.overlap_paths = overlap_touch_paths(&overlaps);
    }
    // 띄우기 전 마지막 깃발 확인 — 범위 감시 시작 중에 선 깃발도 넘김 앞이라 환불로 끝난다.
    if launch.guard.interrupted() {
        return Ok(interrupted_before_launch(out));
    }
    out.err_line(&format!("하네스 {harness}(model={model}) 실행 중 (유료 호출)."));
    if let Some(advisory) = native_advisory(ctx.env, harness, role) {
        out.err_line(&advisory);
    }
    *handed_off = true;
    let ticket = args.ticket.clone().or_else(|| resume.as_ref().and_then(|resume| resume.ticket.clone()));
    let fresh_reason = args.fresh.as_deref().map(py_strip);
    let base_rev = Some(audit.before.head.as_str()).filter(|head| !head.is_empty());
    let execution = Execution {
        role,
        primary: &plan.primary,
        fallback: plan.fallback.as_ref(),
        fallback_skip: plan.fallback_skip.as_deref(),
        cwd,
        prompt: &prompt,
        timeout,
        fallback_timeout,
        output_dir: plan.output_dir.as_deref(),
        local_conf_path: &plan.conf_path,
        profile_source: plan.profile_source,
        resume: resume.as_ref(),
        ticket: ticket.as_deref(),
        fresh_reason,
        base_rev,
        ticket_copy: seats.ticket_copy.as_ref(),
        cluster_plan: seats.cluster_plan.as_ref(),
    };
    let launchers = RealLaunchers { pathext: launch.pathext, base: ctx.cwd, clock: Arc::new(SystemClock) };
    let mut log = |line: &str| out.err_line(line);
    let mut rt = Runtime { launchers: &launchers, clock: &SystemClock, interrupt: Some(launch.guard), log: &mut log };
    let flow = execute_and_collect(ctx, &execution, &mut rt);
    let scope = report_scope_audit(ctx, &audit, role);
    let collect = collect_seats(ctx, seats, cwd_repo);
    merge_end(out, flow, scope, collect)
}

/// 돌려받기 결과 — 거절이면 남은 자리, 엔진 오류면 그 오류.
enum CollectEnd {
    Done,
    Refused { error: DelegateError, residue: PathBuf },
    Failed(PmError),
}

/// 단계 26 의 돌려받기(사본이 있을 때만).
fn collect_seats(ctx: &Ctx, seats: &Seats, cwd_repo: &CopyCwd) -> CollectEnd {
    let Some(seat) = &seats.ticket_copy else { return CollectEnd::Done };
    let outcome = match &seats.cluster_plan {
        Some(plan) => collect_cluster_copy(ctx, &plan.run_dir, cwd_repo)
            .and_then(|outcomes| report_cluster_collect(ctx.out, &outcomes).map_err(CopyError::Delegate))
            .map_err(|error| (error, plan.run_dir.clone())),
        None => collect_ticket_copy(ctx, &seat.path, cwd_repo)
            .map(|result| {
                ctx.out.err_line(&format!(
                    "[pm-delegate] ticket collect: {} · sync_ready={} · copy={}",
                    if result.changed { "applied" } else { "unchanged" },
                    result.sync_ready,
                    display(&seat.path)
                ))
            })
            .map_err(|error| (error, seat.path.clone())),
    };
    match outcome {
        Ok(()) => CollectEnd::Done,
        Err((CopyError::Delegate(error), residue)) => CollectEnd::Refused { error, residue },
        Err((CopyError::Pm(error), _)) => CollectEnd::Failed(error),
    }
}

/// 끝 정리 결과 합치기(설계 5.3절, 원래 실패를 가리지 않음). 깃발은 맨 바깥이 본다.
fn merge_end(out: &Out, flow: Result<FlowEnd, PmError>, scope: Result<(), EngineError>, collect: CollectEnd) -> Result<Exit, PmError> {
    let flow = match flow {
        Err(error) => {
            match collect {
                CollectEnd::Refused { error: refusal, residue } => {
                    let shown = match &error {
                        PmError::Engine(engine) => format!("{}: {}", engine.kind, engine.detail),
                        PmError::Reject(text) => format!("Reject: {text}"),
                    };
                    out.err_line(&format!("오류: 위임 실행 예외도 그대로 전파합니다: {shown}"));
                    fail_loud(out, &delegation_collect_failure_message(&refusal.to_string(), &residue));
                }
                CollectEnd::Failed(collect_error) => print_error(out, &collect_error),
                CollectEnd::Done => {}
            }
            if let Err(scope_error) = scope {
                print_error(out, &scope_error.into());
            }
            return Err(error);
        }
        Ok(flow) => flow,
    };
    let exit = match flow {
        FlowEnd::Exit(exit) => exit,
        FlowEnd::Interrupted { raw_path } => {
            let message = match raw_path {
                Some(raw) => format!("오류: 위임 중단(Ctrl+C) — 하네스 프로세스 트리를 끊었습니다(raw 기록은 마감하지 않습니다). raw: {}", display(&raw)),
                None => INTERRUPTED_BEFORE_LAUNCH.to_string(),
            };
            fail_loud(out, &message);
            Exit::Interrupted
        }
    };
    match (scope, collect) {
        (Err(scope_error), CollectEnd::Refused { error, residue }) => {
            fail_loud(out, &delegation_collect_failure_message(&error.to_string(), &residue));
            Err(scope_error.into())
        }
        (Err(scope_error), CollectEnd::Failed(collect_error)) => {
            print_error(out, &collect_error);
            Err(scope_error.into())
        }
        (Err(scope_error), CollectEnd::Done) => Err(scope_error.into()),
        (Ok(()), CollectEnd::Refused { error, residue }) => Ok(fail_loud(out, &delegation_collect_failure_message(&error.to_string(), &residue))),
        (Ok(()), CollectEnd::Failed(collect_error)) => Err(collect_error),
        (Ok(()), CollectEnd::Done) => Ok(exit),
    }
}

/// dry-run 출력의 입력.
struct Preview<'a> {
    plan: &'a Plan,
    seats: &'a Seats,
    cwd: &'a Path,
    primary_budget: u64,
    fallback_budget: Option<u64>,
    resume: Option<&'a ResumePlan>,
    prompt: &'a str,
}

/// `_dry_run_harness_annotations(harness, fallback_harness)` — 예산 꼬리말과 opencode 전달 안내.
fn dry_run_harness_annotations(harness: &str, fallback_harness: Option<&str>) -> (&'static str, Option<&'static str>) {
    let budget_note = if harness == OPENCODE || fallback_harness == Some(OPENCODE) { " · opencode 는 첫-이벤트 워치독 재시도분 포함" } else { "" };
    let transport_note = (harness == OPENCODE).then_some(
        "  (opencode: 실행 시 합성 프롬프트를 작업 폴더 하위 .project_manager/.local/delegate/의 0600 임시 파일로 --file 전달)",
    );
    (budget_note, transport_note)
}

/// 단계 22 — 미리보기(부작용 없음), 종료 0.
fn dry_run(ctx: &Ctx, args: &RunArgs, preview: &Preview, argv: Vec<String>) -> Result<Exit, PmError> {
    let out = ctx.out;
    let plan = preview.plan;
    let role = plan.role.as_str();
    let (harness, model) = (plan.primary.harness.as_str(), plan.primary.model.as_str());
    let shown = |reasoning: Option<&str>| reasoning.unwrap_or("None").to_string();
    out.line("=== [dry-run] pm delegate 미리보기 (미실행) ===");
    out.line(&format!("role: {role} · tier: {} · 권한 기준: {}", plan.tier, perm_kind(role)));
    if let Some(sources) = &preview.seats.cluster_sources {
        let review = &sources.review;
        out.line(&format!("리뷰 대상: {} 멤버 {}건 ({})", review.cluster, review.members.len(), review.members.join(", ")));
        let short: String = review.merge_base.chars().take(12).collect();
        out.line(&format!("리뷰 입력: {} 와 {} 의 merge-base({short}) 이후 · 변경 파일 {}건", review.base_branch, review.branch, review.paths.len()));
        out.line("리뷰 라운드 자리: dry-run 은 만들지 않는다(실행 시 준비·부작용 0 계약)");
    }
    out.line(&format!("해소: harness={harness} model={model} reasoning={}", shown(plan.primary.reasoning.as_deref())));
    match (&plan.fallback_skip, &plan.fallback) {
        (Some(skip), _) => out.line(&format!("대체 동작: 안 함 — {skip}")),
        (None, None) => out.line("대체 하네스·모델: 미설정 (인프라 실패 시 기존 fail-loud)"),
        (None, Some(fallback)) => {
            let fallback_budget = preview.fallback_budget.unwrap_or(0);
            let (note, _) = dry_run_harness_annotations(harness, Some(&fallback.harness));
            out.line(&format!(
                "대체 하네스·모델: harness={} model={} reasoning={} (인프라 실패에만 1회)",
                fallback.harness,
                fallback.model,
                shown(fallback.reasoning.as_deref())
            ));
            out.line(&format!(
                "대체 동작 시간 예산: 최악 primary {}s + 대체 하네스 {fallback_budget}s = {}s (두 번째 대체 동작 없음{note})",
                preview.primary_budget,
                preview.primary_budget + fallback_budget
            ));
            out.line(&format!(
                "  (실행+정리 예산 — 부모 wait/pipe drain을 startup 재시도마다 산입; 진단·raw 출력 기록 여유 {HARNESS_CAP_MARGIN_SEC}s는 호출층 상한에 별도)"
            ));
        }
    }
    out.line(&format!("cwd: {}", display(preview.cwd)));
    let read_tmp = read_tmp_harness(harness).ok_or_else(|| EngineError::new(DelegateError::TYPE_NAME, format!("모르는 하네스: {harness}")))?;
    let argv = apply_workspace_git_dirs(ctx, argv, read_tmp.argv_mode, preview.cwd)?.map_err(EngineError::from)?;
    out.line(&format!("argv: {}", argv.join(" ")));
    if let (_, Some(note)) = dry_run_harness_annotations(harness, None) {
        out.line(note);
    }
    if args.resume_from.is_some() {
        out.line(&match preview.resume {
            None => "세션 재사용: 미적용 — fresh + full payload (사유는 stderr 안내)".to_string(),
            Some(resume) => format!(
                "세션 재사용: session_id={} · raw 출력 기록 항목={} · 차이 payload 전달 (세션 불일치 시 fresh 재실행 1회 = primary 예산 {}s 추가)",
                resume.session_id, resume.record_id, preview.primary_budget
            ),
        });
    }
    out.line("--- 합성 프롬프트 ---");
    let mut prompt = preview.resume.map_or(preview.prompt, |resume| resume.change_prompt.as_str()).to_string();
    if READ_ROLES.contains(&role) && read_tmp.retarget_exec_root {
        let (exec_root, writable) = predict_read_tmp_paths(&ctx.home, harness)?;
        let note = retarget_exec_root_preamble(Os::CURRENT, preview.cwd, &exec_root, &writable).map_err(EngineError::from)?;
        prompt = format!("{prompt}\n\n{note}");
    }
    out.line(&prompt);
    out.line("=== [dry-run] 위임 호출 생략 ===");
    Ok(Exit::Success)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_infra::out::{Encoding, Sink};
    use std::rc::Rc;

    #[derive(Clone, Default)]
    struct Memory(Rc<RefCell<Vec<u8>>>);

    impl std::io::Write for Memory {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn merged(flow: Result<FlowEnd, PmError>, scope: Result<(), EngineError>, collect: CollectEnd) -> (Result<Exit, PmError>, String) {
        let err = Memory::default();
        let sink = |memory: &Memory| Sink { writer: Box::new(memory.clone()), terminal: false, encoding: Encoding::Utf8 };
        let out = Out::new(sink(&Memory::default()), sink(&err));
        let result = merge_end(&out, flow, scope, collect);
        out.flush();
        let text = String::from_utf8(err.0.borrow().clone()).unwrap();
        (result, text)
    }

    fn refused() -> CollectEnd {
        CollectEnd::Refused { error: DelegateError::new("거부"), residue: PathBuf::from("/c") }
    }

    fn scope_error() -> EngineError {
        EngineError::new("DelegateScopeError", "판정 실패")
    }

    /// D9 — 끝 범위 판정이 실패해도 돌려받기는 이미 돌았고(합치기 입력), 그 거부 복구 글을 쓴 뒤 판정 오류로 끝난다. Python
    /// `test_scope_audit_report_failure_fails_delegation` 을 바꿔 옮김(Python 은 돌려받기를 건너뜀).
    #[test]
    fn report_failure_still_collects() {
        let (result, err) = merged(Ok(FlowEnd::Exit(Exit::Success)), Err(scope_error()), refused());
        assert!(matches!(result, Err(PmError::Engine(ref error)) if error.kind == "DelegateScopeError"));
        assert!(err.starts_with("오류: 위임 종료 ticket collect 실패 — ") && err.contains("copy=/c · 거부"), "{err}");
        let (result, err) = merged(Ok(FlowEnd::Exit(Exit::Success)), Err(scope_error()), CollectEnd::Done);
        assert!(result.is_err() && err.is_empty());
    }

    /// 5.3절 합치기 — 돌려받기 거부는 종료 0 을 1 로, 시도 흐름 오류는 두 원인을 모두 쓰고 그 오류로, 시도 중 Ctrl+C 는 130.
    #[test]
    fn end_merge_keeps_every_cause() {
        let (result, err) = merged(Ok(FlowEnd::Exit(Exit::Success)), Ok(()), refused());
        assert_eq!(result.unwrap(), Exit::Rejected);
        assert!(err.ends_with(&format!("{}\n", pm_core::delegate_run_rules::NO_SILENT_SUBSTITUTE_NOTE)));
        let flow_error = PmError::Engine(EngineError::new("OS 오류", "디스크"));
        let (result, err) = merged(Err(flow_error), Err(scope_error()), refused());
        assert!(matches!(result, Err(PmError::Engine(ref error)) if error.kind == "OS 오류"));
        assert!(err.starts_with("오류: 위임 실행 예외도 그대로 전파합니다: OS 오류: 디스크\n오류: 위임 종료 ticket collect 실패 — "), "{err}");
        assert!(err.contains("DelegateScopeError: 판정 실패"), "{err}");
        let (result, err) = merged(Ok(FlowEnd::Interrupted { raw_path: Some(PathBuf::from("/r")) }), Ok(()), CollectEnd::Done);
        assert_eq!(result.unwrap(), Exit::Interrupted);
        assert!(err.starts_with("오류: 위임 중단(Ctrl+C) — 하네스 프로세스 트리를 끊었습니다(raw 기록은 마감하지 않습니다). raw: /r\n"), "{err}");
        let (result, _) = merged(Ok(FlowEnd::Exit(Exit::Rejected)), Ok(()), CollectEnd::Done);
        assert_eq!(result.unwrap(), Exit::Rejected);
    }

    /// `_dry_run_harness_annotations` — opencode 가 한쪽이라도 있으면 예산 꼬리말, primary 가 opencode 면 전달 안내.
    #[test]
    fn dry_run_annotations_follow_opencode() {
        assert_eq!(dry_run_harness_annotations("codex", None), ("", None));
        assert_eq!(dry_run_harness_annotations("codex", Some("opencode")).0, " · opencode 는 첫-이벤트 워치독 재시도분 포함");
        assert!(dry_run_harness_annotations("opencode", None).1.unwrap().starts_with("  (opencode: 실행 시 합성 프롬프트를"));
    }
}
