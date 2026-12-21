//! v1.10.x 홈을 v2 로 올리는 다리(R9-02) — `pm bridge` 의 차례: 쓰기 전 거절, 홈 단계, 클론 단계, 안내. v2.1.0 에서 다리 갱신기와 함께
//! 지운다.
//!
//! 홈 상태는 판 고정과 v1 엔진 표지 파일로 정한다: 판 고정 없음(올리기 전), 판 고정과 표지 파일(다리 중간), 판 고정만(홈 단계 끝).
//! 클론 표시는 두지 않는다 — 쓰는 `pm update` 와 `pm bridge` 가 클론 단계 항목마다 옛 꼴을 보고 바꾼다(PM 판단 2026-12-20).
//!
//! 홈 단계(갱신 잠금 안): 거절(R1 판·B03, R2 커밋 안 된 변경, R3 쓸 자리) → 판 고정(`shipped` 빈 값) → 인스턴스 소유 파일(받아들이기 또는
//! 명령 줄 바꾸기, 바꾸기 전 백업) → 설치 기록(v1.10.0 출하본 기준) → manifest 자기 행 → 옛 log 나누기(B15) → 완료(R6-06 → 진입 스크립트 →
//! `hooks/README.md` → 엔진 사본 폴더 → `shipped=<커밋>`). 어느 자리에서 멈춰도 진입 스크립트 한 줄로 이어 간다. 다리는 커밋하지 않고
//! 네트워크를 쓰지 않는다.
//!
//! 클론 단계: C1~C6(local.conf·훅·옛 폴더) 뒤에 `.local` 기록 항목 B22~B33(`bridge_records`). 출력은 바꾼 것 줄 다음 알림 줄이다.

use crate::adapter_config::{accept_adapter_config, adapter_config_targets, instance_owned_targets, AcceptError, AdapterJudgment};
use crate::clock::today_local;
use crate::conf_store::load;
use crate::ctx::Ctx;
use crate::engine_pin_store::{read_pin, read_pin_bytes, write_pin};
use crate::engine_update::finish_locked_then;
use crate::fs::{force_rmtree, is_absent, is_dir, is_file, FsError};
use crate::git_hooks::{home_hook_needs_rewrite, install_home_hook, install_protected_hooks, protected_hook_dir};
use crate::install_conf::write_conf_keys;
use crate::install_files::{
    backup_before_inplace_edit, dest_leaf_kind, ensure_dest_dir, preflight_render_outputs, read_dest_bytes, read_dest_text_keeping_newlines, remove_dest_file,
    write_dest_atomic, DestError, DestRoot,
};
use crate::install_git::{require_git_dir, tracked_and_dirty};
use crate::install_receipt::{edit_install_receipt, has_adapter_shape, load_install_receipt_document, read_install_receipt, INSTALL_RECEIPT_RELPATH};
use crate::manifest_store::is_board_separated;
use crate::paths::{bare_repo_path, display, repo_hooks_dir};
use crate::process::InterruptGuard;
use crate::shipped::{entry_shipping, file, merge_template_manifests, template_files, EntryShipping};
use crate::stores::areas_rows;
use crate::update::with_update_lock;
use crate::update_manifest::{plan_manifest_from, PlanManifestError};
use pm_core::adapter_judgment::{content_sha256, ConfigStatus};
use pm_core::adapter_specs::{adapter_config_mode, ADAPTER_CONFIG_MANAGED};
use pm_core::areas_rules::registered_repos;
use pm_core::bridge_rules::{
    bridge_conf_updates, current_log_header, is_v110, legacy_log_archive, legacy_replacement, rewrite_text, v110_table, v1_engine_rev, v1_marked,
    PER_HARNESS_WINDOW_DISPLAY, V110_TABLE_VERSION, V1_ENGINE_INIT_REL, V1_TOOLS_REL,
};
use pm_core::engine_pin::{EngineIdentity, EnginePin};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::git_hook_rules::reinstall_no_bare;
use pm_core::install_rules::{parse_status_dirty, Weight, BACKUP_DIR_NAME, HARNESS_TEMPLATE_DIRS, REGISTERED_HARNESSES};
use pm_core::manifest_rules::{dest_relpath_for, MANIFEST_SELF_REL};
use pm_core::platform::Os;
use pm_core::release_rules::DEFAULT_RELEASE_BASE;
use pm_core::shipped_record::{apply_receipt_patch, entry_kind, new_receipt_document, EntryKind, ReceiptPatch, ShippedEntry};
use pm_core::update_rules::{manifest_missing_line, unsafe_place_lines};
use pm_pycompat::pyjson::{loads, JValue};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// v1 설치 기록의 인스턴스 소유 틀 칸(다리가 지운다).
const INSTANCE_OWNED_KEY: &str = "instance_owned_templates";
const SOURCE_KEY: &str = "source";
const WEIGHT_KEY: &str = "weight";
const SHIPPED_KEY: &str = "shipped";
/// v1 어댑터 기준 기록(B04, 판정에만 쓰고 지운다).
const ADAPTER_BASELINE_REL: &str = ".project_manager/adapter_baseline.json";
/// v1 훅 안내 문서(B13)와 그 폴더, 남으면 문서를 두는 lint 훅 파일 꼴.
const HOOKS_DIR_REL: &str = ".project_manager/hooks";
const HOOKS_README_REL: &str = ".project_manager/hooks/README.md";
const LINT_HOOK_PREFIX: &str = "lint_";
const LINT_HOOK_SUFFIX: &str = ".py";
/// 진입 스크립트 넷(홈 뿌리).
const ENTRY_SCRIPTS: [&str; 4] = ["pm-config.cmd", "pm-config.sh", "pm-update.cmd", "pm-update.sh"];
/// v1.10 전달 단계가 다리 앞에서 바꾸는 추적 파일(R2 에서 뺀다).
const TRANSFER_TOUCHED: [&str; 1] = [MANIFEST_SELF_REL];
const CONF_REL: &str = ".project_manager/local.conf";
/// 보호 훅 폴더의 v1 옆 파일(C2).
const REPO_HOOK_SIDE_FILES: [&str; 3] = ["engine-root", "gate-contract", "protected"];
/// 보호 훅 폴더 옆 v1 공용 폴더(C4)와 `.local` 아래 v1 원본 사본 폴더(C5).
const COMMON_HOOKS_DIR: &str = "common";
const UPSTREAM_CACHE_DIR: &str = "upstream-cache";
const TOOLS_PREFIX: &str = ".project_manager/tools/";
/// manifest 자기 행 원본 표시.
const SOURCE_MARK: &str = "@source=";
/// 옛 단일 log(B15)와 나눈 뒤의 자리.
const OLD_LOG_REL: &str = ".project_manager/wiki/log.md";
const CURRENT_LOG_REL: &str = ".project_manager/wiki/log/current.md";
const LOG_ARCHIVE_DIR_REL: &str = ".project_manager/wiki/log/archive";
const LEGACY_LOG_ARCHIVE_REL: &str = ".project_manager/wiki/log/archive/0000-legacy.md";
const LOG_ARCHIVE_KEEP_REL: &str = ".project_manager/wiki/log/archive/.gitkeep";

