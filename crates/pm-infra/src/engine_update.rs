//! `pm update` — 이 PC 의 `pm`(설치본) 올리기와 프로젝트 파일 맞추기 (R6-07 설계 8장, T-1181 S7·S8절).
//!
//! 차례(쓰는 실행): `--check`·`--changes` → 홈 판정(쓰기 0) → 돌고 있는 파일이 설치본이 아니면 PC 설치 → (v1 홈) 다리 → `--finish` → 원본 정하기
//! (`--from` > `--to` > local.conf `upstream.path` > 받는 곳의 최신) → 받을 정체 정하기(쓰기 0, 최신은 `VERSION` 만 받는다) → 이 PC 의
//! pm 과 같으면 받지 않는다 → 다르면 설치 잠금 안에서 받기(`SHA256SUMS` → 자산을 확인 전 이름으로) → 확인(sha256 → 실행 권한 → 정체)
//! → 설치본 교체 → (프로젝트 안) 설치본의 `--home <홈> update --finish` 를 띄워 그 종료 코드. 받은 파일을 실행하는 자리(정체 줄)는
//! sha256 이 맞은 뒤에만 온다. 설치본 받기·교체는 맞춘 판 기록을 쓰지 않는다. 확인 전 파일은 `pm.new` 이름으로만 있고 실패하면 지운다
//! (미리보기는 OS 임시 폴더).
//!
//! 맞추기(`--finish`, 맞춤 갈래의 자동 맞추기): 홈 갱신 잠금 안에서 기록을 엄격히 읽고(새 판이면 거절) R6-06 출하본 맞추기를 한 뒤
//! 성공이면 기록을 이 pm 의 판·커밋으로 쓴다(`release=` 는 그대로).
//!
//! 다리(R9-02·N4, v2.1.0 에서 지운다): v1 홈(`bridge::v1_home`)은 인자 없는 `pm update` 만 받아 PC 설치 뒤 다리를 돌고 그 종료로 끝난다
//! (완료 단계를 띄우지 않는다). `--dry-run`·`--to`·`--from`·`--finish` 는 쓰기 0 으로 거절한다. `--v1-dirty <목록 파일>`(1.11 같은 실행
//! 넘어가기가 넘긴다)은 v1 홈에서만 받는다. 다리의 홈 단계를 마친 홈이면 맞추기 잠금 안 첫머리에서 클론 단계를 돈다. `--check`·
//! `--changes` 는 다리를 보지 않는다.

use crate::bridge::{bridge_pending_line, bridge_state, clone_stage, interrupted_lines, pc_left_behind, print_guides, read_v1_dirty, rerun_line, run_bridge, still_moving, v1_home, BridgeState};
use crate::bridge_resume::Uploads;
use crate::conf_store::load;
use crate::ctx::Ctx;
use crate::engine_check::CheckForm;
use crate::engine_fetch::{download, download_bytes, probe_identity, FetchError, ProbeError, DOWNLOAD_TIMEOUT};
use crate::engine_files_push::{push_engine_files, Pushed};
use crate::engine_pin_store::{read_pin, record_ahead_line, record_check, record_refusal, write_pin, RecordCheck};
use crate::env::Env;
use crate::git::{GitError, GitRunner, CLONE_GIT_TIMEOUT};
use crate::install_files::DestRoot;
use crate::out::Out;
use crate::paths::display;
use crate::pc_install::{
    apply_pc_install, clear_staged, copy_new, discard, pc_places_of, place_verified, plan_pc_install, preview_lines, remove_old_binaries, runs_from, with_install_lock,
    InstallCopy, SwapNames, INSTALL_PURPOSE,
};
use crate::process::{child_env_of, InterruptGuard};
use crate::record_push::{receive, Place};
use crate::update::{run_update_locked, with_update_lock, UpdateOptions, UpdateOutcome};
use crate::user_home::{expanduser_text, Expansion, SystemPasswd};
use pm_core::engine_pin::{binary_name, release_state, short_commit, staged_binary_name, EngineIdentity, EnginePin, ReleaseState};
use pm_core::engine_place_rules::PcPlaces;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::platform::Os;
use pm_core::release_rules::{asset_url, release_asset, release_notes_url, sums_entry, SumsError, DEFAULT_RELEASE_BASE, SUMS_NAME};
use pm_core::sha256::sha256_hex;
use pm_core::upstream_rules::{classify_upstream, UpstreamKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// local.conf 의 개발 checkout 키.
const UPSTREAM_PATH_KEY: &str = "upstream.path";
/// 빌드한 실행 파일의 checkout 안 자리(`target` 폴더와 그 안의 폴더).
const CHECKOUT_TARGET_DIR: &str = "target";
const CHECKOUT_RELEASE_DIR: &str = "release";
/// 빌드 명령(뒤에 `target` 폴더가 온다). 폴더를 적는 것은 `CARGO_TARGET_DIR` 이 있으면 다른 곳에 만들기 때문이다.
const BUILD_ARGS: [&str; 6] = ["build", "--release", "--locked", "-p", "pm-cli", "--target-dir"];
const CARGO: &str = "cargo";
/// 미리보기 받기 폴더 이름 앞.
const PREVIEW_DIR_PREFIX: &str = "pm-update-";
/// 완료 단계 하위 명령.
const FINISH_ARGS: [&str; 2] = ["update", "--finish"];
/// 설치본을 바꾼 뒤 Ctrl+C 로 완료 단계를 띄우지 않은 글.
const INTERRUPTED_AFTER_SWAP: &str = "[중단] Ctrl+C 로 멈췄다. 이 프로젝트 파일은 다음 pm 명령이 맞춘다";

/// 원본.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateSource {
    /// 받는 곳의 최신.
    Latest,
    /// 받는 곳의 그 판(`--to`).
    Tag(String),
    /// 그 checkout 의 빌드 실행 파일(`--from`, 현재 폴더 기준).
    Checkout(PathBuf),
}

/// `pm update` 인자 — `source` 가 None 이면 원본 차례로 고른다. `finish` 는 받기·교체 없이 맞추기만. `check` 가 있으면 받는 곳의
/// 최신 판과 견주기만 한다(`--check`, T-1167). `v1_dirty` 는 1.11 이 넘긴 변경 목록 파일(v1 홈의 다리만 받는다, N4).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EngineUpdateOptions {
    pub source: Option<UpdateSource>,
    pub finish: bool,
    pub dry_run: bool,
    pub changes: bool,
    pub check: Option<CheckForm>,
    pub v1_dirty: Option<PathBuf>,
}

/// v1 홈이 아닌 곳(프로젝트 밖 포함)에 준 `--v1-dirty` 거절 글.
const V1_DIRTY_OUTSIDE_BRIDGE: &str = "[중단] --v1-dirty 는 v1 홈의 다리에서만 쓴다";

/// 결과 — 종료와 설치본을 바꿨는가(콘솔 `[u]` 가 본다).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UpdateRun {
    pub exit: Exit,
    pub replaced: bool,
}

impl UpdateRun {
    fn kept(exit: Exit) -> UpdateRun {
        UpdateRun { exit, replaced: false }
    }
}

