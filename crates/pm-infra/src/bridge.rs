//! v1.11.x 홈을 v2 로 올리는 다리(R9-02, N4) — v1 홈의 `pm update` 가 PC 설치 뒤에 도는 차례: 쓰기 전 거절, 홈 단계, 클론 단계, 안내.
//! v2.1.0 에서 다리와 맞춤 갈래의 채움 본문 지우기(`remove_entry_stubs`)를 함께 지운다.
//!
//! v1 홈은 판 고정이 없고 `.project_manager/tools/` 폴더가 있는 홈(올리기 전, 1.8.0~1.8.3 처럼 표지 파일이 없는 홈 포함), 또는 판 고정과
//! v1 엔진 표지 파일이 함께 있는 홈(다리 중간)이다. 판 고정만 있으면 홈 단계 끝이다. 클론 표시는 두지 않는다 — 쓰는 `pm update` 가 클론
//! 단계 항목마다 옛 꼴을 보고 바꾼다(PM 판단 2026-12-20).
//!
//! 첫 쓰기 앞에서 board 와 PM 홈의 원격을 먼저 받는다. 받지 못하면 멈추고, 다른 PC 가 먼저 넘긴 홈이면 이 PC 의 것만 옮긴다(`engine_update::finish`).
//!
//! 홈 단계(갱신 잠금 안): 거절(R1 판, 1.11 이 아니면 멈춤 줄과 같은 두 명령 안내 → B03 모양 → R2 커밋 안 된 변경(1.11 이 넘긴 목록이
//! 있으면 그 목록만) → R3 쓸 자리) → 맞춘 판 기록(이 pm, 기본 받는 곳) → 인스턴스 소유 파일(받아들이기, 진입 문서 옮기기, 명령 줄 바꾸기. 바꾸기 전 백업)
//! → 설치 기록(v1.11.0 출하본 기준) → manifest 자기 행 → 옛 log 나누기(B15) → 보호 영역, 문서, 깔지 않는 파일,
//! 고친 파일(`bridge_home`) → 맞추기(`engine_update::sync_locked_then`: R6-06 → 진입
//! 스크립트(B06) → `hooks/README.md` → 엔진 사본 폴더 → 기록). 어느 자리에서 멈춰도 `pm update` 한 줄로 이어 간다. 맞춘 판 기록을 쓰기 전에
//! 1.11 이 이 PC 에만 둔 초안과 올리지 않은 board 변경을 원격에 올리고, 열린 티켓과 돌려받은 라운드를 2.x 의 꼴로 잇는다(`bridge_board`).
//! 바뀐 홈의 파일은 끝에 한 커밋으로 올리고, 올리지 못하면 다음 `pm update` 가 올린다(`bridge_home::unsent_move`). 돌려받지 않은 위임이 있으면 첫 쓰기 전에 거절한다.
//!
//! 클론 단계: 훅과 옛 폴더, 1.11 넘어가기가 `.local` 에 남긴 것, `.local` 기록 항목 B22~B33(`bridge_records`), 역할 정의와 상태 문서와 옛 위임의
//! 파일(`bridge_leftovers`), 마지막이 `local.conf`(C1) 다. `local.conf` 의 옛 키가 이 PC 가 아직 1.x 의 것이라는 표지라 끝에 지운다. 출력은 바꾼 것
//! 줄 다음 알림 줄이다.

use crate::adapter_config::{accept_adapter_config, adapter_config_targets, instance_owned_targets, template_dir, AcceptError, AdapterJudgment};
use crate::bridge_board::refuse_uncollected;
use crate::bridge_home::{
    areas_to_fix, carry_areas, carry_doc_owners, carry_local_docs, dropped_files, home_not_committed, keep_own_text, local_docs_to_change, moved_files, remove_dropped_files, removed_files, replace_edited_files, shipped_paths, unowned_docs, unread_principles,
};
use crate::bridge_records::{old_drafts, share_board_records, Run};
use crate::bridge_renumber::renumber_drafts;
use crate::bridge_resume::{remember_updated, without_updated, Uploads};
use crate::clock::today_local;
use crate::conf_store::load;
use crate::ctx::Ctx;
use crate::engine_files_push::{push_engine_files, Pushed};
use crate::engine_pin_store::{read_pin, read_pin_bytes, write_pin};
use crate::engine_update::{finish, sync_locked_then};
use crate::fs::{force_rmtree, is_absent, is_dir, is_file, FsError};
use crate::git_hooks::{home_hook_needs_rewrite, install_home_hook, install_protected_hooks, protected_hook_dir};
use crate::install_conf::write_conf_keys;
use crate::install_files::{
    backup_before_inplace_edit, dest_leaf_kind, ensure_dest_dir, preflight_render_outputs, read_dest_bytes, read_dest_text_keeping_newlines, remove_dest_file,
    write_dest_atomic, write_dest_text_keeping_newlines, DestError, DestRoot,
};
use crate::install_git::{require_git_dir, tracked_and_dirty};
use crate::install_receipt::{edit_install_receipt, has_adapter_shape, load_install_receipt_document, read_install_receipt, unregistered_harness_refusal, INSTALL_RECEIPT_RELPATH};
use crate::manifest_store::is_board_separated;
use crate::paths::{bare_repo_path, display, repo_hooks_dir};
use crate::pc_install::current_exe;
use crate::process::InterruptGuard;
use crate::record_push::{committed_text, receive, Place};
use crate::shipped::{file, template_files};
use crate::stores::areas_rows;
use crate::update::with_update_lock;
use crate::update_manifest::{check_self_row, PlanManifestError};
use pm_core::adapter_judgment::{content_sha256, ConfigStatus};
use pm_core::adapter_specs::{adapter_config_mode, ADAPTER_CONFIG_MANAGED};
use pm_core::areas_rules::registered_repos;
use pm_core::bridge_entry_doc::{carry_entry_doc, gathered};
use pm_core::bridge_rules::{
    asks_before_pm, bridge_conf_updates, carry_settings, current_log_header, dirty_blocked, entry_stub_text, is_entry_stub, is_handover_leftover, is_retired_v1_key, is_v111, legacy_log_archive, legacy_replacement,
    hand_fixes, parse_v1_dirty, rewrite_text, v111_table, v1_delegate_off, v1_engine_rev, v1_marked, v1_stop_guide, DirtySource, ENTRY_STUB_SCRIPTS, PER_HARNESS_WINDOW_DISPLAY,
    V111_TABLE_VERSION, V1_ENGINE_INIT_REL, V1_TOOLS_REL,
};
use pm_core::engine_pin::{EngineIdentity, EnginePin};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::git_hook_rules::reinstall_no_bare;
use pm_core::home::Home;
use pm_core::install_rules::{parse_status_dirty, ADD_HARNESS_ADAPTER, BACKUP_DIR_NAME, HARNESS_TEMPLATE_DIRS};
use pm_core::shipped_rules::template_key;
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
const SHIPPED_KEY: &str = "shipped";
/// v1 어댑터 기준 기록(B04, 판정에만 쓰고 지운다).
const ADAPTER_BASELINE_REL: &str = ".project_manager/adapter_baseline.json";
/// v1 훅 안내 문서(B13)와 그 폴더, 남으면 문서를 두는 lint 훅 파일 꼴.
const HOOKS_DIR_REL: &str = ".project_manager/hooks";
const HOOKS_README_REL: &str = ".project_manager/hooks/README.md";
const LINT_HOOK_PREFIX: &str = "lint_";
const LINT_HOOK_SUFFIX: &str = ".py";
/// 진입 스크립트 넷(홈 뿌리). B06 이 OS 마다 다룬다.
pub(crate) const ENTRY_SCRIPTS: [&str; 4] = ["pm-config.cmd", "pm-config.sh", "pm-update.cmd", "pm-update.sh"];
/// Windows 에서 다리가 지우는 진입 스크립트(채움 본문으로 바꾸는 `.cmd` 둘은 `ENTRY_STUB_SCRIPTS`).
const SHELL_ENTRY_SUFFIX: &str = ".sh";
const CONF_REL: &str = ".project_manager/local.conf";
/// 보호 훅 폴더의 v1 옆 파일(C2).
const REPO_HOOK_SIDE_FILES: [&str; 4] = ["engine-root", "gate-contract", "protected", "self-test-bypass.log"];
/// 보호 훅 폴더 옆 v1 공용 폴더(C4)와 `.local` 아래 v1 원본 사본 폴더(C5).
const COMMON_HOOKS_DIR: &str = "common";
const UPSTREAM_CACHE_DIR: &str = "upstream-cache";
const TOOLS_PREFIX: &str = ".project_manager/tools/";
/// manifest 자기 행 원본 표시.
const SOURCE_MARK: &str = "@source=";
/// 옛 단일 log(B15)와 나눈 뒤의 자리.
const OLD_LOG_REL: &str = ".project_manager/wiki/log.md";
pub(crate) const CURRENT_LOG_REL: &str = ".project_manager/wiki/log/current.md";
const LOG_ARCHIVE_DIR_REL: &str = ".project_manager/wiki/log/archive";
const LEGACY_LOG_ARCHIVE_REL: &str = ".project_manager/wiki/log/archive/0000-legacy.md";
const LOG_ARCHIVE_KEEP_REL: &str = ".project_manager/wiki/log/archive/.gitkeep";
/// 옛 log 를 나눌 때 새로 쓰는 파일과, 이전이 지우는 그 밖의 파일.
pub(crate) const SPLIT_LOG_RELS: [&str; 3] = [CURRENT_LOG_REL, LEGACY_LOG_ARCHIVE_REL, LOG_ARCHIVE_KEEP_REL];
pub(crate) const REMOVED_RELS: [&str; 3] = [ADAPTER_BASELINE_REL, HOOKS_README_REL, OLD_LOG_REL];
const SETTINGS_REL: &str = ".claude/settings.json";