/// 클론 단계가 낸 줄 — 바꾼 것과 알림(출력은 바꾼 것 다음 알림).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CloneReport {
    pub changed: Vec<String>,
    pub notices: Vec<String>,
}

impl CloneReport {
    /// 출력 차례의 줄들.
    pub fn lines(&self) -> impl Iterator<Item = &String> {
        self.changed.iter().chain(&self.notices)
    }
}

/// 진입 스크립트로 다시 돌리는 줄의 명령(OS 마다).
fn rerun_command() -> &'static str {
    match Os::CURRENT {
        Os::Windows => ".\\pm-update.cmd",
        Os::Other => "./pm-update.sh",
    }
}

/// 다시 돌리기 안내 한 줄.
pub fn rerun_line() -> String {
    format!("  다시 돌리기: {}", rerun_command())
}

/// 올리기 전 거절 뒤 안내 두 줄.
fn before_pin_guides() -> String {
    format!("{}\n  v1.10 에 머물기: git restore .project_manager/tools/pm_update.py 그리고 .project_manager/bin 폴더를 지운다", rerun_line())
}

/// 다리 중간 홈에서 `pm update --to`·`--from` 거절 글.
pub fn bridge_pending_line() -> String {
    format!("[중단] 다리가 끝나지 않았다. 인자 없이 {} 로 먼저 마친다", rerun_command())
}

/// Ctrl+C 로 멈춘 글(다시 돌리기 줄 포함).
pub fn interrupted_lines() -> String {
    format!("[중단] Ctrl+C 로 멈췄다\n{}", rerun_line())
}

fn engine(error: impl Into<EngineError>) -> PmError {
    PmError::Engine(error.into())
}

/// 홈 상태.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BridgeState {
    /// 판 고정 없음(v1.10 홈이면 올리기 전).
    BeforePin,
    /// 판 고정과 v1 엔진 표지 파일(다리 중간).
    Pending(EnginePin),
    /// 판 고정만(홈 단계 끝, v2 홈 포함).
    HomeDone(EnginePin),
}

/// 홈 상의 경로(마디마다 잇는다).
fn home_path(root: &Path, rel: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    path.extend(rel.split('/'));
    path
}

/// 링크를 따라가지 않고 있는가.
fn exists(path: &Path) -> Result<bool, PmError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(engine(FsError::io(error, path))),
    }
}

/// v1 엔진 표지 파일이 있는가.
pub fn v1_engine_present(root: &Path) -> Result<bool, PmError> {
    exists(&home_path(root, V1_ENGINE_INIT_REL))
}

/// 홈 상태 — 판 고정 꼴이 틀리면 거절이다(판 고정 읽기와 같은 글).
pub fn bridge_state(root: &Path) -> Result<BridgeState, PmError> {
    if read_pin_bytes(root)?.is_none() {
        return Ok(BridgeState::BeforePin);
    }
    let pin = read_pin(root)?;
    Ok(if v1_engine_present(root)? { BridgeState::Pending(pin) } else { BridgeState::HomeDone(pin) })
}

/// `pm bridge` — `.git` 이 없으면 git 0회로 엔진 오류. 갱신 잠금 안에서 상태별로 돈다. 잠금을 기다리다 Ctrl+C 면 130.
pub fn run_bridge(ctx: &Ctx, running: &EngineIdentity, interrupt: &InterruptGuard) -> Result<Exit, PmError> {
    require_git_dir(&ctx.home.root).map_err(PmError::Engine)?;
    let interrupted = || interrupt.interrupted();
    Ok(with_update_lock(ctx, &interrupted, || bridge_locked(ctx, running, interrupt))?.unwrap_or(Exit::Interrupted))
}

/// 다리가 다루는 하네스와 v1 기록의 인스턴스 소유 틀(경로 → (판 폴더, 무게)).
struct HomeShape {
    harnesses: Vec<&'static str>,
    owned: BTreeMap<String, (String, Weight)>,
}

fn bridge_locked(ctx: &Ctx, running: &EngineIdentity, interrupt: &InterruptGuard) -> Result<Exit, PmError> {
    let root = &ctx.home.root;
    let interrupted = || interrupt.interrupted();
    match bridge_state(root)? {
        BridgeState::HomeDone(_) => {
            let report = clone_stage(ctx)?;
            if report.changed.is_empty() {
                ctx.out.line(&format!("다리: 바꿀 것 없음 ({})", running.short()));
            }
            report.lines().for_each(|line| ctx.out.line(line));
            return Ok(Exit::Success);
        }
        BridgeState::BeforePin => {
            ctx.out.line(&format!("다리: v1.10 홈을 {} 로 올린다: {}", running.short(), display(root)));
            refuse_before_pin(ctx).map_err(|error| with_guides(error, &before_pin_guides()))?;
            let pinned = DestRoot::pin(root).map_err(engine)?;
            let pin = EnginePin {
                version: running.version.clone(),
                commit: running.commit.clone(),
                release: DEFAULT_RELEASE_BASE.to_string(),
                shipped: String::new(),
            };
            write_pin(&pinned, &pin)?;
        }
        BridgeState::Pending(pin) => {
            ctx.out.line(&format!("다리: 멈춘 자리에서 이어 간다: {}", display(root)));
            let shape = home_shape(ctx)?;
            refuse_unsafe_places(ctx, &shape).map_err(|error| with_guides(error, &rerun_line()))?;
            if pin.identity() != *running {
                let pinned = DestRoot::pin(root).map_err(engine)?;
                write_pin(&pinned, &EnginePin { version: running.version.clone(), commit: running.commit.clone(), ..pin })?;
            }
        }
    }
    if interrupted() {
        return Ok(Exit::Interrupted);
    }
    let exit = home_stage(ctx, running, interrupt).map_err(|error| with_guides(error, &rerun_line()))?;
    if exit != Exit::Success {
        if exit == Exit::Rejected {
            ctx.out.err_line(&rerun_line());
        }
        return Ok(exit);
    }
    let (report, conf_backup) = clone_stage_with_backup(ctx).map_err(|error| with_guides(error, &rerun_line()))?;
    report.lines().for_each(|line| ctx.out.line(line));
    print_guides(ctx, running, conf_backup.as_deref());
    Ok(Exit::Success)
}

/// 거절 글 뒤에 안내 줄을 붙인다(엔진 오류는 그대로).
fn with_guides(error: PmError, guides: &str) -> PmError {
    match error {
        PmError::Reject(text) => PmError::Reject(format!("{text}\n{guides}")),
        other => other,
    }
}

/// 끝 안내.
fn print_guides(ctx: &Ctx, running: &EngineIdentity, conf_backup: Option<&str>) {
    ctx.out.line(&format!("✓ 다리 끝: {}", running.short()));
    ctx.out.line("  - 하네스 세션을 모두 다시 시작한다(지운 옛 훅 파일을 부르는 세션은 막힌다)");
    ctx.out.line("  - 바뀐 파일을 보고 커밋한다(다리는 커밋하지 않는다): git status");
    ctx.out.line(&format!("  - 다른 PC 는 pull 한 뒤 {} 를 한 번 돌린다(그 PC 의 local.conf 와 git 훅을 바꾼다)", rerun_command()));
    let conf = conf_backup.map(|backup| format!(", local.conf 는 {backup}")).unwrap_or_default();
    ctx.out.line(&format!("  - 되돌리기(커밋 전): 추적 파일은 git restore{conf}, 그리고 .project_manager/engine.pin 과 .project_manager/bin 을 지운다"));
}