/// 돌리는 자리 — 프로젝트 안(찾은 홈의 맥락) 또는 밖.
pub enum UpdatePlace<'a> {
    Project(&'a Ctx<'a>),
    Pc { env: &'a Env, cwd: &'a Path, out: &'a Out, git: &'a dyn GitRunner },
}

impl UpdatePlace<'_> {
    fn env(&self) -> &Env {
        match self {
            UpdatePlace::Project(ctx) => ctx.env,
            UpdatePlace::Pc { env, .. } => env,
        }
    }

    fn cwd(&self) -> &Path {
        match self {
            UpdatePlace::Project(ctx) => ctx.cwd,
            UpdatePlace::Pc { cwd, .. } => cwd,
        }
    }

    fn out(&self) -> &Out {
        match self {
            UpdatePlace::Project(ctx) => ctx.out,
            UpdatePlace::Pc { out, .. } => out,
        }
    }

    fn git(&self) -> &dyn GitRunner {
        match self {
            UpdatePlace::Project(ctx) => ctx.git,
            UpdatePlace::Pc { git, .. } => *git,
        }
    }

    fn project(&self) -> Option<&Ctx<'_>> {
        match self {
            UpdatePlace::Project(ctx) => Some(ctx),
            UpdatePlace::Pc { .. } => None,
        }
    }
}

/// 받은 원본(정한 뒤).
enum Origin {
    Release { base: String, version: Option<String> },
    Checkout(PathBuf),
}

/// 확인 전 파일 — 버려질 때(실패·`?`) 지운다. `keep` 뒤에는 그대로 둔다.
struct Staged {
    path: PathBuf,
    keep: bool,
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.keep {
            discard(&self.path);
        }
    }
}

/// 미리보기 받기 폴더 — 버려질 때 지운다.
struct PreviewDir(PathBuf);

impl Drop for PreviewDir {
    fn drop(&mut self) {
        let _ = crate::fs::force_rmtree(&self.0);
    }
}

/// 중간에 멈춘 까닭 — 거절·엔진 오류, 또는 Ctrl+C.
pub enum Halt {
    Error(PmError),
    Interrupted,
}

impl From<PmError> for Halt {
    fn from(error: PmError) -> Halt {
        Halt::Error(error)
    }
}

fn reject(text: String) -> Halt {
    Halt::Error(PmError::Reject(text))
}

fn halted(halt: Halt) -> Result<UpdateRun, PmError> {
    match halt {
        Halt::Error(error) => Err(error),
        Halt::Interrupted => Ok(UpdateRun::kept(Exit::Interrupted)),
    }
}

/// `pm update` 진입 — `--check`, `--changes`, 다리, PC 설치, `--finish`, 받기·교체 갈래를 고른다.
pub fn run_engine_update(place: UpdatePlace<'_>, running: &EngineIdentity, options: &EngineUpdateOptions, interrupt: &InterruptGuard) -> Result<UpdateRun, PmError> {
    let interrupted = || interrupt.interrupted();
    if let Some(form) = options.check {
        let release = match place.project() {
            Some(ctx) => read_pin(&ctx.home.root)?.release,
            None => DEFAULT_RELEASE_BASE.to_string(),
        };
        return crate::engine_check::check(place.env(), place.cwd(), place.out(), &release, running, form, interrupt).map(UpdateRun::kept);
    }
    if let (true, Some(ctx)) = (options.changes, place.project()) {
        let pin = read_pin(&ctx.home.root)?;
        ctx.out.line(&release_notes_line(&pin));
        return run_update_locked(ctx, UpdateOptions { dry_run: false, changes: true }, &interrupted, Some(interrupt)).map(|outcome| UpdateRun::kept(outcome.exit));
    }
    let bridge = bridge_plan(&place, options)?;
    let places = pc_places_of(place.env(), INSTALL_PURPOSE)?;
    let Some(pc) = ensure_installed(&place, &places, running, options.dry_run, interrupt)? else { return Ok(UpdateRun::kept(Exit::Interrupted)) };
    if let (Some(listed), Some(ctx)) = (bridge, place.project()) {
        return bridge_after_install(ctx, running, listed.as_deref(), &places.install, interrupt).map(UpdateRun::kept);
    }
    if options.finish {
        let Some(ctx) = place.project() else { unreachable!("--finish 는 홈을 찾은 뒤에만 온다") };
        return finish(ctx, running, options.dry_run, &places.install, interrupt).map(UpdateRun::kept);
    }
    if let (None, Some(ctx)) = (&options.source, place.project()) {
        if pc_left_behind(&ctx.home)? {
            ctx.out.line("다리: 이 PC 에 남은 1.x 의 것부터 옮긴다. 새 판은 그 뒤의 pm update 가 받는다");
            return finish(ctx, running, options.dry_run, &places.install, interrupt).map(UpdateRun::kept);
        }
    }
    let release = match place.project() {
        Some(ctx) => read_pin(&ctx.home.root)?.release,
        None => DEFAULT_RELEASE_BASE.to_string(),
    };
    let origin = match resolve_origin(&place, &release, options.source.clone()) {
        Ok(origin) => origin,
        Err(halt) => return halted(halt),
    };
    let target = match target_identity(&place, &origin, &pc, options.dry_run, interrupt) {
        Ok(Some(target)) => target,
        Ok(None) => return Ok(UpdateRun::kept(Exit::Success)),
        Err(halt) => return halted(halt),
    };
    if target.same {
        place.out().line(&format!("이 PC 의 pm: {} (그대로)", pc.short()));
        if options.dry_run {
            return match place.project() {
                Some(ctx) => finish(ctx, running, true, &places.install, interrupt).map(UpdateRun::kept),
                None => Ok(UpdateRun::kept(Exit::Success)),
            };
        }
        return finish_in_child(&place, &places, interrupt).map(UpdateRun::kept);
    }
    if options.dry_run {
        return preview(&place, &origin, &target, &pc, interrupt);
    }
    let held = with_install_lock(&places, &interrupted, || Ok(replace_locked(&place, &places, &origin, &target, interrupt)));
    let new = match held? {
        None => return Ok(UpdateRun::kept(Exit::Interrupted)),
        Some(Err(halt)) => return halted(halt),
        Some(Ok(new)) => new,
    };
    place.out().line(&format!("✓ 이 PC 의 pm 을 바꿨다: {} → {} ({})", pc.short(), new.short(), display(&places.install)));
    place.out().line("다른 프로젝트는 그 프로젝트에서 pm 을 처음 실행할 때 맞춘다");
    finish_in_child(&place, &places, interrupt).map(|exit| UpdateRun { exit, replaced: true })
}

/// 홈 판정(쓰기 0) — v1 홈이면 다리를 돌 계획(1.11 이 넘긴 목록 포함)을 돌려준다. v1 홈에 준 `--dry-run`·`--to`·`--from`·`--finish` 는
/// 거절이다(인자 없이 먼저 마친다). 목록 파일 읽기 실패는 엔진 오류다. v1 홈이 아닌데(프로젝트 밖 포함) `--v1-dirty` 가 있으면 거절이다.
fn bridge_plan(place: &UpdatePlace<'_>, options: &EngineUpdateOptions) -> Result<Option<Option<Vec<String>>>, PmError> {
    let v1 = match place.project() {
        Some(ctx) => v1_home(&ctx.home.root)?,
        None => false,
    };
    if !v1 {
        return match options.v1_dirty {
            Some(_) => Err(PmError::Reject(V1_DIRTY_OUTSIDE_BRIDGE.to_string())),
            None => Ok(None),
        };
    }
    if options.dry_run || options.source.is_some() || options.finish {
        return Err(PmError::Reject(bridge_pending_line()));
    }
    let listed = options.v1_dirty.as_ref().map(|path| read_v1_dirty(&place.cwd().join(path))).transpose()?;
    Ok(Some(listed))
}

