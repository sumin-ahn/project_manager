//! `pm additional-reviewer` 명령 흐름 (Python `cli/additional_reviewer.main`): 검사 차례, 슬롯 확인, 대상 저장소 해소, 설정과 대상 tuple,
//! 출처 줄, diff, 빈 diff, dry-run, 집계 지정, 티켓 본문과 프롬프트, 예약, 실행. 조회·처분면으로 가는 갈래도 여기서 고른다.
//!
//! Ctrl+C 깃발이 섰으면 어느 갈래로 끝나든 종료는 130 이고 그 판단은 맨 바깥(`additional_reviewer`) 한 곳에서 한다: 확인 자리가 이미
//! 130 으로 끝냈으면 그대로, 아니면 오류 줄(있으면) 뒤에 명령 끝 글을 찍는다. Python 판과 다른 곳: `.git` 없는 대여 슬롯을 엔진
//! 저장소로 쓰면 git 0회로 엔진 오류(D13), 설정 읽기와 대상 해소의 OS·디코드 실패는 엔진 오류(D18), `--ticket` 본문이나 돌려받을 대상
//! 티켓을 읽지 못하면 `--paths` 가 있어도 리뷰어를 부르기 전에 거절(D8), 빈 diff 안내의 존재 확인은 `NotFound`·`NotADirectory` 만
//! "없음" 이다(D17). 시험 주입 판정, 경고 보류, `LocalConfDivergence` 갈래는 옮기지 않았다(C2·C3).

use crate::ctx::Ctx;
use crate::exit_report::report;
use crate::harness::contract::{ListingCtx, ModelListings};
use crate::harness::delegate_run::Runtime;
use crate::harness::reviewer_run::{harness_cap_advisory, reviewer_settings};
use crate::paths::{board_root_at, display, home_at, resolve_lenient, resolve_pm_home_for_repo, PathError, TargetRepoResolutionError};
use crate::process::SystemClock;
use crate::review_diff::extract_diff;
use crate::reviewer_collect::{interrupt_line, next_external_finding_id, run_review_round, RoundRequest};
use crate::reviewer_prompt::{build_prompt, load_ticket_rounds_for, warn_empty_form_developer_round, PromptInput};
use crate::reviewer_reservation::{derive_review_ticket, reserve_round_budget, BudgetDecision, BudgetRequest};
use crate::reviewer_rounds::{print_rounds_report, resolve_review};
use crate::reviewer_run::ReviewRequest;
use crate::reviewer_scope::{normalize_review_paths, resolve_diff_root};
use crate::reviewer_target::{check_reviewer_reasoning, configured_paths, resolve_reviewer_target, resolved_reviewer_profile, ReviewerTarget};
use crate::reviewer_ticket::{find_ticket_file, load_ticket_text_and_body, parse_ticket_touches, scope_from_initial_pm_home, ticket_body_selection_header};
use crate::stores::local_config;
use crate::worktree_pool::{slot_worktree_at, SlotOpError};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::home::Home;
use pm_core::platform::Os;
use pm_core::reviewer_budget::{
    empty_diff_guidance, reserved_review_ticket_error, resolve_review_required_guidance, target_rev_fingerprint,
    REVIEW_TICKET_ACCOUNTING_REQUIRED_GUIDANCE,
};
use pm_core::reviewer_prompt::select_ticket_body_for_review;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// `--base` 기본값.
pub const DEFAULT_BASE: &str = "HEAD";
const PM_DIR_NAME: &str = ".project_manager";
const LOCAL_CONF_NAME: &str = "local.conf";
/// `extract_diff` 의 git 실패 종류(Python `RuntimeError` 를 `오류: {글}` 로 바꾸던 자리).
const GIT_FAILURE_KIND: &str = "RuntimeError";
const INTERRUPTED_AT_THE_END: &str = "Ctrl+C 를 받았다: 명령은 끝까지 돌았다(출력과 기록은 그대로다)";

