//! `pm config apply [--set 키=값]... [--json]` (Python `cli/config_install.cmd_apply`, `app/conf_apply.apply_conf`, R6-05 설계 4.3절).
//!
//! 차례: `--set` 해석(clap, 꼴·줄 나눔·제어 문자는 2) → local.conf 가 없는데 `--set` 이 있으면 1 → `upstream.*` 키 거절(3, BE-2 가
//! 넘김) → local.conf 쓰기 잠금 → 제안 값 → 고른 단계의 계획(추론 값 확인, 카드 그리기. 하나라도 걸리면 3) → local.conf
//! 기록 → 단계 차례로 파생 파일 쓰기(실패는 1) → 출력(`--json` 이면 한 줄). 단계 표 맨 앞은 사용 한도 단계다(R7-05: 하네스 설정 파일과
//! 압축 한도 기록. 계획 알림은 계획 직후 표준 오류, 계획 거부는 3, 쓰기 단계 실패는 1, 조회 중 Ctrl+C 는 130).

use crate::import_cmd::{dest_failure, listing_ctx, refuse_linked_temp_places};
use crate::record::push_files;
use pm_core::conf_reasoning::{is_reasoning_profile_key, reasoning_values, PER_MODEL_REASONING_HARNESSES};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::harness_ctx_rules::is_input_key;
use pm_core::install_rules::session_reopen_notice;
use pm_core::render_rules::{delegate_harness_conf_keys, local_conf_operational_map};
use pm_infra::agent_cards::{card_targets, plan_agent_cards, CardError};
use pm_infra::ctx::Ctx;
use pm_infra::fs::local_conf_write_lock;
use pm_infra::harness_ctx::{plan_in_process, printable_violations, CtxFailure};
use pm_infra::harness::contract::{normalize_reasoning, reasoning_allowed, ListingError, ModelListings};
use pm_infra::install_conf::{proposed_conf_values, write_conf_keys_locked};
use pm_infra::install_files::{write_render_outputs, DestRoot, RenderOutput};
use pm_infra::process::{child_env_of, InterruptGuard};
use pm_infra::render::RenderCtx;
use pm_infra::skill_inventory::installed_skill_entry_names;
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use std::collections::BTreeSet;

const LOCAL_CONF_REL: &str = ".project_manager/local.conf";
/// 이 명령으로 바꾸지 않는 키 묶음(upstream 은 `pm config upstream` 이 정한다, BE-2 설계 P-2).
const UPSTREAM_KEY_PREFIX: &str = "upstream.";
const INTERRUPTED_LINE: &str = "오류: 설정 반영 중단(Ctrl+C). 같은 명령을 다시 실행하면 이어서 맞춰집니다.";
const REFUSED_LEAD: &str = "설정을 반영하지 않았습니다 (local.conf·파생 파일 그대로)";

/// 반영 실패 — 쓰기 전 거절(3)과 쓰기 단계 실패(1, 그때까지 바꾼 파일).
struct ApplyError {
    violations: Vec<String>,
    written: Vec<String>,
    write_stage: bool,
}

impl ApplyError {
    fn refused(violations: Vec<String>) -> Self {
        ApplyError { violations, written: Vec::new(), write_stage: false }
    }

    /// `[중단] {머리} — 아래를 고친 뒤 다시 실행하십시오.` 와 사유 줄.
    fn text(&self) -> String {
        let lead = if !self.written.is_empty() {
            format!("{} 를 바꾼 뒤 멈췄습니다", self.written.join(", "))
        } else if self.write_stage {
            "쓰기 단계에서 멈췄습니다 (바꾼 파일 없음)".to_string()
        } else {
            REFUSED_LEAD.to_string()
        };
        let mut lines = vec![format!("[중단] {lead} — 아래를 고친 뒤 다시 실행하십시오.")];
        lines.extend(self.violations.iter().map(|violation| format!("  - {violation}")));
        lines.join("\n")
    }
}

/// 반영 결과 — local.conf 가 바뀌었나, 바꾼 파일, 반영 줄, 다시 열기 알림.
struct Applied {
    written: Vec<String>,
    changed: bool,
    applied: Vec<String>,
    reopen: Option<&'static str>,
}

