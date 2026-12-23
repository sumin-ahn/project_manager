//! `pm import [--dry-run]`, `pm import (--new <대상> | --into <대상>)` 의 차례 (Python `cli/import_cmd.main`, `app/install_board`, R6-05
//! 설계 4.1절, T-1181 S5절).
//!
//! 먼저 이 PC 의 pm 설치를 판정한다(쓰기 0, 가림·pm 아닌 파일이면 거절). 대상이 없으면 PC 설치만 한다. 차례 1~7(인자, 값, 대상, 하네스,
//! 기존 기록, 계획, 계획 출력)은 대상에 아무것도 바꾸지 않는다(기록 자리 확인은 읽기만 하고, 그 뒤 하네스 설정 반영의 계획 앞에 빈
//! `--new` 대상 폴더만 만든다, 조회의 작업 폴더). `--dry-run` 은 7 에서 PC 설치 미리보기와 함께 끝나 대상 폴더도 만들지 않고 조회하지
//! 않는다. 쓰기 차례: PC 설치 → 8 `--new` 폴더와 `git init` → 9 board submodule(복사 전) → 10 복사(파일마다 R6-02 적용) → 11 합친
//! manifest·치환·opencode 모델·기존 문서 백업·그리기 → 12 board init(같은 프로세스 `config init`) → 13 local.conf → 14 설치 기록 → 15 카드 →
//! 15b 하네스 설정 반영(R7-05) → 16 채우기·playbook 스텁 → 17 맞춘 판 기록 → `--new` 면 첫 커밋 → 18 안내. `--into` 대상의 기록이 이 pm 보다 새 판이면 차례 5
//! 에서 멈춘다(기록을 낮추지 않는다).
//!
//! 막는 조건(git 저장소가 아니거나 최상위가 아닌 `--into`, 막는 옛 키, 줄 나눔·제어 문자 값, 깨진 설치 기록, 계획 자리 거절, local.conf·
//! areas·pm_state 의 임시 자리 링크)은 모두 첫 쓰기 전이다. 설치 기록은 복사·그리기·board init 이 모두 된 뒤에만 쓰므로 그 앞에서 멈추면
//! 같은 명령(또는 `--into`)이 홈을 맞춘다. 종료 코드는 0·1·2·130 이고 한 곳(`finish`)에서 정한다. Ctrl+C 깃발이 서면 어느 갈래로
//! 끝나든 130 이다(N8 한 줄).

use crate::cli::InitArgs;
use crate::config_cli::FACADE_PROG;
use crate::import_cli::{ImportArgs, ImportTarget};
use crate::record::record;
use crate::WrapGit;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::fill_rules::{
    fill_report_lines, first_use_lines, live_harness_opted_in, resolve_fill_harness, substitution_map, FillReport,
    LIVE_HARNESS_ENV, OPENCODE_MODEL_TOKEN, PLAYBOOK_LOCAL_RELPATH,
};
use pm_core::import_rules::{default_pick_line, option_value_refusal, pick_harnesses, target_path_refusal, FillMode};
use pm_core::install_rules::{session_reopen_notice, shared_path_readers, BACKUP_DIR_NAME, HARNESS_TEMPLATE_DIRS, REGISTERED_HARNESSES};
use pm_core::manifest_rules::MergedManifest;
use pm_core::render_rules::RenderError;
use pm_core::adapter_judgment::content_sha256;
use pm_core::shipped_record::{entry_kind, EntryKind, ReceiptPatch, ShippedEntry};
use pm_core::update_rules::is_agent_card;
use pm_core::update_rules::receipt_missing_line;
use pm_core::upstream_rules::validate_upstream_value;
use pm_core::ENGINE_REV;
use pm_core::shipped_rules::template_skill_name;
use pm_infra::adapter_config::{in_sync_config_entries, judge_adapter_configs};
use pm_infra::agent_cards::{card_targets, draw_agent_cards, CardError};
use pm_infra::areas_store::{require_home_git_top, HomeGitError, HOME_GIT_RULE};
use pm_infra::board_seed::{git_init, setup_board_submodule, setup_done_line, BoardSeedError, BOARD_SUBMODULE_PATH};
use pm_infra::clock::{today_local, Clock};
use pm_infra::conf_store::load;
use pm_infra::ctx::Ctx;
use pm_infra::engine_install::{apply_engine, plan_engine, EnginePlan};
use pm_infra::engine_pin_store::{read_pin_bytes, record_ahead_line, record_check, RecordCheck};
use pm_infra::pc_install::{apply_pc_install, plan_pc_install, preview_lines, PcPlan};
use pm_infra::env::Env;
use pm_infra::git::{CachingGit, GitRunner, RealGit};
use pm_infra::harness::contract::{ListingCtx, ModelListings};
use pm_infra::harness_ctx::{failure_text, plan_in_process, write_and_print, CtxFailure, HarnessCtxPlan};
use pm_core::harness_ctx_rules::HARNESS_CTX_FILES;
use pm_infra::install_conf::{record_opencode_model, sync_local_conf};
use pm_infra::install_files::{read_dest_bytes, apply_copy_plan, atomic_temp_place, backup_before_inplace_edit, place_kind, refuse_unwritable_place, CopyAction, DestError, DestRoot};
use pm_infra::install_fill::{
    ensure_playbook_local_stub, fill_harness_cap_advisory, harness_binary_available, installed_harnesses as harnesses_on_path, list_install_models,
    plan_fill_targets, plan_opencode_model_targets, resolve_opencode_model, run_auto_fill, run_manual_fill, AutoFill, ModelPath, ModelPrompt,
    ModelResolution, StubStatus,
};
use pm_infra::install_git::git_safe_relpaths;
use pm_infra::install_plan::{
    describe_kept, instance_owned_existing, owned_manifest_paths, plan_copy_at, prepare_selected_manifest_union,
    tree_files, warn_selected_manifest_union_conflicts, PlanOptions, TreeFiles,
};
use pm_infra::install_receipt::{earlier_install_relpaths, installed_harnesses as recorded_harnesses, instance_owned_entries, load_install_receipt_to_rewrite, write_install_receipt, InstallReceipt, INSTALL_RECEIPT_RELPATH};
use pm_infra::install_render::{
    install_selected_manifest_union, kept_notice_line, notation_rerender_contexts, render_managed_files, shared_notation_rerender_plan,
    unowned_shipped_wiki_relpaths, RenderRun,
};
use pm_infra::lease_store::runtime_skill_entry;
use pm_infra::out::Out;
use pm_infra::paths::{display, home_at, resolve_lenient};
use pm_infra::process::{child_env_of, InterruptGuard, SystemClock};
use pm_infra::record_push::{changed_paths, Place, Planned};
use pm_infra::render::RenderCtx;
use pm_infra::manifest_store::is_board_separated;
use pm_infra::shipped::{self, entry_shipping, notation_templates, template_dirs, EntryShipping, ShippedError};
use pm_infra::update_manifest::{load_plan_manifest, PlanManifestError};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 인스턴스 wiki 의 티켓 폴더(board 분리면 board 몫이라 복사 계획에서 뺀다).
const TICKETS_PREFIX: &str = ".project_manager/wiki/tickets/";
const FIRST_COMMIT: &str = "PM 홈 시작";
const PROJECT_NAME_KEY: &str = "project.name";
const OPENCODE_MODEL_KEY: &str = "harness.opencode.pro_model";
const LOCAL_CONF_REL: &str = ".project_manager/local.conf";
/// board init 이 `fs::write_atomic`(고정 이름 임시 파일 `<이름>.tmp`)으로 쓰는 자리 — 그 임시 자리가 링크면 쓰기 바탕도 거절하지만 그때는 앞 파일을 이미 썼으므로, 쓰기 전에 계획째 본다.
const ATOMIC_WRITE_PLACES: [&str; 3] = [LOCAL_CONF_REL, ".project_manager/areas.md", ".project_manager/wiki/pm_state.md"];

/// 홈을 찾기 전의 실행 바탕 — 현재 폴더, 환경, 출력, 시계, git, Ctrl+C 처리기, 마지막으로 끝낸 차례 이름.
pub(crate) struct RunBase<'a> {
    pub cwd: &'a Path,
    pub env: &'a Env,
    pub out: &'a Out,
    pub clock: &'a dyn Clock,
    pub git: &'a dyn GitRunner,
    pub guard: &'a InterruptGuard,
    pub stage: Cell<&'static str>,
    /// `--new` 대상(절대 경로, 표시 글) — 차례 1 이 정한다. 멈춤 글의 다시 실행 안내가 본다.
    pub new_target: RefCell<Option<(PathBuf, String)>>,
}

