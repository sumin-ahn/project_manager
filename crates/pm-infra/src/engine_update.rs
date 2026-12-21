//! `pm update` 의 받기·확인·교체와 완료 (R6-07 설계 8장).
//!
//! 차례(쓰는 실행, `--finish`·`--changes` 아님): 갱신 잠금 → 판 고정 읽기(엄격)·자리 확인 → 원본 정하기 → 받기(`SHA256SUMS` → 자산) →
//! 확인(sha256 = `SHA256SUMS` 의 그 줄 → 실행 권한 → 정체 줄) → 같은 정체면 같은 프로세스에서 완료 → 깃발 → 판 고정 쓰기 → 교체(실패면 판
//! 고정을 앞 바이트로 되돌림) → 잠금을 풀고 새 실행 파일의 `update --finish` 를 띄워 기다림. 받은 파일을 실행하는 자리(정체 줄)는
//! sha256 이 맞은 뒤에만 온다. 막는 조건은 판 고정·실행 파일·출하 파일 쓰기 전에 본다. 확인 전 파일은 `bin/pm.new`·`.pm-fetch-*` 이름
//! 으로만 있고 실패하면 지운다(미리보기는 OS 임시 폴더).
//!
//! 완료(`--finish`, 같은 정체): 잠금 안에서 판 고정 확인 → (`shipped` ≠ `commit` 이면) 진입 스크립트 계획 → R6-06 출하본 맞추기 →
//! 성공이면 진입 스크립트 쓰기와 `shipped` = `commit`.
//!
//! 다리(R9-02, v2.1.0 에서 지운다): 쓰는 꼴(인자 없음·`--to`·`--from`·`--finish`)은 다리 중간 홈이면 인자 없음·`--finish` 는 `pm bridge`
//! 와 같은 일을 하고 `--to`·`--from` 은 거절한다. 다리의 홈 단계를 마친 홈이면 잠금 안 첫머리에서 클론 단계를 돈다. `--dry-run`·
//! `--check`·`--changes` 는 다리를 보지 않는다.

use crate::bridge::{bridge_pending_line, bridge_state, clone_stage, run_bridge, v1_engine_present, BridgeState};
use crate::conf_store::load;
use crate::ctx::Ctx;
use crate::engine_check::CheckForm;
use crate::engine_fetch::{download, probe_identity, FetchError, ProbeError};
use crate::engine_install::{
    bin_rel, discard, home_path, place_staged, prepare_staged, refuse_unsafe_engine_places, remove_old_binaries, replace_error_text, stage_copy, PlaceOps, RealPlaceOps,
    ReplaceError,
};
use crate::engine_pin_store::{check_running, pin_missing_line, read_pin, read_pin_bytes, write_pin, write_pin_bytes};
use crate::entry_script::{apply_refresh, plan_refresh};
use crate::install_files::{DestError, DestRoot};
use crate::paths::display;
use crate::process::{child_env_of, InterruptGuard};
use crate::update::{run_update_locked, with_update_lock, UpdateOptions};
use crate::user_home::{expanduser_text, Expansion, SystemPasswd};
use pm_core::engine_pin::{binary_name, release_state, short_commit, staged_binary_name, EngineIdentity, EnginePin, ReleaseState, BIN_DIR_RELPATH};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::platform::Os;
use pm_core::release_rules::{asset_url, release_asset, release_notes_url, sums_entry, SumsError, SUMS_NAME};
use pm_core::sha256::sha256_hex;
use pm_core::update_rules::backup_line;
use pm_core::upstream_rules::{classify_upstream, UpstreamKind};
use std::path::{Path, PathBuf};

/// local.conf 의 개발 checkout 키.
const UPSTREAM_PATH_KEY: &str = "upstream.path";
/// 빌드한 실행 파일의 checkout 안 자리.
const CHECKOUT_BUILD_DIR: [&str; 2] = ["target", "release"];
/// 미리보기 받기 폴더 이름 앞.
const PREVIEW_DIR_PREFIX: &str = "pm-update-";
/// 받기 중 `SHA256SUMS` 임시 이름 앞(`bin/` 아래).
const FETCH_PREFIX: &str = ".pm-fetch-";
/// 완료 단계 하위 명령.
const FINISH_ARGS: [&str; 2] = ["update", "--finish"];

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

