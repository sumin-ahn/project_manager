//! `pm config add-harness HARNESS [--dry-run]` (Python `app/add_harness.add_harness`·`add_harness_cli`, R6-05 설계 4.2절).
//!
//! 차례: 1 이름(등록 하네스 하나, `all`·모르는 이름은 Python 글과 1) → 2 홈(자기 git 저장소 최상위, 설치 기록 읽기(없거나 등록되지 않은 이름이 있으면 거절), `engine.manifest`
//! 자리) → 3 계획(그 하네스 출하 판의 복사 계획을 어댑터 범위로 좁힘, manifest 추가 하네스 구획, 공유 문서 다시 그리기) → 4 적용(복사,
//! 구획 쓰기, 공유 문서 백업 뒤 그리기, 치환·opencode 모델·그리기·TODO 표시, 설치 기록, 카드, 하네스 설정 반영, 안내, 올리기). 1~3 은 홈에 아무것도
//! 쓰지 않는다. 출하 판은 이 실행 파일 안의 것이다(U1-A, Python 은 local.conf upstream 이나 홈 checkout 에서 찾았다). 하네스 설정 반영(R7-05)의
//! 계획(값 검사·조회)은 계획 출력 앞(dry-run 은 하지 않는다, 거부는 `오류:` 와 1), 쓰기는 설치 기록·카드 뒤 `✓ add-harness 완료` 앞이다.

use crate::import_cmd::{
    copy_each, dest_failure, finish, first_template_dir, interrupted_line, listing_ctx, plan_failure, record_install, refuse_kept_non_files,
    render_failure, shared_agents_readers, shipped_error, shipped_skill_names, conf_value, CopyStop, Rerun,
};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::fill_rules::{first_use_lines, substitution_map};
use pm_core::import_rules::{add_harness_refusal, variant_render_relpaths};
use pm_core::install_rules::{
    in_adapter_namespace, session_reopen_notice, shared_path_source, Weight, ADD_HARNESS_ADAPTER, BACKUP_DIR_NAME, REGISTERED_HARNESSES,
};
use pm_core::manifest_rules::added_harness_manifest_lines;
use pm_core::update_rules::receipt_missing_line;
use pm_core::ENGINE_REV;
use pm_infra::added_harness_manifest::{added_harness_sync_plan, dest_manifest_core_paths, manifest_place_refusal, write_added_harness_block};
use pm_infra::agent_cards::{card_targets, draw_agent_cards, CardError};
use pm_infra::areas_store::require_home_git_top;
use pm_infra::clock::today_local;
use pm_core::harness_ctx_rules::HARNESS_CTX_FILES;
use pm_infra::ctx::Ctx;
use crate::record::push_files;
use pm_infra::harness_ctx::{failure_text, plan_in_process, write_and_print, CtxFailure};
use pm_infra::stores::local_config_file;
use pm_infra::harness::contract::ModelListings;
use pm_infra::install_files::{backup_before_inplace_edit, byte_identical_skipped, CopyAction, DestRoot};
use pm_infra::install_fill::{list_install_models, resolve_opencode_model, run_manual_fill, substitute_placeholders, ModelPrompt};
use pm_infra::install_git::git_safe_relpaths;
use pm_infra::install_plan::{describe_kept, instance_owned_existing, owned_manifest_paths, plan_copy, tree_files, PlanOptions};
use pm_infra::install_receipt::{earlier_install_relpaths, installed_harnesses, load_install_receipt_to_rewrite, INSTALL_RECEIPT_RELPATH};
use pm_infra::install_render::{kept_notice_line, notation_rerender_contexts, render_managed_files, shared_notation_rerender_plan, unowned_shipped_wiki_relpaths, RenderRun};
use pm_infra::process::{child_env_of, InterruptGuard};
use pm_infra::render::RenderCtx;
use pm_infra::shipped::{template_dirs, template_manifest};
use std::cell::Cell;
use std::collections::BTreeSet;
use std::io::IsTerminal;