impl RunBase<'_> {
    fn interrupted(&self) -> bool {
        self.guard.interrupted()
    }

    /// 차례 하나를 끝낸다 — 차례 이름을 적고, 깃발이 섰으면 N8 한 줄을 쓰고 130 을 돌려준다(R6-05 F-004).
    fn finish_stage(&self, stage: &'static str) -> Option<Exit> {
        self.stage.set(stage);
        self.interrupted().then(|| stop(self))
    }

    /// 멈춘 뒤 다시 실행할 명령 — `--new` 대상 폴더가 생겨 비어 있지 않으면 `--into`(같은 `--new` 는 비지 않은 폴더라 거절된다), 그 밖은
    /// 같은 명령(R6-05 F-002).
    pub(crate) fn rerun(&self) -> Rerun {
        rerun_for(self.new_target.borrow().as_ref().map(|(dest, shown)| (dest.as_path(), shown.as_str())))
    }
}

/// 다시 실행 안내의 판정 — `--new` 대상 폴더가 있고 비어 있지 않을 때만 `--into`.
fn rerun_for(new_target: Option<(&Path, &str)>) -> Rerun {
    match new_target {
        Some((dest, shown)) if std::fs::read_dir(dest).is_ok_and(|mut entries| entries.next().is_some()) => Rerun::Into(shown.to_string()),
        _ => Rerun::Same,
    }
}

/// 멈춤 글의 다시 실행 안내.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Rerun {
    /// 같은 명령(`--into`·add-harness·대상 폴더가 아직 없거나 빈 `--new`).
    Same,
    /// `pm import --into <표시한 대상>`(나머지 인자는 그대로, board 인자는 뺀다).
    Into(String),
}

impl Rerun {
    /// "{고친 뒤 } … 다시 실행" 의 명령 몫 — `같은 명령을` 또는 `` `pm import --into <대상>` 명령으로``.
    fn command(&self) -> String {
        match self {
            Rerun::Same => "같은 명령을".to_string(),
            Rerun::Into(shown) => format!("`pm import --into {shown}` 명령으로(나머지 인자는 그대로 두고 --board-submodule·--board-remote 는 빼고)"),
        }
    }
}

/// 출하 파일 표 실패 → 엔진 오류.
pub(crate) fn shipped_error(error: ShippedError) -> EngineError {
    match error {
        ShippedError::Render(RenderError::Engine(error)) => error,
        ShippedError::Render(error) => EngineError::new(error.type_name().to_string(), error.to_string()),
        ShippedError::Merge(error) => EngineError::new("값 오류", error.to_string()),
        other => EngineError::new("ShippedError", other.to_string()),
    }
}

/// 대상 쓰기 실패의 한 줄(R2 경로 표시) — 계획 거절·안전하지 않은 경로·뿌리 교체·계획 뒤 바뀜은 `오류: …` 이고, OS 오류는 None(엔진
/// 오류 줄로 낸다). traceback 꼴이 없다(AT-007).
pub(crate) fn step_error_text(error: &DestError) -> Option<String> {
    match error {
        DestError::Fs(_) => None,
        other => Some(format!("오류: {other}")),
    }
}

/// 대상 쓰기 실패 → 거절(`오류:` 줄, 1) 또는 엔진 오류(1).
pub(crate) fn dest_failure(error: DestError) -> PmError {
    match step_error_text(&error) {
        Some(text) => PmError::Reject(text),
        None => PmError::Engine(error.into()),
    }
}

/// 계획 단계 엔진 오류 가운데 경로 거절(Python 이 `오류:` 한 줄로 번역하던 것)은 거절로.
pub(crate) fn plan_failure(error: EngineError) -> PmError {
    const REFUSALS: [&str; 3] = ["UnsafeDestPathError", "AncestorConflict", "FileVsDirConflict"];
    if REFUSALS.contains(&error.kind.as_str()) && error.causes.is_empty() {
        PmError::Reject(format!("오류: {}", error.detail))
    } else {
        PmError::Engine(error)
    }
}

/// 그리기 누출(`RenderLeakError`)은 `[중단] {head}: … 고친 뒤 <다시 실행할 명령> 다시 실행하십시오.` 한 줄로, 그 밖은 엔진 오류.
pub(crate) fn render_failure(error: EngineError, head: &str, rerun: &Rerun) -> PmError {
    if error.kind == pm_core::render_rules::RenderLeakError::TYPE_NAME {
        PmError::Reject(format!("[중단] {head}: {} 고친 뒤 {} 다시 실행하십시오.", error.detail, rerun.command()))
    } else {
        PmError::Engine(error)
    }
}

/// 이 실행 파일이 출하하는 스킬 카드 이름(정렬, 겹침 없음) — 그리기의 스킬 이름표(U1-A. Python 은 실행 홈 checkout 의 스킬 폴더).
pub(crate) fn shipped_skill_names() -> Vec<String> {
    let names: BTreeSet<&str> = shipped::files().filter_map(|file| template_skill_name(file.key)).collect();
    names.into_iter().map(str::to_string).collect()
}

/// 이 대상 뿌리의 모델 목록 조회 맥락(조회는 대상 폴더에서, 이 프로세스 환경, Ctrl+C 처리기를 넘긴다).
pub(crate) fn listing_ctx<'a>(root: &'a Path, env: &'a Env, guard: &'a InterruptGuard, listings: &'a mut ModelListings) -> ListingCtx<'a> {
    ListingCtx { listings: RefCell::new(listings), env, base: root, clock: Arc::new(SystemClock), interrupt: Some(guard) }
}

/// board init 이 쓰는 고정 이름 임시 자리(`local.conf.tmp` 등)가 링크·폴더면 쓰기 전 거절.
pub(crate) fn refuse_linked_temp_places(root: &DestRoot, rels: &[&str]) -> Result<(), PmError> {
    for rel in rels {
        atomic_temp_place(root, rel).map_err(dest_failure)?;
    }
    Ok(())
}

/// 그대로 두는 instance-owned 자리가 폴더·링크·특수 파일이면 R6-02 계획 거절(설계 8.1 의 8. Python 은 `[keep]` 뒤 어댑터 없는
/// 홈을 0 으로 끝냈다).
pub(crate) fn refuse_kept_non_files(root: &DestRoot, kept: &BTreeSet<String>) -> Result<(), PmError> {
    for rel in kept {
        let kind = place_kind(root.path(), rel).map_err(dest_failure)?;
        refuse_unwritable_place(root.path(), rel, kind).map_err(dest_failure)?;
    }
    Ok(())
}

/// 하네스 이름 → 첫 판 폴더 이름.
pub(crate) fn first_template_dir(harness: &str) -> &'static str {
    HARNESS_TEMPLATE_DIRS.iter().find(|(name, _)| *name == harness).map_or("", |(_, dirs)| dirs[0])
}

/// 공유 `AGENTS.md` 를 읽는 하네스의 첫 판(독자 집합 차례).
pub(crate) fn shared_agents_readers(harnesses: &[&str]) -> Vec<String> {
    harnesses.iter().filter(|harness| shared_path_readers("AGENTS.md").contains(harness)).map(|harness| first_template_dir(harness).to_string()).collect()
}

/// conf 값(마지막 줄이 이김)의 앞뒤 공백 뗀 값.
pub(crate) fn conf_value<'c>(conf: &'c [(String, String)], key: &str) -> &'c str {
    conf.iter().rev().find(|(name, _)| name == key).map_or("", |(_, value)| pm_pycompat::pyfmt::py_strip(value))
}