// ── 거절 ──

/// 하네스(기록 또는 B03 추론)와 v1 기록의 인스턴스 소유 틀. 기록도 어댑터 모양도 없으면 R1 거절.
fn home_shape(ctx: &Ctx) -> Result<HomeShape, PmError> {
    let root = &ctx.home.root;
    let harnesses = match read_install_receipt(root, ctx.out).map_err(engine)? {
        Some(harnesses) => harnesses,
        None => {
            let mut found = Vec::new();
            for harness in REGISTERED_HARNESSES {
                if has_adapter_shape(root, harness).map_err(engine)? {
                    found.push(harness);
                }
            }
            if found.is_empty() {
                return Err(PmError::Reject("[중단] install.json 이 없고 어댑터 모양도 없다(v1.10.x 홈이 아니다)".to_string()));
            }
            found
        }
    };
    let mut owned = BTreeMap::new();
    if let Some(JValue::Obj(entries)) = load_install_receipt_document(root).map_err(engine)?.as_ref().and_then(|document| document.get(INSTANCE_OWNED_KEY)) {
        for (rel, entry) in entries {
            owned.insert(rel.clone(), owned_template(root, rel, entry)?);
        }
    }
    Ok(HomeShape { harnesses, owned })
}

/// v1 기록 항목 하나 — (판 폴더, 무게). 꼴이 틀리면 엔진 오류.
fn owned_template(root: &Path, rel: &str, entry: &JValue) -> Result<(String, Weight), PmError> {
    let corrupt = || {
        engine(EngineError::new(
            "InstallReceiptError",
            format!("설치 기록 형식이 올바르지 않습니다 ({}: {INSTANCE_OWNED_KEY}.{rel})", display(&home_path(root, INSTALL_RECEIPT_RELPATH))),
        ))
    };
    let source = entry.get(SOURCE_KEY).and_then(JValue::as_str).ok_or_else(corrupt)?;
    let dir = source.strip_prefix("templates/").and_then(|rest| rest.split('/').next()).filter(|dir| HARNESS_TEMPLATE_DIRS.iter().any(|(_, dirs)| dirs.contains(dir)));
    let weight = match entry.get(WEIGHT_KEY).and_then(JValue::as_str) {
        Some("full") => Weight::Full,
        Some("lite") => Weight::Lite,
        _ => return Err(corrupt()),
    };
    Ok((dir.ok_or_else(corrupt)?.to_string(), weight))
}

/// 올리기 전 거절 셋(R1 판·B03, R2, R3) — 모두 첫 쓰기 전이다.
fn refuse_before_pin(ctx: &Ctx) -> Result<(), PmError> {
    let root = &ctx.home.root;
    let rev = match std::fs::read(home_path(root, V1_ENGINE_INIT_REL)) {
        Ok(bytes) => v1_engine_rev(&String::from_utf8_lossy(&bytes)).map(str::to_string),
        Err(error) if is_absent(&error) => None,
        Err(error) => return Err(engine(FsError::io(error, &home_path(root, V1_ENGINE_INIT_REL)))),
    };
    if !rev.as_deref().is_some_and(is_v110) {
        return Err(PmError::Reject(format!("[중단] v1.10.x 홈이 아니다(엔진 판 {}). 먼저 v1.10.x 로 올린다", rev.as_deref().unwrap_or("없음"))));
    }
    let shape = home_shape(ctx)?;
    refuse_dirty(ctx, &shape)?;
    refuse_unsafe_places(ctx, &shape)
}

/// 다리와 R6-06 이 바꿀 추적 파일 집합(R2·R3 대상). v2 출하 경로는 하네스 판 manifest 를 합친 출하 항목이 내는 경로(R6-06 이 맞추는 것)만
/// 넣는다. 씨앗 파일(`wiki/status.md` 등 manifest 밖 판 파일)은 다리도 R6-06 도 쓰지 않아 넣지 않는다. 다만 `log/current.md` 가 없으면 옛
/// log 나누기(B15)가 쓰는 넷을 넣는다.
fn bridge_targets(root: &Path, shape: &HomeShape) -> Result<BTreeSet<String>, PmError> {
    let mut targets: BTreeSet<String> = [INSTALL_RECEIPT_RELPATH, ADAPTER_BASELINE_REL, HOOKS_README_REL].iter().map(|rel| rel.to_string()).collect();
    if !exists(&home_path(root, CURRENT_LOG_REL))? {
        targets.extend([OLD_LOG_REL, CURRENT_LOG_REL, LEGACY_LOG_ARCHIVE_REL, LOG_ARCHIVE_KEEP_REL].iter().map(|rel| rel.to_string()));
    }
    targets.extend(ENTRY_SCRIPTS.iter().map(|name| name.to_string()));
    targets.extend(instance_owned_targets(&shape.harnesses).into_iter().map(|target| target.relpath.to_string()));
    let board_separated = is_board_separated(root).map_err(engine)?;
    targets.extend(v110_table().engine_bases(&shape.harnesses).into_iter().map(|(path, _)| dest_relpath_for(path, board_separated)));
    let dirs: Vec<&str> = shape
        .harnesses
        .iter()
        .flat_map(|harness| HARNESS_TEMPLATE_DIRS.iter().filter(move |(name, _)| name == harness).flat_map(|(_, dirs)| dirs.iter().copied()))
        .collect();
    let merged = merge_template_manifests(&dirs).map_err(|error| engine(EngineError::new("RuntimeError", error.to_string())))?;
    for shipping in entry_shipping(&merged.entries, board_separated) {
        if let EntryShipping::Files(files) = shipping {
            targets.extend(files.into_iter().map(|(dest, _)| dest));
        }
    }
    targets.retain(|rel| !rel.starts_with(TOOLS_PREFIX) && !TRANSFER_TOUCHED.contains(&rel.as_str()));
    Ok(targets)
}

/// R2 — 대상의 커밋 안 된 변경과 엔진 사본 폴더의 추적 안 된 새 파일(무시 파일 빼고).
fn refuse_dirty(ctx: &Ctx, shape: &HomeShape) -> Result<(), PmError> {
    let root = &ctx.home.root;
    let (tracked, dirty) = tracked_and_dirty(ctx.git, root).map_err(PmError::Engine)?;
    ctx.git.forget_remembered();
    let targets = bridge_targets(root, shape)?;
    let blocked: Vec<&String> =
        dirty.iter().filter(|rel| if rel.starts_with(TOOLS_PREFIX) { !tracked.contains(*rel) } else { targets.contains(*rel) }).collect();
    if blocked.is_empty() {
        return Ok(());
    }
    let mut text = format!("[중단] 다리가 바꿀 파일에 커밋 안 된 변경이 있다({}개). 커밋하거나 치운 뒤 다시 돌린다:", blocked.len());
    for rel in blocked {
        text.push_str(&format!("\n  - {rel}"));
    }
    Err(PmError::Reject(text))
}