/// PC 설치 뒤의 다리 — 그 종료로 끝난다. 엔진 오류는 그 줄 뒤에 다시 돌리기 줄을 내고 1 이다(다리 중간에서 멈춰도 `pm update` 한 줄로
/// 이어 간다. 거절 글은 다리가 이미 안내를 붙였다). Ctrl+C 깃발이 서면(어느 갈래로 끝나든) 거절·엔진 오류 줄 뒤 멈춘 글과 다시 돌리기
/// 줄을 내고 130.
fn bridge_after_install(ctx: &Ctx, running: &EngineIdentity, listed: Option<&[String]>, install: &Path, interrupt: &InterruptGuard) -> Result<Exit, PmError> {
    let result = run_bridge(ctx, running, listed, install, interrupt);
    let interrupted = interrupt.interrupted() || matches!(result, Ok(Exit::Interrupted));
    match result {
        Ok(exit) if !interrupted => return Ok(exit),
        Err(PmError::Reject(text)) if !interrupted => return Err(PmError::Reject(text)),
        Err(PmError::Reject(text)) => ctx.out.err_line(&text),
        Err(PmError::Engine(error)) => error.lines().iter().for_each(|line| ctx.out.err_line(line)),
        Ok(_) => {}
    }
    if !interrupted {
        ctx.out.err_line(&rerun_line());
        return Ok(Exit::Rejected);
    }
    ctx.out.err_line(&interrupted_lines());
    Ok(Exit::Interrupted)
}

/// 돌고 있는 파일이 설치본이 아니면 PC 설치(`--dry-run` 은 미리보기 줄만). 이 PC 의 pm(설치본 정체)을 돌려준다. 잠금을 기다리다
/// Ctrl+C 면 None.
fn ensure_installed(place: &UpdatePlace<'_>, places: &PcPlaces, running: &EngineIdentity, dry_run: bool, interrupt: &InterruptGuard) -> Result<Option<EngineIdentity>, PmError> {
    if runs_from(&places.install)? {
        return Ok(Some(running.clone()));
    }
    let plan = plan_pc_install(place.env(), place.cwd(), running, Some(interrupt))?;
    if dry_run {
        preview_lines(&plan, place.env(), running)?.iter().for_each(|line| place.out().line(line));
        return Ok(Some(match &plan.copy {
            InstallCopy::Newer(newer) => newer.clone(),
            _ => running.clone(),
        }));
    }
    apply_pc_install(&plan, place.env(), place.cwd(), running, place.out(), interrupt)
}

/// 프로젝트 안이면 설치본의 `update --finish` 를 띄워 그 종료 코드, 밖이면 성공.
fn finish_in_child(place: &UpdatePlace<'_>, places: &PcPlaces, interrupt: &InterruptGuard) -> Result<Exit, PmError> {
    let Some(ctx) = place.project() else { return Ok(Exit::Success) };
    if interrupt.interrupted() {
        ctx.out.err_line(INTERRUPTED_AFTER_SWAP);
        return Ok(Exit::Interrupted);
    }
    spawn_finish(ctx, &places.install)
}

/// `--changes` 의 릴리즈 안내 줄.
fn release_notes_line(pin: &EnginePin) -> String {
    if pin.release.is_empty() {
        "릴리즈 안내: (받을 곳 없음 — 개발 판)".to_string()
    } else {
        format!("릴리즈 안내: {}", release_notes_url(&pin.release, None))
    }
}

/// 맞추기 — `--dry-run` 은 기록 엄격 읽기·새 판 거절 뒤 R6-06 미리보기, 쓰는 실행은 홈 갱신 잠금 안에서 원격을 받고 맞춘 뒤 올린다.
/// 올리지 못하면 맞춘 파일을 두고 1 이다. 1.x 에서 옮기던 것을 끝내는 실행이면 `install`(이 PC 의 설치본)과 함께 이전의 끝 안내를 낸다.
pub fn finish(ctx: &Ctx, running: &EngineIdentity, dry_run: bool, install: &Path, interrupt: &InterruptGuard) -> Result<Exit, PmError> {
    let interrupted = || interrupt.interrupted();
    if dry_run {
        refuse_ahead(&read_pin(&ctx.home.root)?, running)?;
        return run_update_locked(ctx, UpdateOptions { dry_run: true, changes: false }, &interrupted, Some(interrupt)).map(|outcome| outcome.exit);
    }
    Ok(with_update_lock(ctx, &interrupted, || {
        let moving = if still_moving(ctx)? { Some(Uploads::open(ctx, true)?) } else { None };
        if let Some(uploads) = &moving {
            uploads.tell_unsent(ctx)?;
        }
        let todos = clone_stage_if_home_done(ctx)?;
        let received = receive_home(ctx)?;
        receive_board(ctx)?;
        let outcome = sync_locked_then(ctx, running, interrupt, &mut |_| Ok(()))?;
        if outcome.exit != Exit::Success {
            return Ok(outcome.exit);
        }
        Ok(match push_synced(ctx, running, received, &outcome)? {
            Ok(note) => {
                match &moving {
                    Some(uploads) => print_guides(ctx, running, install, todos, &note, uploads)?,
                    None if !note.is_empty() => ctx.out.line(&format!("맞춘 파일을 커밋했다{note}")),
                    None => {}
                }
                Exit::Success
            }
            Err(why) => {
                ctx.out.err_line(&format!("[중단] 맞춘 파일을 올리지 못했다. 파일은 그대로 있고 다음 pm update 가 올린다: {why}"));
                Exit::Rejected
            }
        })
    })?
    .unwrap_or(Exit::Interrupted))
}

/// PM 홈의 원격을 받는다. 다른 PC 가 먼저 맞춘 것이 있으면 그것을 쓴다. 받지 못하면 까닭을 돌려주고 맞추기는 한다.
fn receive_home(ctx: &Ctx) -> Result<Result<(), String>, PmError> {
    match receive(ctx, Place::Home) {
        Ok(()) => Ok(Ok(())),
        Err(PmError::Reject(why)) => Ok(Err(why)),
        Err(error) => Err(error),
    }
}

/// board 를 뗀 홈이면 board 도 받는다. 다른 PC 가 바꿔 올린 티켓 양식을 이 PC 의 사람이 고친 것으로 보지 않게 한다. 받지 못하면 알리고 이어 간다.
fn receive_board(ctx: &Ctx) -> Result<(), PmError> {
    if !crate::board_git::enabled(&ctx.home, ctx.env)? {
        return Ok(());
    }
    match receive(ctx, Place::Board) {
        Err(PmError::Reject(why)) => {
            ctx.out.err_line(&format!("[알림] board 를 받지 못했다: {why}"));
            Ok(())
        }
        done => done,
    }
}