/// 설치 기록 쓰기 — 하네스와, 이번에 쓴 instance-owned 파일·출하본과 같은 설정 파일의 출하 파일 기록(R6-03 P5), 엔진 소유 출하 파일의
/// 지금 해시(R6-06 갱신이 base 로 읽는 항목. 설치 직후 갱신이 추적 파일인 설치 기록을 고치지 않게 한다). 바뀌었으면 참.
pub(crate) fn record_install(
    home: &pm_core::home::Home,
    root: &DestRoot,
    previous: Option<&InstallReceipt>,
    harnesses: &[&'static str],
    copied: &[CopyAction],
) -> Result<bool, PmError> {
    let mut set = instance_owned_entries(copied);
    let mut shipped = previous.map(|receipt| receipt.shipped.clone()).unwrap_or_default();
    shipped.extend(set.iter().cloned());
    let planned = InstallReceipt { document: pm_pycompat::pyjson::JValue::Obj(Vec::new()), harnesses: harnesses.to_vec(), shipped };
    let judgments = judge_adapter_configs(root.path(), &planned, harnesses).map_err(EngineError::from)?;
    set.extend(in_sync_config_entries(&judgments, &planned.shipped));
    set.extend(engine_owned_entries(root, harnesses)?);
    write_install_receipt(home, &ReceiptPatch { harnesses: Some(harnesses.to_vec()), set, remove: Vec::new() })
}

/// 깔린 하네스의 계획 manifest 가 고르는 엔진 소유 출하 파일(카드·설정·진입 문서·엔진 사본 제외)마다 지금 dest 내용 해시 — R6-06 `receipt_patch` 가
/// 같은 내용의 홈에 쓰는 항목과 같다(`plan_files` 의 차례·board 분리 판정을 그대로 쓴다). dest 에 없는 경로는 적지 않는다.
fn engine_owned_entries(root: &DestRoot, harnesses: &[&str]) -> Result<Vec<(String, ShippedEntry)>, PmError> {
    // 홈 manifest 가 없거나 판을 가리키지 않으면 갱신과 같은 거절 줄(`[중단] …`)이다.
    let (manifest, _) = load_plan_manifest(root.path(), harnesses).map_err(|error| match (error.refusal_line(), error) {
        (_, PlanManifestError::Engine(error)) => PmError::Engine(error),
        (Some(line), _) => PmError::Reject(line),
        (None, _) => unreachable!("거절 줄이 없는 갈래는 엔진 오류다"),
    })?;
    let board_separated = is_board_separated(root.path()).map_err(EngineError::from)?;
    let mut seen = BTreeSet::new();
    let mut entries = Vec::new();
    for shipping in entry_shipping(&manifest.entries, board_separated) {
        let EntryShipping::Files(files) = shipping else { continue };
        for (dest, _) in files {
            if !seen.insert(dest.clone()) || is_agent_card(&dest) || entry_kind(&dest) != EntryKind::EngineOwned {
                continue;
            }
            match read_dest_bytes(root, &dest) {
                Ok(bytes) => entries.push((dest, ShippedEntry::EngineOwned { sha256: content_sha256(&bytes) })),
                Err(error) if error.is_absent() => {}
                Err(error) => return Err(dest_failure(error)),
            }
        }
    }
    Ok(entries)
}

/// 쓰기 단계마다 깃발을 본다 — 섰으면 N8 한 줄을 쓰고 130.
pub(crate) fn interrupted_line(stage: &str, rerun: &Rerun) -> String {
    format!("오류: 설치 중단(Ctrl+C). {stage} 뒤에 멈췄습니다. {} 다시 실행하면 이어서 맞춰집니다.", rerun.command())
}

/// 명령 진입 — 처리기를 걸고 git 실행기를 만든 뒤 차례를 돈다. 종료 코드는 `finish` 한 곳에서 정한다.
pub(crate) fn run(args: &ImportArgs, cwd: &Path, env: &Env, out: &Out, clock: &dyn Clock, wrap_git: &WrapGit) -> Result<Exit, PmError> {
    let guard = InterruptGuard::install().map_err(|error| EngineError::new("OS 오류", error.to_string()))?;
    let runner = wrap_git(RealGit::new(env)?);
    let git = CachingGit::new(runner.as_ref());
    let base = RunBase { cwd, env, out, clock, git: &git, guard: &guard, stage: Cell::new(STAGE_PLAN), new_target: RefCell::new(None) };
    let result = import(&base, args);
    finish(out, result, guard.interrupted(), base.stage.get(), &base.rerun())
}

/// 깃발이 섰으면 거절·엔진 오류 줄과 N8 을 쓰고 130.
pub(crate) fn finish(out: &Out, result: Result<Exit, PmError>, interrupted: bool, stage: &str, rerun: &Rerun) -> Result<Exit, PmError> {
    if !interrupted {
        return result;
    }
    match result {
        Ok(Exit::Interrupted) => return Ok(Exit::Interrupted),
        Err(PmError::Reject(text)) => out.err_line(&text),
        Err(PmError::Engine(error)) => error.lines().iter().for_each(|line| out.err_line(line)),
        Ok(_) => {}
    }
    out.err_line(&interrupted_line(stage, rerun));
    Ok(Exit::Interrupted)
}

const STAGE_PLAN: &str = "계획";
const STAGE_TARGET: &str = "대상 폴더 만들기(git init)";
const STAGE_BOARD: &str = "board submodule 준비";
const STAGE_COPY: &str = "파일 복사";
const STAGE_RENDER: &str = "치환·그리기";
const STAGE_INIT: &str = "board init";
const STAGE_CONF: &str = "local.conf 기록";
const STAGE_RECEIPT: &str = "설치 기록";
const STAGE_CARDS: &str = "에이전트 카드";
const STAGE_HARNESS_CTX: &str = "하네스 설정 반영";
const STAGE_FILL: &str = "채우기";
const STAGE_PC: &str = "PC 설치";
const STAGE_ENGINE: &str = "맞춘 판 기록";
const STAGE_COMMIT: &str = "첫 커밋";

/// 대상 — 절대 경로(현재 폴더 기준으로 풀고 링크를 푼다), 표시 글, `--new` 인가.
struct Target {
    dest: PathBuf,
    shown: String,
    is_new: bool,
}

/// 차례 2 — 값 확인(첫 거절 글).
fn value_refusal(args: &ImportArgs, is_new: bool) -> Option<String> {
    let remote = args.board_remote.as_deref().filter(|remote| !remote.is_empty());
    if args.board_submodule {
        if !is_new {
            return Some("오류: --board-submodule 은 --new 와 함께만 씁니다 (신규 PM 홈 셋업 범위). 기존 프로젝트엔 수동 `git submodule add` 를 쓰세요.".into());
        }
        let Some(remote) = remote else {
            return Some(
                "오류: --board-submodule 은 --board-remote <url> 이 필수입니다 (공유 board 의 본질은 remote). 예: --board-remote git@github.com:you/board.git".into(),
            );
        };
        if let Err(reason) = validate_upstream_value(remote) {
            return Some(format!("오류: --board-remote 값 거부 — {reason}"));
        }
    } else if remote.is_some() {
        return Some("오류: --board-remote 는 --board-submodule 과 함께 씁니다 (board submodule 셋업 없이는 무의미).".into());
    }
    let checks = [("--name", &args.name, true), ("--opencode-model", &args.opencode_model, false), ("--board-remote", &args.board_remote, false)];
    checks.iter().find_map(|(option, value, allow_tab)| value.as_deref().and_then(|value| option_value_refusal(option, value, *allow_tab)))
}

/// 차례 3 — 대상 확인. `--into` 는 자기 git 저장소의 최상위여야 한다(N1·N2).
fn check_target(base: &RunBase, target: &Target) -> Result<(), PmError> {
    let shown = &target.shown;
    let metadata = match std::fs::metadata(&target.dest) {
        Ok(metadata) => Some(metadata),
        Err(error) if pm_infra::fs::is_absent(&error) => None,
        Err(error) => return Err(PmError::Engine(pm_infra::fs::FsError::io(error, &target.dest).into())),
    };
    if target.is_new {
        // 새 홈은 끝에 첫 커밋을 만든다. 커밋할 이름과 메일이 없으면 폴더를 만들기 전에 멈춘다.
        let identity = base.git.run(base.cwd, &["var", "GIT_COMMITTER_IDENT"], &[], None).map_err(EngineError::from)?;
        if identity.code != 0 {
            return Err(PmError::Reject(format!("오류: git 에 커밋할 이름과 메일이 없습니다. git config --global user.name 과 user.email 을 정한 뒤 다시 실행하세요.\n{}", identity.stderr.trim())));
        }
        let Some(metadata) = metadata else { return Ok(()) };
        if !metadata.is_dir() {
            return Err(PmError::Reject(format!("오류: --new 대상이 디렉토리가 아닌 기존 파일입니다: {shown}. 다른 경로를 지정하거나 해당 파일을 직접 옮긴 뒤 다시 시도하세요.")));
        }
        let mut entries = std::fs::read_dir(&target.dest).map_err(|error| PmError::Engine(pm_infra::fs::FsError::io(error, &target.dest).into()))?;
        if entries.next().is_some() {
            return Err(PmError::Reject(format!("오류: --new 대상이 비어있지 않습니다: {shown}. 기존 파일이 있는 디렉토리에는 비파괴 백업이 되는 --into 를 사용하세요.")));
        }
        return Ok(());
    }
    if !metadata.is_some_and(|metadata| metadata.is_dir()) {
        return Err(PmError::Reject(format!(
            "오류: --into 대상이 존재하는 디렉토리가 아닙니다: {shown}. --into 는 기존 프로젝트 전용입니다 — 새 프로젝트는 --new 를 사용하세요 (디렉토리 생성 + git init)."
        )));
    }
    let home = home_at(&target.dest, None, None)?;
    let guidance = "대상에서 git init 을 먼저 하거나, 새 홈은 --new 로 만드세요.";
    match require_home_git_top(base.git, &home) {
        Ok(()) => Ok(()),
        Err(HomeGitError::NotRepository { .. }) => Err(PmError::Reject(format!("오류: --into 대상이 git 저장소가 아닙니다: {shown}. {HOME_GIT_RULE} {guidance}"))),
        Err(HomeGitError::NotTop { top, .. }) => Err(PmError::Reject(format!(
            "오류: --into 대상이 자기 git 저장소의 최상위가 아닙니다: {shown}(이 폴더를 담은 저장소의 최상위: {top}). {HOME_GIT_RULE} {guidance}"
        ))),
        Err(other) => Err(other.into()),
    }
}

/// 차례 6 의 계획.
struct Plan {
    trees: Vec<&'static str>,
    files: Vec<TreeFiles>,
    merged: Option<MergedManifest>,
    merged_trees: usize,
    actions: Vec<CopyAction>,
    kept_files: BTreeSet<String>,
    lacking: BTreeMap<String, &'static str>,
    notation_harnesses: Vec<&'static str>,
    kept_harnesses: Vec<&'static str>,
    notation: BTreeMap<String, Vec<String>>,
    notation_dirs: Vec<String>,
    existing_rerender: Vec<String>,
    backup_rel: Option<String>,
    git_safe: BTreeSet<String>,
    today: String,
}

/// 설치 전 읽은 홈 상태 — 설치 기록, 그 하네스, local.conf 값.
struct Existing {
    receipt: Option<InstallReceipt>,
    harnesses: Vec<&'static str>,
    conf: Vec<(String, String)>,
}

/// 차례 5 — `--into` 의 기존 기록(설치 기록 읽기 오류는 엔진 오류, 등록되지 않은 하네스 이름과 맞춘 판 기록만 남은 홈은 거절, board init 임시 자리 링크는 거절).
fn read_existing(base: &RunBase, target: &Target, root: Option<&DestRoot>) -> Result<Existing, PmError> {
    let Some(root) = root else { return Ok(Existing { receipt: None, harnesses: Vec::new(), conf: Vec::new() }) };
    let receipt = load_install_receipt_to_rewrite(&target.dest, base.out)?;
    // 맞춘 판 기록은 설치의 끝 차례에서 쓴다. 그것만 있으면 끊긴 설치가 아니라 설치 기록을 잃은 홈이다.
    if receipt.is_none() && read_pin_bytes(&target.dest)?.is_some() {
        return Err(PmError::Reject(receipt_missing_line(&target.shown)));
    }
    let harnesses = match &receipt {
        Some(receipt) => recorded_harnesses(&target.dest, receipt, base.out).map_err(EngineError::from)?,
        None => Vec::new(),
    };
    let conf_path: PathBuf = LOCAL_CONF_REL.split('/').fold(target.dest.clone(), |path, part| path.join(part));
    let conf = load(&conf_path).map_err(EngineError::from)?;
    refuse_linked_temp_places(root, &ATOMIC_WRITE_PLACES)?;
    Ok(Existing { receipt, harnesses, conf: conf.values })
}

/// 차례 6 — 계획(출하 판, manifest 합집합, 진입 문서 원본, 복사 계획, 표기 독자, 기존 문서 다시 그리기).
fn make_plan(base: &RunBase, args: &ImportArgs, target: &Target, root: Option<&DestRoot>, selected: &[&'static str], existing: &Existing, skills: &[String]) -> Result<Plan, PmError> {
    let union_failure = |detail: String| {
        PmError::Reject(format!("오류: 선택된 어댑터 manifest 합집합/진입문서 병합을 만들 수 없어 복사 전에 중단합니다 — {detail}"))
    };
    let trees = template_dirs(selected).map_err(shipped_error)?;
    let mut merged = prepare_selected_manifest_union(&trees).map_err(|error| union_failure(error.to_string()))?;
    warn_selected_manifest_union_conflicts(merged.as_ref(), base.out);
    let today = today_local(base.clock)?;
    let backup_rel = (!target.is_new).then(|| format!("{BACKUP_DIR_NAME}/{today}"));
    let git_safe = if target.is_new { BTreeSet::new() } else { git_safe_relpaths(base.git, &target.dest)? };
    let notation_harnesses: Vec<&'static str> =
        REGISTERED_HARNESSES.into_iter().filter(|name| existing.harnesses.contains(name) || selected.contains(name)).collect();
    let files = tree_files(&trees, &notation_harnesses, args.weight).map_err(shipped_error)?;
    let (kept_files, lacking) = match root {
        Some(root) => {
            let owned = owned_manifest_paths(&trees).map_err(shipped_error)?;
            let laid = earlier_install_relpaths(&existing.harnesses).map_err(shipped_error)?;
            let kept = instance_owned_existing(root, &files, &owned, None, &laid).map_err(dest_failure)?;
            refuse_kept_non_files(root, &kept.0)?;
            kept
        }
        None => (BTreeSet::new(), BTreeMap::new()),
    };
    let board_only = |rel: &str| !rel.starts_with(TICKETS_PREFIX);
    let include: Option<&dyn Fn(&str) -> bool> = if args.board_submodule { Some(&board_only) } else { None };
    let options = PlanOptions { backup_root_rel: backup_rel.as_deref(), git_safe: &git_safe, skip_existing: &kept_files, include };
    let actions = plan_copy_at(&target.dest, &files, &options, base.out).map_err(dest_failure)?;

    let kept_harnesses: Vec<&'static str> = existing.harnesses.iter().copied().filter(|name| !selected.contains(name)).collect();
    let notation_failure =
        |detail: String| PmError::Reject(format!("오류: 선택된 어댑터의 스킬 표기 context를 만들 수 없어 복사 전에 중단합니다 — {detail}"));
    let notation_trees = template_dirs(&notation_harnesses).map_err(shipped_error)?;
    let mut merged_trees = trees.len();
    if !kept_harnesses.is_empty() {
        merged = prepare_selected_manifest_union(&notation_trees).map_err(|error| notation_failure(error.to_string()))?;
        merged_trees = notation_trees.len();
    }
    let mut notation = notation_templates(&notation_trees).map_err(|error| notation_failure(error.to_string()))?;
    let readers = shared_agents_readers(&notation_harnesses);
    if !readers.is_empty() {
        notation.insert("AGENTS.md".to_string(), readers);
    }
    let notation_dirs: Vec<String> = notation_trees.iter().map(|dir| dir.to_string()).collect();
    let mut existing_rerender = Vec::new();
    if let Some(root) = root {
        let unowned = unowned_shipped_wiki_relpaths(&notation_harnesses, &notation).map_err(plan_failure)?;
        let contexts = notation_rerender_contexts(&notation, &unowned, &notation_dirs);
        existing_rerender = shared_notation_rerender_plan(root, &contexts, skills, backup_rel.as_deref(), Some(&git_safe)).map_err(plan_failure)?;
        let copied: BTreeSet<&str> = actions.iter().map(|action| action.rel.as_str()).collect();
        existing_rerender.retain(|rel| !copied.contains(rel.as_str()));
    }
    Ok(Plan {
        trees,
        files,
        merged,
        merged_trees,
        actions,
        kept_files,
        lacking,
        notation_harnesses,
        kept_harnesses,
        notation,
        notation_dirs,
        existing_rerender,
        backup_rel,
        git_safe,
        today,
    })
}

/// 차례 7 — 계획 출력(Python 꼴, 출하 원본 줄은 N10).
fn print_plan(base: &RunBase, args: &ImportArgs, target: &Target, selected: &[&'static str], plan: &Plan, fill_harness: &str, live: bool) -> Result<(), PmError> {
    let out = base.out;
    let mode = if target.is_new { "--new" } else { "--into" };
    out.line(&format!("[pm import] {mode} {}  harness={}  weight={}", target.shown, selected.join(","), args.weight.name()));
    out.line(&format!("  소스: pm {ENGINE_REV} 에 든 출하 파일 (templates/{})", plan.trees.join("+")));
    for action in &plan.actions {
        out.line(&action.describe(&target.dest).map_err(EngineError::from)?);
    }
    for rel in &plan.kept_files {
        out.line(&describe_kept(rel));
    }
    if !target.is_new {
        let skipped = plan.actions.iter().filter(|action| action.git_safe_skip).count();
        out.line(&format!(
            "  백업 위치: {BACKUP_DIR_NAME}/{}/  · git work tree (추적&미변경 {skipped} 백업 생략)",
            plan.today
        ));
    }
    let backups = plan.actions.iter().filter(|action| action.backup_rel.is_some()).count();
    out.line(&format!(
        "  → {} 파일 복사 ({backups} 백업) · {} 파일 그대로, placeholder 치환, pm board init",
        plan.actions.len(),
        plan.kept_files.len()
    ));
    if !plan.existing_rerender.is_empty() {
        out.line(&format!("  기존 문서 재렌더 ({}건 · 병기 표기 · 백업 후 변경):", plan.existing_rerender.len()));
        for rel in &plan.existing_rerender {
            out.line(&format!("  [rerender] {rel}"));
        }
    }
    if !plan.kept_harnesses.is_empty() {
        out.line(&format!(
            "  engine.manifest: 이 홈에 깔린 {} 의 판 절을 남깁니다(이번에 다시 깔지 않음 · 다음 pm update 가 어댑터를 갱신).",
            plan.kept_harnesses.join(", ")
        ));
    } else if plan.trees.len() > 1 {
        out.line(&format!("  engine.manifest: 선택된 {}개 트리 선언의 합집합 (중복 경로는 registry 정규 순서상 첫 트리 우선)", plan.trees.len()));
    }
    if args.board_submodule {
        out.line(&format!(
            "  board submodule: {} → {BOARD_SUBMODULE_PATH} (빈 remote 면 구조 init+push·ignore=all)",
            args.board_remote.as_deref().unwrap_or_default()
        ));
    }
    if args.fill == FillMode::Auto {
        if let Some(warning) = fill_harness_cap_advisory(fill_harness, &target.dest, base.env)? {
            out.err_line(&warning);
        }
        let check = if live { "실구동(통과 조건 충족)" } else { "stub/미구동(통과 조건 미충족 — 안전)" };
        out.line(&format!("  fill=auto  harness={fill_harness}  → {check}"));
    } else {
        out.line("  fill=manual  → 자유서술 placeholder 를 TODO 로 표시(하니스 미구동).");
    }
    Ok(())
}

/// `--dry-run` 의 꼬리 — opencode 모델 해소 계획, 채우기 계획, 끝 줄, 그대로 두는 파일 안내.
fn print_dry_run(base: &RunBase, args: &ImportArgs, plan: &Plan, configured_model: &str, fill_harness: &str, live: bool) {
    let out = base.out;
    if plan_opencode_model_targets(&plan.actions) {
        let tty = std::io::stdin().is_terminal();
        out.line("  [dry-run] opencode 모델 해소 계획 (결정적·LLM 아님·파일 미변경):");
        out.line(&format!("    stdin tty: {}", if tty { "True" } else { "False" }));
        let flag = args.opencode_model.as_deref().filter(|model| !model.is_empty());
        out.line(&match flag {
            Some(model) => format!("    경로: flag → --opencode-model '{model}' 로 치환."),
            None if !configured_model.is_empty() => format!("    경로: conf → 이 홈 local.conf 값 '{configured_model}' 로 그림."),
            None if tty => "    경로: interactive → opencode 모델 목록 번호목록·대화형 선택 후 치환.".to_string(),
            None => "    경로: todo → 비-tty(또는 opencode 부재) — 치환 안 함·TODO 마커로 대체.".to_string(),
        });
    }
    if args.fill == FillMode::Auto {
        let tokens = plan_fill_targets(&plan.actions);
        out.line("  [dry-run] fill=auto 계획 (실 하니스 미호출·파일 미변경):");
        if tokens.is_empty() {
            out.line("    채울 대상 토큰: (트리에 자유서술 placeholder 없음 — 처리 불필요)");
        } else {
            out.line(&format!("    채울 대상 토큰: {}", tokens.join("·")));
        }
        out.line(&format!("    fill harness: {fill_harness}"));
        if live {
            out.line("    통과 조건: 충족 → 적용 시 실 하니스 구동(제안 — 사람 검토 전제).");
        } else {
            out.line("    통과 조건: 미충족(PM_IMPORT_LIVE_HARNESS 미설정) → 적용 시 manual 로 대체(TODO 표시·하니스 미구동).");
        }
    }
    out.line("[dry-run] 적용 안 함 (파일시스템 미변경).");
    if let Some(line) = kept_notice_line(&plan.lacking) {
        out.line(&line);
    }
}

/// board 뼈대에 올릴 출하 티켓 파일(`wiki/tickets/` 기준 경로, 바이트). 고른 판 차례에서 처음 것.
fn ticket_scaffold(files: &[TreeFiles]) -> Vec<(String, &'static [u8])> {
    let mut seen = BTreeSet::new();
    let mut tickets = Vec::new();
    for (_, tree_files) in files {
        for (rel, file) in tree_files {
            if let Some(rest) = rel.strip_prefix(TICKETS_PREFIX) {
                if seen.insert(rest.to_string()) {
                    tickets.push((rest.to_string(), file.bytes));
                }
            }
        }
    }
    tickets
}

/// `pm import` 의 차례 전부 — PC 설치 판정, (대상이 없으면) PC 설치만, (있으면) 대상 차례.
fn import(base: &RunBase, args: &ImportArgs) -> Result<Exit, PmError> {
    let running = crate::engine_identity();
    let pc = plan_pc_install(base.env, base.cwd, &running, Some(base.guard))?;
    let Some(target_arg) = &args.target else {
        if args.dry_run {
            preview_lines(&pc, base.env, &running)?.iter().for_each(|line| base.out.line(line));
            return Ok(Exit::Success);
        }
        return install_pc(base, &pc);
    };
    let raw = base.cwd.join(match target_arg {
        ImportTarget::New(path) | ImportTarget::Into(path) => path,
    });
    import_into_target(base, args, &pc, raw)
}

/// PC 설치(쓰는 실행) — Ctrl+C 로 멈추면 N8 과 130.
fn install_pc(base: &RunBase, pc: &PcPlan) -> Result<Exit, PmError> {
    if apply_pc_install(pc, base.env, base.cwd, &crate::engine_identity(), base.out, base.guard)?.is_none() {
        return Ok(stop(base));
    }
    Ok(base.finish_stage(STAGE_PC).unwrap_or(Exit::Success))
}

/// 대상 차례 2~18.
fn import_into_target(base: &RunBase, args: &ImportArgs, pc: &PcPlan, raw: PathBuf) -> Result<Exit, PmError> {
    let out = base.out;
    let dest = resolve_lenient(&raw)?;
    let target = Target { shown: display(&dest), dest, is_new: args.is_new() };
    if target.is_new {
        *base.new_target.borrow_mut() = Some((target.dest.clone(), target.shown.clone()));
    }
    // 차례 2 — 값.
    if let Some(refusal) = value_refusal(args, target.is_new) {
        return Err(PmError::Reject(refusal));
    }
    let label = if target.is_new { "--new 대상" } else { "--into 대상" };
    if let Some(refusal) = target_path_refusal(label, &target.shown) {
        return Err(PmError::Reject(refusal));
    }
    // 차례 3 — 대상.
    check_target(base, &target)?;
    // 차례 4 — 하네스.
    let on_path = harnesses_on_path(base.env, base.cwd)?;
    let pick = pick_harnesses(args.harness.as_deref(), &on_path).map_err(|error| PmError::Reject(error.to_string()))?;
    let selected = pick.selected.clone();
    let fill_harness = resolve_fill_harness(args.fill_harness, &selected).expect("고른 하네스는 비지 않는다");
    let live = args.fill == FillMode::Auto && live_harness_opted_in(base.env.get(LIVE_HARNESS_ENV)?);
    if live && !harness_binary_available(fill_harness, base.env, base.cwd)? {
        return Err(PmError::Reject(format!(
            "오류: --fill auto 의 채우기 하네스 {fill_harness} 실행 파일이 PATH 에 없습니다. 설치하거나 PATH 에 넣은 뒤 다시 실행하거나 --fill manual 로 설치하십시오."
        )));
    }
    // 차례 5 — 기존 기록. 맞춘 판 기록이 이 pm 보다 새 판이면 멈춘다(기록을 낮추지 않는다).
    if !target.is_new {
        if let RecordCheck::Ahead(pin) = record_check(&target.dest, &crate::engine_identity())? {
            return Err(PmError::Reject(record_ahead_line(&pin.identity(), &crate::engine_identity())));
        }
    }
    let pinned = if target.is_new { None } else { Some(DestRoot::pin(&target.dest).map_err(dest_failure)?) };
    let existing = read_existing(base, &target, pinned.as_ref())?;
    let project_name = args.name.clone().filter(|name| !name.is_empty()).unwrap_or_else(|| {
        let configured = conf_value(&existing.conf, PROJECT_NAME_KEY);
        if configured.is_empty() { dest_name(&target.dest) } else { configured.to_string() }
    });
    let configured_model = conf_value(&existing.conf, OPENCODE_MODEL_KEY).to_string();
    // 차례 6·7 — 계획과 출력.
    let skills = shipped_skill_names();
    let plan = make_plan(base, args, &target, pinned.as_ref(), &selected, &existing, &skills)?;
    // 맞춘 판 기록 자리 확인(차례 17 의 계획) — 있는 대상은 쓰기 전에 본다.
    let engine = pinned.as_ref().map(plan_engine).transpose().map_err(dest_failure)?;
    // 하네스 설정 반영의 검사·조회 — 계획 출력과 첫 쓰기 앞이다(멈추면 계획을 내지 않는다). 조회는 대상 폴더에서 하므로 폴더만 먼저 둔다.
    let ctx_plan = if args.dry_run {
        None
    } else {
        std::fs::create_dir_all(&target.dest).map_err(|error| PmError::Engine(pm_infra::fs::FsError::io(error, &target.dest).into()))?;
        match plan_harness_ctx(base, &target, &plan, &existing)? {
            Ok(planned) => Some(planned),
            Err(exit) => return Ok(exit),
        }
    };
    if let Some(line) = default_pick_line(&pick) {
        out.line(&line);
    }
    print_plan(base, args, &target, &selected, &plan, fill_harness, live)?;
    if args.dry_run {
        preview_lines(pc, base.env, &crate::engine_identity())?.iter().for_each(|line| out.line(line));
        print_dry_run(base, args, &plan, &configured_model, fill_harness, live);
        return Ok(Exit::Success);
    }
    if base.interrupted() {
        return Ok(stop(base));
    }
    let installed = install_pc(base, pc)?;
    if installed != Exit::Success {
        return Ok(installed);
    }
    let ctx_plan = ctx_plan.expect("dry-run 이 아니면 계획이 있다");
    apply(base, args, &target, pinned, &selected, &plan, engine, &existing, &project_name, &configured_model, fill_harness, live, &skills, &ctx_plan)
}

/// 하네스 설정 반영의 계획 — 복사할 추적 설정 파일은 출하본 바이트로 본다. 거부는 `오류: {글}`(1), Ctrl+C 는 N8 과 130.
fn plan_harness_ctx(base: &RunBase, target: &Target, plan: &Plan, existing: &Existing) -> Result<Result<HarnessCtxPlan, Exit>, PmError> {
    let laid_down: Vec<(String, Vec<u8>)> = plan
        .actions
        .iter()
        .filter(|action| HARNESS_CTX_FILES.iter().any(|(_, tracked)| *tracked == action.rel))
        .map(|action| (action.rel.clone(), action.source.bytes.to_vec()))
        .collect();
    match plan_in_process(&target.dest, &existing.conf, &laid_down, base.env, base.cwd, Some(base.guard)) {
        Ok(planned) => Ok(Ok(planned)),
        Err(failure) => ctx_stop(base, failure).map(Err),
    }
}

/// 반영 실패 → `오류: {글}`(거절 1), Ctrl+C 는 N8 과 130, 엔진 오류.
pub(crate) fn ctx_stop(base: &RunBase, failure: CtxFailure) -> Result<Exit, PmError> {
    match failure {
        CtxFailure::Refused(error) | CtxFailure::WriteStage(error) => Err(PmError::Reject(format!("오류: {}", failure_text(&error)))),
        CtxFailure::Interrupted => Ok(stop(base)),
        CtxFailure::Engine(error) => Err(PmError::Engine(error)),
    }
}

fn dest_name(dest: &Path) -> String {
    dest.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

/// 깃발 — N8 한 줄과 130.
fn stop(base: &RunBase) -> Exit {
    base.out.err_line(&interrupted_line(base.stage.get(), &base.rerun()));
    Exit::Interrupted
}

/// 차례 8 — `--new` 대상 폴더와 `git init`. 실패(N6)면 빈 대상이 남는다.
fn create_target(base: &RunBase, target: &Target) -> Result<DestRoot, PmError> {
    std::fs::create_dir_all(&target.dest).map_err(|error| PmError::Engine(pm_infra::fs::FsError::io(error, &target.dest).into()))?;
    match git_init(base.git, &target.dest) {
        Ok(()) => {}
        Err(error) => return Err(seed_failure(error)),
    }
    DestRoot::pin(&target.dest).map_err(dest_failure)
}

fn seed_failure(error: BoardSeedError) -> PmError {
    match error.refusal_lines() {
        Some(lines) => PmError::Reject(lines.join("\n")),
        None => PmError::Engine(error.into()),
    }
}

/// 차례 9 — board submodule(원격 실패면 `.git` 만 남은 대상을 지우라는 안내 한 줄, PM 판단 2).
/// 원격을 건드리는 단계(받기·push·submodule 더하기) 앞마다 깃발을 보고, 섰으면 임시 받기 자리를 지운 뒤 `None`(F-004).
fn board_submodule(base: &RunBase, target: &Target, root: &DestRoot, remote: &str, plan: &Plan) -> Result<Option<()>, PmError> {
    match setup_board_submodule(base.git, root, remote, &ticket_scaffold(&plan.files), &|| base.interrupted()) {
        Ok(kind) => {
            base.out.line(&setup_done_line(remote, kind));
            Ok(Some(()))
        }
        Err(BoardSeedError::Interrupted) => Ok(None),
        Err(error) => {
            let Some(lines) = error.refusal_lines() else { return Err(PmError::Engine(error.into())) };
            let mut text = lines;
            text.push("오류: board submodule 셋업 실패 — import 미완(board 미등록·부분 홈).".to_string());
            text.push(format!("  대상 폴더 {} 을 지우고 다시 실행하세요.", target.shown));
            Err(PmError::Reject(text.join("\n")))
        }
    }
}

/// 복사가 멈춘 까닭 — Ctrl+C 깃발, 또는 복사하지 못한 파일(그 파일부터 남은 수, 사유 줄은 이미 썼다).
pub(crate) enum CopyStop {
    Interrupted,
    Failed { remaining: usize },
}

/// 파일마다 R6-02 적용을 부르고 사이마다 깃발을 본다. 첫 실패에서 그 사유 줄(`오류:` 한 줄 또는 엔진 오류 줄)을 쓰고 멈춘다.
pub(crate) fn copy_each(out: &Out, root: &DestRoot, actions: &[CopyAction], interrupted: &dyn Fn() -> bool) -> Result<Vec<String>, CopyStop> {
    let mut copied = Vec::new();
    for (index, action) in actions.iter().enumerate() {
        if interrupted() {
            return Err(CopyStop::Interrupted);
        }
        if let Err(error) = apply_copy_plan(root, std::slice::from_ref(action)) {
            match step_error_text(&error) {
                Some(text) => out.err_line(&text),
                None => EngineError::from(error).lines().iter().for_each(|line| out.err_line(line)),
            }
            return Err(CopyStop::Failed { remaining: actions.len() - index });
        }
        copied.push(action.rel.clone());
    }
    Ok(copied)
}

/// 차례 10 — 복사. 실패면 N4(남은 파일 수) 뒤 1, 깃발이면 None.
fn copy_files(base: &RunBase, root: &DestRoot, plan: &Plan) -> Result<Option<Vec<String>>, PmError> {
    root.check_unchanged().map_err(dest_failure)?;
    match copy_each(base.out, root, &plan.actions, &|| base.interrupted()) {
        Ok(copied) => Ok(Some(copied)),
        Err(CopyStop::Interrupted) => Ok(None),
        Err(CopyStop::Failed { remaining }) => Err(PmError::Reject(format!(
            "오류: 복사하지 못한 파일이 {remaining}개 있어 설치를 멈췄습니다(board init·설치 기록 전). 위 제외 사유를 해소한 뒤 {} 다시 실행하세요.",
            base.rerun().command()
        ))),
    }
}

/// opencode 모델 해소 결과 줄.
pub(crate) fn model_line(model: &ModelResolution) -> Option<String> {
    let name = model.model.as_deref().unwrap_or_default();
    Some(match model.path {
        ModelPath::Inactive => return None,
        ModelPath::Flag => format!("✓ {OPENCODE_MODEL_TOKEN} 치환(--opencode-model '{name}', {} 파일)", model.changed),
        ModelPath::Interactive => format!("✓ {OPENCODE_MODEL_TOKEN} 치환(대화형 선택 '{name}', {} 파일)", model.changed),
        ModelPath::Conf => format!("✓ {OPENCODE_MODEL_TOKEN} 이 홈 local.conf 값 '{name}' 로 그림"),
        ModelPath::Todo => format!("  {OPENCODE_MODEL_TOKEN} TODO 표시 — {}", model.note),
    })
}

/// 차례 11 — 합친 manifest, 치환, opencode 모델, 기존 문서 백업, 그리기.
#[allow(clippy::too_many_arguments)]
fn substitute_and_render(
    base: &RunBase,
    args: &ImportArgs,
    target: &Target,
    root: &DestRoot,
    plan: &Plan,
    copied: &[String],
    existing: &Existing,
    project_name: &str,
    configured_model: &str,
    skills: &[String],
) -> Result<ModelResolution, PmError> {
    let out = base.out;
    let merged_entries = install_selected_manifest_union(root, plan.merged.as_ref())?;
    if merged_entries > 0 {
        out.line(&format!("✓ engine.manifest 선택 트리 합집합 설치 ({}개 하네스별 판 · {merged_entries}개 관리 경로)", plan.merged_trees));
    }
    let subs_owned = substitution_map(project_name, &plan.today);
    let subs: Vec<(&str, &str)> = subs_owned.iter().map(|(token, value)| (*token, value.as_str())).collect();
    let substituted = pm_infra::install_fill::substitute_placeholders(root, &subs, copied)?;
    out.line(&format!("✓ {} 파일 복사 · {substituted} 파일 placeholder 치환", copied.len()));
    let mut listings = ModelListings::new();
    let stdin = std::io::stdin();
    let tty = stdin.is_terminal();
    let mut input = stdin.lock();
    let child_env = child_env_of(base.env);
    let listing = listing_ctx(&target.dest, base.env, base.guard, &mut listings);
    let mut lister = || list_install_models(&target.dest, &child_env, &listing, out);
    let configured = (!configured_model.is_empty()).then_some(configured_model);
    let model =
        resolve_opencode_model(root, copied, args.opencode_model.as_deref(), configured, ModelPrompt { tty, input: &mut input }, &mut lister, out)?;
    if let Some(line) = model_line(&model) {
        out.line(&line);
    }
    let backed = backup_before_inplace_edit(root, &plan.existing_rerender, plan.backup_rel.as_deref(), &plan.git_safe).map_err(dest_failure)?;
    if !backed.is_empty() {
        let rels: Vec<&str> = backed.iter().map(|(rel, _)| rel.as_str()).collect();
        out.line(&format!("✓ 기존 문서 {}건 백업: {}", rels.len(), rels.join(", ")));
    }
    let scope: Vec<String> = copied.iter().chain(&plan.existing_rerender).cloned().collect::<BTreeSet<_>>().into_iter().collect();
    let render = RenderCtx { home_root: &target.dest, child_env: &child_env, listing: &listing, skill_names: skills };
    let run = RenderRun { ctx: &render, dest: root, subs: &subs, copied: &scope, notation: &plan.notation, fallback: &plan.notation_dirs, conf: &existing.conf };
    let rendered = render_managed_files(&run, out).map_err(|error| render_failure(error, "설치를 마치지 못했습니다", &base.rerun()))?;
    if rendered > 0 {
        out.line(&format!("✓ {rendered} 파일 render (operational 토큰 치환)"));
    }
    Ok(model)
}

/// 차례 12 — board init(같은 프로세스 `config init`, 인자 없음). 실패면 그 글 뒤 N5.
fn board_init(ctx: &Ctx) -> Result<(), PmError> {
    let args = InitArgs { prefix: None, user_ack: None, area: None, owner: None, user: None, repo: None, task: None };
    let failed = || PmError::Reject(format!("오류: pm board init 비0 종료({}) — import 미완(local.conf·pm_state 확인 필요).", Exit::Rejected.code()));
    match crate::config_init::config_init(ctx, &args, true) {
        Ok(Exit::Success) => Ok(()),
        Ok(_) => Err(failed()),
        Err(PmError::Reject(text)) => {
            ctx.out.err_line(&text);
            Err(failed())
        }
        Err(PmError::Engine(error)) => {
            error.lines().iter().for_each(|line| ctx.out.err_line(line));
            Err(failed())
        }
    }
}

/// 차례 8~18 — 쓰기.
#[allow(clippy::too_many_arguments)]
fn apply(
    base: &RunBase,
    args: &ImportArgs,
    target: &Target,
    pinned: Option<DestRoot>,
    selected: &[&'static str],
    plan: &Plan,
    engine: Option<EnginePlan>,
    existing: &Existing,
    project_name: &str,
    configured_model: &str,
    fill_harness: &'static str,
    live: bool,
    skills: &[String],
    ctx_plan: &HarnessCtxPlan,
) -> Result<Exit, PmError> {
    let out = base.out;
    let root = match pinned {
        Some(root) => root,
        None => create_target(base, target)?,
    };
    if let Some(stopped) = base.finish_stage(STAGE_TARGET) {
        return Ok(stopped);
    }
    if let (true, Some(remote)) = (args.board_submodule, args.board_remote.as_deref()) {
        if board_submodule(base, target, &root, remote, plan)?.is_none() {
            return Ok(stop(base));
        }
        if let Some(stopped) = base.finish_stage(STAGE_BOARD) {
            return Ok(stopped);
        }
    }
    let Some(copied) = copy_files(base, &root, plan)? else { return Ok(stop(base)) };
    if let Some(stopped) = base.finish_stage(STAGE_COPY) {
        return Ok(stopped);
    }
    let copied_actions: Vec<CopyAction> = plan.actions.clone();
    let model = substitute_and_render(base, args, target, &root, plan, &copied, existing, project_name, configured_model, skills)?;
    if let Some(stopped) = base.finish_stage(STAGE_RENDER) {
        return Ok(stopped);
    }
    root.check_unchanged().map_err(dest_failure)?;
    let ctx = Ctx { home: home_at(&target.dest, None, None)?, cwd: &target.dest, env: base.env, git: base.git, out, clock: base.clock };
    board_init(&ctx)?;
    if let Some(stopped) = base.finish_stage(STAGE_INIT) {
        return Ok(stopped);
    }
    if sync_local_conf(&ctx.home, project_name)? {
        out.line("✓ local.conf operational 값 동기화 (project.name)");
    }
    if let (ModelPath::Flag | ModelPath::Interactive, Some(name)) = (model.path, model.model.as_deref()) {
        if record_opencode_model(&ctx.home, name)? {
            out.line(&format!("✓ local.conf {OPENCODE_MODEL_KEY} 기록 ({name})"));
        }
    }
    if let Some(stopped) = base.finish_stage(STAGE_CONF) {
        return Ok(stopped);
    }
    if record_install(&ctx.home, &root, existing.receipt.as_ref(), &plan.notation_harnesses, &copied_actions)? {
        out.line(&format!("✓ 설치 기록 갱신 ({INSTALL_RECEIPT_RELPATH}): {}", plan.notation_harnesses.join(", ")));
    }
    if let Some(stopped) = base.finish_stage(STAGE_RECEIPT) {
        return Ok(stopped);
    }
    root.check_unchanged().map_err(dest_failure)?;
    let drawn = draw_cards(&ctx, &root)?;
    if let Some(stopped) = base.finish_stage(STAGE_CARDS) {
        return Ok(stopped);
    }
    // 하네스 설정 반영 — 설치 기록을 적은 뒤라 방금 내려놓은 설정 파일을 기록이 증언하고, 반영 뒤에도 무편집 판정이 유지된다.
    if let Err(failure) = write_and_print(&ctx.home, &root, out, ctx_plan, base.clock) {
        return ctx_stop(base, failure);
    }
    if let Some(stopped) = base.finish_stage(STAGE_HARNESS_CTX) {
        return Ok(stopped);
    }
    let auto_failure = fill(base, args, &root, &copied, fill_harness, live)?;
    base.stage.set(STAGE_FILL);
    match ensure_playbook_local_stub(&root)? {
        // 경로는 이 OS 의 구분자로 찍는다(Python 판의 `str(Path)`: Windows 에서 `\\`, VM 실측).
        StubStatus::Created => out.line(&format!(
            "✓ pm_playbook.local.md 스텁 생성 ({})",
            pm_infra::paths::display(&PLAYBOOK_LOCAL_RELPATH.split('/').collect::<std::path::PathBuf>())
        )),
        StubStatus::Preserved => out.line("  pm_playbook.local.md 기존 파일 비파괴 보존 (인스턴스 소유 — 덮지 않음)."),
    }
    if base.interrupted() {
        return Ok(stop(base));
    }
    install_engine(&root, engine)?;
    if let Some(stopped) = base.finish_stage(STAGE_ENGINE) {
        return Ok(stopped);
    }
    if target.is_new {
        first_commit(&ctx)?;
        if let Some(stopped) = base.finish_stage(STAGE_COMMIT) {
            return Ok(stopped);
        }
    }
    out.line(&format!("✓ import 완료: {}", target.shown));
    let commit_step = if target.is_new { "" } else { "기준 커밋 → " };
    out.line(&format!(
        "  다음: (--fill auto 했으면) 자유서술 placeholder 제안 검토·반영 → {commit_step}`pm config worktree add <repo> --user-ack <repo>` → `{} --task <task>`.",
        runtime_skill_entry(base.env, "pm-bootstrap")
    ));
    selected.iter().flat_map(|harness| first_use_lines(harness)).for_each(|line| out.line(line));
    let written: Vec<&String> = copied.iter().chain(&drawn).collect();
    if let Some(notice) = session_reopen_notice(&written) {
        out.line(notice);
    }
    if let Some(line) = kept_notice_line(&plan.lacking) {
        out.line(&line);
    }
    match auto_failure {
        Some(reason) => Err(PmError::Reject(format!("오류: --fill auto 제안을 얻지 못했습니다({reason}). 자유서술 자리는 TODO 로 표시했습니다."))),
        None => Ok(Exit::Success),
    }
}

/// 새 홈의 첫 커밋. git 이 무시하는 PC 별 파일은 들지 않는다.
fn first_commit(ctx: &Ctx) -> Result<(), PmError> {
    let changed = changed_paths(ctx, Place::Home, None)?;
    record(ctx, Place::Home, &mut |_, edits| {
        changed.iter().try_for_each(|path| edits.include(path))?;
        Ok(Planned::Go { message: FIRST_COMMIT.to_string(), done: format!("✓ 첫 커밋: {FIRST_COMMIT}") })
    })
    .map(|_| ())
}

/// 차례 17 — 맞춘 판 기록을 쓴다(이 pm 의 판·커밋, 받는 곳은 있던 값 또는 기본). `--new` 대상은 여기서 자리를 본다(빈 폴더에 만든 홈이라
/// 막을 자리가 없다).
fn install_engine(root: &DestRoot, engine: Option<EnginePlan>) -> Result<(), PmError> {
    let plan = match engine {
        Some(plan) => plan,
        None => plan_engine(root).map_err(dest_failure)?,
    };
    apply_engine(root, &plan, &crate::engine_identity())
}

/// 차례 15 — 설치 기록의 하네스 카드를 이 홈 local.conf 로 그린다. 그리기 오류는 `[중단]` 한 줄.
fn draw_cards(ctx: &Ctx, root: &DestRoot) -> Result<Vec<String>, PmError> {
    let targets = card_targets(root, ctx.out).map_err(EngineError::from)?;
    match draw_agent_cards(ctx, root, &targets) {
        Ok(drawn) => Ok(drawn),
        Err(CardError::Render(error)) => Err(PmError::Reject(format!("[중단] 에이전트 카드를 그리지 못했습니다: {error} 다시 그리는 명령: {FACADE_PROG} init"))),
        Err(error) => Err(EngineError::from(error).into()),
    }
}

/// 차례 16 — 자유서술 채우기. 자동 채우기가 제안을 얻지 못하면 TODO 표시를 마친 뒤 그 사유를 돌려준다(PM 판단 1, 종료 코드 1).
fn fill(base: &RunBase, args: &ImportArgs, root: &DestRoot, copied: &[String], harness: &'static str, live: bool) -> Result<Option<String>, PmError> {
    let out = base.out;
    if args.fill == FillMode::Auto && live {
        root.check_unchanged().map_err(dest_failure)?;
        let auto = AutoFill {
            dest: root,
            harness,
            copied,
            env: base.env,
            base: base.cwd,
            clock: Arc::new(SystemClock),
            wall: base.clock,
            interrupt: Some(base.guard),
        };
        let report = run_auto_fill(&auto, out)?;
        fill_report_lines(&report).iter().for_each(|line| out.line(line));
        if let FillReport::Failed { .. } = &report {
            let marked = run_manual_fill(root, copied)?;
            fill_report_lines(&marked).iter().for_each(|line| out.line(line));
            return Ok(Some(report.note()));
        }
        return Ok(None);
    }
    let report = run_manual_fill(root, copied)?;
    fill_report_lines(&report).iter().for_each(|line| out.line(line));
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_infra::fs::FsError;
    use pm_infra::install_files::PlanRefusal;
    use pm_infra::out::{Encoding, Sink};
    use std::rc::Rc;

    /// 시험용 출력 버퍼.
    #[derive(Clone, Default)]
    struct Captured(Rc<RefCell<Vec<u8>>>);

    impl std::io::Write for Captured {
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

    /// AT-007: 뿌리 교체·안전하지 않은 경로·계획 거절·계획 뒤 바뀜은 `오류:` 한 줄과 종료 코드 1 이고, OS 오류는 엔진 오류 줄(종료
    /// 코드 1)이다. traceback 꼴이 없다(Python `test_main_translates_dest_safety_errors_to_rc1`,
    /// `test_add_harness_cli_translates_contract_exc_to_rc1`).
    #[test]
    fn dest_errors_become_one_line_and_exit_one() {
        let cases = [
            (DestError::RootSwapped("dest 루트가 바뀜".into()), "오류: dest 루트가 바뀜"),
            (DestError::Unsafe("dst 조상 symlink".into()), "오류: dst 조상 symlink"),
            (DestError::PlanStateChanged("계획 뒤 사라짐".into()), "오류: 계획 뒤 사라짐"),
            (DestError::Refused(PlanRefusal::FileVsDir("dst 위치에 폴더".into())), "오류: dst 위치에 폴더"),
            (DestError::Refused(PlanRefusal::Ancestor("dst 조상 파일".into())), "오류: dst 조상 파일"),
        ];
        for (error, text) in cases {
            assert_eq!(step_error_text(&error).as_deref(), Some(text));
            match dest_failure(error) {
                PmError::Reject(line) => {
                    assert_eq!(line, text);
                    assert!(!line.contains("Traceback") && line.lines().count() == 1);
                }
                PmError::Engine(error) => panic!("거절이어야 한다: {error:?}"),
            }
        }
        let os = DestError::Fs(FsError::io(std::io::Error::from(std::io::ErrorKind::PermissionDenied), Path::new("x")));
        assert_eq!(step_error_text(&os), None);
        let PmError::Engine(engine) = dest_failure(os) else { panic!("엔진 오류여야 한다") };
        assert_eq!(engine.kind, "OS 오류");
        assert_eq!(pm_core::exit::exit_code(&Err(PmError::Engine(engine))), 1);
        let PmError::Reject(text) = plan_failure(EngineError::new("UnsafeDestPathError", "add-harness 거부: 공유 문서")) else { panic!() };
        assert_eq!(text, "오류: add-harness 거부: 공유 문서");
        assert!(matches!(plan_failure(EngineError::new("OS 오류", "x")), PmError::Engine(_)));
        let leak = |rerun: &Rerun| match render_failure(EngineError::new("RenderLeakError", "토큰 누출."), "설치를 마치지 못했습니다", rerun) {
            PmError::Reject(text) => text,
            other => panic!("{other:?}"),
        };
        assert_eq!(leak(&Rerun::Same), "[중단] 설치를 마치지 못했습니다: 토큰 누출. 고친 뒤 같은 명령을 다시 실행하십시오.");
        assert_eq!(
            leak(&Rerun::Into("/t/h".into())),
            "[중단] 설치를 마치지 못했습니다: 토큰 누출. 고친 뒤 `pm import --into /t/h` 명령으로(나머지 인자는 그대로 두고 --board-submodule·--board-remote 는 빼고) 다시 실행하십시오."
        );
    }

    /// 깃발이 서면 어느 갈래(성공, 거절, 엔진 오류)로 끝나든 130 이고, 끝난 차례 이름을 담은 N8 한 줄을 쓴다.
    #[test]
    fn interrupt_wins_and_names_the_stage() {
        let err = Captured::default();
        let out = Out::new(Captured::default().sink(), err.sink());
        let into = Rerun::Into("/t/h".into());
        assert_eq!(finish(&out, Ok(Exit::Success), true, STAGE_COPY, &Rerun::Same).unwrap(), Exit::Interrupted);
        assert_eq!(finish(&out, Err(PmError::Reject("오류: x".into())), true, STAGE_INIT, &into).unwrap(), Exit::Interrupted);
        assert_eq!(finish(&out, Ok(Exit::Interrupted), true, STAGE_INIT, &into).unwrap(), Exit::Interrupted);
        assert_eq!(finish(&out, Ok(Exit::Success), false, STAGE_INIT, &into).unwrap(), Exit::Success);
        out.flush();
        assert_eq!(
            err.text(),
            format!("{}\n오류: x\n{}\n", interrupted_line(STAGE_COPY, &Rerun::Same), interrupted_line(STAGE_INIT, &into))
        );
        assert_eq!(interrupted_line("파일 복사", &Rerun::Same), "오류: 설치 중단(Ctrl+C). 파일 복사 뒤에 멈췄습니다. 같은 명령을 다시 실행하면 이어서 맞춰집니다.");
        assert_eq!(
            interrupted_line("파일 복사", &into),
            "오류: 설치 중단(Ctrl+C). 파일 복사 뒤에 멈췄습니다. `pm import --into /t/h` 명령으로(나머지 인자는 그대로 두고 --board-submodule·--board-remote 는 빼고) 다시 실행하면 이어서 맞춰집니다."
        );
    }

    /// 다시 실행 안내: `--into`(대상 없음)·아직 없는 `--new` 대상·빈 `--new` 대상은 같은 명령, 무엇이든 든 `--new` 대상은 `--into`(F-002).
    #[test]
    fn rerun_names_into_only_for_a_populated_new_target() {
        struct Dir(PathBuf);
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = Dir(std::env::temp_dir().join(format!("pm-cli-rerun-{}", std::process::id())));
        let dest = dir.0.join("home");
        assert_eq!(rerun_for(None), Rerun::Same);
        assert_eq!(rerun_for(Some((&dest, "H"))), Rerun::Same);
        std::fs::create_dir_all(&dest).unwrap();
        assert_eq!(rerun_for(Some((&dest, "H"))), Rerun::Same);
        std::fs::create_dir_all(dest.join(".git")).unwrap();
        assert_eq!(rerun_for(Some((&dest, "H"))), Rerun::Into("H".into()));
    }

    /// 출하 스킬 이름표는 판의 `.claude/skills`·`.agents/skills` 아래 SKILL.md 가 있는 폴더 이름이고, 공유 `AGENTS.md` 독자는 AGENTS 를
    /// 읽는 하네스의 첫 판이다.
    #[test]
    fn shipped_skill_names_and_agents_readers() {
        let names = shipped_skill_names();
        assert!(names.contains(&"pm-bootstrap".to_string()) && names.contains(&"spike-new".to_string()), "{names:?}");
        assert!(names.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(shared_agents_readers(&REGISTERED_HARNESSES), ["opencode", "codex", "agy"]);
        assert_eq!(shared_agents_readers(&["claude"]), Vec::<String>::new());
    }
}