/// 렌더 값이 되는 local.conf 키(운영 키·위임 모델/추론 키와 위임 하네스 키, Python `render_input_conf_keys`).
fn render_input_conf_keys() -> BTreeSet<String> {
    local_conf_operational_map().into_iter().map(|(key, _)| key).chain(delegate_harness_conf_keys().into_iter().map(|(_, key)| key)).collect()
}

pub(crate) fn run(ctx: &Ctx, sets: &[(String, String)], json: bool) -> Result<Exit, PmError> {
    let out = ctx.out;
    let conf = &ctx.home.local_conf;
    let updates: Vec<(String, Option<String>)> = sets.iter().map(|(key, value)| (key.clone(), (!value.is_empty()).then(|| value.clone()))).collect();
    if !updates.is_empty() && !pm_infra::fs::is_file(conf).map_err(EngineError::from)? {
        return Err(PmError::Reject(format!("[중단] local.conf 없음 ({}) — 먼저 `pm config init` 으로 셋업하라.", pm_infra::paths::display(conf))));
    }
    let upstream: Vec<String> = updates
        .iter()
        .filter(|(key, _)| key.starts_with(UPSTREAM_KEY_PREFIX))
        .map(|(key, _)| format!("{key} 는 apply 로 바꾸지 않습니다 — `pm config upstream set <값>` 으로 정하십시오."))
        .collect();
    if !upstream.is_empty() {
        out.err_line(&ApplyError::refused(upstream).text());
        return Ok(Exit::Unsuccessful);
    }
    let root = DestRoot::pin(&ctx.home.root).map_err(dest_failure)?;
    refuse_linked_temp_places(&root, &[LOCAL_CONF_REL])?;
    let guard = InterruptGuard::install().map_err(|error| EngineError::new("OS 오류", error.to_string()))?;
    let outcome = match local_conf_write_lock(conf, || Ok(apply(ctx, &root, &updates, &guard))) {
        Ok(outcome) => outcome,
        Err(error) => Err(ApplyFailure::Other(error)),
    };
    // 깃발이 섰으면 어느 갈래로 끝나든 130(그 갈래의 글은 먼저 쓴다).
    if guard.interrupted() {
        if let Err(failure) = &outcome {
            if !matches!(failure, ApplyFailure::Interrupted) {
                out.err_line(&failure.text());
            }
        }
        out.err_line(INTERRUPTED_LINE);
        return Ok(Exit::Interrupted);
    }
    let applied = match outcome {
        Ok(applied) => applied,
        Err(ApplyFailure::Apply(error)) => {
            out.err_line(&error.text());
            return Ok(if error.write_stage { Exit::Rejected } else { Exit::Unsuccessful });
        }
        Err(ApplyFailure::Other(error)) => return Err(error),
        Err(ApplyFailure::Interrupted) => return Ok(Exit::Interrupted),
    };
    print_result(ctx, &updates, &applied, json);
    // 바뀐 추적 파일이 없으면 원격에 가지 않는다. 앞에서 올리지 못한 것도 함께 올린다.
    let result = push_files(ctx, &applied.written, "config apply");
    if guard.interrupted() {
        result.err().iter().for_each(|error| out.err_line(crate::record::reason(error)));
        out.err_line(INTERRUPTED_LINE);
        return Ok(Exit::Interrupted);
    }
    let note = result?;
    if !note.is_empty() {
        out.err_line(&format!("✓ 바뀐 파일을 기록했다{note}"));
    }
    Ok(Exit::Success)
}

/// 잠금 안의 실패 — 반영 실패, 조회 중 Ctrl+C, 그 밖(엔진 오류·거절 그대로).
enum ApplyFailure {
    Apply(ApplyError),
    Interrupted,
    Other(PmError),
}

impl ApplyFailure {
    fn text(&self) -> String {
        match self {
            ApplyFailure::Apply(error) => error.text(),
            ApplyFailure::Interrupted => String::new(),
            ApplyFailure::Other(PmError::Reject(text)) => text.clone(),
            ApplyFailure::Other(PmError::Engine(error)) => error.lines().join("\n"),
        }
    }
}