/// R3 — 대상과 v1 엔진 표지 파일 자리(조상 링크)의 R6-02 쓸 자리 확인. 거절을 모두 모은다.
fn refuse_unsafe_places(ctx: &Ctx, shape: &HomeShape) -> Result<(), PmError> {
    let root = &ctx.home.root;
    let pinned = DestRoot::pin(root).map_err(engine)?;
    let mut targets: Vec<String> = bridge_targets(root, shape)?.into_iter().collect();
    targets.push(V1_ENGINE_INIT_REL.to_string());
    let mut refusals = Vec::new();
    for rel in &targets {
        match preflight_render_outputs(&pinned, &[rel.as_str()]) {
            Ok(()) => {}
            Err(DestError::Refused(refusal)) => refusals.push(refusal.message().to_string()),
            Err(error) => return Err(engine(error)),
        }
    }
    if refusals.is_empty() {
        return Ok(());
    }
    Err(PmError::Reject(unsafe_place_lines(&refusals).join("\n")))
}

// ── 홈 단계 ──

/// H2~H5. 기록이 이미 바뀌었으면(`shipped` 칸이 있고 v1 칸이 없음) 인스턴스 소유 파일과 기록을 건너뛴다.
fn home_stage(ctx: &Ctx, running: &EngineIdentity, interrupt: &InterruptGuard) -> Result<Exit, PmError> {
    let root = &ctx.home.root;
    let pinned = DestRoot::pin(root).map_err(engine)?;
    let document = load_install_receipt_document(root).map_err(engine)?;
    let converted = document.as_ref().is_some_and(|document| document.get(SHIPPED_KEY).is_some() && document.get(INSTANCE_OWNED_KEY).is_none());
    if !converted {
        let shape = home_shape(ctx)?;
        let entries = instance_files(ctx, &pinned, &shape, running)?;
        if interrupt.interrupted() {
            return Ok(Exit::Interrupted);
        }
        write_receipt(ctx, &pinned, &shape, entries)?;
    }
    if exists(&home_path(root, ADAPTER_BASELINE_REL))? {
        std::fs::remove_file(home_path(root, ADAPTER_BASELINE_REL)).map_err(|error| engine(FsError::io(error, &home_path(root, ADAPTER_BASELINE_REL))))?;
        ctx.out.line(&format!("  [지움] {ADAPTER_BASELINE_REL}"));
    }
    if interrupt.interrupted() {
        return Ok(Exit::Interrupted);
    }
    fix_manifest_self_row(ctx, &pinned)?;
    split_old_log(ctx, &pinned)?;
    if interrupt.interrupted() {
        return Ok(Exit::Interrupted);
    }
    finish_locked_then(ctx, running, interrupt, &mut |root| {
        remove_hooks_readme(ctx, root.path())?;
        remove_engine_copy(ctx, root.path())
    })
}

/// 인스턴스 소유 파일 하나의 틀 키와 v1.10.0 틀 해시.
struct OwnedFile {
    rel: &'static str,
    harness: &'static str,
    key: &'static str,
    v110_sha256: String,
}

fn owned_files(shape: &HomeShape) -> Result<Vec<OwnedFile>, PmError> {
    let mut files = Vec::new();
    for target in instance_owned_targets(&shape.harnesses) {
        let (dir, weight) = match shape.owned.get(target.relpath) {
            Some((dir, weight)) => (dir.clone(), *weight),
            None => (HARNESS_TEMPLATE_DIRS.iter().find(|(name, _)| *name == target.harness).map(|(_, dirs)| dirs[0].to_string()).unwrap_or_default(), Weight::Full),
        };
        let missing = || engine(EngineError::new("RuntimeError", format!("인스턴스 소유 틀을 찾지 못했다: templates/{dir} 의 {}", target.relpath)));
        let shipped = template_files(&dir, weight).map_err(|_| missing())?;
        let key = shipped.into_iter().find(|(rel, _)| rel == target.relpath).map(|(_, file)| file.key).ok_or_else(missing)?;
        let v110_sha256 = v110_table().template_sha256(key).ok_or_else(missing)?.to_string();
        files.push(OwnedFile { rel: target.relpath, harness: target.harness, key, v110_sha256 });
    }
    Ok(files)
}

/// v1 어댑터 기준 기록의 경로별 sha256.
fn baseline_hashes(root: &Path) -> Result<BTreeMap<String, String>, PmError> {
    let path = home_path(root, ADAPTER_BASELINE_REL);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if is_absent(&error) => return Ok(BTreeMap::new()),
        Err(error) => return Err(engine(FsError::io(error, &path))),
    };
    let document = loads(&text).map_err(|error| engine(EngineError::new("ValueError", format!("{}: {error}", display(&path)))))?;
    let mut hashes = BTreeMap::new();
    if let Some(JValue::Obj(files)) = document.get("files") {
        for (rel, entry) in files {
            if let Some(sha256) = entry.get("sha256").and_then(JValue::as_str) {
                hashes.insert(rel.clone(), sha256.to_string());
            }
        }
    }
    Ok(hashes)
}

/// H2 — 인스턴스 소유 파일(U2 C, 표 규격-2). 돌려주는 것은 기록 항목이다. 알림 묶음은 여기서 낸다.
fn instance_files(ctx: &Ctx, root: &DestRoot, shape: &HomeShape, running: &EngineIdentity) -> Result<Vec<(String, ShippedEntry)>, PmError> {
    let baseline = baseline_hashes(root.path())?;
    let backup_root = format!("{BACKUP_DIR_NAME}/{}", today_local(ctx.clock)?);
    let (mut entries, mut notices) = (Vec::new(), Vec::new());
    for owned in owned_files(shape)? {
        let bytes = match read_dest_bytes(root, owned.rel) {
            Ok(bytes) => bytes,
            Err(error) if error.is_absent() => continue,
            Err(error) => return Err(engine(error)),
        };
        let current = content_sha256(&bytes);
        let template = file(owned.key).ok_or_else(|| engine(EngineError::new("RuntimeError", format!("출하 틀이 실행 파일에 없다: {}", owned.key))))?;
        let v2 = content_sha256(template.bytes);
        let entry = match entry_kind(owned.rel) {
            EntryKind::AdapterConfig if current == v2 => config_entry(&v2, owned.key, &v2, &running.version),
            EntryKind::AdapterConfig if adapter_config_mode(owned.rel) == Some(ADAPTER_CONFIG_MANAGED) => {
                config_entry(&current, owned.key, &owned.v110_sha256, V110_TABLE_VERSION)
            }
            EntryKind::AdapterConfig if current == owned.v110_sha256 || baseline.get(owned.rel).is_some_and(|recorded| *recorded == current || *recorded == pm_core::sha256::sha256_hex(&bytes)) => {
                accept(ctx, root, &owned, bytes, current)?
            }
            EntryKind::AdapterConfig => {
                let after = rewrite_owned(ctx, root, &owned, &bytes, &backup_root, &mut notices)?;
                config_entry(&after, owned.key, &owned.v110_sha256, V110_TABLE_VERSION)
            }
            EntryKind::EntryDocument => {
                rewrite_owned(ctx, root, &owned, &bytes, &backup_root, &mut notices)?;
                ShippedEntry::EntryDocument { template: owned.key.to_string(), template_sha256: owned.v110_sha256.clone(), version: V110_TABLE_VERSION.to_string() }
            }
            EntryKind::EngineOwned => continue,
        };
        entries.push((owned.rel.to_string(), entry));
    }
    if !notices.is_empty() {
        ctx.out.line(&format!("⚠️ 대응표로 옮기지 못한 줄 {}개(손으로 고친다):", notices.len()));
        notices.iter().for_each(|notice| ctx.out.line(&format!("    {notice}")));
    }
    Ok(entries)
}