const STAGE_PLAN: &str = "계획";
const STAGE_COPY: &str = "파일 복사";
const STAGE_MANIFEST: &str = "engine.manifest 등재";
const STAGE_RENDER: &str = "치환·그리기";
const STAGE_RECEIPT: &str = "설치 기록";

/// 명령 진입 — Ctrl+C 처리기를 걸고 차례를 돈다. 종료 코드는 `finish` 한 곳에서 정한다.
pub(crate) fn run(ctx: &Ctx, harness: &str, dry_run: bool) -> Result<Exit, PmError> {
    let guard = InterruptGuard::install().map_err(|error| EngineError::new("OS 오류", error.to_string()))?;
    let stage = Cell::new(STAGE_PLAN);
    let result = add_harness(ctx, harness, dry_run, &guard, &stage);
    finish(ctx.out, result, guard.interrupted(), stage.get(), &Rerun::Same)
}

/// 그리기 누출·안전하지 않은 경로 거절의 글 꼴(Python `add_harness_cli`).
fn render_stop(error: EngineError) -> PmError {
    render_failure(error, "하네스 추가를 마치지 못했습니다", &Rerun::Same)
}

/// 반영 실패 → `오류: {글}`(거절 1), Ctrl+C 는 N8 과 130, 엔진 오류.
fn ctx_stop(ctx: &Ctx, stage: &Cell<&'static str>, failure: CtxFailure) -> Result<Exit, PmError> {
    match failure {
        CtxFailure::Refused(error) | CtxFailure::WriteStage(error) => Err(PmError::Reject(format!("오류: {}", failure_text(&error)))),
        CtxFailure::Interrupted => {
            ctx.out.err_line(&interrupted_line(stage.get(), &Rerun::Same));
            Ok(Exit::Interrupted)
        }
        CtxFailure::Engine(error) => Err(PmError::Engine(error)),
    }
}