/// `pm update` 인자 — `source` 가 None 이면 원본 차례(8.2절)로 고른다. `finish` 는 받기·교체 없이 완료만. `check` 가 있으면 받는 곳의
/// 최신 판과 견주기만 한다(`--check`, T-1167).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EngineUpdateOptions {
    pub source: Option<UpdateSource>,
    pub finish: bool,
    pub dry_run: bool,
    pub changes: bool,
    pub check: Option<CheckForm>,
}

/// 결과 — 종료와 실행 파일을 바꿨는가(콘솔 `[u]` 가 본다).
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

fn unsafe_places(error: DestError) -> PmError {
    match error {
        DestError::Unsafe(text) => PmError::Reject(format!("[중단] {text}")),
        other => PmError::Engine(other.into()),
    }
}

/// `pm update` 진입 — `--changes`, `--finish`, 받기·교체 갈래를 고른다.
pub fn run_engine_update(ctx: &Ctx, running: &EngineIdentity, options: &EngineUpdateOptions, interrupt: &InterruptGuard) -> Result<UpdateRun, PmError> {
    let interrupted = || interrupt.interrupted();
    if let Some(form) = options.check {
        return crate::engine_check::check(ctx, running, form, interrupt).map(UpdateRun::kept);
    }
    if options.changes {
        let pin = check_running(&ctx.home.root, running)?;
        ctx.out.line(&release_notes_line(&pin));
        return run_update_locked(ctx, UpdateOptions { dry_run: false, changes: true }, &interrupted, Some(interrupt)).map(UpdateRun::kept);
    }
    if !options.dry_run && v1_engine_present(&ctx.home.root)? {
        if let BridgeState::Pending(_) = bridge_state(&ctx.home.root)? {
            if options.source.is_some() {
                return Err(PmError::Reject(bridge_pending_line()));
            }
            return run_bridge(ctx, running, interrupt).map(UpdateRun::kept);
        }
    }
    if options.finish {
        return finish(ctx, running, options.dry_run, interrupt).map(UpdateRun::kept);
    }
    if options.dry_run {
        return preview(ctx, running, options.source.clone(), interrupt);
    }
    let held = with_update_lock(ctx, &interrupted, || Ok(transfer_locked(ctx, running, options.source.clone(), interrupt)))?;
    let step = match held {
        None => return Ok(UpdateRun::kept(Exit::Interrupted)),
        Some(Err(halt)) => return halted(halt),
        Some(Ok(step)) => step,
    };
    match step {
        Step::Done(exit) => Ok(UpdateRun::kept(exit)),
        Step::Replaced => {
            if interrupted() {
                ctx.out.err_line("완료 단계를 하지 않았다 — pm-update --finish");
                return Ok(UpdateRun { exit: Exit::Interrupted, replaced: true });
            }
            spawn_finish(ctx).map(|exit| UpdateRun { exit, replaced: true })
        }
    }
}

/// `--changes` 의 릴리즈 안내 줄.
fn release_notes_line(pin: &EnginePin) -> String {
    if pin.release.is_empty() {
        "릴리즈 안내: (받을 곳 없음 — 개발 판 고정)".to_string()
    } else {
        format!("릴리즈 안내: {}", release_notes_url(&pin.release, None))
    }
}

/// 잠금 안 받기·교체의 끝.
enum Step {
    Done(Exit),
    Replaced,
}

/// 완료 — 쓰는 실행은 갱신 잠금 안에서.
pub fn finish(ctx: &Ctx, running: &EngineIdentity, dry_run: bool, interrupt: &InterruptGuard) -> Result<Exit, PmError> {
    let interrupted = || interrupt.interrupted();
    if dry_run {
        check_running(&ctx.home.root, running)?;
        return run_update_locked(ctx, UpdateOptions { dry_run: true, changes: false }, &interrupted, Some(interrupt));
    }
    Ok(with_update_lock(ctx, &interrupted, || {
        clone_stage_if_home_done(ctx)?;
        finish_locked(ctx, running, interrupt)
    })?
    .unwrap_or(Exit::Interrupted))
}