impl From<PmError> for ApplyFailure {
    fn from(error: PmError) -> Self {
        ApplyFailure::Other(error)
    }
}

fn engine_failure(error: impl Into<EngineError>) -> ApplyFailure {
    ApplyFailure::Other(PmError::Engine(error.into()))
}

/// 잠금 안 — 제안 값, 계획, 기록.
fn apply(ctx: &Ctx, root: &DestRoot, updates: &[(String, Option<String>)], guard: &InterruptGuard) -> Result<Applied, ApplyFailure> {
    let values = proposed_conf_values(&ctx.home.local_conf, updates)?;
    let render_keys = render_input_conf_keys();
    let all = updates.is_empty();
    let ctx_step = all || updates.iter().any(|(key, _)| is_input_key(key));
    let reasoning_step = all || updates.iter().any(|(key, _)| is_reasoning_profile_key(key));
    let render_step = all || updates.iter().any(|(key, _)| render_keys.contains(key));
    let skills = installed_skill_entry_names(&ctx.home).map_err(engine_failure)?;
    let child_env = child_env_of(ctx.env);
    let mut listings = ModelListings::new();
    let listing = listing_ctx(&ctx.home.root, ctx.env, guard, &mut listings);
    // 사용 한도 단계 계획 — 값 검사·조회·계산(쓰지 않는다). 알림은 계획 직후 표준 오류.
    let ctx_plan = if ctx_step {
        let planned = plan_in_process(root.path(), &values, &[], ctx.env, ctx.cwd, Some(guard)).map_err(|failure| ctx_failure(failure, &[]))?;
        planned.notices.iter().for_each(|notice| ctx.out.err_line(notice));
        Some(planned)
    } else {
        None
    };
    if reasoning_step {
        plan_reasoning(&ctx.home.root, &values, &child_env, &listing)?;
    }
    let outputs = if render_step {
        let render = RenderCtx { home_root: &ctx.home.root, child_env: &child_env, listing: &listing, skill_names: &skills };
        let targets = card_targets(root, ctx.out).map_err(|error| engine_failure(EngineError::from(error)))?;
        match plan_agent_cards(&render, root, &targets, &values) {
            Ok(outputs) => outputs,
            Err(CardError::Render(error)) => return Err(ApplyFailure::Apply(ApplyError::refused(vec![error.to_string()]))),
            Err(error) => return Err(engine_failure(EngineError::from(error))),
        }
    } else {
        Vec::new()
    };
    let changed = if all {
        false
    } else {
        let pairs: Vec<(&str, Option<&str>)> = updates.iter().map(|(key, value)| (key.as_str(), value.as_deref())).collect();
        write_conf_keys_locked(&ctx.home.local_conf, &pairs)?
    };
    let mut written: Vec<String> = if changed { vec![LOCAL_CONF_REL.to_string()] } else { Vec::new() };
    let mut applied: Vec<String> = Vec::new();
    if let Some(planned) = &ctx_plan {
        // local.conf 쓰기 잠금 안이다(다시 잡지 않는다). 이 단계의 실패는 쓰기 단계(1)다.
        let (ctx_written, lines) = pm_infra::harness_ctx::apply(&ctx.home, root, ctx.out, planned, ctx.clock).map_err(|failure| ctx_failure(failure, &written))?;
        written.extend(ctx_written);
        applied.extend(lines);
    }
    commit_render(root, &outputs, &mut written)?;
    applied.extend(outputs.iter().map(|output| format!("{} 다시 그림", output.relpath)));
    Ok(Applied { changed, applied, reopen: session_reopen_notice(&written), written })
}

/// 사용 한도 단계 실패 → 반영 실패(계획 거부 3, 쓰기 단계 1 — 앞 단계가 바꾼 파일을 앞에 적는다), Ctrl+C, 엔진 오류.
fn ctx_failure(failure: CtxFailure, written: &[String]) -> ApplyFailure {
    match failure {
        CtxFailure::Refused(error) => ApplyFailure::Apply(ApplyError::refused(printable_violations(&error))),
        CtxFailure::WriteStage(error) => ApplyFailure::Apply(ApplyError {
            violations: printable_violations(&error),
            written: written.iter().cloned().chain(error.written.iter().cloned()).collect(),
            write_stage: true,
        }),
        CtxFailure::Interrupted => ApplyFailure::Interrupted,
        CtxFailure::Engine(error) => engine_failure(error),
    }
}