/// 클론 단계가 낸 줄 — 바꾼 것과 알림(출력은 바꾼 것 다음 알림).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CloneReport {
    pub changed: Vec<String>,
    pub notices: Vec<String>,
    /// 할 일로 옮긴 결정의 수.
    pub todos: usize,
}

impl CloneReport {
    /// 출력 차례의 줄들.
    pub fn lines(&self) -> impl Iterator<Item = &String> {
        self.changed.iter().chain(&self.notices)
    }
}

/// 다시 돌리기 안내 한 줄(모든 OS, 이 PC 의 설치본을 PATH 에서 찾는다).
pub fn rerun_line() -> String {
    "  다시 돌리기: pm update".to_string()
}

/// v1 홈에 준 `--dry-run`·`--to`·`--from`·`--finish` 거절 글.
pub fn bridge_pending_line() -> String {
    "[중단] 다리가 끝나지 않았다. 인자 없이 pm update 로 먼저 마친다".to_string()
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
    /// 판 고정 없음(엔진 사본 폴더가 있으면 올리기 전의 v1 홈).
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

/// v1 홈인가(쓰기 0, 판 고정 꼴은 보지 않는다) — 판 고정이 없고 엔진 사본 폴더가 있음(올리기 전), 또는 판 고정과 v1 엔진 표지 파일(다리
/// 중간). 표지 파일이 없는 1.8.0~1.8.3 홈도 v1 홈이라 R1 글이 1.11 로 안내한다(PM-9).
pub fn v1_home(root: &Path) -> Result<bool, PmError> {
    if read_pin_bytes(root)?.is_none() {
        return is_dir(&home_path(root, V1_TOOLS_REL)).map_err(engine);
    }
    v1_engine_present(root)
}

/// 이 PC 의 것을 아직 옮기지 않았는가. 다리가 끝에서 멈췄거나, 다른 PC 가 넘긴 홈을 받기만 했다. `local.conf` 의 옛 키가 표지다. 그 `upstream.path` 는
/// 1.x 의 상류라 2.x 의 개발 폴더로 읽으면 안 된다.
pub fn pc_left_behind(home: &Home) -> Result<bool, PmError> {
    Ok(v1_marked(&load(&home.local_conf).map_err(engine)?.values))
}

/// 1.11 이 넘긴 변경 목록 파일을 읽는다. 읽기 실패는 OS 엔진 오류, 꼴 틀림은 값 오류 엔진 오류다.
pub fn read_v1_dirty(path: &Path) -> Result<Vec<String>, PmError> {
    let text = crate::fs::read_text(path).map_err(engine)?;
    parse_v1_dirty(&text).map_err(|_| {
        engine(EngineError::new("값 오류", format!("변경 목록 파일 꼴이 틀렸다(dirty 문자열 배열이 든 객체여야 한다): {}", display(path))))
    })
}

/// 다리(v1 홈의 `pm update`, PC 설치 뒤) — `.git` 이 없으면 git 0회로 엔진 오류. 갱신 잠금 안에서 상태별로 돈다. 잠금을 기다리다 Ctrl+C 면
/// 130. `listed` 는 1.11 이 넘긴 변경 목록(R2 가 그 목록만 본다), `install` 은 이 PC 의 설치본 자리(끝 안내).
pub fn run_bridge(ctx: &Ctx, running: &EngineIdentity, listed: Option<&[String]>, install: &Path, interrupt: &InterruptGuard) -> Result<Exit, PmError> {
    require_git_dir(&ctx.home.root).map_err(PmError::Engine)?;
    let interrupted = || interrupt.interrupted();
    match with_update_lock(ctx, &interrupted, || bridge_locked(ctx, running, listed, install, interrupt))? {
        Some(Bridged::Ended(exit)) => Ok(exit),
        // 다른 PC 가 먼저 넘긴 것을 받았다. 이 PC 의 것만 남았다.
        Some(Bridged::ByAnotherPc) => finish(ctx, running, false, install, interrupt),
        None => Ok(Exit::Interrupted),
    }
}

/// 잠금 안의 결과.
enum Bridged {
    Ended(Exit),
    ByAnotherPc,
}

/// 겹친 초안의 번호를 바꾸고 바로 화면에 낸다. 뒤의 올리기에서 강제로 끊겨도 바꾼 번호가 보인다.
fn report_renumbered(ctx: &Ctx, first: bool) -> Result<(), PmError> {
    renumber_drafts(ctx, first)?.iter().for_each(|line| ctx.out.line(line));
    ctx.out.flush();
    Ok(())
}

/// board 와 PM 홈의 원격을 먼저 받는다. 원격에만 있는 1.x 의 티켓도 함께 고치고, 다른 PC 가 먼저 넘긴 홈을 다시 넘기지 않는다. 받지 못하거나 이 PC 의 것과 겹치면
/// 아무것도 바꾸지 않고 멈춘다. 원격이 없으면 할 일이 없다.
fn receive_first(ctx: &Ctx) -> Result<(), PmError> {
    report_renumbered(ctx, true)?;
    receive(ctx, Place::Board)?;
    if crate::board_git::enabled(&ctx.home, ctx.env)? { receive(ctx, Place::Home) } else { Ok(()) }
}

/// 다리가 다루는 하네스와 v1 기록의 인스턴스 소유 틀(경로 → 판 폴더).
struct HomeShape {
    harnesses: Vec<&'static str>,
    owned: BTreeMap<String, String>,
}

fn bridge_locked(ctx: &Ctx, running: &EngineIdentity, listed: Option<&[String]>, install: &Path, interrupt: &InterruptGuard) -> Result<Bridged, PmError> {
    let root = &ctx.home.root;
    let interrupted = || interrupt.interrupted();
    // 잠금을 기다리는 동안 같은 홈의 앞 실행이 다리를 마쳤으면(판 고정만 남음) 할 일이 없다(클론 단계도 앞 실행이 했다).
    let pending = match bridge_state(root)? {
        BridgeState::BeforePin if is_dir(&home_path(root, V1_TOOLS_REL)).map_err(engine)? => None,
        BridgeState::Pending(pin) => Some(pin),
        BridgeState::BeforePin | BridgeState::HomeDone(_) => {
            ctx.out.line(&format!("다리: 바꿀 것 없음 ({})", running.short()));
            return Ok(Bridged::Ended(Exit::Success));
        }
    };
    let uploads = match pending {
        None => {
            refuse_not_v111(root)?;
            if let Some(listed) = listed {
                remember_updated(ctx, listed)?;
            }
            ctx.out.line(&format!("다리: v1.11 홈을 {} 로 올린다: {}", running.short(), display(root)));
            receive_first(ctx).map_err(|error| with_guides(error, &rerun_line()))?;
            if let BridgeState::HomeDone(_) = bridge_state(root)? {
                ctx.out.line("다리: 다른 PC 가 이 홈을 먼저 넘겼다. 그것을 받았고, 이 PC 의 파일만 옮긴다");
                return Ok(Bridged::ByAnotherPc);
            }
            refuse_before_pin(ctx, listed).map_err(|error| with_guides(error, &rerun_line()))?;
            let uploads = Uploads::open(ctx, false)?;
            uploads.tell_unsent(ctx)?;
            share_board_records(ctx, true).map_err(|error| with_guides(error, &rerun_line()))?.iter().for_each(|line| ctx.out.line(line));
            let pinned = DestRoot::pin(root).map_err(engine)?;
            let pin = EnginePin { version: running.version.clone(), commit: running.commit.clone(), release: DEFAULT_RELEASE_BASE.to_string() };
            write_pin(&pinned, &pin)?;
            uploads
        }
        Some(pin) => {
            ctx.out.line(&format!("다리: 멈춘 자리에서 이어 간다: {}", display(root)));
            let shape = home_shape(ctx)?;
            refuse_unsafe_places(ctx, &shape).map_err(|error| with_guides(error, &rerun_line()))?;
            if pin.identity() != *running {
                let pinned = DestRoot::pin(root).map_err(engine)?;
                write_pin(&pinned, &EnginePin { version: running.version.clone(), commit: running.commit.clone(), ..pin })?;
            }
            let uploads = Uploads::open(ctx, true)?;
            uploads.tell_unsent(ctx)?;
            uploads
        }
    };
    if interrupted() {
        return Ok(Bridged::Ended(Exit::Interrupted));
    }
    let exit = home_stage(ctx, running, interrupt).map_err(|error| with_guides(error, &rerun_line()))?;
    if exit != Exit::Success {
        if exit == Exit::Rejected {
            ctx.out.err_line(&rerun_line());
        }
        return Ok(Bridged::Ended(exit));
    }
    let report = clone_stage_as(ctx, true).map_err(|error| with_guides(error, &rerun_line()))?;
    report.lines().for_each(|line| ctx.out.line(line));
    if interrupted() {
        return Ok(Bridged::Ended(Exit::Interrupted));
    }
    let moved = moved_files(ctx)?;
    match push_engine_files(ctx, &moved, &format!("pm update {}: 1.x 에서 옮김", running.version))? {
        Ok(note) => {
            print_guides(ctx, running, install, report.todos, &note, &uploads)?;
            Ok(Bridged::Ended(Exit::Success))
        }
        Err(why) => {
            ctx.out.err_line(&format!("[중단] 옮긴 파일을 올리지 못했다. 옮기기는 끝났고 파일은 그대로 있다. 다음 pm update 가 올린다: {why}"));
            Ok(Bridged::Ended(Exit::Rejected))
        }
    }
}

/// 거절 글 뒤에 안내 줄을 붙인다(엔진 오류는 그대로).
fn with_guides(error: PmError, guides: &str) -> PmError {
    match error {
        PmError::Reject(text) => PmError::Reject(format!("{text}\n{guides}")),
        other => other,
    }
}

/// 이 홈이나 이 PC 를 아직 옮기는 중인가. 이 PC 의 것이 남았거나, 옮긴 홈의 파일을 커밋하지 못했다.
pub(crate) fn still_moving(ctx: &Ctx) -> Result<bool, PmError> {
    Ok(pc_left_behind(&ctx.home)? || home_not_committed(ctx)?)
}

/// 손으로 고칠 줄. 지금 파일에서 찾으므로 어느 길로 끝나도 같고, 그 사이 고친 줄은 나오지 않는다.
fn hand_fix_lines(ctx: &Ctx) -> Result<(), PmError> {
    areas_to_fix(ctx)?.iter().for_each(|line| ctx.out.line(line));
    let root = DestRoot::pin(&ctx.home.root).map_err(engine)?;
    let harnesses = read_install_receipt(root.path(), ctx.out).map_err(engine)?.unwrap_or_default();
    let removed = removed_files(&ctx.home.root, &harnesses)?;
    let mut notices = Vec::new();
    for target in instance_owned_targets(&harnesses) {
        let bytes = match read_dest_bytes(&root, target.relpath) {
            Ok(bytes) => bytes,
            Err(error) if error.is_absent() => continue,
            Err(error) => return Err(engine(error)),
        };
        let key = template_key(&template_dir(target.harness), target.relpath);
        let shipped = file(&key).is_some_and(|file| content_sha256(file.bytes) == content_sha256(&bytes));
        if shipped || adapter_config_mode(target.relpath) == Some(ADAPTER_CONFIG_MANAGED) {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else {
            notices.push(format!("{} (UTF-8 이 아니라 바꾸지 않았다)", target.relpath));
            continue;
        };
        notices.extend(hand_fixes(&text, &removed).iter().map(|fix| {
            let lines = fix.lines.iter().map(usize::to_string).collect::<Vec<_>>().join(", ");
            let why = if removed.contains(&fix.word) { " 이전이 지운 파일이다." } else { "" };
            let instead = fix.instead.as_ref().map_or("이제 쓰지 않는다. 줄을 뺀다".to_string(), |new| format!("대신 `{}`", new.replace(", ", "`, `")));
            format!("{}:{lines} {}.{why} {instead}", target.relpath, fix.word)
        }));
        if entry_kind(target.relpath) == EntryKind::EntryDocument {
            notices.extend(gathered(&text).map(|(line, labels)| format!("{}:{line} 1.x 의 절에 적어 둔 글({}). 맞는 절로 옮기고 이 절을 지운다", target.relpath, labels.join(", "))));
        }
    }
    if !notices.is_empty() {
        ctx.out.line(&format!("⚠️ 옮기지 못한 자리 {}곳(손으로 고친다. <…> 는 채울 값이다):", notices.len()));
        notices.iter().for_each(|notice| ctx.out.line(&format!("    {notice}")));
    }
    unread_principles(ctx)?.iter().for_each(|line| ctx.out.line(line));
    unowned_docs(ctx)?.iter().for_each(|line| ctx.out.line(line));
    Ok(())
}

/// 손으로 고칠 줄과 끝 안내. 안내의 첫 줄은 이 PC 의 설치본 자리다(PC 설치가 바꿨든 그대로든, PM-8).
pub(crate) fn print_guides(ctx: &Ctx, running: &EngineIdentity, install: &Path, todos: usize, note: &str, uploads: &Uploads) -> Result<(), PmError> {
    hand_fix_lines(ctx)?;
    let backups = format!("{BACKUP_DIR_NAME}/{}", today_local(ctx.clock)?);
    ctx.out.line(&format!("✓ 다리 끝: {}", running.short()));
    ctx.out.line(&format!("  - 이 PC 의 pm: {}", display(install)));
    ctx.out.line("  - 하네스 세션을 모두 새로 연 터미널에서 다시 시작한다(지운 옛 훅 파일을 부르는 세션은 막힌다)");
    uploads.done_lines(ctx, note)?.iter().for_each(|line| ctx.out.line(line));
    if exists(&home_path(&ctx.home.root, &backups))? {
        ctx.out.line(&format!("  - 지우거나 바꾼 글의 백업: {backups}/ (이 PC 에만 있다)"));
    }
    if pm_not_allowed(ctx)? {
        ctx.out.line(&format!("  - {SETTINGS_REL} 의 permissions.allow 에 \"Bash(pm *)\" 한 줄을 더하면 Claude Code 가 pm 을 부를 때 묻지 않는다"));
    }
    if todos > 0 {
        ctx.out.line(&format!("  - 상태 문서의 결정 {todos}건을 할 일로 옮겼다: pm config task todo list <task>"));
    }
    ctx.out.line("  - 다른 PC 는 pull 한 뒤 이 폴더에서 pm update --finish 를 한 번 실행한다(그 PC 에 pm 이 없으면 릴리즈에서 받은 파일로 실행한다). 1.11 로 남은 PC 와 섞어 쓰지 않는다");
    Ok(())
}

/// 옮긴 Claude Code 설정에 `pm` 의 허용이 없는가. 허용을 넓히는 일이라 엔진이 더하지 않고 알린다.
fn pm_not_allowed(ctx: &Ctx) -> Result<bool, PmError> {
    let root = &ctx.home.root;
    let path = home_path(root, SETTINGS_REL);
    if !read_install_receipt(root, ctx.out).map_err(engine)?.unwrap_or_default().contains(&"claude") || !is_file(&path).map_err(engine)? {
        return Ok(false);
    }
    let text = crate::fs::read_text(&path).map_err(engine)?;
    asks_before_pm(&text).map_err(|why| engine(EngineError::new("실행 오류", format!("{SETTINGS_REL}: {why}"))))
}

// ── 거절 ──

/// 하네스(기록 또는 B03 추론)와 v1 기록의 인스턴스 소유 틀. 기록도 어댑터 모양도 없으면 R1 거절, 기록에 등록되지 않은 이름이 있으면 거절.
fn home_shape(ctx: &Ctx) -> Result<HomeShape, PmError> {
    let root = &ctx.home.root;
    let document = load_install_receipt_document(root).map_err(engine)?;
    if let Some(line) = document.as_ref().and_then(|document| unregistered_harness_refusal(document, root)) {
        return Err(PmError::Reject(line));
    }
    let harnesses = match read_install_receipt(root, ctx.out).map_err(engine)? {
        Some(harnesses) => harnesses,
        None => {
            let mut found = Vec::new();
            for (harness, _, root_doc) in ADD_HARNESS_ADAPTER {
                // v1.11.0 이 출하하지 않은 하네스는 1.x 홈에 있을 수 없다(어댑터 자리를 Codex 와 함께 쓰는 agy).
                let in_v111 = v111_table().template_sha256(&template_key(&template_dir(harness), root_doc)).is_some();
                if in_v111 && has_adapter_shape(root, harness).map_err(engine)? {
                    found.push(harness);
                }
            }
            if found.is_empty() {
                return Err(PmError::Reject("[중단] install.json 이 없고 어댑터 모양도 없다(v1.11 홈이 아니다)".to_string()));
            }
            found
        }
    };
    let mut owned = BTreeMap::new();
    if let Some(JValue::Obj(entries)) = document.as_ref().and_then(|document| document.get(INSTANCE_OWNED_KEY)) {
        for (rel, entry) in entries {
            owned.insert(rel.clone(), owned_template(root, rel, entry)?);
        }
    }
    Ok(HomeShape { harnesses, owned })
}

/// v1 기록 항목 하나의 판 폴더. 1.11 이 짧은 진입 문서로 깔았다는 기록(`weight`)은 보지 않는다. 꼴이 틀리면 엔진 오류.
fn owned_template(root: &Path, rel: &str, entry: &JValue) -> Result<String, PmError> {
    let corrupt = || {
        engine(EngineError::new(
            "InstallReceiptError",
            format!("설치 기록 형식이 올바르지 않습니다 ({}: {INSTANCE_OWNED_KEY}.{rel})", display(&home_path(root, INSTALL_RECEIPT_RELPATH))),
        ))
    };
    let source = entry.get(SOURCE_KEY).and_then(JValue::as_str).ok_or_else(corrupt)?;
    let dir = source.strip_prefix("templates/").and_then(|rest| rest.split('/').next()).filter(|dir| HARNESS_TEMPLATE_DIRS.iter().any(|(_, dirs)| dirs.contains(dir)));
    Ok(dir.ok_or_else(corrupt)?.to_string())
}

/// R1 — v1 엔진 표지 파일의 판이 v1.11.x 가 아니면(표지 파일이나 판 줄이 없으면 판 모름) 멈춤 줄과 같은 두 명령 안내로 거절한다. 시작 줄
/// 앞이라 1.11 이 아닌 홈에서 "올린다" 줄이 나오지 않는다.
fn refuse_not_v111(root: &Path) -> Result<(), PmError> {
    let marker = home_path(root, V1_ENGINE_INIT_REL);
    let rev = match std::fs::read(&marker) {
        Ok(bytes) => v1_engine_rev(&String::from_utf8_lossy(&bytes)).map(str::to_string),
        Err(error) if is_absent(&error) => None,
        Err(error) => return Err(engine(FsError::io(error, &marker))),
    };
    if rev.as_deref().is_some_and(is_v111) {
        return Ok(());
    }
    Err(PmError::Reject(v1_stop_guide(rev.as_deref())))
}

/// 올리기 전 거절(B03 모양, R2, R3) — 모두 첫 쓰기 전이다. R1 은 시작 줄 앞에서 본다.
fn refuse_before_pin(ctx: &Ctx, listed: Option<&[String]>) -> Result<(), PmError> {
    let shape = home_shape(ctx)?;
    refuse_uncollected(ctx)?;
    refuse_dirty(ctx, &shape, listed)?;
    refuse_unsafe_places(ctx, &shape)?;
    refuse_unreadable_settings(&ctx.home.root, &shape)
}

/// 고친 `.claude/settings.json` 을 읽을 수 없으면 훅을 옮길 수 없고, 뒤의 맞추기도 같은 파일에서 멈춘다.
fn refuse_unreadable_settings(root: &Path, shape: &HomeShape) -> Result<(), PmError> {
    let path = home_path(root, SETTINGS_REL);
    if !shape.harnesses.contains(&"claude") || !exists(&path)? {
        return Ok(());
    }
    let bytes = crate::fs::read_bytes(&path).map_err(engine)?;
    let read = std::str::from_utf8(&bytes).map_err(|_| "UTF-8 이 아니다".to_string()).and_then(|text| carry_settings(text, &shipped_settings()?));
    read.map(|_| ()).map_err(|why| PmError::Reject(format!("[중단] {SETTINGS_REL} 을 읽지 못해 훅을 옮길 수 없다. 원격을 받은 것 말고는 바뀐 것이 없다: {why}")))
}

/// 출하하는 Claude Code 설정의 글.
fn shipped_settings() -> Result<String, String> {
    let key = template_key(&template_dir("claude"), SETTINGS_REL);
    file(&key).and_then(|file| file.text().ok()).ok_or_else(|| format!("출하 틀이 실행 파일에 없다: {key}"))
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
    targets.extend(v111_table().engine_bases(&shape.harnesses).into_iter().map(|(path, _)| dest_relpath_for(path, board_separated)));
    targets.extend(shipped_paths(root, &shape.harnesses)?);
    targets.retain(|rel| !rel.starts_with(TOOLS_PREFIX));
    Ok(targets)
}

/// R2 — 1.11 이 넘긴 목록이 있으면 그 경로만(git 상태를 읽지 않는다), 없으면 git 상태의 대상 변경과 엔진 사본 폴더의 추적 안 된 새 파일
/// (무시 파일 빼고). 거절 글 끝에 다시 돌리기 줄은 부르는 쪽이 붙인다.
fn refuse_dirty(ctx: &Ctx, shape: &HomeShape, listed: Option<&[String]>) -> Result<(), PmError> {
    let root = &ctx.home.root;
    let mut targets = bridge_targets(root, shape)?;
    targets.extend(local_docs_to_change(ctx)?);
    let blocked = match listed {
        Some(listed) => dirty_blocked(DirtySource::Listed(listed), &targets),
        None => {
            let (tracked, dirty) = tracked_and_dirty(ctx.git, root).map_err(PmError::Engine)?;
            ctx.git.forget_remembered();
            dirty_blocked(DirtySource::Status { dirty: &dirty, tracked: &tracked }, &targets)
        }
    };
    let blocked = without_updated(ctx, blocked)?;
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
    // 지우기만 할 파일의 자리가 링크면 두고 알린다.
    let dropped: BTreeSet<String> = dropped_files(root, &shape.harnesses)?.into_iter().map(|(rel, _)| rel).collect();
    let mut targets: Vec<String> = bridge_targets(root, shape)?.into_iter().filter(|rel| !dropped.contains(rel)).collect();
    targets.push(V1_ENGINE_INIT_REL.to_string());
    targets.extend(local_docs_to_change(ctx)?);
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
    let shape = home_shape(ctx)?;
    if !converted {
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
    // home_shape 는 등록 하네스가 하나 이상일 때만 돌려준다.
    split_old_log(ctx, &pinned, template_dir(shape.harnesses[0]))?;
    let backup_root = format!("{BACKUP_DIR_NAME}/{}", today_local(ctx.clock)?);
    let run = Run::open(ctx, &backup_root)?;
    carry_areas(&run)?;
    carry_local_docs(&run)?;
    carry_doc_owners(&run)?;
    if !remove_dropped_files(&run, &shape.harnesses, interrupt)? || !replace_edited_files(&run, &shape.harnesses, interrupt)? {
        return Ok(Exit::Interrupted);
    }
    // 표지 파일을 B01 마지막에 지우는 것이 다리 중간 → 끝의 경계라, 멈춘 뒤 다시 돌면 B06 도 다시 돈다.
    sync_locked_then(ctx, running, interrupt, &mut |root| {
        settle_entry_scripts(ctx, root, Os::CURRENT)?;
        remove_hooks_readme(ctx, root.path())?;
        remove_engine_copy(ctx, root.path())
    })
    .map(|outcome| outcome.exit)
}

/// 인스턴스 소유 파일 하나의 틀 키와 v1.11.0 틀 해시.
struct OwnedFile {
    rel: &'static str,
    harness: &'static str,
    key: &'static str,
    v111_sha256: String,
}

fn owned_files(shape: &HomeShape) -> Result<Vec<OwnedFile>, PmError> {
    let mut files = Vec::new();
    for target in instance_owned_targets(&shape.harnesses) {
        let dir = shape.owned.get(target.relpath).cloned().unwrap_or_else(|| template_dir(target.harness).to_string());
        let missing = || engine(EngineError::new("실행 오류", format!("인스턴스 소유 틀을 찾지 못했다: templates/{dir} 의 {}", target.relpath)));
        let shipped = template_files(&dir).map_err(|_| missing())?;
        let key = shipped.into_iter().find(|(rel, _)| rel == target.relpath).map(|(_, file)| file.key).ok_or_else(missing)?;
        let v111_sha256 = v111_table().template_sha256(key).ok_or_else(missing)?.to_string();
        files.push(OwnedFile { rel: target.relpath, harness: target.harness, key, v111_sha256 });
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
    let document = loads(&text).map_err(|error| engine(EngineError::new("값 오류", format!("{}: {error}", display(&path)))))?;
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

/// H2 — 인스턴스 소유 파일(U2 C, 표 규격-2). 돌려주는 것은 기록 항목이다.
fn instance_files(ctx: &Ctx, root: &DestRoot, shape: &HomeShape, running: &EngineIdentity) -> Result<Vec<(String, ShippedEntry)>, PmError> {
    let baseline = baseline_hashes(root.path())?;
    let backup_root = format!("{BACKUP_DIR_NAME}/{}", today_local(ctx.clock)?);
    let mut entries = Vec::new();
    for owned in owned_files(shape)? {
        let bytes = match read_dest_bytes(root, owned.rel) {
            Ok(bytes) => bytes,
            Err(error) if error.is_absent() => continue,
            Err(error) => return Err(engine(error)),
        };
        let current = content_sha256(&bytes);
        let template = file(owned.key).ok_or_else(|| engine(EngineError::new("실행 오류", format!("출하 틀이 실행 파일에 없다: {}", owned.key))))?;
        let v2 = content_sha256(template.bytes);
        let entry = match entry_kind(owned.rel) {
            EntryKind::AdapterConfig if current == v2 => config_entry(&v2, owned.key, &v2, &running.version),
            EntryKind::AdapterConfig if adapter_config_mode(owned.rel) == Some(ADAPTER_CONFIG_MANAGED) => {
                config_entry(&current, owned.key, &owned.v111_sha256, V111_TABLE_VERSION)
            }
            EntryKind::AdapterConfig if current == owned.v111_sha256 || baseline.get(owned.rel).is_some_and(|recorded| *recorded == current || *recorded == pm_core::sha256::sha256_hex(&bytes)) => {
                accept(ctx, root, &owned, bytes, current)?
            }
            EntryKind::AdapterConfig => {
                let after = rewrite_owned(ctx, root, &owned, &bytes, &backup_root)?;
                config_entry(&after, owned.key, &owned.v111_sha256, V111_TABLE_VERSION)
            }
            EntryKind::EntryDocument => {
                carry_document(ctx, root, &owned, &bytes, &backup_root)?;
                ShippedEntry::EntryDocument { template: owned.key.to_string(), template_sha256: v2, version: running.version.clone() }
            }
            EntryKind::EngineOwned => continue,
        };
        entries.push((owned.rel.to_string(), entry));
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
        .ok_or_else(|| engine(EngineError::new("실행 오류", format!("어댑터 설정 대상이 아니다: {}", owned.rel))))?;
    let template_sha256 = content_sha256(target.template.bytes);
    let judgment = AdapterJudgment { target, status: ConfigStatus::Unedited, dest_bytes: bytes, dest_sha256: current, template_sha256, record_sha256: None };
    let accepted = accept_adapter_config(root, &judgment, ctx.clock).map_err(|error| match error {
        AcceptError::Refused(message) => PmError::Reject(format!("[중단] {message}")),
        AcceptError::Raced { detail, .. } | AcceptError::Replace { detail, .. } => engine(EngineError::new("OS 오류", format!("{}: {detail}", owned.rel))),
        AcceptError::Dest(error) => engine(error),
        AcceptError::Engine(error) => PmError::Engine(error),
    })?;
    ctx.out.line(&format!("  [받아들임] {} (백업: {})", owned.rel, accepted.backup));
    Ok(accepted.entry)
}

/// 진입 문서를 2.x 의 문서로 옮긴 글. `template` 은 출하 틀의 키다. 손으로 쓴 문서면 None 이다.
pub(crate) fn carried_document(text: &str, template: &str) -> Result<Option<String>, PmError> {
    let shipped = file(template).and_then(|file| file.text().ok()).ok_or_else(|| engine(EngineError::new("실행 오류", format!("출하 틀이 실행 파일에 없다: {template}"))))?;
    Ok(carry_entry_doc(text, &shipped))
}

/// 1.x 의 틀에서 온 진입 문서는 2.x 의 문서로 바꾸고 직접 쓴 글을 옮긴다. 손으로 쓴 문서는 옛 명령의 줄만 바꾼다.
fn carry_document(ctx: &Ctx, root: &DestRoot, owned: &OwnedFile, bytes: &[u8], backup_root: &str) -> Result<(), PmError> {
    let carried = std::str::from_utf8(bytes).ok().map(|text| carried_document(text, owned.key)).transpose()?.flatten();
    let Some(new) = carried else { return rewrite_owned(ctx, root, owned, bytes, backup_root).map(|_| ()) };
    let backup = replace_text(root, owned.rel, &new, backup_root)?;
    ctx.out.line(&format!("  [바꿈] {} 를 2.x 의 문서로 바꾸고 직접 쓴 글을 옮겼다 (백업: {backup})", owned.rel));
    Ok(())
}

/// 명령 줄 바꾸기. 바뀐 글이 있으면 백업 뒤 원자 교체. UTF-8 이 아니면 바꾸지 않는다. 옮기지 못한 줄은 `hand_fix_lines` 가
/// 끝에 보인다. 바꾼 뒤 내용 해시를 돌려준다.
fn rewrite_owned(ctx: &Ctx, root: &DestRoot, owned: &OwnedFile, bytes: &[u8], backup_root: &str) -> Result<String, PmError> {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Ok(content_sha256(bytes));
    };
    let (new, lines, done) = if owned.rel == SETTINGS_REL {
        let carried = shipped_settings().and_then(|shipped| carry_settings(text, &shipped)).map_err(|why| engine(EngineError::new("실행 오류", format!("{SETTINGS_REL}: {why}"))))?;
        (carried.text, carried.lines, carried.done)
    } else {
        let (new, lines) = rewrite_text(text);
        (new, lines, Vec::new())
    };
    if new == text {
        return Ok(content_sha256(bytes));
    }
    let backup = replace_text(root, owned.rel, &new, backup_root)?;
    let done: String = done.iter().map(|done| format!(", {done}")).collect();
    ctx.out.line(&format!("  [줄 바꿈] {} {lines}줄{done} (백업: {backup})", owned.rel));
    Ok(content_sha256(new.as_bytes()))
}

/// 백업한 뒤 원자 교체하고 백업 자리를 돌려준다.
fn replace_text(root: &DestRoot, rel: &str, text: &str, backup_root: &str) -> Result<String, PmError> {
    let backups = backup_before_inplace_edit(root, &[rel.to_string()], Some(backup_root), &BTreeSet::new()).map_err(engine)?;
    write_dest_atomic(root, rel, text.as_bytes()).map_err(engine)?;
    Ok(backups.into_iter().next().map(|(_, target)| target).unwrap_or_default())
}

/// H3 — 설치 기록: schema 3, 하네스, 출하 기록 전체(v1.11.0 기준), v1 칸 지움. 이어서 B04 는 부르는 쪽이 지운다.
fn write_receipt(ctx: &Ctx, root: &DestRoot, shape: &HomeShape, instance: Vec<(String, ShippedEntry)>) -> Result<(), PmError> {
    let board_separated = is_board_separated(root.path()).map_err(engine)?;
    let owned: BTreeSet<&str> = instance.iter().map(|(rel, _)| rel.as_str()).collect();
    let mut set: Vec<(String, ShippedEntry)> = Vec::new();
    let shipped = shipped_paths(root.path(), &shape.harnesses)?;
    for (path, sha256) in v111_table().engine_bases(&shape.harnesses) {
        let rel = dest_relpath_for(path, board_separated);
        // 이제 깔지 않는 파일은 관리하지 않는다(`remove_dropped_files` 가 지운다).
        if owned.contains(rel.as_str()) || !shipped.contains(&rel) || !is_file_nofollow(&home_path(root.path(), &rel))? {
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
    ctx.out.line(&format!("  [기록] {INSTALL_RECEIPT_RELPATH} (출하 기록 {count}개, {V111_TABLE_VERSION} 기준)"));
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
    match check_self_row(root.path(), &text) {
        Ok(()) => return Ok(()),
        Err(PlanManifestError::NotVariant(_)) => {}
        Err(PlanManifestError::Engine(error)) => return Err(PmError::Engine(error)),
        Err(PlanManifestError::Missing(path)) => return Err(engine(EngineError::new("실행 오류", manifest_missing_line(&display(&path))))),
    }
    let shape = home_shape(ctx)?;
    let harness = shape.harnesses.first().ok_or_else(|| engine(EngineError::new("실행 오류", "하네스가 없는 홈이다(어댑터 모양 없음)".to_string())))?;
    let dir = template_dir(&harness[..]);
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
    let backup_root = format!("{BACKUP_DIR_NAME}/{}", today_local(ctx.clock)?);
    backup_before_inplace_edit(root, &[MANIFEST_SELF_REL.to_string()], Some(&backup_root), &BTreeSet::new()).map_err(engine)?;
    write_dest_atomic(root, MANIFEST_SELF_REL, out.as_bytes()).map_err(engine)?;
    ctx.out.line(&format!("  [고침] {MANIFEST_SELF_REL} 자기 행 (원본 templates/{dir}/{MANIFEST_SELF_REL})"));
    Ok(())
}

/// B15 — `log/current.md` 가 없을 때만: 옛 단일 `wiki/log.md` 를 머리 + 원문 바이트로 `log/archive/0000-legacy.md` 에 옮기고(이미 있으면
/// 바이트가 같을 때만 이어 가고 다르면 덮지 않고 엔진 오류) `log.md` 를 지운 뒤, 내장 씨앗의 머리로 `current.md` 를, 없으면 빈 `.gitkeep` 을
/// 만든다(씨앗은 첫 하네스 판 `dir` 의 것). 멈춘 자리마다 다시 돌리면 남은 것만 한다.
fn split_old_log(ctx: &Ctx, root: &DestRoot, dir: &str) -> Result<(), PmError> {
    if dest_leaf_kind(root, CURRENT_LOG_REL).map_err(engine)?.is_some() {
        return Ok(());
    }
    ensure_dest_dir(root, LOG_ARCHIVE_DIR_REL).map_err(engine)?;
    if dest_leaf_kind(root, OLD_LOG_REL).map_err(engine)?.is_some() {
        let bytes = read_dest_bytes(root, OLD_LOG_REL).map_err(engine)?;
        let text = String::from_utf8(bytes)
            .map_err(|error| engine(EngineError::new("UTF-8 오류", format!("{OLD_LOG_REL}: {error}"))))?;
        let archive = legacy_log_archive(&text);
        match read_dest_bytes(root, LEGACY_LOG_ARCHIVE_REL) {
            Ok(existing) if existing == archive.as_bytes() => {}
            Ok(_) => {
                return Err(engine(EngineError::new(
                    "실행 오류",
                    format!("{LEGACY_LOG_ARCHIVE_REL} 가 이미 있고 옮길 {OLD_LOG_REL} 와 내용이 달라 덮지 않는다. 둘을 손으로 합친 뒤 다시 돌린다"),
                )))
            }
            Err(error) if error.is_absent() => write_dest_atomic(root, LEGACY_LOG_ARCHIVE_REL, archive.as_bytes()).map_err(engine)?,
            Err(error) => return Err(engine(error)),
        }
        remove_dest_file(root, OLD_LOG_REL).map_err(engine)?;
        ctx.out.line(&format!("  [옮김] {OLD_LOG_REL} → {LEGACY_LOG_ARCHIVE_REL}"));
    }
    let seed = template_files(dir)
        .map_err(|error| engine(EngineError::new("실행 오류", error.to_string())))?
        .into_iter()
        .find(|(rel, _)| rel == CURRENT_LOG_REL)
        .ok_or_else(|| engine(EngineError::new("실행 오류", format!("출하 씨앗이 실행 파일에 없다: templates/{dir}/{CURRENT_LOG_REL}"))))?
        .1;
    let seed = std::str::from_utf8(seed.bytes).map_err(|error| engine(EngineError::new("실행 오류", format!("{}: {error}", seed.key))))?;
    write_dest_atomic(root, CURRENT_LOG_REL, current_log_header(seed).as_bytes()).map_err(engine)?;
    if dest_leaf_kind(root, LOG_ARCHIVE_KEEP_REL).map_err(engine)?.is_none() {
        write_dest_atomic(root, LOG_ARCHIVE_KEEP_REL, b"").map_err(engine)?;
    }
    ctx.out.line(&format!("  [만듦] {CURRENT_LOG_REL}"));
    Ok(())
}

/// B06 — 홈 뿌리의 v1 진입 스크립트(R3 가 쓸 자리를 이미 봤다). Unix 는 있는 것을 모두 지운다. Windows 는 `.sh` 를 지우고, 있는 `.cmd` 는
/// 채움 본문으로 제자리에 덮는다(그 `.cmd` 가 이 실행을 부른 cmd 일 수 있다. PM 실측 M11). 없는 `.cmd` 는 만들지 않는다. 채움 본문은 다음
/// 맞춤 갈래 명령이 지운다(`remove_entry_stubs`).
fn settle_entry_scripts(ctx: &Ctx, root: &DestRoot, os: Os) -> Result<(), PmError> {
    let (mut removed, mut stubbed) = (Vec::new(), Vec::new());
    for name in ENTRY_SCRIPTS {
        if dest_leaf_kind(root, name).map_err(engine)?.is_none() {
            continue;
        }
        if os == Os::Windows && ENTRY_STUB_SCRIPTS.contains(&name) {
            stubbed.push(name);
        } else if os == Os::Other || name.ends_with(SHELL_ENTRY_SUFFIX) {
            removed.push(name);
        }
    }
    for name in removed.iter().chain(&stubbed) {
        keep_own_text(ctx, &home_path(root.path(), name))?.iter().for_each(|line| ctx.out.line(line));
    }
    for name in &removed {
        remove_dest_file(root, name).map_err(engine)?;
    }
    if !removed.is_empty() {
        ctx.out.line(&format!("  [지움] {}", removed.join(", ")));
    }
    let stub = entry_stub_text();
    for name in &stubbed {
        write_dest_text_keeping_newlines(root, name, &stub).map_err(engine)?;
    }
    if !stubbed.is_empty() {
        ctx.out.line(&format!("  [비움] {} (다음 pm 명령이 지운다)", stubbed.join(", ")));
    }
    Ok(())
}

/// 홈 뿌리의 채움 본문 `.cmd` 이름(잠금 없이 읽는다). 일반 파일만 본다(링크·폴더는 채움이 아니다). 읽기 실패는 엔진 오류.
fn entry_stub_names(root: &Path) -> Result<Vec<&'static str>, PmError> {
    let mut names = Vec::new();
    for name in ENTRY_STUB_SCRIPTS {
        let path = root.join(name);
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => continue,
            Err(error) if is_absent(&error) => continue,
            Err(error) => return Err(engine(FsError::io(error, &path))),
        }
        if is_entry_stub(&crate::fs::read_bytes(&path).map_err(engine)?) {
            names.push(name);
        }
    }
    Ok(names)
}

/// 맞춤 갈래 명령의 채움 본문 지우기(기록 판정이 같음이거나 자동 맞추기가 성공한 뒤, 본 명령 앞). 채움 본문이 없으면 잠그지 않고 빈 목록.
/// 있으면 홈 갱신 잠금 안에서 다시 읽어 맞는 것만 지우고, 커밋돼 있던 것이면 그 지움을 올린다. 지운 이름과 올린 결과를 돌려준다(다리가 잠금을 쥔 동안에는 지우지 않는다). None 은 잠금을
/// 기다리다 Ctrl+C. 모든 OS 에서 돈다(다른 PC 가 커밋된 채움 본문을 pull 할 수 있다). v2.1.0 에서 다리와 함께 지운다.
pub fn remove_entry_stubs(ctx: &Ctx, interrupt: &InterruptGuard) -> Result<Option<(Vec<&'static str>, Pushed)>, PmError> {
    let root = &ctx.home.root;
    if entry_stub_names(root)?.is_empty() {
        return Ok(Some((Vec::new(), Ok(String::new()))));
    }
    let interrupted = || interrupt.interrupted();
    with_update_lock(ctx, &interrupted, || {
        let pinned = DestRoot::pin(root).map_err(engine)?;
        let names = entry_stub_names(root)?;
        for name in &names {
            remove_dest_file(&pinned, name).map_err(engine)?;
        }
        let mut committed = false;
        for name in &names {
            committed |= committed_text(ctx, Place::Home, &root.join(name))?.is_some();
        }
        let pushed = if committed { push_engine_files(ctx, &[], "pm update: 비워 둔 1.x 진입 스크립트 지움")? } else { Ok(String::new()) };
        Ok((names, pushed))
    })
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
    keep_own_text(ctx, &readme)?.iter().for_each(|line| ctx.out.line(line));
    std::fs::remove_file(&readme).map_err(|error| engine(FsError::io(error, &readme)))?;
    if std::fs::read_dir(&hooks).map_err(|error| engine(FsError::io(error, &hooks)))?.next().is_none() {
        std::fs::remove_dir(&hooks).map_err(|error| engine(FsError::io(error, &hooks)))?;
    }
    ctx.out.line(&format!("  [지움] {HOOKS_README_REL}"));
    Ok(())
}

/// 트리의 파일(링크 포함, 따라가지 않음)과 폴더(깊은 것 먼저).
pub(crate) fn tree_entries(dir: &Path, files: &mut Vec<PathBuf>, dirs: &mut Vec<PathBuf>) -> Result<(), PmError> {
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
        keep_own_text(ctx, &path)?.iter().for_each(|line| ctx.out.line(line));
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

/// 클론 단계 — 항목마다 옛 꼴이 있을 때만 쓴다. 낸 줄을 돌려준다(부르는 쪽이 표준 출력에 쓴다). 정수 아닌 %
/// 옛 값은 쓰기 전 거절. 다른 PC 가 홈 단계를 마친 clone 이면 이 PC 의 옛 초안과 올리지 않은 board 변경부터 올린다(홈 단계를 도는 PC 는 맞춘 판
/// 기록을 쓰기 전에 올렸다).
pub fn clone_stage(ctx: &Ctx) -> Result<CloneReport, PmError> {
    let v1 = v1_marked(&load(&ctx.home.local_conf).map_err(engine)?.values);
    let mut shared = Vec::new();
    if v1 || !old_drafts(&ctx.home)?.is_empty() {
        // 합치기 앞에 알린다. 뒤에서 멈춰도 바꾼 번호는 남는다.
        report_renumbered(ctx, false)?;
        shared = share_board_records(ctx, false)?;
    }
    let mut report = clone_stage_as(ctx, v1)?;
    report.changed.splice(0..0, shared);
    Ok(report)
}

/// 클론 단계. `v1` 은 이 PC 가 아직 1.x 의 것인가. 그 표지인 `local.conf` 의 옛 키는 마지막에 지운다. 앞에서
/// 끊기면 다음 실행이 남은 것부터 한다.
fn clone_stage_as(ctx: &Ctx, v1: bool) -> Result<CloneReport, PmError> {
    let mut report = CloneReport::default();
    let values = load(&ctx.home.local_conf).map_err(engine)?.values;
    let backup_root = format!("{BACKUP_DIR_NAME}/{}", today_local(ctx.clock)?);
    let conf_updates = bridge_conf_updates(&values)
        .map_err(|error| PmError::Reject(format!("[중단] local.conf {} 값이 정수가 아니다('{}'). 고친 뒤 다시 돌린다", error.key, error.value)))?;
    let lines = &mut report.changed;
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
    let running_dir = current_exe()?.parent().map(Path::to_path_buf);
    remove_handover_leftovers(&ctx.home.local_dir, running_dir.as_deref(), lines)?;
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
                // git 이 무시해 드러나지 않던 사람의 파일도 있을 수 있다.
                let mut files = Vec::new();
                tree_entries(&tools, &mut files, &mut Vec::new())?;
                for path in files {
                    lines.extend(keep_own_text(ctx, &path)?);
                }
                force_rmtree(&tools).map_err(engine)?;
                lines.push(format!("  [클론] 지움: {}", display(&tools)));
            } else {
                lines.push(format!("  [클론] {V1_TOOLS_REL} 를 두었다(추적 안 된 파일 {}개, 옮기거나 지우면 다음 pm update 가 폴더를 지운다):", untracked.len()));
                lines.extend(untracked.iter().map(|rel| format!("    - {rel}")));
            }
        }
    }
    crate::bridge_records::clone_records(ctx, &backup_root, v1, &mut report)?;
    clone_conf(ctx, &values, &conf_updates, &backup_root, &mut report)?;
    Ok(report)
}

/// C5 — 1.11 넘어가기가 `.local` 바로 아래에 남긴 것(받은 1.11 폴더, 받은 pm 임시 폴더, 목록 파일)을 지운다(1.11 은 끝날 때 지우지만
/// Ctrl+C 로 끝난 1.x 부모가 남길 수 있다). 돌고 있는 pm 의 폴더(`running_dir`, 풀린 경로로 견준다)는 남긴다(Windows 는 돌고 있는 실행
/// 파일을 지우지 못하고, 그 폴더는 1.11 이 pm 이 끝난 뒤 지운다). 이름 차례로 지운다.
fn remove_handover_leftovers(local_dir: &Path, running_dir: Option<&Path>, lines: &mut Vec<String>) -> Result<(), PmError> {
    let names = crate::fs::listed_names(local_dir).map_err(engine)?;
    let running = running_dir.map(|dir| dir.canonicalize().map_err(|error| engine(FsError::io(error, dir)))).transpose()?;
    let mut names: Vec<String> = names.into_iter().filter(|name| is_handover_leftover(name)).collect();
    names.sort();
    for name in names {
        let path = local_dir.join(&name);
        let metadata = std::fs::symlink_metadata(&path).map_err(|error| engine(FsError::io(error, &path)))?;
        if metadata.is_dir() {
            let resolved = path.canonicalize().map_err(|error| engine(FsError::io(error, &path)))?;
            if running.as_ref() == Some(&resolved) {
                continue;
            }
            force_rmtree(&path).map_err(engine)?;
        } else {
            crate::fs::force_unlink(&path, false).map_err(engine)?;
        }
        lines.push(format!("  [클론] 지움: {}", display(&path)));
    }
    Ok(())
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

/// C1 — local.conf 의 옮길 것이 있으면 백업 뒤 한 번에 쓴다. 낸 줄은 맨 앞에 둔다.
fn clone_conf(ctx: &Ctx, values: &[(String, String)], updates: &[(String, Option<String>)], backup_root: &str, report: &mut CloneReport) -> Result<(), PmError> {
    if updates.is_empty() {
        return Ok(());
    }
    let root = DestRoot::pin(&ctx.home.root).map_err(engine)?;
    let backups = backup_before_inplace_edit(&root, &[CONF_REL.to_string()], Some(backup_root), &BTreeSet::new()).map_err(engine)?;
    let pairs: Vec<(&str, Option<&str>)> = updates.iter().map(|(key, value)| (key.as_str(), value.as_deref())).collect();
    write_conf_keys(&ctx.home.local_conf, &pairs)?;
    let set: BTreeSet<&str> = updates.iter().filter(|(_, value)| value.is_some()).map(|(key, _)| key.as_str()).collect();
    let mut moved = Vec::new();
    let mut removed = Vec::new();
    let mut copied = Vec::new();
    for (key, value) in updates {
        if let Some(value) = value {
            copied.extend(key.starts_with("delegate.qa.").then(|| format!("{key}={value}")));
            continue;
        }
        match legacy_replacement(key) {
            Some(new) if new == PER_HARNESS_WINDOW_DISPLAY || set.contains(new.as_str()) => moved.push(format!("{key}→{new}")),
            // 이제 없는 기능의 값은 다시 찾을 곳이 없으므로 보인다.
            _ if is_retired_v1_key(key) => removed.push(format!("{key}={}", values.iter().find(|(known, _)| known == key).map_or("", |(_, value)| value))),
            _ => removed.push(key.clone()),
        }
    }
    let mut parts = Vec::new();
    if !removed.is_empty() {
        parts.push(format!("지움 {}", removed.join(", ")));
    }
    if !moved.is_empty() {
        parts.push(format!("옮김 {}", moved.join(", ")));
    }
    if !copied.is_empty() {
        parts.push(format!("시험 역할에 developer 의 값을 넣음 {}", copied.join(", ")));
    }
    let backup = backups.into_iter().next().map(|(_, target)| target).unwrap_or_default();
    report.changed.insert(0, format!("  [클론] local.conf {} (백업: {backup})", parts.join(", ")));
    if let Some(value) = v1_delegate_off(values) {
        report.notices.push(format!("  [알림] 1.x 에서 위임을 꺼 두었다({value}). 2.x 는 티켓마다 정한다. PM 이 직접 고칠 티켓은 `pm board edit <티켓> --tier pm-direct` 로 적는다"));
    }
    Ok(())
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
    use pm_core::bridge_rules::entry_stub_bytes;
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
        write(&root, V1_ENGINE_INIT_REL, b"ENGINE_REV = \"v1.11.0\"\n");
        let git = ScriptedGit::new();
        let (env, out) = (crate::env::Env::from_pairs(Vec::<(String, String)>::new()), null_out());
        let ctx = Ctx { home: crate::paths::home_at(&root, None, None).unwrap(), cwd: &root, env: &env, git: &git, out: &out, clock: &crate::clock::SystemClock };
        let guard = InterruptGuard::with_flag(Arc::new(AtomicBool::new(false)));
        let Err(PmError::Engine(error)) = run_bridge(&ctx, &identity(), None, &root.join("pm"), &guard) else { panic!("엔진 오류가 아니다") };
        assert_eq!(error.detail, format!("git 저장소 최상위가 아닙니다(`.git` 없음): {}", display(&root)));
        assert!(git.calls.borrow().is_empty());
        assert!(!home_path(&root, ".project_manager/engine.pin").exists());
    }

    /// U2: 상태 — 기록 없음은 올리기 전, 기록과 표지 파일은 다리 중간, 기록만은 홈 단계 끝, 꼴 틀린 기록은 거절. v1 홈은 판 고정 없음과
    /// 엔진 사본 폴더(표지 파일 없어도), 또는 판 고정과 표지 파일이다. 판 고정도 폴더도 없거나 판 고정만 있으면 아니다(판 고정 꼴은 보지 않는다).
    #[test]
    fn state_from_pin_and_marker() {
        let dir = TempDir::new();
        let root = dir.path();
        assert_eq!(bridge_state(root).unwrap(), BridgeState::BeforePin);
        assert!(!v1_home(root).unwrap(), "판 고정도 엔진 사본 폴더도 없다");
        std::fs::create_dir_all(home_path(root, V1_TOOLS_REL)).unwrap();
        assert!(v1_home(root).unwrap(), "판 고정 없음과 엔진 사본 폴더(1.8.0~1.8.3 꼴)");
        write(root, V1_ENGINE_INIT_REL, b"ENGINE_REV = \"v1.11.0\"\n");
        assert_eq!(bridge_state(root).unwrap(), BridgeState::BeforePin);
        let pin = EnginePin { version: "v2.0.0".into(), commit: "b".repeat(40), release: String::new() };
        write(root, ".project_manager/engine.pin", pm_core::engine_pin::render_pin(&pin).as_bytes());
        assert_eq!(bridge_state(root).unwrap(), BridgeState::Pending(pin.clone()));
        assert!(v1_home(root).unwrap(), "판 고정과 표지 파일");
        std::fs::remove_file(home_path(root, V1_ENGINE_INIT_REL)).unwrap();
        assert_eq!(bridge_state(root).unwrap(), BridgeState::HomeDone(pin));
        assert!(!v1_home(root).unwrap(), "판 고정만(폴더가 남아도)");
        write(root, ".project_manager/engine.pin", b"version=v2\n");
        assert!(!v1_home(root).unwrap());
        assert!(matches!(bridge_state(root), Err(PmError::Reject(text)) if text.contains("맞춘 판 기록의 꼴이 틀렸다")));
    }

    /// 표준 출력 글을 모으는 맥락에서 `body` 를 돌린다.
    fn with_out_ctx<T>(root: &Path, body: impl FnOnce(&Ctx) -> T) -> (T, String) {
        let stdout = crate::board_git::testhome::Memory::default();
        let sink = |writer: Box<dyn std::io::Write>| Sink { writer, terminal: false, encoding: Encoding::Utf8 };
        let out = Out::new(sink(Box::new(stdout.clone())), sink(Box::new(std::io::sink())));
        let git = ScriptedGit::new();
        let env = crate::env::Env::from_pairs(Vec::<(String, String)>::new());
        let ctx = Ctx { home: crate::paths::home_at(root, None, None).unwrap(), cwd: root, env: &env, git: &git, out: &out, clock: &crate::clock::SystemClock };
        let value = body(&ctx);
        out.flush();
        (value, stdout.text())
    }

    /// 시험의 스크립트는 1.11 이 깐 글이 아니라 백업의 줄이 앞에 붙는다. 그 줄을 뺀 것과 그 수다.
    fn without_backups(out: &str) -> (String, usize) {
        let (backed, rest): (Vec<&str>, Vec<&str>) = out.split_inclusive('\n').partition(|line| line.contains(" 백업: "));
        (rest.concat(), backed.len())
    }

    /// U6: B06 Unix 갈래 — 있는 진입 스크립트를 모두 지우고 지운 것만 줄에 적는다.
    #[test]
    fn entry_scripts_are_removed_on_unix() {
        let dir = TempDir::new();
        let root = dir.path().join("home");
        for name in ENTRY_SCRIPTS {
            write(&root, name, b"v1\n");
        }
        let pinned = DestRoot::pin(&root).unwrap();
        let (result, out) = with_out_ctx(&root, |ctx| settle_entry_scripts(ctx, &pinned, Os::Other));
        result.unwrap();
        assert_eq!(without_backups(&out), ("  [지움] pm-config.cmd, pm-config.sh, pm-update.cmd, pm-update.sh\n".to_string(), 4));
        assert!(ENTRY_SCRIPTS.iter().all(|name| !root.join(name).exists()));
        write(&root, "pm-update.sh", b"v1\n");
        let (result, out) = with_out_ctx(&root, |ctx| settle_entry_scripts(ctx, &pinned, Os::Other));
        result.unwrap();
        assert_eq!(without_backups(&out), ("  [지움] pm-update.sh\n".to_string(), 1));
        let (result, out) = with_out_ctx(&root, |ctx| settle_entry_scripts(ctx, &pinned, Os::Other));
        result.unwrap();
        assert_eq!(out, "", "지울 것이 없으면 줄도 없다");
    }

    /// U7: B06 Windows 갈래 — `.sh` 둘은 지우고 `.cmd` 둘은 채움 본문으로 제자리에 덮는다. 없는 `.cmd` 는 만들지 않는다.
    #[test]
    fn entry_scripts_on_windows_keep_stubbed_cmds() {
        let dir = TempDir::new();
        let root = dir.path().join("home");
        for name in ENTRY_SCRIPTS {
            write(&root, name, b"v1\r\n");
        }
        let pinned = DestRoot::pin(&root).unwrap();
        let (result, out) = with_out_ctx(&root, |ctx| settle_entry_scripts(ctx, &pinned, Os::Windows));
        result.unwrap();
        assert_eq!(without_backups(&out), ("  [지움] pm-config.sh, pm-update.sh\n  [비움] pm-config.cmd, pm-update.cmd (다음 pm 명령이 지운다)\n".to_string(), 4));
        assert!(!root.join("pm-config.sh").exists() && !root.join("pm-update.sh").exists());
        for name in ENTRY_STUB_SCRIPTS {
            assert_eq!(std::fs::read(root.join(name)).unwrap(), entry_stub_bytes(), "{name}");
        }
        let only = dir.path().join("only");
        write(&only, "pm-update.cmd", b"v1\r\n");
        let pinned = DestRoot::pin(&only).unwrap();
        let (result, out) = with_out_ctx(&only, |ctx| settle_entry_scripts(ctx, &pinned, Os::Windows));
        result.unwrap();
        assert_eq!(without_backups(&out), ("  [비움] pm-update.cmd (다음 pm 명령이 지운다)\n".to_string(), 1));
        assert!(!only.join("pm-config.cmd").exists(), "없는 .cmd 를 만들지 않는다");
    }

    /// U8: C5 — `.local` 바로 아래의 받은 1.11 폴더(읽기 전용 파일 포함), 받은 pm 임시 폴더, 목록 파일을 지우고 돌고 있는 pm 의 폴더와 이름이
    /// 비슷한 것은 남긴다. 줄은 이름 차례.
    #[test]
    fn handover_leftovers_are_removed_except_the_running_folder() {
        let dir = TempDir::new();
        let local = dir.path().join("local");
        for rel in ["pm-v1.11.0/objects/pack/p.pack", "pm-v2-old/pm", "pm-v2-run/pm", "pm-v1.11.1/x", "xpm-v2-a/x", "upstream-cache/x"] {
            write(&local, rel, b"x");
        }
        write(&local, "v1-dirty.json", br#"{"dirty": []}"#);
        let pack = local.join("pm-v1.11.0").join("objects").join("pack").join("p.pack");
        let mut permissions = std::fs::metadata(&pack).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&pack, permissions).unwrap();
        let mut lines = Vec::new();
        let running = local.join("pm-v2-run").join(".");
        remove_handover_leftovers(&local, Some(&running), &mut lines).unwrap();
        let shown = |name: &str| format!("  [클론] 지움: {}", display(&local.join(name)));
        assert_eq!(lines, [shown("pm-v1.11.0"), shown("pm-v2-old"), shown("v1-dirty.json")]);
        let mut left = crate::fs::listed_names(&local).unwrap();
        left.sort();
        assert_eq!(left, ["pm-v1.11.1", "pm-v2-run", "upstream-cache", "xpm-v2-a"]);
        let mut again = Vec::new();
        remove_handover_leftovers(&dir.path().join("absent"), None, &mut again).unwrap();
        assert!(again.is_empty());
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
        let settings = template_files("claude_code").unwrap().into_iter().find(|(rel, _)| rel == ".claude/settings.json").unwrap().1;
        let text = settings.text().unwrap();
        for (_, new) in &command_map().exact {
            assert!(text.contains(new.as_str()), "{new}");
        }
    }

    /// U4: 하네스 셋의 인스턴스 소유 틀 키마다 v1.11.0 표 행이 있다(다리가 기록할 틀 해시).
    #[test]
    fn every_instance_template_has_v111_row() {
        for harnesses in [&["claude"][..], &["opencode"], &["codex"], &["claude", "opencode", "codex"]] {
            let targets: Vec<InstanceTarget> = instance_owned_targets(harnesses);
            assert!(!targets.is_empty());
            let owned = targets
                .iter()
                .map(|target| {
                    let dir = HARNESS_TEMPLATE_DIRS.iter().find(|(name, _)| *name == target.harness).unwrap().1[0];
                    (target.relpath.to_string(), dir.to_string())
                })
                .collect();
            let files = owned_files(&HomeShape { harnesses: harnesses.to_vec(), owned }).unwrap();
            assert_eq!(files.len(), targets.len(), "{harnesses:?}");
            assert!(files.iter().all(|file| file.v111_sha256.len() == 64));
        }
    }
}