fn config_entry(sha256: &str, template: &str, template_sha256: &str, version: &str) -> ShippedEntry {
    ShippedEntry::AdapterConfig { sha256: sha256.to_string(), template: template.to_string(), template_sha256: template_sha256.to_string(), version: version.to_string() }
}

/// 손대지 않은 report 설정 — 백업 뒤 v2 출하본으로(R6-03 받아들이기).
fn accept(ctx: &Ctx, root: &DestRoot, owned: &OwnedFile, bytes: Vec<u8>, current: String) -> Result<ShippedEntry, PmError> {
    let target = adapter_config_targets(&[owned.harness])
        .into_iter()
        .find(|target| target.relpath == owned.rel)
        .ok_or_else(|| engine(EngineError::new("RuntimeError", format!("어댑터 설정 대상이 아니다: {}", owned.rel))))?;
    let template_sha256 = content_sha256(target.template.bytes);
    let judgment = AdapterJudgment { target, status: ConfigStatus::Unedited, dest_bytes: bytes, dest_sha256: current, template_sha256, record_sha256: None };
    let accepted = accept_adapter_config(root, &judgment, ctx.clock).map_err(|error| match error {
        AcceptError::Refused(message) => PmError::Reject(format!("[중단] {message}")),
        AcceptError::Raced { detail, .. } | AcceptError::Replace { detail, .. } => engine(EngineError::new("OSError", format!("{}: {detail}", owned.rel))),
        AcceptError::Dest(error) => engine(error),
        AcceptError::Engine(error) => PmError::Engine(error),
    })?;
    ctx.out.line(&format!("  [받아들임] {} (백업: {})", owned.rel, accepted.backup));
    Ok(accepted.entry)
}

/// 명령 줄 바꾸기 — 바뀐 줄이 있으면 백업 뒤 원자 교체. UTF-8 이 아니면 바꾸지 않고 파일 단위로 알린다. 바꾼 뒤 내용 해시를 돌려준다.
fn rewrite_owned(ctx: &Ctx, root: &DestRoot, owned: &OwnedFile, bytes: &[u8], backup_root: &str, notices: &mut Vec<String>) -> Result<String, PmError> {
    let Ok(text) = std::str::from_utf8(bytes) else {
        notices.push(format!("{} (UTF-8 이 아니라 바꾸지 않았다)", owned.rel));
        return Ok(content_sha256(bytes));
    };
    let rewritten = rewrite_text(text);
    notices.extend(rewritten.notices.iter().map(|line| format!("{}:{line}", owned.rel)));
    if rewritten.changed == 0 {
        return Ok(content_sha256(bytes));
    }
    let backups = backup_before_inplace_edit(root, &[owned.rel.to_string()], Some(backup_root), &BTreeSet::new()).map_err(engine)?;
    write_dest_atomic(root, owned.rel, rewritten.text.as_bytes()).map_err(engine)?;
    let backup = backups.first().map(|(_, target)| target.as_str()).unwrap_or_default();
    ctx.out.line(&format!("  [줄 바꿈] {} {}줄 (백업: {backup})", owned.rel, rewritten.changed));
    Ok(content_sha256(rewritten.text.as_bytes()))
}

/// H3 — 설치 기록: schema 3, 하네스, 출하 기록 전체(v1.10.0 기준), v1 칸 지움. 이어서 B04 는 부르는 쪽이 지운다.
fn write_receipt(ctx: &Ctx, root: &DestRoot, shape: &HomeShape, instance: Vec<(String, ShippedEntry)>) -> Result<(), PmError> {
    let board_separated = is_board_separated(root.path()).map_err(engine)?;
    let owned: BTreeSet<&str> = instance.iter().map(|(rel, _)| rel.as_str()).collect();
    let mut set: Vec<(String, ShippedEntry)> = Vec::new();
    for (path, sha256) in v110_table().engine_bases(&shape.harnesses) {
        let rel = dest_relpath_for(path, board_separated);
        if owned.contains(rel.as_str()) || !is_file_nofollow(&home_path(root.path(), &rel))? {
            continue;
        }
        set.push((rel, ShippedEntry::EngineOwned { sha256: sha256.to_string() }));
    }
    set.extend(instance);
    let count = set.len();
    let patch = ReceiptPatch { harnesses: Some(shape.harnesses.clone()), set, remove: Vec::new() };
    edit_install_receipt(&ctx.home, &mut |document| {
        let document = document.get_or_insert_with(new_receipt_document);
        apply_receipt_patch(document, &patch)?;
        if let JValue::Obj(pairs) = document {
            pairs.retain(|(key, _)| key != INSTANCE_OWNED_KEY);
        }
        Ok(())
    })?;
    ctx.out.line(&format!("  [기록] {INSTALL_RECEIPT_RELPATH} (출하 기록 {count}개, {V110_TABLE_VERSION} 기준)"));
    Ok(())
}

/// 링크를 따라가지 않고 일반 파일인가.
fn is_file_nofollow(path: &Path) -> Result<bool, PmError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => Ok(metadata.is_file()),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(engine(FsError::io(error, path))),
    }
}

/// H4 — 홈 manifest 의 자기 행이 판 표시가 아니면 원본을 첫 하네스 판의 manifest 로 바꿔 쓴다.
fn fix_manifest_self_row(ctx: &Ctx, root: &DestRoot) -> Result<(), PmError> {
    let text = match read_dest_text_keeping_newlines(root, MANIFEST_SELF_REL) {
        Ok(text) => text,
        Err(error) if error.is_absent() => return Ok(()),
        Err(error) => return Err(engine(error)),
    };
    match plan_manifest_from(root.path(), &text) {
        Ok(_) => return Ok(()),
        Err(PlanManifestError::NotVariant(_)) => {}
        Err(PlanManifestError::Engine(error)) => return Err(PmError::Engine(error)),
        Err(PlanManifestError::Missing(path)) => return Err(engine(EngineError::new("RuntimeError", manifest_missing_line(&display(&path))))),
    }
    let shape = home_shape(ctx)?;
    let dir = shape.harnesses.first().and_then(|harness| HARNESS_TEMPLATE_DIRS.iter().find(|(name, _)| name == harness)).map(|(_, dirs)| dirs[0]).unwrap_or_default();
    let row = format!("{MANIFEST_SELF_REL}    {SOURCE_MARK}templates/{dir}/{MANIFEST_SELF_REL}");
    let mut replaced = false;
    let mut out = String::with_capacity(text.len() + row.len());
    for piece in text.split_inclusive('\n') {
        let body = piece.trim_end_matches(['\n', '\r']);
        if body.split_whitespace().next() == Some(MANIFEST_SELF_REL) {
            out.push_str(&row);
            out.push_str(&piece[body.len()..]);
            replaced = true;
        } else {
            out.push_str(piece);
        }
    }
    if !replaced {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&row);
        out.push('\n');
    }
    write_dest_atomic(root, MANIFEST_SELF_REL, out.as_bytes()).map_err(engine)?;
    ctx.out.line(&format!("  [고침] {MANIFEST_SELF_REL} 자기 행 (원본 templates/{dir}/{MANIFEST_SELF_REL})"));
    Ok(())
}