/// 다리의 홈 단계를 마친 홈이면 클론 단계를 돌고 낸 줄을 표준 출력에 쓴다(쓰는 `pm update` 의 잠금 안 첫머리, R9-02).
fn clone_stage_if_home_done(ctx: &Ctx) -> Result<(), PmError> {
    if let BridgeState::HomeDone(_) = bridge_state(&ctx.home.root)? {
        for line in clone_stage(ctx)? {
            ctx.out.line(&line);
        }
    }
    Ok(())
}

/// 잠금을 쥔 완료(끝 단계 없음).
fn finish_locked(ctx: &Ctx, running: &EngineIdentity, interrupt: &InterruptGuard) -> Result<Exit, PmError> {
    finish_locked_then(ctx, running, interrupt, &mut |_| Ok(()))
}

/// 잠금을 쥔 완료 — 판 고정 확인, 진입 스크립트 계획(쓰기 전), 출하본 맞추기, 진입 스크립트 쓰기, 끝 단계(`last`, 다리의 B13·B01),
/// `shipped` 쓰기. 출하본 맞추기가 성공이 아니면 진입 스크립트·끝 단계·`shipped` 를 하지 않는다.
pub fn finish_locked_then(
    ctx: &Ctx,
    running: &EngineIdentity,
    interrupt: &InterruptGuard,
    last: &mut dyn FnMut(&DestRoot) -> Result<(), PmError>,
) -> Result<Exit, PmError> {
    let interrupted = || interrupt.interrupted();
    let pin = check_running(&ctx.home.root, running)?;
    let root = DestRoot::pin(&ctx.home.root).map_err(|error| PmError::Engine(error.into()))?;
    let refresh = if pin.shipped != pin.commit { Some(plan_refresh(&root).map_err(unsafe_places)?) } else { None };
    let exit = run_update_locked(ctx, UpdateOptions::default(), &interrupted, Some(interrupt))?;
    if exit != Exit::Success {
        return Ok(exit);
    }
    if interrupted() {
        return Ok(Exit::Interrupted);
    }
    if let Some(changes) = refresh {
        let (written, backups) = apply_refresh(&root, ctx.git, ctx.clock, &changes)?;
        for (rel, target) in backups {
            ctx.out.line(&backup_line(&rel, &target));
        }
        if !written.is_empty() {
            ctx.out.line(&format!("✓ 진입 스크립트 {}개를 이 판 본문으로 바꿨다: {}", written.len(), written.join(", ")));
        }
    }
    if interrupted() {
        return Ok(Exit::Interrupted);
    }
    last(&root)?;
    write_pin(&root, &EnginePin { shipped: pin.commit.clone(), ..pin })?;
    Ok(Exit::Success)
}

/// 원본 정하기(8.2절): `--from` > `--to` > local.conf `upstream.path`(경로면 그 checkout, 홈 뿌리 기준) > 받는 곳의 최신.
fn resolve_origin(ctx: &Ctx, pin: &EnginePin, source: Option<UpdateSource>) -> Result<Origin, Halt> {
    let release = |version: Option<String>| -> Result<Origin, Halt> {
        if pin.release.is_empty() {
            return Err(reject(
                "[중단] 판 고정에 받을 곳이 없다(개발 판 고정) — --from <checkout> 을 쓰거나 pm-config upstream set <릴리즈 주소> 로 정한다".to_string(),
            ));
        }
        Ok(Origin::Release { base: pin.release.clone(), version })
    };
    match source {
        Some(UpdateSource::Checkout(path)) => return Ok(Origin::Checkout(ctx.cwd.join(path))),
        Some(UpdateSource::Tag(version)) => return release(Some(version)),
        Some(UpdateSource::Latest) => return release(None),
        None => {}
    }
    let conf = load(&ctx.home.local_conf).map_err(|error| Halt::Error(PmError::Engine(error.into())))?;
    let configured = conf.values.iter().rev().find(|(key, _)| key == UPSTREAM_PATH_KEY).map(|(_, value)| value.trim().to_string());
    match configured.filter(|value| !value.is_empty()) {
        Some(value) if classify_upstream(&value) == UpstreamKind::Url => Err(reject(format!(
            "[중단] local.conf upstream.path 가 URL 이다('{value}') — v2 는 git 주소에서 받지 않는다. 줄을 지우거나 checkout 경로로 바꾼다(릴리즈 받는 곳은 pm-config upstream set <https 주소>)"
        ))),
        Some(value) => Ok(Origin::Checkout(ctx.home.root.join(expand_home(ctx, &value)?))),
        None => release(None),
    }
}