/// 맞춘 파일을 올린다. 받지 못했으면 올릴 수도 없으므로 원격에 다시 가지 않는다.
fn push_synced(ctx: &Ctx, running: &EngineIdentity, received: Result<(), String>, outcome: &UpdateOutcome) -> Result<Pushed, PmError> {
    match received {
        Ok(()) => push_engine_files(ctx, &outcome.changed, &format!("pm update {}", running.version)),
        Err(why) => Ok(Err(why)),
    }
}

/// 기록이 이 pm 보다 새 판이면 거절.
fn refuse_ahead(pin: &EnginePin, running: &EngineIdentity) -> Result<(), PmError> {
    match release_state(&pin.identity(), running) {
        ReleaseState::Older => Err(PmError::Reject(record_ahead_line(&pin.identity(), running))),
        ReleaseState::Same | ReleaseState::Newer => Ok(()),
    }
}

/// 다리의 홈 단계를 마친 홈이면 클론 단계를 돌고 낸 줄을 표준 출력에 쓴다(쓰는 `pm update` 의 잠금 안 첫머리, R9-02). 할 일로 옮긴
/// 결정의 수를 돌려준다.
fn clone_stage_if_home_done(ctx: &Ctx) -> Result<usize, PmError> {
    if let BridgeState::HomeDone(_) = bridge_state(&ctx.home.root)? {
        let report = clone_stage(ctx)?;
        report.lines().for_each(|line| ctx.out.line(line));
        return Ok(report.todos);
    }
    Ok(0)
}

/// 잠금을 쥔 맞추기 — 기록 엄격 읽기(없음·깨짐 거절), 새 판 거절, R6-06 출하본 맞추기, 끝 단계(`last`, 다리의 B13·B01), 기록 쓰기
/// (이 pm 의 판·커밋, 읽은 `release=`). 출하본 맞추기가 성공이 아니면 끝 단계와 기록을 하지 않는다.
pub fn sync_locked_then(
    ctx: &Ctx,
    running: &EngineIdentity,
    interrupt: &InterruptGuard,
    last: &mut dyn FnMut(&DestRoot) -> Result<(), PmError>,
) -> Result<UpdateOutcome, PmError> {
    let interrupted = || interrupt.interrupted();
    let pin = read_pin(&ctx.home.root)?;
    refuse_ahead(&pin, running)?;
    let mut outcome = run_update_locked(ctx, UpdateOptions::default(), &interrupted, Some(interrupt))?;
    if outcome.exit != Exit::Success {
        return Ok(outcome);
    }
    if interrupted() {
        outcome.exit = Exit::Interrupted;
        return Ok(outcome);
    }
    let root = DestRoot::pin(&ctx.home.root).map_err(|error| PmError::Engine(error.into()))?;
    last(&root)?;
    write_pin(&root, &EnginePin { version: running.version.clone(), commit: running.commit.clone(), release: pin.release })?;
    Ok(outcome)
}

/// 맞춤 갈래 명령의 자동 맞추기 결과.
#[derive(Debug, PartialEq, Eq)]
pub enum CommandSync {
    /// 잠금 안에서 다시 읽으니 이미 같았다(동시에 시작한 다른 명령이 맞췄거나, 다른 PC 가 맞춘 것을 받았다).
    AlreadySame,
    /// 맞췄다(또는 맞추다 멈췄다 — `outcome.exit` 가 성공이 아니고 `pushed` 는 빈 글이다). `from` 은 맞추기 전 기록의 정체다.
    Synced { from: EngineIdentity, outcome: UpdateOutcome, pushed: Pushed },
}

/// 자동 맞추기 — 홈 갱신 잠금 안에서 기록을 다시 읽고, 같으면 하지 않고, 옛 판이면 원격을 받아 다시 보고
/// 그래도 옛 판이면 맞춘 뒤 올린다. 새 판·없음·깨짐은 거절이다. 잠금을
/// 기다리다 Ctrl+C 면 None.
pub fn sync_for_command(ctx: &Ctx, running: &EngineIdentity, interrupt: &InterruptGuard) -> Result<Option<CommandSync>, PmError> {
    let interrupted = || interrupt.interrupted();
    with_update_lock(ctx, &interrupted, || {
        let mut check = record_check(&ctx.home.root, running)?;
        let mut received = Ok(());
        if matches!(check, RecordCheck::Behind(_)) {
            received = receive_home(ctx)?;
            check = record_check(&ctx.home.root, running)?;
        }
        match check {
            RecordCheck::Same(_) => Ok(CommandSync::AlreadySame),
            RecordCheck::Behind(pin) => {
                receive_board(ctx)?;
                let outcome = sync_locked_then(ctx, running, interrupt, &mut |_| Ok(()))?;
                let pushed = if outcome.exit == Exit::Success { push_synced(ctx, running, received, &outcome)? } else { Ok(String::new()) };
                Ok(CommandSync::Synced { from: pin.identity(), outcome, pushed })
            }
            other => Err(PmError::Reject(record_refusal(&ctx.home.root, &other, running).expect("새 판·없음·깨짐은 거절 글이 있다"))),
        }
    })
}

/// 원본 정하기: `--from`(현재 폴더 기준) > `--to` > 프로젝트 안 local.conf `upstream.path`(경로면 그 checkout, 홈 뿌리 기준) > 받는 곳의
/// 최신. 받는 곳은 프로젝트 안이면 기록의 `release=`, 밖이면 기본 받는 곳이다.
fn resolve_origin(place: &UpdatePlace<'_>, release: &str, source: Option<UpdateSource>) -> Result<Origin, Halt> {
    let from_release = |version: Option<String>| -> Result<Origin, Halt> {
        if release.is_empty() {
            return Err(reject("[중단] 받을 곳이 없다(개발 판) — --from <checkout> 을 쓰거나 pm config upstream set <릴리즈 주소> 로 정한다".to_string()));
        }
        Ok(Origin::Release { base: release.to_string(), version })
    };
    match source {
        Some(UpdateSource::Checkout(path)) => return Ok(Origin::Checkout(place.cwd().join(path))),
        Some(UpdateSource::Tag(version)) => return from_release(Some(version)),
        Some(UpdateSource::Latest) => return from_release(None),
        None => {}
    }
    let Some(ctx) = place.project() else { return from_release(None) };
    let conf = load(&ctx.home.local_conf).map_err(|error| Halt::Error(PmError::Engine(error.into())))?;
    let configured = conf.values.iter().rev().find(|(key, _)| key == UPSTREAM_PATH_KEY).map(|(_, value)| value.trim().to_string());
    match configured.filter(|value| !value.is_empty()) {
        Some(value) if classify_upstream(&value) == UpstreamKind::Url => Err(reject(format!(
            "[중단] local.conf upstream.path 가 URL 이다('{value}') — v2 는 git 주소에서 받지 않는다. 줄을 지우거나 checkout 경로로 바꾼다(릴리즈 받는 곳은 pm config upstream set <https 주소>)"
        ))),
        Some(value) => Ok(Origin::Checkout(ctx.home.root.join(expand_home(ctx.env, &value)?))),
        None => from_release(None),
    }
}