/// B15 — `log/current.md` 가 없을 때만: 옛 단일 `wiki/log.md` 를 머리 + 원문 바이트로 `log/archive/0000-legacy.md` 에 옮기고(이미 있으면
/// 바이트가 같을 때만 이어 가고 다르면 덮지 않고 엔진 오류) `log.md` 를 지운 뒤, 내장 씨앗의 머리로 `current.md` 를, 없으면 빈 `.gitkeep` 을
/// 만든다. 멈춘 자리마다 다시 돌리면 남은 것만 한다.
fn split_old_log(ctx: &Ctx, root: &DestRoot) -> Result<(), PmError> {
    if dest_leaf_kind(root, CURRENT_LOG_REL).map_err(engine)?.is_some() {
        return Ok(());
    }
    ensure_dest_dir(root, LOG_ARCHIVE_DIR_REL).map_err(engine)?;
    if dest_leaf_kind(root, OLD_LOG_REL).map_err(engine)?.is_some() {
        let bytes = read_dest_bytes(root, OLD_LOG_REL).map_err(engine)?;
        let text = String::from_utf8(bytes)
            .map_err(|error| engine(EngineError::new("UnicodeDecodeError", format!("{OLD_LOG_REL}: {error}"))))?;
        let archive = legacy_log_archive(&text);
        match read_dest_bytes(root, LEGACY_LOG_ARCHIVE_REL) {
            Ok(existing) if existing == archive.as_bytes() => {}
            Ok(_) => {
                return Err(engine(EngineError::new(
                    "RuntimeError",
                    format!("{LEGACY_LOG_ARCHIVE_REL} 가 이미 있고 옮길 {OLD_LOG_REL} 와 내용이 달라 덮지 않는다. 둘을 손으로 합친 뒤 다시 돌린다"),
                )))
            }
            Err(error) if error.is_absent() => write_dest_atomic(root, LEGACY_LOG_ARCHIVE_REL, archive.as_bytes()).map_err(engine)?,
            Err(error) => return Err(engine(error)),
        }
        remove_dest_file(root, OLD_LOG_REL).map_err(engine)?;
        ctx.out.line(&format!("  [옮김] {OLD_LOG_REL} → {LEGACY_LOG_ARCHIVE_REL}"));
    }
    let dir = home_shape(ctx)?.harnesses.first().and_then(|harness| HARNESS_TEMPLATE_DIRS.iter().find(|(name, _)| name == harness)).map(|(_, dirs)| dirs[0]).unwrap_or_default();
    let seed = template_files(dir, Weight::Full)
        .map_err(|error| engine(EngineError::new("RuntimeError", error.to_string())))?
        .into_iter()
        .find(|(rel, _)| rel == CURRENT_LOG_REL)
        .ok_or_else(|| engine(EngineError::new("RuntimeError", format!("출하 씨앗이 실행 파일에 없다: templates/{dir}/{CURRENT_LOG_REL}"))))?
        .1;
    let seed = std::str::from_utf8(seed.bytes).map_err(|error| engine(EngineError::new("RuntimeError", format!("{}: {error}", seed.key))))?;
    write_dest_atomic(root, CURRENT_LOG_REL, current_log_header(seed).as_bytes()).map_err(engine)?;
    if dest_leaf_kind(root, LOG_ARCHIVE_KEEP_REL).map_err(engine)?.is_none() {
        write_dest_atomic(root, LOG_ARCHIVE_KEEP_REL, b"").map_err(engine)?;
    }
    ctx.out.line(&format!("  [만듦] {CURRENT_LOG_REL}"));
    Ok(())
}

/// B13 — `hooks/README.md`: `lint_*.py` 가 없으면 지우고(빈 폴더도), 있으면 두고 안내 줄.
fn remove_hooks_readme(ctx: &Ctx, root: &Path) -> Result<(), PmError> {
    let readme = home_path(root, HOOKS_README_REL);
    if !exists(&readme)? {
        return Ok(());
    }
    let hooks = home_path(root, HOOKS_DIR_REL);
    let mut lint = Vec::new();
    for entry in std::fs::read_dir(&hooks).map_err(|error| engine(FsError::io(error, &hooks)))? {
        let name = entry.map_err(|error| engine(FsError::io(error, &hooks)))?.file_name().to_string_lossy().to_string();
        if name.starts_with(LINT_HOOK_PREFIX) && name.ends_with(LINT_HOOK_SUFFIX) {
            lint.push(name);
        }
    }
    if !lint.is_empty() {
        lint.sort();
        ctx.out.line(&format!(
            "⚠️ lint 훅 파일이 남아 hooks/README.md 를 두었다: {}. pm board lint 가 lint-hook-removed 로 막는다(검사를 옮기거나 파일을 지운다)",
            lint.join(", ")
        ));
        return Ok(());
    }
    std::fs::remove_file(&readme).map_err(|error| engine(FsError::io(error, &readme)))?;
    if std::fs::read_dir(&hooks).map_err(|error| engine(FsError::io(error, &hooks)))?.next().is_none() {
        std::fs::remove_dir(&hooks).map_err(|error| engine(FsError::io(error, &hooks)))?;
    }
    ctx.out.line(&format!("  [지움] {HOOKS_README_REL}"));
    Ok(())
}

/// 트리의 파일(링크 포함, 따라가지 않음)과 폴더(깊은 것 먼저).
fn tree_entries(dir: &Path, files: &mut Vec<PathBuf>, dirs: &mut Vec<PathBuf>) -> Result<(), PmError> {
    for entry in std::fs::read_dir(dir).map_err(|error| engine(FsError::io(error, dir)))? {
        let path = entry.map_err(|error| engine(FsError::io(error, dir)))?.path();
        let metadata = std::fs::symlink_metadata(&path).map_err(|error| engine(FsError::io(error, &path)))?;
        if metadata.is_dir() {
            tree_entries(&path, files, dirs)?;
            dirs.push(path);
        } else {
            files.push(path);
        }
    }
    Ok(())
}

