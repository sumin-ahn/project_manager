//! `pm update` 의 차례 (Python `cli/update_cmd._main` 가운데 남는 몫, R6-06 설계 8장): 지금 돌고 있는 실행 파일의 출하본으로 이 홈을
//! 맞춘다(R6-07 의 완료 단계). 받기·교체·판 고정·`--from` 은 R6-07 `engine_update` 다(K1). `upstream.rev`·`upstream.seen_rev` 를 쓰지
//! 않는다(K3).
//!
//! 차례: git 최상위 확인 → (쓰는 실행이면) 갱신 잠금 → 읽기(설치 기록(없거나 등록되지 않은 하네스 이름이 있으면 거절), 홈 manifest, local.conf) → 추론 값 정리 판정 → 계획 → 어댑터 설정
//! 판정 → 막는 조건(자리 거절, 그리기 실패) → 출력 → (`--changes`·`--dry-run` 은 여기서 끝, 아무것도 쓰지 않는다) → Ctrl+C 깃발 → 백업 →
//! 추론 값 정리 쓰기 → 파일 쓰기·지우기 → 어댑터 채널 → 훅 세트 검사(R7-09) → 출하 파일 기록 한 번 → 하네스 설정 반영(R7-05) → 훅 세트
//! 정방향 소견이면 `[중단]` → managed 미수렴이면 `[중단]`. 막는 조건은 모두 첫 쓰기 전이다. 하네스 설정 반영의 계획(값 검사·조회)은 어댑터
//! 설정 후보가 있으면 local.conf 를 읽은 직후(`--changes` 밖)에 하고, 쓰기는 출하 파일 기록 뒤다(반영이 바꾼 추적 설정 파일의 기록 해시를
//! 뒤의 기록 쓰기가 되돌리지 않게).
//! 쓰기 도중 실패하면 기록을 쓰지 않아 다시 돌리면 남은 파일만 같은 판정으로 쓴다.

use crate::adapter_config::{adapter_config_targets, entry_document_entries, in_sync_config_entries, instance_owned_template_change_lines, judge_adapter_configs, unconverged_managed_adapter_configs};
use crate::areas_store::require_home_git_top;
use crate::conf_prune::{judge_unavailable_reasoning, reasoning_prune_lines, write_reasoning_prune, ReasoningPruneError};
use crate::conf_store::load;
use crate::ctx::Ctx;
use crate::fs::{exclusive_file_lock_interruptible, DEFAULT_LOCK_MODE};
use crate::hook_sets::{check_hook_sets, print_update_report, update_gate_after_apply, UPDATE_GATE_NO_CHANGE};
use crate::harness::contract::{ListingCtx, ModelListings};
use crate::harness_ctx::{failure_text, plan_in_process, print_preview, write_and_print, CtxFailure, HarnessCtxPlan};
use crate::install_files::{create_new_nofollow, dest_leaf_kind, ensure_dest_dir, DestError, DestRoot, LeafKind};
use crate::install_receipt::{installed_harnesses, load_install_receipt_document, parse_install_receipt, unregistered_harness_refusal, write_install_receipt};
use crate::paths::display;
use crate::stores::local_config_file;
use crate::process::{child_env_of, InterruptGuard, SystemClock};
use crate::update_apply::{about_target, adapter_channel, back_up_files, delete_dropped, receipt_patch, write_planned, Line};
use crate::update_plan::{plan_update, PlanStop};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::install_rules::{session_reopen_notice, REGISTERED_HARNESSES};
use pm_core::update_rules::{
    backup_line, changes_header, conflict_warning, dry_run_line, receipt_missing_line, released_lines, render_failure_line, synced_line,
    unconverged_line, unsafe_place_lines, user_modified_lines, FileAction, UNCHANGED_LINE,
};
use std::cell::RefCell;
use std::path::Path;
use std::sync::Arc;