/// `~` 로 시작하는 경로를 푼다(Python `Path.expanduser`). 홈 폴더를 정하지 못하면 거절.
fn expand_home(env: &Env, value: &str) -> Result<String, Halt> {
    match expanduser_text(Os::CURRENT, env, &SystemPasswd, value).map_err(|error| Halt::Error(PmError::Engine(error)))? {
        Expansion::Path(path) => Ok(path),
        Expansion::NoHome => Err(reject(format!("[중단] 홈 폴더를 정하지 못해 '~' 를 풀지 못했다: {value}"))),
    }
}

/// 받을 정체(쓰기 0) — 최신은 `VERSION` 의 정체, `--to` 는 판 글, `--from` 은 checkout 빌드 파일의 정체. `same` 은 이 PC 의 pm 과 같은가
/// (`--to` 는 판이 같으면 같다). 개발 checkout 은
/// 원격을 받고 빌드한 뒤의 정체다. 미리보기는 받지도 빌드하지도 않으며, 빌드한 파일이 없으면 빌드한다고 알리고 None 이다.
struct Target {
    identity: Option<EngineIdentity>,
    built: Option<PathBuf>,
    same: bool,
}

fn target_identity(place: &UpdatePlace<'_>, origin: &Origin, pc: &EngineIdentity, dry_run: bool, interrupt: &InterruptGuard) -> Result<Option<Target>, Halt> {
    Ok(Some(match origin {
        Origin::Release { version: Some(version), .. } => Target { identity: None, built: None, same: pc.version == *version },
        Origin::Release { base, version: None } => {
            let latest = crate::engine_check::fetch_latest(place.env(), place.cwd(), base, interrupt).map_err(|halt| match halt {
                crate::engine_check::Halt::Interrupted => Halt::Interrupted,
                crate::engine_check::Halt::Error(error) => Halt::Error(error),
            })?;
            match release_state(pc, &latest) {
                ReleaseState::Same => Target { identity: Some(latest), built: None, same: true },
                ReleaseState::Older => return Err(reject(format!(
                    "[중단] 최신 릴리즈({})가 지금 판({})보다 낮다 — 내리려면 --to {}",
                    latest.version, pc.version, latest.version
                ))),
                ReleaseState::Newer => Target { identity: Some(latest), built: None, same: false },
            }
        }
        Origin::Checkout(checkout) => {
            let state = if dry_run { checkout_state(place, checkout, interrupt)? } else { checkout_build(place, checkout, interrupt)? };
            let Some(identity) = state.identity else {
                place.out().line(&format!("[dry-run] 바꾸기 전에 빌드한다: {} ({})", display(checkout), short_commit(&state.head)));
                return Ok(None);
            };
            place.out().line(&format!("실행 파일 원본: {} · {}", display(&state.path), identity.short()));
            Target { same: identity == *pc, identity: Some(identity), built: Some(state.path) }
        }
    }))
}

fn fetch_failure(error: FetchError, url: &str, asset_url_text: &str, install_shown: &str) -> Halt {
    match error {
        FetchError::Interrupted => Halt::Interrupted,
        FetchError::NoCurl => reject(format!("[중단] curl 을 찾지 못했다 — curl 을 설치하거나 {asset_url_text} 를 받아 {install_shown} 에 둔다")),
        FetchError::Failed { code, stderr } => reject(format!("[중단] 받지 못했다: {url} (curl 종료 코드 {code}: {stderr})")),
        FetchError::TimedOut => reject(format!("[중단] 받지 못했다: {url} ({}초 안에 끝나지 않았다)", DOWNLOAD_TIMEOUT.as_secs())),
        FetchError::Launch(text) => Halt::Error(PmError::Engine(EngineError::new("OS 오류", format!("curl 을 띄우지 못했다: {text}")))),
        FetchError::OptionLike(value) => Halt::Error(PmError::Engine(EngineError::new("값 오류", format!("받기 인자가 옵션 꼴이다: {value}")))),
    }
}

/// 받는 곳에서 `SHA256SUMS` 와 자산을 받아 `staged` 자리에 두고 확인한다(sha256 → 실행 권한 → 정체). 정체가 `expected`(최신의
/// `VERSION`)와 같아야 하고, `--to` 면 판이 요청한 판과 같아야 한다.
fn fetch_release(
    place: &UpdatePlace<'_>,
    base: &str,
    version: Option<&str>,
    expected: Option<&EngineIdentity>,
    staged: &Path,
    install_shown: &str,
    interrupt: &InterruptGuard,
) -> Result<EngineIdentity, Halt> {
    let Some(asset) = release_asset(std::env::consts::OS, std::env::consts::ARCH) else {
        return Err(reject(format!("[중단] 이 OS·아키텍처({} {})용 pm 은 릴리즈에 없다", std::env::consts::OS, std::env::consts::ARCH)));
    };
    let sums_url = asset_url(base, version, SUMS_NAME);
    let url = asset_url(base, version, asset);
    let sums_text = match download_bytes(place.env(), place.cwd(), &sums_url, DOWNLOAD_TIMEOUT, Some(interrupt)).map_err(|error| Halt::Error(PmError::Engine(error)))? {
        Ok(bytes) => bytes,
        Err(error) => return Err(fetch_failure(error, &sums_url, &url, install_shown)),
    };
    let expected_sum = match std::str::from_utf8(&sums_text).map_err(|_| SumsError::Malformed(1)).and_then(|text| sums_entry(text, asset)) {
        Ok(expected_sum) => expected_sum,
        Err(SumsError::Malformed(line)) => return Err(reject(format!("[중단] SHA256SUMS 꼴이 틀렸다({line}째 줄): {sums_url}"))),
        Err(SumsError::Absent(_) | SumsError::Repeated(_)) => return Err(reject(format!("[중단] SHA256SUMS 에 {asset} 줄이 하나가 아니다: {sums_url}"))),
    };
    place.out().line(&format!("실행 파일 받기: {url}"));
    download(place.env(), place.cwd(), &url, staged, Some(interrupt)).map_err(|error| fetch_failure(error, &url, &url, install_shown))?;
    let bytes = std::fs::read(staged).map_err(|error| Halt::Error(PmError::Engine(crate::fs::FsError::io(error, staged).into())))?;
    let got = sha256_hex(&bytes);
    drop(bytes);
    if got != expected_sum {
        return Err(reject(format!("[중단] 받은 {asset} 의 sha256({got})이 SHA256SUMS({expected_sum})와 다르다")));
    }
    make_executable(staged)?;
    let identity = probe(place, staged, interrupt)?;
    if let Some(wanted) = version.filter(|wanted| identity.version != *wanted) {
        return Err(reject(format!("[중단] 받은 판({})이 요청한 판({wanted})과 다르다", identity.short())));
    }
    if let Some(latest) = expected.filter(|latest| identity != **latest) {
        return Err(reject(format!("[중단] 받은 실행 파일({})이 받는 곳의 최신 판({})과 다르다", identity.short(), latest.short())));
    }
    place.out().line(&format!("✓ 실행 파일 확인: {asset} sha256 {} · {}", &got[..12], identity.short()));
    Ok(identity)
}