/// B01 — 엔진 사본 폴더 전체(무시 파일 포함): 다른 파일 먼저, v1 엔진 표지 파일 마지막, 빈 폴더는 그 뒤.
fn remove_engine_copy(ctx: &Ctx, root: &Path) -> Result<(), PmError> {
    let tools = home_path(root, V1_TOOLS_REL);
    if !is_dir(&tools).map_err(engine)? {
        return Ok(());
    }
    let marker = home_path(root, V1_ENGINE_INIT_REL);
    let (mut files, mut dirs) = (Vec::new(), Vec::new());
    tree_entries(&tools, &mut files, &mut dirs)?;
    let count = files.len();
    files.sort_by_key(|path| *path == marker);
    for path in files {
        std::fs::remove_file(&path).map_err(|error| engine(FsError::io(error, &path)))?;
    }
    dirs.push(tools);
    for dir in dirs {
        std::fs::remove_dir(&dir).map_err(|error| engine(FsError::io(error, &dir)))?;
    }
    ctx.out.line(&format!("  [지움] {V1_TOOLS_REL}/ (파일 {count}개)"));
    Ok(())
}

// ── 클론 단계 ──

/// 클론 단계(C1~C6, 기록 항목 B22~B33) — 항목마다 옛 꼴이 있을 때만 쓴다. 낸 줄을 돌려준다(부르는 쪽이 표준 출력에 쓴다). 정수 아닌 %
/// 옛 값은 쓰기 전 거절.
pub fn clone_stage(ctx: &Ctx) -> Result<CloneReport, PmError> {
    clone_stage_with_backup(ctx).map(|(report, _)| report)
}

/// 클론 단계와 local.conf 백업 자리(바꿨을 때). v1 클론(C1 앞 local.conf 에 v1 표지 키)은 C1 이 그 키를 지우므로 클론마다 한 번만 참이다.
fn clone_stage_with_backup(ctx: &Ctx) -> Result<(CloneReport, Option<String>), PmError> {
    let mut report = CloneReport::default();
    let values = load(&ctx.home.local_conf).map_err(engine)?.values;
    let v1_clone = v1_marked(&values);
    let backup_root = format!("{BACKUP_DIR_NAME}/{}", today_local(ctx.clock)?);
    let lines = &mut report.changed;
    let conf_backup = clone_conf(ctx, &values, &backup_root, lines)?;
    clone_protected_hooks(ctx, lines)?;
    if home_hook_needs_rewrite(ctx)? && install_home_hook(ctx)? {
        lines.push("  [클론] PM 홈 pre-push 훅 다시 씀".to_string());
    }
    for dir in [repo_hooks_dir(&ctx.home).join(COMMON_HOOKS_DIR), ctx.home.local_dir.join(UPSTREAM_CACHE_DIR)] {
        if exists(&dir)? {
            force_rmtree(&dir).map_err(engine)?;
            lines.push(format!("  [클론] 지움: {}", display(&dir)));
        }
    }
    let root = &ctx.home.root;
    let tools = home_path(root, V1_TOOLS_REL);
    if exists(&tools)? && !v1_engine_present(root)? {
        let output = ctx.git.run(root, &["ls-files", "-z", V1_TOOLS_REL], &[], None).map_err(|error| PmError::Engine(error.into()))?;
        if output.code != 0 {
            return Err(PmError::Engine(crate::git::called_process_error(root, &["ls-files", "-z", V1_TOOLS_REL], &output)));
        }
        if output.stdout.is_empty() {
            let untracked = untracked_engine_copy_files(ctx, root)?;
            if untracked.is_empty() {
                force_rmtree(&tools).map_err(engine)?;
                lines.push(format!("  [클론] 지움: {}", display(&tools)));
            } else {
                lines.push(format!("  [클론] {V1_TOOLS_REL} 를 두었다(추적 안 된 파일 {}개, 옮기거나 지우면 다음 pm update 가 폴더를 지운다):", untracked.len()));
                lines.extend(untracked.iter().map(|rel| format!("    - {rel}")));
            }
        }
    }
    crate::bridge_records::clone_records(ctx, v1_clone, &backup_root, &mut report)?;
    Ok((report, conf_backup))
}

/// C6 — 엔진 사본 폴더 아래 추적 안 되고 무시되지 않는 파일(홈 상대 `/` 경로, 정렬).
fn untracked_engine_copy_files(ctx: &Ctx, root: &Path) -> Result<Vec<String>, PmError> {
    let args = ["status", "--porcelain", "-z", "--untracked-files=all", "--", V1_TOOLS_REL];
    let output = ctx.git.run(root, &args, &[], None).map_err(|error| PmError::Engine(error.into()))?;
    if output.code != 0 {
        return Err(PmError::Engine(crate::git::called_process_error(root, &args, &output)));
    }
    Ok(parse_status_dirty(&output.stdout).into_iter().collect())
}

/// C1 — local.conf 의 v1 표지 키가 있으면 백업 뒤 옮김·지움. 백업 자리를 돌려준다.
fn clone_conf(ctx: &Ctx, values: &[(String, String)], backup_root: &str, lines: &mut Vec<String>) -> Result<Option<String>, PmError> {
    let updates = bridge_conf_updates(values)
        .map_err(|error| PmError::Reject(format!("[중단] local.conf {} 값이 정수가 아니다('{}'). 고친 뒤 다시 돌린다", error.key, error.value)))?;
    if updates.is_empty() {
        return Ok(None);
    }
    let root = DestRoot::pin(&ctx.home.root).map_err(engine)?;
    let backups = backup_before_inplace_edit(&root, &[CONF_REL.to_string()], Some(backup_root), &BTreeSet::new()).map_err(engine)?;
    let pairs: Vec<(&str, Option<&str>)> = updates.iter().map(|(key, value)| (key.as_str(), value.as_deref())).collect();
    write_conf_keys(&ctx.home.local_conf, &pairs)?;
    let set: BTreeSet<&str> = updates.iter().filter(|(_, value)| value.is_some()).map(|(key, _)| key.as_str()).collect();
    let mut moved = Vec::new();
    let mut removed = Vec::new();
    for (key, value) in &updates {
        if value.is_some() {
            continue;
        }
        match legacy_replacement(key) {
            Some(new) if new == PER_HARNESS_WINDOW_DISPLAY || set.contains(new.as_str()) => moved.push(format!("{key}→{new}")),
            _ => removed.push(key.as_str()),
        }
    }
    let mut parts = Vec::new();
    if !removed.is_empty() {
        parts.push(format!("지움 {}", removed.join(", ")));
    }
    if !moved.is_empty() {
        parts.push(format!("옮김 {}", moved.join(", ")));
    }
    let backup = backups.into_iter().next().map(|(_, target)| target).unwrap_or_default();
    lines.push(format!("  [클론] local.conf {} (백업: {backup})", parts.join(", ")));
    Ok(Some(backup))
}