/// 갱신 잠금 파일 이름(`home.local_dir` 아래, K6). R6-07 의 받기·교체·완료가 같은 잠금을 쓴다.
pub const UPDATE_LOCK_NAME: &str = "update.lock";
/// 다른 프로세스가 갱신 잠금을 쥐었을 때 다시 잡아 보는 간격. 되풀이마다 Ctrl+C 깃발을 본다.
const LOCK_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);
/// 쓰기 단계 오류 글에 붙이는 기록 두 파일의 홈 상대 경로.
const CONF_REL: &str = ".project_manager/local.conf";
const RECEIPT_REL: &str = ".project_manager/install.json";
/// 홈 뿌리 기준 잠금 폴더(`.project_manager/.local`).
const LOCK_DIR_REL: &str = ".project_manager/.local";

/// 인자 — `--dry-run`(미리보기), `--changes`(출하본 차이, 둘을 함께 주면 이것만 본다).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UpdateOptions {
    pub dry_run: bool,
    pub changes: bool,
}

/// 맞추기 결과 — 종료, 바꾼 파일(홈 상대, 처음 나온 차례, 같은 바이트로 다시 쓴 파일 포함), 백업(홈 상대, 백업 자리), 사용자가 볼 줄(남긴 고친
/// 파일, 출하본이 바뀐 사용자 소유 파일. 표준 출력에도 냈다).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateOutcome {
    pub exit: Exit,
    pub changed: Vec<String>,
    pub backups: Vec<(String, String)>,
    pub notices: Vec<String>,
}

impl UpdateOutcome {
    /// 바꾼 것이 없는 끝(막음·미리보기·Ctrl+C).
    pub fn ended(exit: Exit) -> UpdateOutcome {
        UpdateOutcome { exit, changed: Vec::new(), backups: Vec::new(), notices: Vec::new() }
    }
}

/// 맞추기가 쓴 것을 모은다(겹침 없이 처음 나온 차례).
#[derive(Default)]
struct Written {
    changed: Vec<String>,
    backups: Vec<(String, String)>,
    notices: Vec<String>,
}

impl Written {
    fn add(&mut self, rel: &str) {
        if !self.changed.iter().any(|seen| seen == rel) {
            self.changed.push(rel.to_string());
        }
    }

    fn outcome(self, exit: Exit) -> UpdateOutcome {
        UpdateOutcome { exit, changed: self.changed, backups: self.backups, notices: self.notices }
    }
}

fn engine(error: impl Into<EngineError>) -> PmError {
    PmError::Engine(error.into())
}

fn emit(ctx: &Ctx, lines: &[Line]) {
    for (stderr, line) in lines {
        if *stderr {
            ctx.out.err_line(line);
        } else {
            ctx.out.line(line);
        }
    }
}

/// 앞 티켓 쓰기 함수의 오류(`PmError`)에 대상 경로를 붙인다 — 엔진 오류만(거절 글은 그대로).
fn with_target(error: PmError, step: &str, rel: &str) -> PmError {
    match error {
        PmError::Engine(error) => about_target(error, step, rel),
        reject @ PmError::Reject(_) => reject,
    }
}

fn refuse(ctx: &Ctx, lines: &[String]) -> Exit {
    for line in lines {
        ctx.out.err_line(line);
    }
    Exit::Rejected
}

/// 갱신 잠금 자리를 링크를 따라가지 않고 확인하고 없으면 새로 만든다(링크·폴더·일반 파일 아님은 거절, 중간 성분의 링크도 거절).
fn prepare_lock(root: &DestRoot) -> Result<(), PmError> {
    let rel = format!("{LOCK_DIR_REL}/{UPDATE_LOCK_NAME}");
    let locked = |error: DestError| about_target(error, "갱신 잠금 만들기", &rel);
    match dest_leaf_kind(root, &rel).map_err(locked)? {
        Some(LeafKind::Regular) => Ok(()),
        Some(_) => Err(engine(DestError::Unsafe(format!("갱신 잠금 자리가 일반 파일이 아닙니다(링크·폴더 등): {rel}")))),
        None => {
            ensure_dest_dir(root, LOCK_DIR_REL).map_err(locked)?;
            create_new_nofollow(root.path(), Path::new(&rel), DEFAULT_LOCK_MODE, false).map_err(locked)?;
            Ok(())
        }
    }
}