/// `~` 로 시작하는 경로를 푼다(Python `Path.expanduser`). 홈 폴더를 정하지 못하면 거절.
pub fn expand_home(ctx: &Ctx, value: &str) -> Result<String, Halt> {
    match expanduser_text(Os::CURRENT, ctx.env, &SystemPasswd, value).map_err(|error| Halt::Error(PmError::Engine(error)))? {
        Expansion::Path(path) => Ok(path),
        Expansion::NoHome => Err(reject(format!("[중단] 홈 폴더를 정하지 못해 '~' 를 풀지 못했다: {value}"))),
    }
}

/// 받은 정체와 그 파일.
struct Fetched {
    identity: EngineIdentity,
    staged: Option<Staged>,
}

/// 받기·확인. `dir` 은 받는 폴더(`bin/` 또는 미리보기 임시 폴더), `stage` 는 checkout 원본을 확인 전 자리에 복사할 뿌리(쓰는 실행만).
fn fetch_verified(ctx: &Ctx, running: &EngineIdentity, origin: &Origin, dir: &Path, stage: Option<&DestRoot>, interrupt: &InterruptGuard) -> Result<Fetched, Halt> {
    match origin {
        Origin::Release { base, version } => fetch_release(ctx, running, base, version.as_deref(), dir, interrupt),
        Origin::Checkout(path) => fetch_checkout(ctx, path, stage, interrupt),
    }
}

fn fetch_failure(error: FetchError, url: &str, asset_url_text: &str, bin_shown: &str) -> Halt {
    match error {
        FetchError::Interrupted => Halt::Interrupted,
        FetchError::NoCurl => reject(format!("[중단] curl 을 찾지 못했다 — curl 을 설치하거나 {asset_url_text} 를 받아 {bin_shown} 에 둔다")),
        FetchError::Failed { code, stderr } => reject(format!("[중단] 받지 못했다: {url} (curl 종료 코드 {code}: {stderr})")),
        FetchError::TimedOut => reject(format!("[중단] 받지 못했다: {url} ({}초 안에 끝나지 않았다)", crate::engine_fetch::DOWNLOAD_TIMEOUT.as_secs())),
        FetchError::Launch(text) => Halt::Error(PmError::Engine(EngineError::new("OSError", format!("curl 을 띄우지 못했다: {text}")))),
        FetchError::OptionLike(value) => Halt::Error(PmError::Engine(EngineError::new("ValueError", format!("받기 인자가 옵션 꼴이다: {value}")))),
    }
}