/// 추론 값 단계 — 모델별 허용값 하네스 프로필의 제안 추론 값이 그 모델이 받는 값인가. 조회 실패는 그 한 사유로, 밖이면 사유를
/// 모아 쓰기 전 거절.
fn plan_reasoning(
    home_root: &std::path::Path,
    values: &[(String, String)],
    child_env: &pm_infra::process::ChildEnv,
    listing: &pm_infra::harness::contract::ListingCtx,
) -> Result<(), ApplyFailure> {
    let mut violations = Vec::new();
    for value in reasoning_values(values) {
        if !PER_MODEL_REASONING_HARNESSES.contains(&value.harness.as_str()) {
            continue;
        }
        let allowed = match reasoning_allowed(&value.harness, value.model.as_deref(), home_root, child_env, listing) {
            Ok(allowed) => allowed,
            Err(ListingError::Contract(error)) => {
                return Err(ApplyFailure::Apply(ApplyError::refused(vec![format!(
                    "{}={} 를 확인할 수 없습니다 — {}. {} 를 이 프로세스의 PATH 에서 실행할 수 있게 하거나 그 값을 비운 뒤 다시 실행하십시오.",
                    value.key, value.value, error, value.harness
                )])))
            }
            Err(ListingError::Engine(error)) => return Err(engine_failure(error)),
        };
        if !normalize_reasoning(Some(&value.value)).is_some_and(|normalized| allowed.iter().any(|item| item == normalized)) {
            let shown = if allowed.is_empty() { "없음".to_string() } else { allowed.join(", ") };
            violations.push(format!(
                "{}={} 는 {} {} 이 받는 값({shown}) 밖입니다 — 하네스는 이 값을 오류 없이 버리므로 저장하지 않습니다. 받는 값을 고르거나 비우십시오.",
                value.key,
                value.value,
                value.harness,
                value.model.as_deref().unwrap_or("None")
            ));
        }
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(ApplyFailure::Apply(ApplyError::refused(violations)))
    }
}

/// 그리기 단계 기록 — 파일마다 쓰고, 실패면 그때까지 바꾼 파일을 적은 쓰기 단계 실패.
fn commit_render(root: &DestRoot, outputs: &[RenderOutput], written: &mut Vec<String>) -> Result<(), ApplyFailure> {
    for output in outputs {
        if let Err(error) = write_render_outputs(root, std::slice::from_ref(output)) {
            return Err(ApplyFailure::Apply(ApplyError {
                violations: vec![format!("{} 를 쓰지 못했습니다 ({}).", output.relpath, EngineError::from(error).detail)],
                written: written.clone(),
                write_stage: true,
            }));
        }
        written.push(output.relpath.clone());
    }
    Ok(())
}

/// 출력 — `--json` 은 한 줄(`{"changed": …, "applied": [반영 줄…, 다시 열기 알림]}`), 아니면 사람용 줄.
fn print_result(ctx: &Ctx, updates: &[(String, Option<String>)], applied: &Applied, json: bool) {
    let out = ctx.out;
    let reopen: Vec<String> = applied.reopen.iter().map(|notice| notice.to_string()).collect();
    if json {
        let lines = applied.applied.iter().chain(&reopen).map(|line| JValue::Str(line.clone())).collect();
        let value = JValue::Obj(vec![("changed".to_string(), JValue::Bool(applied.changed)), ("applied".to_string(), JValue::Arr(lines))]);
        out.line(&dumps(&value, JsonLayout::OneLine));
        return;
    }
    if applied.changed {
        let keys: Vec<&str> = updates.iter().map(|(key, _)| key.as_str()).collect();
        out.line(&format!("✓ local.conf 기록: {}", keys.join(", ")));
    }
    for line in &applied.applied {
        out.line(&format!("✓ 반영: {line}"));
    }
    if applied.applied.is_empty() {
        out.line("파생 파일: 바뀐 줄 없음 (이미 local.conf 값과 같다).");
    }
    for line in &reopen {
        out.line(line);
    }
}