/// 갱신 잠금 안에서 `body` 를 돈다 — git 최상위 확인 뒤 잠금 자리를 링크를 따라가지 않고 확인·생성하고, 다른 갱신이 잠금을 쥔 동안에도
/// Ctrl+C 가 듣게 되풀이해 잡는다. 기다리다 끊기면 `body` 를 돌리지 않고 `Ok(None)`. R6-07 의 받기·교체와 완료가 같은 잠금을 쓴다(K6).
pub fn with_update_lock<T>(ctx: &Ctx, interrupted: &dyn Fn() -> bool, body: impl FnOnce() -> Result<T, PmError>) -> Result<Option<T>, PmError> {
    require_home_git_top(ctx.git, &ctx.home)?;
    let root = DestRoot::pin(&ctx.home.root).map_err(engine)?;
    prepare_lock(&root)?;
    exclusive_file_lock_interruptible(&ctx.home.local_dir.join(UPDATE_LOCK_NAME), DEFAULT_LOCK_MODE, LOCK_RETRY_INTERVAL, interrupted, body)
}

/// 지금 실행 파일의 출하본으로 홈 맞추기(R6-06 차례, R6-07 의 완료 단계). 쓰는 실행이면 부르는 쪽이 갱신 잠금(`with_update_lock`)을
/// 쥐고 부른다. `--dry-run`·`--changes` 는 잠금 없이 부르고 아무것도 쓰지 않는다. 종료 코드는 0(성공·미리보기·변경 없음)·1(막음·엔진
/// 오류·managed 미수렴)·130(Ctrl+C 깃발, 부르는 쪽이 어느 갈래로 끝나든 130 으로 정한다). `guard` 는 하네스 설정 반영의 조회가 보는 Ctrl+C
/// 처리기다(없으면 조회 중에는 깃발을 보지 않는다).
pub fn run_update_locked(ctx: &Ctx, options: UpdateOptions, interrupted: &dyn Fn() -> bool, guard: Option<&InterruptGuard>) -> Result<UpdateOutcome, PmError> {
    require_home_git_top(ctx.git, &ctx.home)?;
    let root = DestRoot::pin(&ctx.home.root).map_err(engine)?;
    let mut written = Written::default();
    let exit = run_steps(ctx, &root, options, interrupted, guard, &mut written)?;
    Ok(written.outcome(exit))
}