fn probe(place: &UpdatePlace<'_>, exe: &Path, interrupt: &InterruptGuard) -> Result<EngineIdentity, Halt> {
    probe_identity(exe, place.env(), place.cwd(), Some(interrupt)).map_err(|error| match error {
        ProbeError::Interrupted => Halt::Interrupted,
        ProbeError::Unreadable(text) => reject(format!("[중단] 받은 실행 파일의 판을 읽지 못했다: {} ({text})", display(exe))),
    })
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<(), Halt> {
    use std::os::unix::fs::PermissionsExt;
    const EXECUTABLE_MODE: u32 = 0o755;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(EXECUTABLE_MODE))
        .map_err(|error| Halt::Error(PmError::Engine(crate::fs::FsError::io(error, path).into())))
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<(), Halt> {
    Ok(())
}

fn engine_halt(error: impl Into<EngineError>) -> Halt {
    Halt::Error(PmError::Engine(error.into()))
}

/// checkout 의 HEAD 와 그 커밋을 빌드한 실행 파일(없거나 다른 커밋이면 None).
struct CheckoutBuild {
    path: PathBuf,
    head: String,
    identity: Option<EngineIdentity>,
}

/// `.git` 이 없는 폴더에서는 git 을 부르지 않는다.
fn require_checkout(checkout: &Path) -> Result<(), Halt> {
    if !checkout.join(".git").exists() {
        return Err(reject(format!("[중단] {} 는 git checkout 이 아니다(.git 없음)", display(checkout))));
    }
    Ok(())
}

/// HEAD 와 빌드 파일의 정체를 본다. 아무것도 바꾸지 않는다. 정체를 읽을 수 없는 파일은 다시 빌드할 것으로 본다.
fn checkout_state(place: &UpdatePlace<'_>, checkout: &Path, interrupt: &InterruptGuard) -> Result<CheckoutBuild, Halt> {
    require_checkout(checkout)?;
    let head = checkout_git(place, checkout, &["rev-parse", "HEAD"])?.map_err(|why| reject(format!("[중단] {} 의 HEAD 를 읽지 못했다: {why}", display(checkout))))?;
    let path = checkout.join(CHECKOUT_TARGET_DIR).join(CHECKOUT_RELEASE_DIR).join(binary_name(Os::CURRENT));
    let identity = if path.is_file() {
        match probe_identity(&path, place.env(), place.cwd(), Some(interrupt)) {
            Ok(identity) => Some(identity).filter(|identity| identity.commit == head),
            Err(ProbeError::Unreadable(_)) => None,
            Err(ProbeError::Interrupted) => return Err(Halt::Interrupted),
        }
    } else {
        None
    };
    Ok(CheckoutBuild { path, head, identity })
}

/// checkout 에서 git 한 번. 종료 코드 0 의 표준 출력, 아니면 git 의 글.
fn checkout_git(place: &UpdatePlace<'_>, checkout: &Path, args: &[&str]) -> Result<Result<String, String>, Halt> {
    checkout_git_within(place, checkout, args, None)
}

/// `checkout_git` 에 시간 한도를 준 것. 한도를 넘기면 그 글이다.
fn checkout_git_within(place: &UpdatePlace<'_>, checkout: &Path, args: &[&str], timeout: Option<Duration>) -> Result<Result<String, String>, Halt> {
    let output = match place.git().run_fresh(checkout, args, &[("GIT_TERMINAL_PROMPT", "0")], timeout) {
        Ok(output) => output,
        Err(error @ GitError::Timeout { .. }) => return Ok(Err(EngineError::from(error).detail)),
        Err(error) => return Err(engine_halt(error)),
    };
    Ok(if output.code == 0 { Ok(output.stdout.trim().to_string()) } else { Err(output.stderr.trim().to_string()) })
}

/// 올릴 곳이 있는 브랜치면 원격을 받아 앞으로만 옮긴다. 브랜치가 없거나 올릴 곳이 없으면 그대로다.
fn receive_checkout(place: &UpdatePlace<'_>, checkout: &Path, interrupt: &InterruptGuard) -> Result<(), Halt> {
    let Ok(branch) = checkout_git(place, checkout, &["symbolic-ref", "-q", "HEAD"])? else { return Ok(()) };
    let listed = checkout_git(place, checkout, &["for-each-ref", "--format=%(upstream)", &branch])?;
    if listed.map_err(|why| reject(format!("[중단] {} 의 브랜치를 읽지 못했다: {why}", display(checkout))))?.is_empty() {
        return Ok(());
    }
    let fetched = checkout_git_within(place, checkout, &["fetch", "-q"], Some(CLONE_GIT_TIMEOUT))?;
    if interrupt.interrupted() {
        return Err(Halt::Interrupted);
    }
    if let Err(why) = fetched {
        return Err(reject(format!("[중단] {} 의 원격에 닿지 못했다: {why}", display(checkout))));
    }
    let merged = checkout_git(place, checkout, &["merge", "-q", "--ff-only", "@{upstream}"])?;
    if interrupt.interrupted() {
        return Err(Halt::Interrupted);
    }
    if let Err(why) = merged {
        return Err(reject(format!("[중단] {} 를 원격의 최신으로 옮기지 못했다: {why}", display(checkout))));
    }
    Ok(())
}

/// 원격을 받고, HEAD 를 빌드한 파일이 없으면 빌드한다. 돌려준 정체는 언제나 있다.
fn checkout_build(place: &UpdatePlace<'_>, checkout: &Path, interrupt: &InterruptGuard) -> Result<CheckoutBuild, Halt> {
    require_checkout(checkout)?;
    receive_checkout(place, checkout, interrupt)?;
    let ready = checkout_state(place, checkout, interrupt)?;
    if ready.identity.is_some() {
        return Ok(ready);
    }
    build_checkout(place, checkout, &ready.head, interrupt)?;
    let built = checkout_state(place, checkout, interrupt)?;
    if built.identity.is_none() {
        return Err(reject(format!("[중단] 빌드한 실행 파일이 checkout HEAD({})와 다르다: {}", short_commit(&built.head), display(&built.path))));
    }
    Ok(built)
}

/// `cargo build` 를 물려준 출력으로 돌린다.
fn build_checkout(place: &UpdatePlace<'_>, checkout: &Path, head: &str, interrupt: &InterruptGuard) -> Result<(), Halt> {
    let Some(cargo) = crate::git::which(CARGO, place.env()).map_err(engine_halt)? else {
        return Err(reject(format!("[중단] cargo 를 찾지 못해 {} 를 빌드하지 못했다", display(checkout))));
    };
    place.out().line(&format!("빌드: {} ({})", display(checkout), short_commit(head)));
    place.out().flush();
    let status = std::process::Command::new(&cargo)
        .args(BUILD_ARGS)
        .arg(checkout.join(CHECKOUT_TARGET_DIR))
        .current_dir(checkout)
        .stdin(std::process::Stdio::null())
        .env_clear()
        .envs(child_env_of(place.env()))
        .status()
        .map_err(|error| engine_halt(EngineError::new("OS 오류", format!("cargo 를 띄우지 못했다: {} ({error})", display(&cargo)))))?;
    if interrupt.interrupted() {
        return Err(Halt::Interrupted);
    }
    if !status.success() {
        return Err(reject(format!("[중단] {} 를 빌드하지 못했다(종료 코드 {})", display(checkout), crate::git::exit_code(status))));
    }
    Ok(())
}

/// 확인 전 자리에 `source` 를 복사하고(새 파일, 실행 권한) 정체가 `expected` 와 같은지 본다.
fn stage_checkout(place: &UpdatePlace<'_>, source: &Path, staged: &Path, expected: &EngineIdentity, interrupt: &InterruptGuard) -> Result<(), Halt> {
    copy_new(source, staged).map_err(|error| Halt::Error(PmError::Engine(error.into())))?;
    let identity = probe(place, staged, interrupt)?;
    if identity != *expected {
        return Err(reject(format!("[중단] 복사한 실행 파일({})이 빌드한 실행 파일({})과 다르다", identity.short(), expected.short())));
    }
    Ok(())
}

/// `--dry-run`, 다른 판: OS 임시 폴더에 받아 확인하고 바뀜 줄(설치본·홈에 아무것도 쓰지 않는다).
fn preview(place: &UpdatePlace<'_>, origin: &Origin, target: &Target, pc: &EngineIdentity, interrupt: &InterruptGuard) -> Result<UpdateRun, PmError> {
    let identity = match origin {
        Origin::Release { base, version } => {
            let folder = std::env::temp_dir().join(format!("{PREVIEW_DIR_PREFIX}{}-{}", std::process::id(), crate::random::uuid4_hex()?));
            std::fs::create_dir(&folder).map_err(|error| PmError::Engine(crate::fs::FsError::io(error, &folder).into()))?;
            let folder = PreviewDir(folder);
            let staged = folder.0.join(staged_binary_name(Os::CURRENT));
            match fetch_release(place, base, version.as_deref(), None, &staged, &display(&folder.0), interrupt) {
                Ok(identity) => identity,
                Err(halt) => return halted(halt),
            }
        }
        Origin::Checkout(_) => target.identity.clone().expect("checkout 원본은 정체를 정한 뒤 온다"),
    };
    place.out().line(&format!("[dry-run] 이 PC 의 pm: {} → {} (바꾸지 않음)", pc.short(), identity.short()));
    if place.project().is_some() {
        place.out().line("[dry-run] 프로젝트 파일 미리보기는 바꾼 뒤 pm update --dry-run --finish 로 본다.");
    }
    Ok(UpdateRun::kept(Exit::Success))
}

/// 설치 잠금 안의 받기·확인·교체 — Windows 옛 파일 지우기, 남은 확인 전 파일 치우기, 받기(또는 복사)와 확인, 설치본 교체. 바꾼 뒤의
/// 정체를 돌려준다.
fn replace_locked(place: &UpdatePlace<'_>, places: &PcPlaces, origin: &Origin, target: &Target, interrupt: &InterruptGuard) -> Result<EngineIdentity, Halt> {
    if Os::CURRENT == Os::Windows {
        remove_old_binaries(&places.install_dir, SwapNames::pm(Os::CURRENT).old_prefix, Os::CURRENT, place.out())?;
    }
    std::fs::create_dir_all(&places.install_dir).map_err(|error| Halt::Error(PmError::Engine(crate::fs::FsError::io(error, &places.install_dir).into())))?;
    clear_staged(&places.staged)?;
    let mut staged = Staged { path: places.staged.clone(), keep: false };
    let identity = match (origin, &target.built, &target.identity) {
        (Origin::Release { base, version }, _, expected) => {
            fetch_release(place, base, version.as_deref(), expected.as_ref(), &staged.path, &display(&places.install), interrupt)?
        }
        (Origin::Checkout(_), Some(built), Some(identity)) => {
            stage_checkout(place, built, &staged.path, identity, interrupt)?;
            identity.clone()
        }
        (Origin::Checkout(_), _, _) => unreachable!("checkout 원본은 빌드 파일과 정체를 정한 뒤 온다"),
    };
    if interrupt.interrupted() {
        return Err(Halt::Interrupted);
    }
    place_verified(places, place.out())?;
    staged.keep = true;
    Ok(identity)
}

/// 설치본의 `--home <홈> update --finish` 를 띄워 기다린다(표준 입출력 물려줌). 종료 코드 0·1·2·130 은 그대로, 그 밖·신호는 엔진 오류.
/// 표준 출력이 단말이 아니면(파이프·파일) 부모가 모아 둔 줄이 있으므로 띄우기 전에 비운다 — 자식의 줄이 부모의 받기·확인·교체 줄 뒤에
/// 오게 한다. 표준 오류는 줄마다 쓰므로 비울 것이 없다.
fn spawn_finish(ctx: &Ctx, exe: &Path) -> Result<Exit, PmError> {
    ctx.out.flush();
    let mut command = std::process::Command::new(exe);
    command.arg("--home").arg(&ctx.home.root).args(FINISH_ARGS).current_dir(ctx.cwd).env_clear().envs(child_env_of(ctx.env));
    for (name, value) in crate::console::inherited_capture_pairs(ctx.out) {
        command.env(name, value);
    }
    let status = command.status().map_err(|error| {
        PmError::Engine(EngineError::new("OS 오류", format!("완료 단계를 띄우지 못했다: {} ({error}) — pm update --finish 로 다시 한다", display(exe))))
    })?;
    match status.code() {
        Some(0) => Ok(Exit::Success),
        Some(1) => Ok(Exit::Rejected),
        Some(2) => Ok(Exit::UsageError),
        Some(130) => Ok(Exit::Interrupted),
        other => Err(PmError::Engine(EngineError::new(
            "OS 오류",
            format!("완료 단계가 {} 로 끝났다 — pm update --finish 로 다시 한다", other.map_or_else(|| "신호".to_string(), |code| format!("종료 코드 {code}"))),
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board_git::testhome::Memory;
    use crate::git::RealGit;
    use crate::out::{Encoding, Sink};
    use crate::update_apply::tests::UpdateHome;
    use crate::worktree_git::slot_fixture::FIXED_CLOCK;
    use pm_core::engine_pin::render_pin;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    const ROLE: &str = ".project_manager/wiki/pm_role.md";
    const RECEIPT: &str = ".project_manager/install.json";

    fn running() -> EngineIdentity {
        EngineIdentity { version: "v2.0.0".into(), commit: "a".repeat(40) }
    }

    fn pin_path(home: &UpdateHome) -> PathBuf {
        home.home.root.join(".project_manager").join("engine.pin")
    }

    fn write_record(home: &UpdateHome, version: &str, commit: char, release: &str) -> String {
        let text = render_pin(&EnginePin { version: version.into(), commit: commit.to_string().repeat(40), release: release.into() });
        std::fs::write(pin_path(home), &text).unwrap();
        text
    }

    /// `body` 에 이 홈의 맥락과 시험 깃발(Ctrl+C 아님)을 준다. 표준 출력·오류 글도 돌려준다.
    fn with_ctx<T>(home: &UpdateHome, body: impl FnOnce(&Ctx, &InterruptGuard) -> T) -> (T, String, String) {
        let (stdout, stderr) = (Memory::default(), Memory::default());
        let sink = |writer: Box<dyn std::io::Write>| Sink { writer, terminal: false, encoding: Encoding::Utf8 };
        let out = Out::new(sink(Box::new(stdout.clone())), sink(Box::new(stderr.clone())));
        let git = RealGit::new(&home.env).unwrap();
        let ctx = Ctx { home: home.home.clone(), cwd: &home.home.root, env: &home.env, git: &git, out: &out, clock: &FIXED_CLOCK };
        let guard = InterruptGuard::with_flag(Arc::new(AtomicBool::new(false)));
        let value = body(&ctx, &guard);
        out.flush();
        (value, stdout.text(), stderr.text())
    }

    /// AT-005: 새 판 기록이면 출하본 맞추기를 돌지 않고 거절한다(파일 그대로). 없음·깨짐도 거절이다.
    #[test]
    fn ahead_record_refuses_before_any_sync() {
        let home = UpdateHome::new("claude", "claude_code");
        home.commit();
        let text = write_record(&home, "v3.0.0", 'b', "");
        let (result, out, err) = with_ctx(&home, |ctx, guard| sync_locked_then(ctx, &running(), guard, &mut |_| Ok(())));
        let Err(PmError::Reject(line)) = result else { panic!("거절이 아니다") };
        assert_eq!(line, "[중단] 이 프로젝트는 pm v3.0.0 으로 맞춰져 있다. 이 PC 의 pm 은 v2.0.0 이다. pm update 로 올린다");
        assert_eq!((out.as_str(), err.as_str()), ("", ""), "출하본 맞추기를 돌지 않는다");
        assert!(!home.home.root.join(ROLE).exists());
        assert_eq!(std::fs::read_to_string(pin_path(&home)).unwrap(), text);
        std::fs::remove_file(pin_path(&home)).unwrap();
        let (result, _, _) = with_ctx(&home, |ctx, guard| sync_locked_then(ctx, &running(), guard, &mut |_| Ok(())));
        assert!(matches!(result, Err(PmError::Reject(line)) if line.starts_with("[중단] 맞춘 판 기록이 없다: ")));
    }

    /// 개발 checkout 의 fetch 에는 한도가 있고, 한도를 넘기면 원격에 닿지 못한 것이며, 끊겼으면 원격 탓을 하지 않는다.
    #[test]
    fn a_checkout_fetch_has_a_time_limit() {
        struct Limits<'a>(&'a RealGit<'a>, std::cell::RefCell<Vec<Option<Duration>>>, bool);
        impl GitRunner for Limits<'_> {
            fn run(&self, cwd: &Path, args: &[&str], env: &[(&str, &str)], timeout: Option<Duration>) -> Result<crate::git::GitOutput, GitError> {
                if args.first() == Some(&"fetch") {
                    self.1.borrow_mut().push(timeout);
                    if self.2 {
                        return crate::git::scripted::timed_out(cwd, args, timeout.expect("한도"));
                    }
                }
                self.0.run(cwd, args, env, timeout)
            }
        }
        let home = UpdateHome::new("claude", "claude_code");
        home.commit();
        let sh = |args: &[&str]| crate::board_git::testhome::sh(&home.env, &home.home.root, args);
        let branch = sh(&["rev-parse", "--abbrev-ref", "HEAD"]);
        sh(&["remote", "add", "origin", &display(&home.home.root)]);
        sh(&["fetch", "-q", "origin"]);
        sh(&["branch", "-q", &format!("--set-upstream-to=origin/{}", branch.trim())]);
        let receive = |late: bool, stopped: bool| {
            let real = RealGit::new(&home.env).unwrap();
            let git = Limits(&real, Default::default(), late);
            let (out, _) = Out::capture();
            let ctx = Ctx { home: home.home.clone(), cwd: &home.home.root, env: &home.env, git: &git, out: &out, clock: &FIXED_CLOCK };
            let result = receive_checkout(&UpdatePlace::Project(&ctx), &home.home.root, &InterruptGuard::with_flag(Arc::new(AtomicBool::new(stopped))));
            assert_eq!(*git.1.borrow(), [Some(CLONE_GIT_TIMEOUT)]);
            result
        };
        assert!(receive(false, false).is_ok());
        assert!(matches!(receive(true, false), Err(Halt::Error(PmError::Reject(text))) if text.contains("의 원격에 닿지 못했다: ")));
        assert!(matches!(receive(true, true), Err(Halt::Interrupted)));
    }

    /// AT-005: 맞추기가 실패하면(설치 기록 없음 → 출하본 맞추기 거절) 끝 단계를 돌지 않고 기록을 바꾸지 않는다.
    #[test]
    fn failed_sync_keeps_the_record() {
        let home = UpdateHome::new("claude", "claude_code");
        std::fs::remove_file(home.home.root.join(RECEIPT)).unwrap();
        home.commit();
        let text = write_record(&home, "v1.0.0", 'b', "file:///mirror");
        let mut last_ran = false;
        let (result, _, err) = with_ctx(&home, |ctx, guard| sync_locked_then(ctx, &running(), guard, &mut |_| { last_ran = true; Ok(()) }));
        assert_eq!(result.unwrap().exit, Exit::Rejected, "{err}");
        assert!(!last_ran);
        assert_eq!(std::fs::read_to_string(pin_path(&home)).unwrap(), text);
    }

    /// AT-005: 옛 판 기록을 맞추면 기록은 이 pm 의 판·커밋이 되고 `release=` 는 그대로다. 바꾼 파일 목록에 출하 파일이 든다. 자동
    /// 맞추기는 같음이면 맞추지 않고, 없음은 거절이다.
    #[test]
    fn sync_writes_this_pm_and_keeps_release() {
        let home = UpdateHome::new("claude", "claude_code");
        home.commit();
        write_record(&home, "v1.0.0", 'b', "file:///mirror");
        let (result, _, err) = with_ctx(&home, |ctx, guard| sync_for_command(ctx, &running(), guard));
        let Some(CommandSync::Synced { from, outcome, pushed }) = result.unwrap() else { panic!("맞추지 않았다: {err}") };
        assert_eq!(from, EngineIdentity { version: "v1.0.0".into(), commit: "b".repeat(40) });
        assert_eq!((outcome.exit, pushed), (Exit::Success, Ok(" (원격이 없어 커밋까지)".to_string())), "{err}");
        assert!(outcome.changed.iter().any(|rel| rel == ROLE), "{:?}", outcome.changed);
        assert_eq!(
            std::fs::read_to_string(pin_path(&home)).unwrap(),
            render_pin(&EnginePin { version: "v2.0.0".into(), commit: "a".repeat(40), release: "file:///mirror".into() })
        );
        let (result, _, _) = with_ctx(&home, |ctx, guard| sync_for_command(ctx, &running(), guard));
        assert_eq!(result.unwrap(), Some(CommandSync::AlreadySame));
        std::fs::remove_file(pin_path(&home)).unwrap();
        let (result, _, _) = with_ctx(&home, |ctx, guard| sync_for_command(ctx, &running(), guard));
        assert!(matches!(result, Err(PmError::Reject(line)) if line.starts_with("[중단] 맞춘 판 기록이 없다: ")));
    }
}