/// 인자 값(인자표 4.1절).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AdditionalReviewArgs {
    pub base: String,
    pub paths: Option<Vec<String>>,
    pub ticket: Option<String>,
    pub review_ticket: Option<String>,
    pub no_review_ticket: bool,
    pub reset_session_budget: bool,
    pub rounds_report: bool,
    pub resolve_review: Option<String>,
    pub pm_verified: bool,
    pub dry_run: bool,
    /// 상대 경로는 해석에서 작업 폴더 기준으로 이미 풀었다.
    pub output_dir: Option<PathBuf>,
    pub timeout: Option<u64>,
    pub idle_timeout: Option<u64>,
    pub adr: Option<Vec<String>>,
}

/// `additional_reviewer.main` — 명령 하나. 깃발이 섰으면 종료는 130 이다.
pub fn additional_reviewer(ctx: &Ctx, args: &AdditionalReviewArgs, rt: &mut Runtime) -> Result<Exit, PmError> {
    let guard = rt.interrupt;
    let result = run(ctx, args, rt);
    if !guard.is_some_and(|guard| guard.interrupted()) || matches!(result, Ok(Exit::Interrupted)) {
        return result;
    }
    report(ctx.out, &result);
    interrupt_line(ctx.out, INTERRUPTED_AT_THE_END);
    Ok(Exit::Interrupted)
}

/// 대상 해소 거절 줄과 종료 1.
fn target_refusal(out: &crate::out::Out, refusal: &TargetRepoResolutionError) -> Exit {
    out.err_line(&format!("오류: 추가 리뷰 대상 저장소 해소 실패 — {}", refusal.0));
    Exit::Rejected
}

/// 본문 준비 거절 줄과 종료 1.
fn body_refusal(out: &crate::out::Out, refusal: &TargetRepoResolutionError) -> Exit {
    out.err_line(&format!("오류: 검토 대상 티켓 본문 로딩 실패 — {}", refusal.0));
    Exit::Rejected
}

/// `resolve_pm_home_for_repo` 실패를 (거절, 엔진 오류)로 가른다.
fn owner_of(repo: &Path) -> Result<Result<PathBuf, TargetRepoResolutionError>, PmError> {
    match resolve_pm_home_for_repo(repo) {
        Ok(owner) => Ok(Ok(owner)),
        Err(PathError::TargetRepo(refusal)) => Ok(Err(refusal)),
        Err(PathError::PmHome(other)) => Err(EngineError::new("PmHomeResolutionError", other.0).into()),
        Err(PathError::Engine(error)) => Err(error.into()),
    }
}

fn slot_error(error: SlotOpError) -> PmError {
    match error {
        SlotOpError::Pm(error) => error,
        SlotOpError::Refused(refusal) => EngineError::new(refusal.type_name(), refusal.to_string()).into(),
    }
}

/// 거절이면 그 줄을 찍고 돌아간다.
macro_rules! or_refuse {
    ($value:expr, $refuse:expr) => {
        match $value {
            Ok(value) => value,
            Err(refusal) => return Ok($refuse(&refusal)),
        }
    };
}

/// 대상 해소의 결과(설계 8.1절).
struct Resolved {
    pm_home: PathBuf,
    diff_root: PathBuf,
    review_home: Home,
    selected_paths: Vec<String>,
    /// 인자 없는 실행이 범위 원천으로 이미 읽은 설정.
    conf: Option<Vec<(String, String)>>,
    /// touches 를 읽은 티켓 파일(티켓 선택 실행).
    ticket_source: Option<PathBuf>,
}