/// C2 — 등록 저장소의 보호 훅 폴더에 v1 옆 파일이 있으면 훅 둘을 다시 쓰고 옆 파일을 지운다. bare 가 없으면 R7-06 의 bare 없음 줄.
fn clone_protected_hooks(ctx: &Ctx, lines: &mut Vec<String>) -> Result<(), PmError> {
    let (mut rewritten, mut no_bare) = (Vec::new(), Vec::new());
    for repo in registered_repos(&areas_rows(&ctx.home)?) {
        let dir = protected_hook_dir(&ctx.home, &repo);
        let mut side = Vec::new();
        for name in REPO_HOOK_SIDE_FILES {
            if is_file(&dir.join(name)).map_err(engine)? {
                side.push(dir.join(name));
            }
        }
        if side.is_empty() {
            continue;
        }
        if is_dir(&bare_repo_path(&ctx.home, &repo)).map_err(engine)? {
            install_protected_hooks(ctx, &repo)?;
            rewritten.push(repo.clone());
        } else {
            no_bare.push(repo.clone());
        }
        for path in side {
            std::fs::remove_file(&path).map_err(|error| engine(FsError::io(error, &path)))?;
        }
    }
    if !rewritten.is_empty() {
        lines.push(format!("  [클론] 보호 훅 다시 씀: {}", rewritten.join(", ")));
    }
    if !no_bare.is_empty() {
        lines.push(format!("  [클론] {}", reinstall_no_bare(&no_bare)));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter_config::InstanceTarget;
    use crate::git::scripted::ScriptedGit;
    use crate::out::{Encoding, Out, Sink};
    use crate::tempdir::TempDir;
    use pm_core::bridge_rules::command_map;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    fn null_out() -> Out {
        let sink = || Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: Encoding::Utf8 };
        Out::new(sink(), sink())
    }

    fn write(root: &Path, rel: &str, bytes: &[u8]) {
        let path = home_path(root, rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn identity() -> EngineIdentity {
        EngineIdentity { version: "v2.0.0".into(), commit: "a".repeat(40) }
    }

    /// U1: `.git` 이 없는 홈은 git 을 한 번도 띄우지 않고 엔진 오류다.
    #[test]
    fn missing_git_dir_runs_no_git() {
        let dir = TempDir::new();
        let root = dir.path().join("home");
        write(&root, V1_ENGINE_INIT_REL, b"ENGINE_REV = \"v1.10.0\"\n");
        let git = ScriptedGit::new();
        let (env, out) = (crate::env::Env::from_pairs(Vec::<(String, String)>::new()), null_out());
        let ctx = Ctx { home: crate::paths::home_at(&root, None, None).unwrap(), cwd: &root, env: &env, git: &git, out: &out, clock: &crate::clock::SystemClock };
        let guard = InterruptGuard::with_flag(Arc::new(AtomicBool::new(false)));
        let Err(PmError::Engine(error)) = run_bridge(&ctx, &identity(), &guard) else { panic!("엔진 오류가 아니다") };
        assert_eq!(error.detail, format!("git 저장소 최상위가 아닙니다(`.git` 없음): {}", display(&root)));
        assert!(git.calls.borrow().is_empty());
        assert!(!home_path(&root, ".project_manager/engine.pin").exists());
    }

    /// U2: 상태 — 판 고정 없음은 올리기 전, 판 고정과 표지 파일은 다리 중간, 판 고정만은 홈 단계 끝, 꼴 틀린 판 고정은 거절.
    #[test]
    fn state_from_pin_and_marker() {
        let dir = TempDir::new();
        let root = dir.path();
        assert_eq!(bridge_state(root).unwrap(), BridgeState::BeforePin);
        write(root, V1_ENGINE_INIT_REL, b"ENGINE_REV = \"v1.10.0\"\n");
        assert_eq!(bridge_state(root).unwrap(), BridgeState::BeforePin);
        let pin = EnginePin { version: "v2.0.0".into(), commit: "b".repeat(40), release: String::new(), shipped: String::new() };
        write(root, ".project_manager/engine.pin", pm_core::engine_pin::render_pin(&pin).as_bytes());
        assert_eq!(bridge_state(root).unwrap(), BridgeState::Pending(pin.clone()));
        std::fs::remove_file(home_path(root, V1_ENGINE_INIT_REL)).unwrap();
        assert_eq!(bridge_state(root).unwrap(), BridgeState::HomeDone(pin));
        write(root, ".project_manager/engine.pin", b"version=v2\n");
        assert!(matches!(bridge_state(root), Err(PmError::Reject(text)) if text.contains("판 고정 파일 꼴이 틀렸다")));
    }

    /// U5: manifest 자기 행 판정이 엔진 오류(출하본에 없는 판)면 그 오류를 그대로 돌려주고 manifest 를 쓰지 않는다.
    #[test]
    fn manifest_self_row_engine_error_is_returned() {
        let dir = TempDir::new();
        let root = dir.path().join("home");
        let text = format!("{MANIFEST_SELF_REL}    {SOURCE_MARK}templates/no_such_variant/{MANIFEST_SELF_REL}\n");
        write(&root, MANIFEST_SELF_REL, text.as_bytes());
        let git = ScriptedGit::new();
        let (env, out) = (crate::env::Env::from_pairs(Vec::<(String, String)>::new()), null_out());
        let ctx = Ctx { home: crate::paths::home_at(&root, None, None).unwrap(), cwd: &root, env: &env, git: &git, out: &out, clock: &crate::clock::SystemClock };
        let Err(PmError::Engine(error)) = fix_manifest_self_row(&ctx, &DestRoot::pin(&root).unwrap()) else { panic!("엔진 오류가 아니다") };
        assert!(error.detail.contains("no_such_variant"), "{}", error.detail);
        assert_eq!(std::fs::read_to_string(home_path(&root, MANIFEST_SELF_REL)).unwrap(), text);
    }

    /// U3: 대응표 `exact` 의 새 값은 출하 settings.json 의 훅 명령 글이다(R9-08 이 틀을 바꾸면 같이 고친다).
    #[test]
    fn exact_values_match_shipped_settings() {
        let settings = template_files("claude_code", Weight::Full).unwrap().into_iter().find(|(rel, _)| rel == ".claude/settings.json").unwrap().1;
        let text = settings.text().unwrap();
        for (_, new) in &command_map().exact {
            assert!(text.contains(new.as_str()), "{new}");
        }
    }

    /// U4: 하네스 셋·두 무게의 인스턴스 소유 틀 키마다 v1.10.0 표 행이 있다(다리가 기록할 틀 해시).
    #[test]
    fn every_instance_template_has_v110_row() {
        for harnesses in [&["claude"][..], &["opencode"], &["codex"], &["claude", "opencode", "codex"]] {
            for weight in [Weight::Full, Weight::Lite] {
                let targets: Vec<InstanceTarget> = instance_owned_targets(harnesses);
                assert!(!targets.is_empty());
                let owned = targets
                    .iter()
                    .map(|target| {
                        let dir = HARNESS_TEMPLATE_DIRS.iter().find(|(name, _)| *name == target.harness).unwrap().1[0];
                        (target.relpath.to_string(), (dir.to_string(), weight))
                    })
                    .collect();
                let files = owned_files(&HomeShape { harnesses: harnesses.to_vec(), owned }).unwrap();
                assert_eq!(files.len(), targets.len(), "{harnesses:?}");
                assert!(files.iter().all(|file| file.v110_sha256.len() == 64));
            }
        }
    }
}