fn fetch_release(ctx: &Ctx, running: &EngineIdentity, base: &str, version: Option<&str>, dir: &Path, interrupt: &InterruptGuard) -> Result<Fetched, Halt> {
    let Some(asset) = release_asset(std::env::consts::OS, std::env::consts::ARCH) else {
        return Err(reject(format!("[중단] 이 OS·아키텍처({} {})용 pm 은 릴리즈에 없다", std::env::consts::OS, std::env::consts::ARCH)));
    };
    let sums_url = asset_url(base, version, SUMS_NAME);
    let url = asset_url(base, version, asset);
    let bin_shown = display(&home_path(&ctx.home.root, &bin_rel(binary_name(Os::CURRENT))));
    let sums = Staged { path: dir.join(format!("{FETCH_PREFIX}{}.sums", std::process::id())), keep: false };
    download(ctx.env, ctx.cwd, &sums_url, &sums.path, Some(interrupt)).map_err(|error| fetch_failure(error, &sums_url, &url, &bin_shown))?;
    let sums_text = std::fs::read(&sums.path).map_err(|error| Halt::Error(PmError::Engine(crate::fs::FsError::io(error, &sums.path).into())))?;
    drop(sums);
    let expected = match std::str::from_utf8(&sums_text).map_err(|_| SumsError::Malformed(1)).and_then(|text| sums_entry(text, asset)) {
        Ok(expected) => expected,
        Err(SumsError::Malformed(line)) => return Err(reject(format!("[중단] SHA256SUMS 꼴이 틀렸다({line}째 줄): {sums_url}"))),
        Err(SumsError::Absent(_) | SumsError::Repeated(_)) => return Err(reject(format!("[중단] SHA256SUMS 에 {asset} 줄이 하나가 아니다: {sums_url}"))),
    };
    ctx.out.line(&format!("실행 파일 받기: {url}"));
    let staged = Staged { path: dir.join(staged_binary_name(Os::CURRENT)), keep: false };
    download(ctx.env, ctx.cwd, &url, &staged.path, Some(interrupt)).map_err(|error| fetch_failure(error, &url, &url, &bin_shown))?;
    let bytes = std::fs::read(&staged.path).map_err(|error| Halt::Error(PmError::Engine(crate::fs::FsError::io(error, &staged.path).into())))?;
    let got = sha256_hex(&bytes);
    drop(bytes);
    if got != expected {
        return Err(reject(format!("[중단] 받은 {asset} 의 sha256({got})이 SHA256SUMS({expected})와 다르다")));
    }
    make_executable(&staged.path)?;
    let identity = probe(ctx, &staged.path, interrupt)?;
    match version {
        Some(wanted) if identity.version != wanted => {
            return Err(reject(format!("[중단] 받은 판({})이 요청한 판({wanted})과 다르다", identity.short())));
        }
        None if release_state(running, &identity) == ReleaseState::Older => {
            return Err(reject(format!(
                "[중단] 최신 릴리즈({})가 지금 판({})보다 낮다 — 내리려면 --to {}",
                identity.version, running.version, identity.version
            )));
        }
        _ => {}
    }
    ctx.out.line(&format!("✓ 실행 파일 확인: {asset} sha256 {} · {}", &got[..12], identity.short()));
    Ok(Fetched { identity, staged: Some(staged) })
}