/// 대상 저장소 해소(설계 8.1절). 거절은 안쪽 값이다.
fn resolve_target(ctx: &Ctx, args: &AdditionalReviewArgs, engine_repo: &Path) -> Result<Result<Resolved, TargetRepoResolutionError>, PmError> {
    let engine_pm_home = match owner_of(engine_repo)? {
        Ok(owner) => owner,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let ticket_selected = args.ticket.is_some() && args.paths.is_none();
    let explicit_paths = args.paths.is_some();
    let engine_home = home_at(engine_repo, Some(&engine_pm_home), Some(&board_root_at(&engine_pm_home)?))?;
    let mut conf = None;
    let mut ticket_source = None;
    let raw_paths: Vec<String> = if let (true, Some(ticket)) = (ticket_selected, args.ticket.as_deref()) {
        let (touches, source) = match parse_ticket_touches(&engine_home, ticket)? {
            Ok(found) => found,
            Err(refusal) => return Ok(Err(refusal)),
        };
        if touches.is_empty() {
            return Ok(Err(TargetRepoResolutionError(format!(
                "board 대상 저장소 {}: ticket {ticket} 의 touches 가 비어 있어 검토 범위를 확정할 수 없습니다.",
                display(&engine_pm_home)
            ))));
        }
        ticket_source = Some(source);
        touches
    } else if let Some(paths) = &args.paths {
        paths.clone()
    } else {
        let loaded = local_config(&home_at(&engine_pm_home, None, None)?).map_err(EngineError::from)?;
        let paths = configured_paths(&loaded);
        conf = Some(loaded);
        paths
    };
    let diff_root = match resolve_diff_root(ctx, &engine_pm_home, engine_repo, &raw_paths, &args.base, ticket_selected)? {
        Ok(root) => root,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let pm_home = if resolve_lenient(&diff_root)? == engine_repo {
        engine_pm_home.clone()
    } else {
        match owner_of(&diff_root)? {
            Ok(owner) => owner,
            Err(refusal) => return Ok(Err(refusal)),
        }
    };
    if ticket_selected && pm_home != engine_pm_home {
        return Ok(Err(TargetRepoResolutionError(format!(
            "ticket board 소유 PM 홈과 diff worktree의 lease 소유 PM 홈이 다릅니다: board={} diff-owner={}",
            display(&engine_pm_home),
            display(&pm_home)
        ))));
    }
    if scope_from_initial_pm_home(ticket_selected, explicit_paths) && pm_home != engine_pm_home {
        return Ok(Err(TargetRepoResolutionError(format!(
            "인자 없는 실행의 검토 범위(local.conf additional_reviewer.paths 또는 엔진 고정 기본 경로)를 최초 PM 홈에서 파생해 diff_root를 \
             선택했지만, 해소된 diff 소유 PM 홈이 다릅니다. config provenance와 실제 호출 범위를 일치시킬 수 없어 호출 전에 중단합니다: \
             initial-pm-home={} diff-owner-pm-home={}\n  · additional_reviewer.paths 선언 유무와 무관한 같은 기준입니다 — 기본 경로도 최초 PM 홈 \
             config를 읽어 얻은 이번 실행의 범위입니다.\n  · 절대 `--paths <경로>`로 이번 검토 범위를 직접 지정하거나, 유효한 `--ticket \
             T-NNNN`(touches 채워진 것)으로 범위를 파생시키세요.\n  · 두 PM 홈이 같은 슬롯을 등록한 상태라면 슬롯 대여 기록의 슬롯 등록을 \
             정리하세요.",
            display(&engine_pm_home),
            display(&pm_home)
        ))));
    }
    let selected_paths = match normalize_review_paths(&pm_home, &raw_paths, &diff_root, ticket_selected)? {
        Ok(paths) => paths,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let review_home = home_at(&diff_root, Some(&pm_home), Some(&board_root_at(&pm_home)?))?;
    Ok(Ok(Resolved { pm_home, diff_root, review_home, selected_paths, conf, ticket_source }))
}

/// 준비한 티켓 본문.
struct TicketBody {
    text: String,
    omitted_rounds: usize,
}

/// 티켓 본문 준비(설계 5.1절). `--ticket` 이 없으면 None.
fn prepare_ticket_body(ctx: &Ctx, args: &AdditionalReviewArgs, resolved: &Resolved)
    -> Result<Result<Option<TicketBody>, TargetRepoResolutionError>, PmError> {
    let Some(ticket) = args.ticket.as_deref() else { return Ok(Ok(None)) };
    let home = &resolved.review_home;
    let file = match &resolved.ticket_source {
        Some(source) => source.clone(),
        None => match find_ticket_file(home, ticket)? {
            Ok(path) => path,
            Err(refusal) => return Ok(Err(refusal)),
        },
    };
    let (raw, body) = match load_ticket_text_and_body(&file)? {
        Ok(loaded) => loaded,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let rounds = match load_ticket_rounds_for(home, ticket, &raw)? {
        Ok(rounds) => rounds,
        Err(refusal) => return Ok(Err(refusal)),
    };
    warn_empty_form_developer_round(&rounds, ticket, ctx.out)?;
    let selection = select_ticket_body_for_review(&body, &rounds).map_err(|error| EngineError::new("RoundsError", error.0))?;
    let text = if selection.omitted_rounds > 0 {
        let header = match ticket_body_selection_header(&file, ticket)? {
            Ok(header) => header,
            Err(refusal) => return Ok(Err(refusal)),
        };
        format!("{header}\n\n{}", selection.text)
    } else {
        selection.text
    };
    Ok(Ok(Some(TicketBody { text, omitted_rounds: selection.omitted_rounds })))
}

/// 빈 diff 안내의 쉼표 경로 존재 확인 — 없음·중간이 폴더 아님만 "없음", 그 밖 OS 실패는 엔진 오류(D17).
fn exists_under(root: &Path, raw: &str) -> Result<bool, EngineError> {
    let path = root.join(raw);
    match std::fs::metadata(&path) {
        Ok(_) => Ok(true),
        Err(error) if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => Ok(false),
        Err(error) => Err(crate::fs::FsError::io(error, &path).into()),
    }
}

/// 검사 차례(설계 4.2절)와 실행면(5장). 기록을 쓰는 자리(예약·처분)는 잠금 안에서 깃발을 보고, 그 밖은 맨 바깥 판단이 맡는다.
fn run(ctx: &Ctx, args: &AdditionalReviewArgs, rt: &mut Runtime) -> Result<Exit, PmError> {
    let out = ctx.out;
    // 1. 리뷰 집계 티켓 이름 검사가 가장 먼저다.
    if let Some(refusal) = reserved_review_ticket_error(args.review_ticket.as_deref(), "--review-ticket") {
        out.err_line(&refusal);
        return Ok(Exit::Rejected);
    }
    // 2. 유도(조회·처분면은 유도하지 않는다).
    let record_surface = args.rounds_report || args.resolve_review.as_deref().is_some_and(|name| !name.is_empty());
    let derived = match derive_review_ticket(args.review_ticket.as_deref(), args.ticket.as_deref(), args.no_review_ticket, args.dry_run, record_surface) {
        Ok(derived) => derived,
        Err(refusal) => {
            out.err_line(&refusal);
            return Ok(Exit::Rejected);
        }
    };
    let review_ticket = derived.review_ticket.as_deref().filter(|name| !name.is_empty());
    // 3. 처분 인자는 `--resolve-review` 없이 뜻이 없다.
    let resolving = args.resolve_review.as_deref().is_some_and(|name| !name.is_empty());
    if args.pm_verified && !resolving {
        out.err_line(&resolve_review_required_guidance("--pm-verified", ""));
        return Ok(Exit::Rejected);
    }
    if resolving {
        return resolve_review(ctx, args, rt.interrupt);
    }
    let engine_repo = resolve_lenient(&ctx.home.root)?;
    let selector = args.paths.is_some() || args.ticket.as_deref().is_some_and(|ticket| !ticket.is_empty());
    if args.rounds_report {
        let ignored: Vec<&str> = [("--reset-session-budget", args.reset_session_budget), ("--no-review-ticket", args.no_review_ticket), ("--dry-run", args.dry_run)]
            .iter()
            .filter(|(_, given)| *given)
            .map(|(flag, _)| *flag)
            .collect();
        if !ignored.is_empty() {
            out.err_line(&format!("경고: --rounds-report 는 조회 전용이라 다음 플래그를 무시합니다: {}.", ignored.join(", ")));
        }
        if !selector {
            // 소유 PM 홈을 정하지 못하면 Python traceback 자리라 엔진 오류다.
            let owner = owner_of(&engine_repo)?.map_err(|refusal| EngineError::new("TargetRepoResolutionError", refusal.0))?;
            let home = home_at(&engine_repo, Some(&owner), Some(&board_root_at(&owner)?))?;
            return print_rounds_report(ctx, &home, review_ticket);
        }
    }
    // 4. 슬롯 확인 — `.git` 없는 대여 슬롯을 엔진 저장소로 쓰면 git 0회로 엔진 오류(D13).
    slot_worktree_at(&engine_repo).map_err(slot_error)?;
    // 5. 대상 저장소 해소.
    let resolved = or_refuse!(resolve_target(ctx, args, &engine_repo)?, |refusal| target_refusal(out, refusal));
    if args.rounds_report {
        return print_rounds_report(ctx, &resolved.review_home, review_ticket);
    }
    // 6. 설정·대상 tuple·실행 설정.
    let conf = match &resolved.conf {
        Some(conf) => conf.clone(),
        None => local_config(&home_at(&resolved.pm_home, None, None)?).map_err(EngineError::from)?,
    };
    let conf_path = resolve_lenient(&resolved.pm_home.join(PM_DIR_NAME).join(LOCAL_CONF_NAME))?;
    let target_failure = |error: &dyn std::fmt::Display| {
        out.err_line(&format!("오류: 추가 리뷰어 대상 해소 실패 — 호출 전에 중단합니다: {error}\n  · 설정 파일: {}", display(&conf_path)));
        Exit::Rejected
    };
    let target: ReviewerTarget = match resolve_reviewer_target(&conf) {
        Ok(target) => target,
        Err(error) => return Ok(target_failure(&error)),
    };
    let mut listings = ModelListings::new();
    let listing = ListingCtx { listings: RefCell::new(&mut listings), env: ctx.env, base: ctx.cwd, clock: Arc::new(SystemClock), interrupt: rt.interrupt };
    if let Err(error) = check_reviewer_reasoning(ctx, &target, &resolved.diff_root, &listing)? {
        return Ok(target_failure(&error));
    }
    let settings = reviewer_settings(ctx.env, &conf, &target, args.timeout, args.idle_timeout.map(|seconds| seconds as f64))?;
    let profile = resolved_reviewer_profile(&target, Some(settings.wall_timeout), settings.idle_timeout);
    // 7. 표준 오류 머리.
    out.err_line(&format!(
        "[additional-reviewer] config provenance: local_conf={} · diff_root={} · pm_home={} · resolved_profile={profile}",
        display(&conf_path),
        display(&resolved.diff_root),
        display(&resolved.pm_home)
    ));
    if let Some(notice) = &derived.notice {
        out.err_line(notice);
    }
    if let Some(advisory) = harness_cap_advisory(ctx.env, &settings) {
        out.err_line(&advisory);
    }
    let paths = &resolved.selected_paths;
    out.err_line(&format!("검토 경로: [{}]", paths.iter().map(|path| py_repr_str(path)).collect::<Vec<_>>().join(", ")));
    out.err_line(&format!("base: {}", args.base));
    // 8. diff.
    let diff = match extract_diff(ctx.git, &resolved.diff_root, &args.base, paths) {
        Ok(diff) => diff,
        Err(error) if error.kind == GIT_FAILURE_KIND => {
            out.err_line(&format!("오류: {}", error.detail));
            return Ok(Exit::Rejected);
        }
        Err(error) => return Err(error.into()),
    };
    if py_strip(&diff.text).is_empty() {
        out.err_line(&empty_diff_guidance(paths, &mut |raw| exists_under(&resolved.diff_root, raw))?);
        return Ok(Exit::Rejected);
    }
    let compose = |body: Option<&TicketBody>| -> Result<Result<String, TargetRepoResolutionError>, PmError> {
        let next = match next_external_finding_id(&resolved.review_home, args.ticket.as_deref(), review_ticket)? {
            Ok(next) => next,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let input = PromptInput {
            ticket_body: body.map(|body| body.text.as_str()),
            adr_refs: args.adr.as_deref().unwrap_or_default(),
            review_ticket,
            tree: &resolved.diff_root,
            base: &diff.base,
            target: &diff.target,
            changed_paths: &diff.paths,
            read_commands: &diff.read_commands,
            ticket_id: args.ticket.as_deref(),
            next_finding_id: next.as_deref(),
            confirmation_ids: Some(&[]),
            ticket_bodies: &[],
            focus: None,
            versioned_block: true,
        };
        Ok(Ok(build_prompt(&resolved.review_home, &input, Os::CURRENT)?))
    };
    // 9. dry-run.
    if args.dry_run {
        let body = or_refuse!(prepare_ticket_body(ctx, args, &resolved)?, |refusal| body_refusal(out, refusal));
        let prompt = or_refuse!(compose(body.as_ref())?, |refusal| body_refusal(out, refusal));
        out.line("=== [dry-run] 추가 리뷰어 대상 (호출 없음) ===");
        out.line(&format!("local_conf: {}", display(&conf_path)));
        out.line(&format!("resolved_profile: {profile}"));
        out.line(&format!("command: {}", target.command()));
        match &body {
            Some(body) => out.line(&format!("ticket_body_bytes: {} · 생략 라운드: {}개", body.text.len(), body.omitted_rounds)),
            None => out.line("ticket_body: 미조립 — 이번 리뷰어 입력에 검토 대상 티켓 본문이 실리지 않습니다"),
        }
        out.line("=== [dry-run] 프롬프트 미리보기 (호출 없음) ===");
        out.line(&prompt);
        out.line("=== [dry-run] 리뷰어 호출 생략 ===");
        return Ok(Exit::Success);
    }
    // 10. 집계 지정.
    if review_ticket.is_none() && !args.no_review_ticket {
        out.err_line(REVIEW_TICKET_ACCOUNTING_REQUIRED_GUIDANCE);
        return Ok(Exit::Rejected);
    }
    // 11. 본문과 프롬프트(예약 앞, D8).
    let body = or_refuse!(prepare_ticket_body(ctx, args, &resolved)?, |refusal| body_refusal(out, refusal));
    let prompt = or_refuse!(compose(body.as_ref())?, |refusal| body_refusal(out, refusal));
    // 12. 예약.
    let wall = i64::try_from(settings.wall_timeout).map_err(|_| EngineError::new("OverflowError", format!("벽시계 백스톱이 너무 크다: {}", settings.wall_timeout)))?;
    let fingerprint = target_rev_fingerprint(&diff.text);
    let request = BudgetRequest {
        review_ticket,
        reset_session_budget: args.reset_session_budget,
        conf: &conf,
        wall_timeout_sec: Some(wall),
        target_rev: Some(&fingerprint),
        interrupt: rt.interrupt,
    };
    let reservation = match reserve_round_budget(ctx, &resolved.review_home, &request)? {
        BudgetDecision::Refused => return Ok(Exit::RoundLimitExceeded),
        BudgetDecision::Interrupted => return Ok(Exit::Interrupted),
        BudgetDecision::Unaccounted => None,
        BudgetDecision::Reserved(reservation) => Some(reservation),
    };
    // 13. 실행·마감·돌려받기.
    let command = target.command();
    let review = ReviewRequest {
        target: &target,
        settings: &settings,
        prompt: &prompt,
        cwd: &resolved.diff_root,
        pm_home: &resolved.pm_home,
        output_dir: args.output_dir.as_deref(),
        local_conf_path: Some(&conf_path),
        resolved_profile: Some(&profile),
    };
    let round = RoundRequest {
        review: &review,
        reviewer_command: &command,
        diff_root: &resolved.diff_root,
        ticket: args.ticket.as_deref(),
        review_ticket,
        reservation: reservation.as_ref(),
    };
    run_review_round(ctx, &resolved.review_home, &round, rt)
}