/// 어댑터 설정 후보(설정 파일 자리 넷 가운데 하나라도 없음이 아닌 것)가 있는가 — Python `_has_adapter_config_candidate`(읽기 0).
fn has_adapter_config_candidate(home_root: &Path) -> bool {
    adapter_config_targets(&REGISTERED_HARNESSES).iter().any(|target| {
        let path = target.relpath.split('/').fold(home_root.to_path_buf(), |path, part| path.join(part));
        !matches!(std::fs::symlink_metadata(path), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
    })
}

/// 하네스 설정 반영의 계획 — 거부는 `[중단] {글}` 과 1, Ctrl+C 는 130, 그 밖은 엔진 오류.
fn plan_harness_ctx(ctx: &Ctx, home_root: &Path, guard: Option<&InterruptGuard>) -> Result<Result<HarnessCtxPlan, Exit>, PmError> {
    let values = local_config_file(&ctx.home.local_conf).map_err(engine)?;
    match plan_in_process(home_root, &values, &[], ctx.env, ctx.cwd, guard) {
        Ok(planned) => Ok(Ok(planned)),
        Err(failure) => ctx_stop(ctx, failure).map(Err),
    }
}

/// 반영 실패 → 끝(거부·쓰기 단계는 `[중단] {글}` 과 1, Ctrl+C 는 130) 또는 엔진 오류.
fn ctx_stop(ctx: &Ctx, failure: CtxFailure) -> Result<Exit, PmError> {
    match failure {
        CtxFailure::Refused(error) | CtxFailure::WriteStage(error) => Ok(refuse(ctx, &[format!("[중단] {}", failure_text(&error))])),
        CtxFailure::Interrupted => Ok(Exit::Interrupted),
        CtxFailure::Engine(error) => Err(PmError::Engine(error)),
    }
}

fn run_steps(
    ctx: &Ctx,
    root: &DestRoot,
    options: UpdateOptions,
    interrupted: &dyn Fn() -> bool,
    guard: Option<&InterruptGuard>,
    done: &mut Written,
) -> Result<Exit, PmError> {
    let home_root = root.path();
    let Some(document) = load_install_receipt_document(home_root).map_err(engine)? else {
        return Ok(refuse(ctx, &[receipt_missing_line(&display(home_root))]));
    };
    if let Some(line) = unregistered_harness_refusal(&document, home_root) {
        return Ok(refuse(ctx, &[line]));
    }
    let receipt = parse_install_receipt(document, home_root, ctx.out).map_err(engine)?;
    let harnesses = installed_harnesses(home_root, &receipt, ctx.out).map_err(engine)?;
    let conf = load(&ctx.home.local_conf).map_err(engine)?.values;
    // 하네스 설정 반영의 검사·조회 — 첫 파일 변경(백업) 앞이다. 쓰는 실행이면 갱신 잠금 안이다.
    let ctx_plan = if !options.changes && has_adapter_config_candidate(home_root) {
        match plan_harness_ctx(ctx, home_root, guard)? {
            Ok(planned) => Some(planned),
            Err(exit) => return Ok(exit),
        }
    } else {
        None
    };
    let child_env = child_env_of(ctx.env);
    let mut listings = ModelListings::new();
    let prune = {
        let listing = ListingCtx { listings: RefCell::new(&mut listings), env: ctx.env, base: home_root, clock: Arc::new(SystemClock), interrupt: None };
        match judge_unavailable_reasoning(home_root, &conf, &child_env, &listing) {
            Ok(prune) => prune,
            Err(error @ ReasoningPruneError::Undecidable { .. }) => return Ok(refuse(ctx, &[format!("[중단] {error}")])),
            Err(ReasoningPruneError::Engine(error)) => return Err(PmError::Engine(error)),
        }
    };
    let plan = match plan_update(ctx, root, &mut listings, &child_env, &receipt, &harnesses, &prune.kept) {
        Ok(plan) => plan,
        Err(PlanStop::Refused(lines)) => return Ok(refuse(ctx, &lines)),
        Err(PlanStop::Error(error)) => return Err(error),
    };
    let judgments = judge_adapter_configs(home_root, &receipt, &harnesses).map_err(engine)?;
    if !plan.refusals.is_empty() {
        return Ok(refuse(ctx, &unsafe_place_lines(&plan.refusals)));
    }
    if let Some(error) = &plan.render_error {
        return Ok(refuse(ctx, &[render_failure_line(error)]));
    }

    if !plan.manifest.conflicts.is_empty() {
        ctx.out.err_line(&conflict_warning(&plan.manifest.conflicts));
    }
    let count = plan.change_count();
    done.notices = released_lines(&plan.released());
    let notices: Vec<String> = plan.lines().into_iter().chain(user_modified_lines(&plan.user_modified())).chain(done.notices.iter().cloned()).collect();
    if options.changes {
        ctx.out.line(&changes_header(count));
        notices.iter().for_each(|line| ctx.out.line(line));
        return Ok(Exit::Success);
    }
    if options.dry_run {
        reasoning_prune_lines(&prune, true).iter().chain(&notices).for_each(|line| ctx.out.line(line));
        if count > 0 {
            ctx.out.line(&dry_run_line(count));
        }
        let Some(outcome) = adapter_channel(root, &judgments, ctx.clock, true, interrupted)? else { return Ok(Exit::Interrupted) };
        emit(ctx, &outcome.lines);
        print_update_report(ctx.out, &check_hook_sets(home_root, &harnesses)?, true);
        if let Some(planned) = &ctx_plan {
            print_preview(ctx.out, planned);
        }
        instance_owned_template_change_lines(&receipt.shipped, &harnesses, &judgments).iter().for_each(|line| ctx.out.line(line));
        if count == 0 {
            ctx.out.line(UNCHANGED_LINE);
        }
        return Ok(Exit::Success);
    }
    notices.iter().for_each(|line| ctx.out.line(line));
    if interrupted() {
        return Ok(Exit::Interrupted);
    }

    for (rel, written) in back_up_files(ctx.git, ctx.clock, root, &plan)? {
        ctx.out.line(&backup_line(&rel, &written));
        done.backups.push((rel, written));
    }
    write_reasoning_prune(&ctx.home, &prune).map_err(|error| with_target(error, "쓰기", CONF_REL))?;
    reasoning_prune_lines(&prune, false).iter().for_each(|line| ctx.out.line(line));
    let mut written: Vec<&str> = Vec::new();
    for file in plan.files.iter().filter(|file| matches!(file.action, FileAction::Write | FileAction::BackupThenWrite(_))) {
        if interrupted() {
            return Ok(Exit::Interrupted);
        }
        write_planned(root, file).map_err(|error| about_target(error, "쓰기", &file.rel))?;
        written.push(&file.rel);
        done.add(&file.rel);
    }
    for file in plan.dropped.iter().filter(|file| file.action == FileAction::Delete) {
        if interrupted() {
            return Ok(Exit::Interrupted);
        }
        delete_dropped(root, file).map_err(|error| about_target(error, "지우기", &file.rel))?;
        done.add(&file.rel);
    }
    if count > 0 {
        ctx.out.line(&synced_line(count));
        if let Some(notice) = session_reopen_notice(&written) {
            ctx.out.line(notice);
        }
    }

    let Some(outcome) = adapter_channel(root, &judgments, ctx.clock, false, interrupted)? else { return Ok(Exit::Interrupted) };
    emit(ctx, &outcome.lines);
    outcome.accepted.iter().for_each(|rel| done.add(rel));
    let final_judgments = if outcome.accepted.is_empty() { judgments } else { judge_adapter_configs(home_root, &receipt, &harnesses).map_err(engine)? };
    let hook_sets = check_hook_sets(home_root, &harnesses)?;
    print_update_report(ctx.out, &hook_sets, false);
    if interrupted() {
        return Ok(Exit::Interrupted);
    }
    let patch = receipt_patch(
        &plan,
        &receipt.shipped,
        in_sync_config_entries(&final_judgments, &receipt.shipped),
        entry_document_entries(&receipt.shipped, &harnesses),
    );
    if !patch.set.is_empty() || !patch.remove.is_empty() {
        write_install_receipt(&ctx.home, &patch).map_err(|error| with_target(error, "쓰기", RECEIPT_REL))?;
        done.add(RECEIPT_REL);
    }
    // 하네스 설정 반영 — 채널과 기록 쓰기가 끝난 파일 위에 관리 키를 쓰고, 방금 쓴 기록이 증언하는 항목의 해시를 바꾼다.
    if let Some(planned) = &ctx_plan {
        match write_and_print(&ctx.home, root, ctx.out, planned, ctx.clock) {
            Ok(applied) => applied.iter().for_each(|rel| done.add(rel)),
            Err(failure) => return ctx_stop(ctx, failure),
        }
    }
    let changed_templates = instance_owned_template_change_lines(&receipt.shipped, &harnesses, &final_judgments);
    changed_templates.iter().for_each(|line| ctx.out.line(line));
    done.notices.extend(changed_templates);
    if hook_sets.failed() {
        let gate = if count == 0 { UPDATE_GATE_NO_CHANGE.to_string() } else { update_gate_after_apply(count) };
        return Ok(refuse(ctx, &[gate]));
    }
    let unconverged = unconverged_managed_adapter_configs(&final_judgments);
    if !unconverged.is_empty() {
        return Ok(refuse(ctx, &[unconverged_line(count)]));
    }
    if count == 0 {
        ctx.out.line(UNCHANGED_LINE);
    }
    Ok(Exit::Success)
}