fn probe(ctx: &Ctx, exe: &Path, interrupt: &InterruptGuard) -> Result<EngineIdentity, Halt> {
    probe_identity(exe, ctx.env, ctx.cwd, Some(interrupt)).map_err(|error| match error {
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

/// `--from` 원본: `.git` 확인(없으면 git 0회) → 빌드 파일 있음 → 정체 → checkout HEAD 와 커밋 비교 → (쓰는 실행이면) 확인 전 자리로 복사.
fn fetch_checkout(ctx: &Ctx, checkout: &Path, stage: Option<&DestRoot>, interrupt: &InterruptGuard) -> Result<Fetched, Halt> {
    if !checkout.join(".git").exists() {
        return Err(reject(format!("[중단] {} 는 git checkout 이 아니다(.git 없음)", display(checkout))));
    }
    let mut built = checkout.to_path_buf();
    built.extend(CHECKOUT_BUILD_DIR);
    built.push(binary_name(Os::CURRENT));
    if !built.is_file() {
        return Err(reject(format!("[중단] 빌드한 실행 파일이 없다: {} — cargo build --release --locked -p pm-cli 를 먼저 돌린다", display(&built))));
    }
    let identity = probe(ctx, &built, interrupt)?;
    let output = ctx.git.run(checkout, &["rev-parse", "HEAD"], &[], None)
        .map_err(|error| Halt::Error(PmError::Engine(error.into())))?;
    let head = output.stdout.trim().to_string();
    if output.code != 0 || head != identity.commit {
        return Err(reject(format!(
            "[중단] checkout HEAD({})와 빌드한 실행 파일({})이 다르다 — 다시 빌드한다",
            short_commit(&head),
            short_commit(&identity.commit)
        )));
    }
    ctx.out.line(&format!("실행 파일 원본: {} · {}", display(&built), identity.short()));
    let staged = match stage {
        Some(root) => Some(Staged { path: stage_copy(root, Os::CURRENT, &built)?, keep: false }),
        None => None,
    };
    Ok(Fetched { identity, staged })
}

/// `--dry-run`: OS 임시 폴더에 받아 판 바뀜 두 줄(홈에 아무것도 쓰지 않는다). 받은 정체가 지금과 같으면 R6-06 미리보기.
fn preview(ctx: &Ctx, running: &EngineIdentity, source: Option<UpdateSource>, interrupt: &InterruptGuard) -> Result<UpdateRun, PmError> {
    let interrupted = || interrupt.interrupted();
    let pin = read_pin(&ctx.home.root)?;
    let origin = match resolve_origin(ctx, &pin, source) {
        Ok(origin) => origin,
        Err(halt) => return halted(halt),
    };
    let folder = std::env::temp_dir().join(format!("{PREVIEW_DIR_PREFIX}{}-{}", std::process::id(), crate::random::uuid4_hex()?));
    std::fs::create_dir(&folder).map_err(|error| PmError::Engine(crate::fs::FsError::io(error, &folder).into()))?;
    let folder = PreviewDir(folder);
    let fetched = match fetch_verified(ctx, running, &origin, &folder.0, None, interrupt) {
        Ok(fetched) => fetched,
        Err(halt) => return halted(halt),
    };
    if fetched.identity == *running {
        ctx.out.line(&format!("실행 파일: {} (그대로)", running.short()));
        return run_update_locked(ctx, UpdateOptions { dry_run: true, changes: false }, &interrupted, Some(interrupt)).map(UpdateRun::kept);
    }
    ctx.out.line(&format!("[dry-run] 실행 파일: {} → {} (바꾸지 않음)", running.short(), fetched.identity.short()));
    ctx.out.line("[dry-run] 출하 파일 미리보기는 바꾼 뒤 pm-update --dry-run --finish 로 본다.");
    Ok(UpdateRun::kept(Exit::Success))
}

/// 잠금 안의 받기·확인·교체(표 8-1 차례 1~9).
fn transfer_locked(ctx: &Ctx, running: &EngineIdentity, source: Option<UpdateSource>, interrupt: &InterruptGuard) -> Result<Step, Halt> {
    let pin = read_pin(&ctx.home.root)?;
    clone_stage_if_home_done(ctx)?;
    let root = DestRoot::pin(&ctx.home.root).map_err(|error| PmError::Engine(error.into()))?;
    refuse_unsafe_engine_places(&root, Os::CURRENT).map_err(unsafe_places)?;
    let bin_dir = home_path(&ctx.home.root, BIN_DIR_RELPATH);
    if Os::CURRENT == Os::Windows {
        remove_old_binaries(&bin_dir, Os::CURRENT, ctx.out)?;
    }
    let origin = resolve_origin(ctx, &pin, source)?;
    let stage_dir = match &origin {
        Origin::Release { .. } => {
            prepare_staged(&root, Os::CURRENT)?;
            bin_dir.clone()
        }
        Origin::Checkout(_) => bin_dir.clone(),
    };
    let mut fetched = fetch_verified(ctx, running, &origin, &stage_dir, Some(&root), interrupt)?;
    let release = match origin {
        Origin::Checkout(_) => String::new(),
        Origin::Release { .. } => pin.release.clone(),
    };
    if fetched.identity == *running {
        drop(fetched.staged.take());
        ctx.out.line(&format!("실행 파일: {} (그대로)", running.short()));
        if pin.identity() != *running {
            write_pin(&root, &EnginePin { version: running.version.clone(), commit: running.commit.clone(), release, shipped: pin.shipped.clone() })?;
        }
        return Ok(Step::Done(finish_locked(ctx, running, interrupt)?));
    }
    if interrupt.interrupted() {
        return Err(Halt::Interrupted);
    }
    let Some(mut staged) = fetched.staged.take() else {
        return Err(Halt::Error(PmError::Engine(EngineError::new("RuntimeError", "확인 전 실행 파일이 없다"))));
    };
    let before = read_pin_bytes(&ctx.home.root)?.ok_or_else(|| reject(pin_missing_line(&ctx.home.root)))?;
    let next = EnginePin { version: fetched.identity.version.clone(), commit: fetched.identity.commit.clone(), release, shipped: pin.shipped.clone() };
    let tag = format!("{}-{}", std::process::id(), crate::random::uuid4_hex().map_err(PmError::Engine)?);
    swap_in(&root, &bin_dir, &before, &next, &RealPlaceOps, Os::CURRENT, &tag)?;
    staged.keep = true;
    ctx.out.line(&format!("✓ 실행 파일 교체: {} → {}", running.short(), fetched.identity.short()));
    Ok(Step::Replaced)
}

/// 판 고정을 새 정체로 쓰고 확인을 마친 파일을 실행 파일 자리로 옮긴다. 옮기지 못하면 판 고정을 앞 바이트(`before`)로 되돌린다.
fn swap_in(root: &DestRoot, bin_dir: &Path, before: &[u8], next: &EnginePin, ops: &dyn PlaceOps, os: Os, tag: &str) -> Result<(), Halt> {
    write_pin(root, next)?;
    let Err(error) = place_staged(ops, os, bin_dir, tag) else { return Ok(()) };
    write_pin_bytes(root, before)?;
    Err(match error {
        ReplaceError::Kept(text) => reject(format!("[중단] 실행 파일을 바꾸지 못했다: {text} — 판 고정을 되돌렸다")),
        broken @ ReplaceError::Broken { .. } => Halt::Error(PmError::Engine(EngineError::new("OSError", replace_error_text(&broken)))),
    })
}

/// 새 실행 파일의 `--home <홈> update --finish` 를 띄워 기다린다(표준 입출력 물려줌). 종료 코드 0·1·2·130 은 그대로, 그 밖·신호는 엔진 오류.
/// 표준 출력이 단말이 아니면(파이프·파일) 부모가 모아 둔 줄이 있으므로 띄우기 전에 비운다 — 자식의 줄이 부모의 받기·확인·교체 줄 뒤에
/// 오게 한다. 표준 오류는 줄마다 쓰므로 비울 것이 없다.
fn spawn_finish(ctx: &Ctx) -> Result<Exit, PmError> {
    ctx.out.flush();
    let exe = home_path(&ctx.home.root, &bin_rel(binary_name(Os::CURRENT)));
    let mut command = std::process::Command::new(&exe);
    command.arg("--home").arg(&ctx.home.root).args(FINISH_ARGS).current_dir(ctx.cwd).env_clear().envs(child_env_of(ctx.env));
    for (name, value) in crate::console::inherited_capture_pairs(ctx.out) {
        command.env(name, value);
    }
    let status = command.status().map_err(|error| {
        PmError::Engine(EngineError::new("OSError", format!("완료 단계를 띄우지 못했다: {} ({error}) — pm-update --finish 로 다시 한다", display(&exe))))
    })?;
    match status.code() {
        Some(0) => Ok(Exit::Success),
        Some(1) => Ok(Exit::Rejected),
        Some(2) => Ok(Exit::UsageError),
        Some(130) => Ok(Exit::Interrupted),
        other => Err(PmError::Engine(EngineError::new(
            "OSError",
            format!("완료 단계가 {} 로 끝났다 — pm-update --finish 로 다시 한다", other.map_or_else(|| "신호".to_string(), |code| format!("종료 코드 {code}"))),
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine_install::PlaceOps;
    use crate::fs::FsError;

    /// 교체가 실패하는 연산(옛 파일을 옆으로 옮기는 것은 실제 파일 시스템).
    struct FailingReplace;

    impl PlaceOps for FailingReplace {
        fn exists(&self, path: &Path) -> std::io::Result<bool> {
            RealPlaceOps.exists(path)
        }
        fn rename_no_replace(&self, from: &Path, to: &Path) -> std::io::Result<()> {
            RealPlaceOps.rename_no_replace(from, to)
        }
        fn replace(&self, _from: &Path, to: &Path) -> Result<(), FsError> {
            Err(FsError::io(std::io::Error::other("busy"), to))
        }
    }

    /// AT-004: (1) 도는 프로세스의 실행 파일 자리를 이름 바꾸기로 바꾼다(Unix) — 옛 프로세스는 옛 파일로 0 으로 끝나고 다음 실행은 새
    /// 파일이다. (2) 교체가 실패하면 판 고정이 앞 바이트로 돌아오고 실행 파일 자리는 그대로다. (3) Windows 차례를 실제 파일로 돌리면 옛
    /// 파일을 옆으로 옮긴 뒤 교체 실패에서 제자리로 돌아오고, 되돌리기 이름이 이미 있으면 덮지 않는다.
    #[test]
    fn replace_and_roll_back() {
        let dir = crate::tempdir::TempDir::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let bin = dir.path().join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            let script = |text: &str, path: &Path| {
                std::fs::write(path, format!("#!/bin/sh\n{text}\n")).unwrap();
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
            };
            script("echo started; read _; echo old", &bin.join("pm"));
            script("echo new", &bin.join("pm.new"));
            let mut child = std::process::Command::new(bin.join("pm"))
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            // 옛 프로세스가 자기 파일을 연 뒤(첫 줄을 낸 뒤)에 바꾼다. 이름 바꾸기라 옛 프로세스는 옛 파일을 끝까지 읽는다.
            let mut stdout = std::io::BufReader::new(child.stdout.take().unwrap());
            let mut first = String::new();
            std::io::BufRead::read_line(&mut stdout, &mut first).unwrap();
            assert_eq!(first, "started\n");
            place_staged(&RealPlaceOps, Os::Other, &bin, "t").unwrap();
            std::io::Write::write_all(&mut child.stdin.take().unwrap(), b"go\n").unwrap();
            let mut rest = String::new();
            std::io::Read::read_to_string(&mut stdout, &mut rest).unwrap();
            assert!(child.wait().unwrap().success());
            assert_eq!(rest, "old\n");
            let new = std::process::Command::new(bin.join("pm")).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&new.stdout), "new\n");
            assert!(!bin.join("pm.new").exists());
        }

        // 교체 실패 → 판 고정을 되돌린다.
        let home = dir.path().join("home");
        let bin = home.join(".project_manager").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let root = DestRoot::pin(&home).unwrap();
        let before = format!("version=v1.0.0\ncommit={}\nrelease=\nshipped=\n", "a".repeat(40));
        std::fs::write(home.join(".project_manager").join("engine.pin"), &before).unwrap();
        std::fs::write(bin.join("pm.exe"), "old").unwrap();
        std::fs::write(bin.join("pm.new.exe"), "new").unwrap();
        let next = EnginePin { version: "v2.0.0".into(), commit: "b".repeat(40), release: String::new(), shipped: String::new() };
        let Err(Halt::Error(PmError::Reject(text))) = swap_in(&root, &bin, before.as_bytes(), &next, &FailingReplace, Os::Windows, "9") else {
            panic!("거절이 아니다")
        };
        assert!(text.starts_with("[중단] 실행 파일을 바꾸지 못했다: ") && text.ends_with(" — 판 고정을 되돌렸다"), "{text}");
        assert_eq!(std::fs::read_to_string(home.join(".project_manager").join("engine.pin")).unwrap(), before);
        assert_eq!(std::fs::read_to_string(bin.join("pm.exe")).unwrap(), "old");
        assert!(!bin.join("pm.old-9.exe").exists());
        // 성공하면 판 고정이 새 값이다(실제 연산, Unix 이름).
        std::fs::write(bin.join("pm.new"), "new").unwrap();
        assert!(swap_in(&root, &bin, before.as_bytes(), &next, &RealPlaceOps, Os::Other, "9").is_ok());
        assert_eq!(std::fs::read_to_string(home.join(".project_manager").join("engine.pin")).unwrap(), pm_core::engine_pin::render_pin(&next));
        assert_eq!(std::fs::read_to_string(bin.join("pm")).unwrap(), "new");
        // 되돌리기 대상 이름이 이미 있으면(누가 만든 파일) 덮지 않는다.
        std::fs::write(bin.join("pm.old-9.exe"), "x").unwrap();
        assert!(RealPlaceOps.rename_no_replace(&bin.join("pm.exe"), &bin.join("pm.old-9.exe")).is_err());
        assert_eq!(std::fs::read_to_string(bin.join("pm.old-9.exe")).unwrap(), "x");
    }
}