fn add_harness(ctx: &Ctx, harness: &str, dry_run: bool, guard: &InterruptGuard, stage: &Cell<&'static str>) -> Result<Exit, PmError> {
    let out = ctx.out;
    // 1 — 이름.
    if let Some(refusal) = add_harness_refusal(harness) {
        return Err(PmError::Reject(refusal));
    }
    let harness: &'static str = REGISTERED_HARNESSES.into_iter().find(|name| *name == harness).expect("등록 하네스");
    let (_, adapter_dirs, root_doc) = *ADD_HARNESS_ADAPTER.iter().find(|(name, _, _)| *name == harness).expect("등록 하네스");
    // 2 — 홈.
    require_home_git_top(ctx.git, &ctx.home)?;
    let home_root = ctx.home.root.clone();
    let root = DestRoot::pin(&home_root).map_err(dest_failure)?;
    if let Some(refusal) = manifest_place_refusal(&root)? {
        return Err(PmError::Reject(format!("오류: {refusal}")));
    }
    let Some(receipt) = load_install_receipt_to_rewrite(&home_root, out)? else {
        return Err(PmError::Reject(receipt_missing_line(&pm_infra::paths::display(&home_root))));
    };
    let preexisting = installed_harnesses(&home_root, &receipt, out).map_err(EngineError::from)?;
    let selected: Vec<&'static str> = REGISTERED_HARNESSES.into_iter().filter(|name| preexisting.contains(name) || *name == harness).collect();
    // local.conf 는 첫 쓰기 전에 읽는다 — 읽지 못하면(UTF-8 아님·폴더·권한) 홈을 바꾸기 전에 엔진 오류 1(R6-05 F-003). 막는 옛 키도 여기서
    // 엔진 오류다(하네스 설정 반영이 이 값을 쓴다, R7-05 D1).
    let conf = local_config_file(&ctx.home.local_conf).map_err(EngineError::from)?;
    // 3 — 계획.
    let notation_trees = template_dirs(&selected).map_err(shipped_error)?;
    let mut notation = pm_infra::shipped::notation_templates(&notation_trees).map_err(shipped_error)?;
    let readers = shared_agents_readers(&selected);
    if !readers.is_empty() {
        notation.insert("AGENTS.md".to_string(), readers);
    }
    let notation_dirs: Vec<String> = notation_trees.iter().map(|dir| dir.to_string()).collect();
    // 함께 읽는 자리는 이미 깔린 독자가 있어도 다시 깐다 — 원본 하네스의 판을 모든 독자의 표기로 그린다.
    let mut dest_owned = dest_manifest_core_paths(&root)?;
    dest_owned.retain(|path| shared_path_source(path, &selected).is_none());
    let tree = first_template_dir(harness);
    let manifest = template_manifest(tree).map_err(shipped_error)?;
    let render_paths = variant_render_relpaths(&manifest);
    let today = today_local(ctx.clock)?;
    let backup_rel = format!("{BACKUP_DIR_NAME}/{today}");
    let git_safe = git_safe_relpaths(ctx.git, &home_root)?;
    let skills = shipped_skill_names();
    let unowned = unowned_shipped_wiki_relpaths(&selected, &notation).map_err(plan_failure)?;
    let contexts = notation_rerender_contexts(&notation, &unowned, &notation_dirs);
    let mut rerender = shared_notation_rerender_plan(&root, &contexts, &skills, Some(&backup_rel), Some(&git_safe)).map_err(plan_failure)?;
    let in_scope = |rel: &str| in_adapter_namespace(rel, adapter_dirs, root_doc, &dest_owned, &render_paths);
    let files = tree_files(&[tree], &selected, Weight::Full).map_err(shipped_error)?;
    // 어댑터 자리는 폴더이거나 파일 하나다.
    let is_shipped_file = |place: &str| files.iter().any(|(_, files)| files.iter().any(|(rel, _)| rel == place));
    let shown = |place: &&str| if is_shipped_file(place) { place.to_string() } else { format!("{place}/**") };
    let adapter_scope = adapter_dirs.iter().map(shown).collect::<Vec<_>>().join(" + ");
    let owned = owned_manifest_paths(&[tree]).map_err(shipped_error)?;
    let laid = earlier_install_relpaths(&preexisting).map_err(shipped_error)?;
    let (kept, lacking) = instance_owned_existing(&root, &files, &owned, Some(&in_scope), &laid).map_err(dest_failure)?;
    refuse_kept_non_files(&root, &kept)?;
    let options =
        PlanOptions { backup_root_rel: Some(&backup_rel), git_safe: &git_safe, skip_existing: &kept, include: Some(&in_scope) };
    let actions = plan_copy(&root, &files, &options, out).map_err(dest_failure)?;
    let planned: BTreeSet<&str> = actions.iter().map(|action| action.rel.as_str()).collect();
    rerender.retain(|rel| !planned.contains(rel.as_str()));
    let wanted = added_harness_manifest_lines(&manifest, adapter_dirs, root_doc, &dest_owned);
    let sync = added_harness_sync_plan(&root, &wanted, adapter_dirs)?;
    let new_files = actions.iter().filter(|action| action.backup_rel.is_none() && !action.git_safe_skip).count();
    // 하네스 설정 반영의 검사·조회 — 계획 출력과 첫 쓰기(복사) 앞이다(멈추면 계획을 내지 않는다). 복사할 추적 설정 파일은 출하본 바이트로 본다.
    let ctx_plan = if dry_run {
        None
    } else {
        let laid_down: Vec<(String, Vec<u8>)> = actions
            .iter()
            .filter(|action| HARNESS_CTX_FILES.iter().any(|(_, tracked)| *tracked == action.rel))
            .map(|action| (action.rel.clone(), action.source.bytes.to_vec()))
            .collect();
        match plan_in_process(&home_root, &conf, &laid_down, ctx.env, ctx.cwd, Some(guard)) {
            Ok(planned) => Some(planned),
            Err(failure) => return ctx_stop(ctx, stage, failure),
        }
    };
    out.line(&format!("[pm import add-harness] {harness} → {}", pm_infra::paths::display(&home_root)));
    out.line(&format!("  소스: pm {ENGINE_REV} 에 든 출하 파일 (templates/{tree})"));
    out.line(&format!("  스코프: 어댑터 네임스페이스 + 하네스별 판 @render ({adapter_scope} + {root_doc} · host 실소유 경로 제외)"));
    for action in &actions {
        out.line(&action.describe(&home_root).map_err(EngineError::from)?);
    }
    for rel in &kept {
        out.line(&describe_kept(rel));
    }
    out.line(&format!("  → {} 파일 ({new_files} 신규 · {} refresh) · {} 파일 그대로", actions.len(), actions.len() - new_files, kept.len()));
    if !rerender.is_empty() {
        out.line(&format!("  공유 문서 재렌더 ({}건 · 병기 표기 · 백업 후 변경):", rerender.len()));
        for rel in &rerender {
            out.line(&format!("  [rerender] {rel}"));
        }
    }
    if dry_run {
        if !sync.added.is_empty() {
            out.line(&format!("  engine.manifest 추가 하네스 절 등재 예정 ({}건):", sync.added.len()));
            sync.added.iter().for_each(|line| out.line(&format!("    + {line}")));
        }
        if !sync.removed.is_empty() {
            out.line(&format!("  engine.manifest 추가 하네스 절 제거 예정 ({}건·폐기):", sync.removed.len()));
            sync.removed.iter().for_each(|path| out.line(&format!("    - {path}")));
        }
        out.line("[dry-run] 적용 안 함 (파일시스템 미변경).");
        if let Some(line) = kept_notice_line(&lacking) {
            out.line(&line);
        }
        return Ok(Exit::Success);
    }
    // 4 — 적용.
    let stop = |stage: &Cell<&'static str>| {
        out.err_line(&interrupted_line(stage.get(), &Rerun::Same));
        Ok(Exit::Interrupted)
    };
    if guard.interrupted() {
        return stop(stage);
    }
    root.check_unchanged().map_err(dest_failure)?;
    let copied = match copy_each(out, &root, &actions, &|| guard.interrupted()) {
        Ok(copied) => copied,
        Err(CopyStop::Interrupted) => return stop(stage),
        Err(CopyStop::Failed { remaining }) => {
            return Err(PmError::Reject(format!(
                "오류: 복사하지 못한 파일이 {remaining}개 있어 하네스 추가를 멈췄습니다(engine.manifest 등재·설치 기록 전). 위 제외 사유를 해소한 뒤 같은 명령을 다시 실행하세요."
            )))
        }
    };
    stage.set(STAGE_COPY);
    write_added_harness_block(&root, &sync)?;
    if !sync.added.is_empty() {
        let paths: Vec<&str> = sync.added.iter().map(|line| line.split_whitespace().next().unwrap_or_default()).collect();
        out.line(&format!("  ✓ engine.manifest 추가 하네스 절 {}건 등재: {}", sync.added.len(), paths.join(", ")));
    }
    if !sync.removed.is_empty() {
        out.line(&format!("  ✓ engine.manifest 추가 하네스 절 {}건 제거(폐기 동기): {}", sync.removed.len(), sync.removed.join(", ")));
    }
    stage.set(STAGE_MANIFEST);
    if guard.interrupted() {
        return stop(stage);
    }
    let copied_set: BTreeSet<String> = copied.iter().cloned().collect();
    let mut processed = copied_set.clone();
    processed.extend(byte_identical_skipped(&root, &files[0].1, &copied_set, adapter_dirs).map_err(dest_failure)?);
    let processed: Vec<String> = processed.into_iter().collect();
    let backed = backup_before_inplace_edit(&root, &rerender, Some(&backup_rel), &git_safe).map_err(dest_failure)?;
    if !backed.is_empty() {
        let rels: Vec<&str> = backed.iter().map(|(rel, _)| rel.as_str()).collect();
        out.line(&format!("  ✓ 공유 문서 {}건 백업: {}", rels.len(), rels.join(", ")));
    }
    let configured_name = conf_value(&conf, "project.name");
    let project_name = if configured_name.is_empty() {
        home_root.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
    } else {
        configured_name.to_string()
    };
    let subs_owned = substitution_map(&project_name, &today);
    let subs: Vec<(&str, &str)> = subs_owned.iter().map(|(token, value)| (*token, value.as_str())).collect();
    let substituted = substitute_placeholders(&root, &subs, &processed)?;
    let configured_model = conf_value(&conf, "harness.opencode.pro_model");
    let mut listings = ModelListings::new();
    let child_env = child_env_of(ctx.env);
    let listing = listing_ctx(&home_root, ctx.env, guard, &mut listings);
    let stdin = std::io::stdin();
    let tty = stdin.is_terminal();
    let mut input = stdin.lock();
    let mut lister = || list_install_models(&home_root, &child_env, &listing, out);
    let configured = (!configured_model.is_empty()).then_some(configured_model);
    resolve_opencode_model(&root, &processed, None, configured, ModelPrompt { tty, input: &mut input }, &mut lister, out)?;
    let scope: Vec<String> = processed.iter().chain(&rerender).cloned().collect::<BTreeSet<_>>().into_iter().collect();
    let render = RenderCtx { home_root: &home_root, child_env: &child_env, listing: &listing, skill_names: &skills };
    let run = RenderRun { ctx: &render, dest: &root, subs: &subs, copied: &scope, notation: &notation, fallback: &notation_dirs, conf: &conf };
    render_managed_files(&run, out).map_err(render_stop)?;
    root.check_unchanged().map_err(dest_failure)?;
    // TODO 표시만 하고 결과 줄은 쓰지 않는다(Python 과 같다).
    run_manual_fill(&root, &processed)?;
    stage.set(STAGE_RENDER);
    if guard.interrupted() {
        return stop(stage);
    }
    let copied_actions: Vec<CopyAction> = actions.clone();
    if record_install(&ctx.home, &root, Some(&receipt), &selected, &copied_actions)? {
        out.line(&format!("  ✓ 설치 기록 갱신 ({INSTALL_RECEIPT_RELPATH}): {}", selected.join(", ")));
    }
    stage.set(STAGE_RECEIPT);
    root.check_unchanged().map_err(dest_failure)?;
    let targets = card_targets(&root, out).map_err(EngineError::from)?;
    let drawn = match draw_agent_cards(ctx, &root, &targets) {
        Ok(drawn) => drawn,
        Err(CardError::Render(error)) => return Err(PmError::Reject(format!("[중단] 하네스 추가를 마치지 못했습니다: {error} 고친 뒤 같은 명령을 다시 실행하십시오."))),
        Err(error) => return Err(EngineError::from(error).into()),
    };
    let ctx_plan = ctx_plan.expect("dry-run 이 아니면 계획이 있다");
    let applied = match write_and_print(&ctx.home, &root, out, &ctx_plan, ctx.clock) {
        Ok(applied) => applied,
        Err(failure) => return ctx_stop(ctx, stage, failure),
    };
    out.line(&format!(
        "✓ add-harness 완료: {harness} 어댑터 {} 파일 복사 · {substituted} 파일 토큰 치환 (스코프: {adapter_scope} + {root_doc})",
        copied.len()
    ));
    first_use_lines(harness).iter().for_each(|line| out.line(line));
    let written: Vec<&String> = copied.iter().chain(&drawn).collect();
    if let Some(notice) = session_reopen_notice(&written) {
        out.line(notice);
    }
    if let Some(line) = kept_notice_line(&lacking) {
        out.line(&line);
    }
    let changed: Vec<String> = copied.iter().chain(&rerender).chain(&applied).map(|rel| rel.to_string()).collect();
    let note = push_files(ctx, &changed, &format!("add-harness {harness}"))?;
    out.line(&format!("✓ 바뀐 파일을 기록했다{note}"));
    Ok(Exit::Success)
}
