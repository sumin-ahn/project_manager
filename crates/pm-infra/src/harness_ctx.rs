//! 하네스 설정 반영과 압축 한도 기록 — 계획·쓰기·현황 (Python `app/harness_ctx.py` 의 `plan_harness_ctx`·`_harness_ctx_plan`·
//! `apply_harness_ctx`·`_harness_ctx_write`·`ctx_budget_status`·`_print_harness_ctx_apply`, `update_adapters.apply_harness_ctx_limits` 의 출력,
//! R7-05 설계 4·5장).
//!
//! 계획(값 검사·설정 글 읽기·조회·계산·편집 줄)은 어떤 파일도 쓰지 않는다. 쓰기는 그 순간의 설정 글을 다시 읽어 관리 키만 바꾸고(PC 값은
//! PC 전용 파일에, 추적 파일에 남은 같은 키는 지운다), 바꾼 파일을 증언하던 설치 기록 `shipped` 항목의 `sha256` 만 새 내용 해시로 바꾼 뒤
//! 압축 한도 기록(`.project_manager/.local/ctx-budget.json`)을 쓴다. 기록이 `applied_at` 밖에서 같으면 다시 쓰지 않는다.
//! Python 과 다른 곳: 바뀔 설정 파일 자리와 압축 한도 기록 자리(그 임시 자리 포함)가 일반 파일이 아니면(폴더·링크·특수 파일, 중간 폴더가
//! 링크) 계획에서 거부한다(Python 은 폴더를 빈 문서로 읽고 쓰기 단계에서 실패, 링크는 따라 읽고 링크를 바꾼다, 설계 표 7장). 기록을 읽지
//! 못하면 쓴 파일을 적는 쓰기 단계 실패다(Python 은 traceback). 어댑터 설정 기록은 설치 기록이다(6단계 P5). 옮기지 않은 것: 옛 키 갈래(C1),
//! 어댑터 설정 기록의 새 schema 가드(PM 판단 3), 기록을 다시 읽어 견주는 확인(C4).

use crate::clock::{now_utc, Clock};
use crate::ctx_budget::{ctx_budget_view, ctx_input_values, ctx_record_entry, CTX_BUDGET_RELPATH, CTX_RERUN};
use crate::env::Env;
use crate::fs::{is_absent, is_file, read_bytes, utf8_error_message, FsError};
use crate::harness_ctx_query::{claude_rows, claude_threshold, codex_rows, opencode_rows, CtxQueries, ProcessCtxQueries, QueryError, ReadError};
use crate::process::{InterruptGuard, SystemClock};
use std::sync::Arc;
use crate::install_files::{atomic_temp_place, dest_leaf_kind, write_dest_atomic, DestError, DestRoot, LeafKind};
use crate::install_receipt::{load_install_receipt, write_install_receipt, ReceiptError, INSTALL_RECEIPT_LOCK_NAME, INSTALL_RECEIPT_RELPATH};
use crate::out::Out;
use pm_core::adapter_judgment::content_sha256;
use pm_core::exit::{EngineError, PmError};
use pm_core::harness_ctx_rules::{
    basis_text_from, check_claude_confirm, check_claude_range, check_codex, dotted, edit_settings, entry, key_value, merged, opencode_targets, parse_settings,
    record_document, record_unchanged, removals, rule, settings_relpath, targets, undotted, validate, Basis, CtxEntry, CtxHarness,
    HarnessCtxError, KeyTargets, ModelRow, EMPTY_LOCAL_SETTINGS, HARNESS_CTX_FILES,
};
use pm_core::install_rules::REGISTERED_HARNESSES;
use pm_core::shipped_record::{ReceiptPatch, ShippedEntry};
use pm_pycompat::pyjson::{dumps, loads, py_eq, JValue, JsonLayout};
use std::path::{Path, PathBuf};

/// opencode 전역 설정 기준 폴더 아래 이름과 그 안의 두 파일(병합 차례).
const OPENCODE_GLOBAL_CONFIG_SUBDIR: &str = "opencode";
const OPENCODE_GLOBAL_CONFIG_NAMES: [&str; 2] = ["opencode.json", "opencode.jsonc"];
const OPENCODE_CONFIG_DIR: &str = "OPENCODE_CONFIG_DIR";
const XDG_CONFIG_HOME: &str = "XDG_CONFIG_HOME";
const DEFAULT_CONFIG_DIR: &str = ".config";

/// 반영 계획 — 검사한 local.conf 값, 하네스 기록 항목, 설정 파일 relpath → 관리 키 목표값, 계획 때 글로 낸 바뀔 줄, 표준 오류 알림.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HarnessCtxPlan {
    pub values: Vec<(String, String)>,
    pub entries: Vec<(CtxHarness, CtxEntry)>,
    pub targets: Vec<(&'static str, KeyTargets)>,
    pub lines: Vec<String>,
    pub notices: Vec<String>,
}

/// 반영 실패 — 계획 거부(어느 파일도 쓰지 않았다), 쓰기 단계 실패(`written` 이 바꾼 파일), Ctrl+C, 엔진 오류.
#[derive(Debug)]
pub enum CtxFailure {
    Refused(HarnessCtxError),
    WriteStage(HarnessCtxError),
    Interrupted,
    Engine(EngineError),
}

impl From<EngineError> for CtxFailure {
    fn from(error: EngineError) -> Self {
        CtxFailure::Engine(error)
    }
}

impl From<FsError> for CtxFailure {
    fn from(error: FsError) -> Self {
        CtxFailure::Engine(error.into())
    }
}

impl From<PmError> for CtxFailure {
    fn from(error: PmError) -> Self {
        match error {
            PmError::Engine(error) => CtxFailure::Engine(error),
            PmError::Reject(text) => CtxFailure::Engine(EngineError::new("RuntimeError", text)),
        }
    }
}

fn refused(violation: String) -> CtxFailure {
    CtxFailure::Refused(HarnessCtxError::one(violation))
}

/// 계획 맥락 — 이 프로세스 환경(PATH·전역 설정 폴더·사용자 홈), 상대 PATH 항목의 기준 폴더, 조회.
pub struct PlanContext<'a> {
    pub env: &'a Env,
    pub cwd: &'a Path,
    pub queries: &'a dyn CtxQueries,
}

fn place(root: &Path, relpath: &str) -> PathBuf {
    relpath.split('/').fold(root.to_path_buf(), |path, part| path.join(part))
}

/// `opencode_global_config_dir` — `OPENCODE_CONFIG_DIR`(비면 없는 것), 없으면 `XDG_CONFIG_HOME`(비면 없는 것)`/opencode`, 없으면
/// `<사용자 홈>/.config/opencode`.
pub fn opencode_global_config_dir(env: &Env) -> Result<PathBuf, EngineError> {
    let given = |name: &str| env.get_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    if let Some(folder) = given(OPENCODE_CONFIG_DIR) {
        return Ok(folder);
    }
    let base = match given(XDG_CONFIG_HOME) {
        Some(folder) => folder,
        None => crate::harness_ctx_query::user_home(env)?.join(DEFAULT_CONFIG_DIR),
    };
    Ok(base.join(OPENCODE_GLOBAL_CONFIG_SUBDIR))
}

/// 설정 글 — 못 읽거나 UTF-8 이 아니면 위반.
fn decode(bytes: Vec<u8>, label: &str) -> Result<String, CtxFailure> {
    String::from_utf8(bytes).map_err(|error| {
        let message = utf8_error_message(error.as_bytes(), &error.utf8_error());
        refused(format!("{label} 가 UTF-8 이 아닙니다 ({message})."))
    })
}

fn read_text(path: &Path, label: &str) -> Result<String, CtxFailure> {
    let bytes = read_bytes(path).map_err(|error| refused(format!("{label} 를 읽지 못했습니다 ({error}).")))?;
    decode(bytes, label)
}

/// `_harness_ctx_texts` — 하네스의 설정 글(추적 파일은 `laid_down` 에 있으면 그 바이트, PC 전용 파일은 대상의 파일이나 빈 문서). 추적 파일들을
/// 앞에 둔다(바뀐 줄의 차례).
fn settings_texts(dest: &Path, harnesses: &[CtxHarness], laid_down: &[(String, Vec<u8>)]) -> Result<Vec<(&'static str, String)>, CtxFailure> {
    let mut texts = Vec::new();
    for harness in harnesses {
        let relpath = rule(*harness).tracked;
        let text = match laid_down.iter().find(|(name, _)| name == relpath) {
            Some((_, bytes)) => decode(bytes.clone(), relpath)?,
            None => read_text(&place(dest, relpath), relpath)?,
        };
        texts.push((relpath, text));
    }
    for harness in harnesses {
        let Some(local) = rule(*harness).local else { continue };
        let path = place(dest, local);
        let text = if is_file(&path)? { read_text(&path, local)? } else { EMPTY_LOCAL_SETTINGS.to_string() };
        texts.push((local, text));
    }
    Ok(texts)
}

/// `_harness_ctx_edits` — 바뀐 파일(relpath, 옛 글, 새 글)과 바뀐 줄. 반영하지 않는 도구의 설정 파일은 그대로 둔다.
fn settings_edits(texts: &[(&'static str, String)], targets: &[(&'static str, KeyTargets)]) -> Result<(Vec<(&'static str, String, String)>, Vec<String>), HarnessCtxError> {
    let removed = removals(targets);
    let mut changed = Vec::new();
    let mut lines = Vec::new();
    for (relpath, text) in texts {
        let Some((_, keys)) = targets.iter().find(|(name, _)| name == relpath) else { continue };
        let paths = removed.iter().find(|(name, _)| name == relpath).map(|(_, paths)| paths.clone()).unwrap_or_default();
        let (new_text, file_lines) = edit_settings(relpath, text, keys, &paths)?;
        lines.extend(file_lines.iter().map(|line| printable(line)));
        if new_text != *text {
            changed.push((*relpath, text.clone(), new_text));
        }
    }
    Ok((changed, lines))
}

/// `_opencode_global_documents` — 전역 설정 두 파일 중 있는 것(경로 표기, 문서). 없음(NotFound·NotADirectory)은 건너뛴다(설계 D12).
fn opencode_global_documents(folder: &Path) -> Result<Vec<(String, JValue)>, CtxFailure> {
    let mut documents = Vec::new();
    for name in OPENCODE_GLOBAL_CONFIG_NAMES {
        let path = folder.join(name);
        let shown = crate::paths::display(&path);
        let bytes = match read_bytes(&path) {
            Ok(bytes) => bytes,
            Err(FsError::Io { error, .. }) if is_absent(&error) => continue,
            Err(error) => return Err(refused(format!("opencode 전역 설정 {shown} 를 읽지 못했습니다 ({error})."))),
        };
        let text = String::from_utf8(bytes).map_err(|error| {
            refused(format!("opencode 전역 설정 {shown} 가 UTF-8 이 아닙니다 ({}).", utf8_error_message(error.as_bytes(), &error.utf8_error())))
        })?;
        documents.push((shown.clone(), parse_settings(&shown, &text).map_err(CtxFailure::Refused)?));
    }
    Ok(documents)
}

fn read_failure(label: &str, error: ReadError) -> CtxFailure {
    match error {
        ReadError::Failed(text) => refused(format!("{label} 모델 한도를 확인하지 못했습니다 ({text}).")),
        ReadError::Malformed => refused(format!("{label} 모델 한도 조회 결과의 형식이 맞지 않습니다.")),
        ReadError::Interrupted => CtxFailure::Interrupted,
        ReadError::Engine(error) => CtxFailure::Engine(error),
    }
}

/// `_opencode_rows_left` — 목록에 없는 대상 모델을 알리고, 남은 행이 없으면 반영하지 않는다는 줄을 더한다.
fn opencode_rows_left(models: &[(String, String)], rows: &[ModelRow], notices: &mut Vec<String>) -> bool {
    let excluded: Vec<String> = models
        .iter()
        .filter(|(provider, model)| !rows.iter().any(|row| row.provider == *provider && row.id == *model))
        .map(|(provider, model)| format!("{provider}/{model}"))
        .collect();
    if !excluded.is_empty() {
        notices.push(printable(&format!("opencode 사용 한도 대상에서 뺀 모델(opencode 모델 목록에 없음): {}", excluded.join(", "))));
    }
    if !rows.is_empty() {
        return true;
    }
    notices.push(format!("opencode 사용 한도를 반영하지 않았습니다 (쓸 수 있는 모델 없음). 공급자 연결 설정을 넣은 뒤 {CTX_RERUN}."));
    false
}

/// 하네스 기록 항목 — 조회, 계산, 설정 형식 범위(Claude 창 범위와 확인 조회, Codex 90%).
fn harness_entry(
    harness: CtxHarness,
    dest: &Path,
    values: &[(String, String)],
    project: &JValue,
    models: &[(String, String)],
    context: &PlanContext,
    notices: &mut Vec<String>,
) -> Result<Option<CtxEntry>, CtxFailure> {
    let label = rule(harness).label;
    let rows = match harness {
        CtxHarness::Claude => claude_rows(context.queries, dest),
        CtxHarness::Codex => codex_rows(context.queries, dest, context.env),
        CtxHarness::Opencode => opencode_rows(context.queries, dest, project, models),
    }
    .map_err(|error| read_failure(label, error))?;
    if harness == CtxHarness::Opencode && !opencode_rows_left(models, &rows, notices) {
        return Ok(None);
    }
    let computed = entry(harness, values, rows).map_err(CtxFailure::Refused)?;
    match harness {
        CtxHarness::Claude => {
            let window = check_claude_range(&computed).map_err(CtxFailure::Refused)?;
            let threshold = claude_threshold(context.queries, dest, window).map_err(|error| match error {
                QueryError::Failed(text) => refused(format!("Claude Code 확인 조회 실패 ({text}).")),
                QueryError::Interrupted => CtxFailure::Interrupted,
                QueryError::Engine(error) => CtxFailure::Engine(error),
            })?;
            check_claude_confirm(&computed, window, threshold).map_err(CtxFailure::Refused)?;
        }
        CtxHarness::Codex => check_codex(&computed).map_err(CtxFailure::Refused)?,
        CtxHarness::Opencode => {}
    }
    Ok(Some(computed))
}

/// 사용자 글에 싣는 한 줄 — 설정 파일·응답에서 온 글의 줄 나눔·제어 문자를 그대로 내지 않고 `\n`·`\r`·`\t`·`\xNN`·`\uNNNN` 로 적는다
/// (Python 은 그대로 낸다, 구현 라운드 다른 동작 D14).
pub fn printable(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' => shown.push_str("\\n"),
            '\r' => shown.push_str("\\r"),
            '\t' => shown.push_str("\\t"),
            c if c.is_control() && (c as u32) < 0x100 => shown.push_str(&format!("\\x{:02x}", c as u32)),
            c if c.is_control() => shown.push_str(&format!("\\u{:04x}", c as u32)),
            c => shown.push(c),
        }
    }
    shown
}

/// 반영 실패 글(`HarnessCtxError` 의 Python 꼴) — 위반마다 한 줄로(`printable`).
pub fn failure_text(error: &HarnessCtxError) -> String {
    HarnessCtxError { violations: printable_violations(error), written: error.written.clone() }.to_string()
}

/// 위반 글들의 한 줄 꼴(`printable`).
pub fn printable_violations(error: &HarnessCtxError) -> Vec<String> {
    error.violations.iter().map(|violation| printable(violation)).collect()
}

/// 명령의 계획 — 이 프로세스 환경으로 하네스를 띄워 조회한다(조회 자식의 작업 폴더는 `dest`, 상대 PATH 항목은 `cwd` 기준). Ctrl+C
/// 처리기를 넘기면 조회 사이마다 깃발을 보고 섰으면 `CtxFailure::Interrupted` 다.
pub fn plan_in_process(
    dest: &Path,
    values: &[(String, String)],
    laid_down: &[(String, Vec<u8>)],
    env: &Env,
    cwd: &Path,
    interrupt: Option<&InterruptGuard>,
) -> Result<HarnessCtxPlan, CtxFailure> {
    let queries = ProcessCtxQueries::new(env, cwd, Arc::new(SystemClock), interrupt);
    plan(dest, values, laid_down, &PlanContext { env, cwd, queries: &queries })
}

/// 쓰기 단계가 쓸 자리가 일반 파일(또는 아직 없음)인가 — 아니면 계획 거부(쓰기 전). 중간 폴더가 링크·일반 파일이어도 거부다. 자리는
/// 바뀔 설정 파일, 그 해시를 고칠 설치 기록과 그 잠금 자리(바뀔 설정 파일이 있을 때), 압축 한도 기록(바뀐 설정 파일이 없어도 쓸 수 있어
/// 늘)이고, 원자 교체로 쓰는 파일은 그 임시 자리(`<자리>.tmp`)도 본다.
fn refuse_unwritable_places(dest: &Path, changed: &[(&'static str, String, String)]) -> Result<(), CtxFailure> {
    let root = DestRoot::pin(dest).map_err(dest_failure)?;
    let mut replaced: Vec<&str> = changed.iter().map(|(relpath, _, _)| *relpath).collect();
    let mut locks = Vec::new();
    if !changed.is_empty() {
        replaced.push(INSTALL_RECEIPT_RELPATH);
        let (local_dir, _) = CTX_BUDGET_RELPATH.rsplit_once('/').expect("기록 자리는 폴더 아래다");
        locks.push(format!("{local_dir}/{INSTALL_RECEIPT_LOCK_NAME}"));
    }
    replaced.push(CTX_BUDGET_RELPATH);
    for relpath in replaced {
        refuse_place(&root, relpath)?;
        match atomic_temp_place(&root, relpath) {
            Ok(_) => {}
            Err(DestError::Unsafe(message)) => return Err(refused(format!("{relpath}: {message}"))),
            Err(error) => return Err(dest_failure(error)),
        }
    }
    for relpath in &locks {
        refuse_place(&root, relpath)?;
    }
    Ok(())
}

/// 한 자리가 일반 파일(또는 아직 없음)인가 — 폴더·링크·특수 파일이거나 중간 폴더가 링크·일반 파일이면 계획 거부.
fn refuse_place(root: &DestRoot, relpath: &str) -> Result<(), CtxFailure> {
    match dest_leaf_kind(root, relpath) {
        Ok(None | Some(LeafKind::Regular)) => Ok(()),
        Ok(Some(kind)) => {
            let shown = match kind {
                LeafKind::Directory => "폴더",
                LeafKind::Link => "링크",
                _ => "일반 파일이 아닌 것",
            };
            Err(refused(format!("{relpath} 자리가 {shown}라 쓸 수 없습니다 — 그 자리를 일반 파일로 고친 뒤 다시 실행하십시오.")))
        }
        Err(DestError::Unsafe(message)) => Err(refused(format!("{relpath}: {message}"))),
        Err(error) => Err(dest_failure(error)),
    }
}

fn dest_failure(error: DestError) -> CtxFailure {
    CtxFailure::Engine(error.into())
}

/// `plan_harness_ctx` / `_harness_ctx_plan` — 값 검사·설정 읽기·조회·계산·편집 줄. 아무것도 쓰지도 출력하지도 않는다. `values` 는 반영할
/// local.conf 값, `laid_down` 은 이번 실행이 까는 추적 설정 파일의 바이트(relpath → 바이트)다. PATH 에 실행 파일이 없는 하네스는 값 검사만
/// 하고 조회·쓰기에서 뺀 뒤 알림 한 줄을 남긴다.
pub fn plan(dest: &Path, values: &[(String, String)], laid_down: &[(String, Vec<u8>)], context: &PlanContext) -> Result<HarnessCtxPlan, CtxFailure> {
    let mut configured = Vec::new();
    for (harness, relpath) in HARNESS_CTX_FILES {
        if laid_down.iter().any(|(name, _)| name == relpath) || is_file(&place(dest, relpath))? {
            configured.push(harness);
        }
    }
    validate(values, &configured).map_err(CtxFailure::Refused)?;
    let installed = crate::install_fill::installed_harnesses(context.env, context.cwd)?;
    let present: Vec<CtxHarness> = configured.iter().copied().filter(|harness| installed.contains(&harness.as_str())).collect();
    let skipped: Vec<&str> = REGISTERED_HARNESSES
        .iter()
        .copied()
        .filter(|name| configured.iter().any(|harness| harness.as_str() == *name) && !installed.contains(name))
        .collect();
    let mut notices = Vec::new();
    if !skipped.is_empty() {
        notices.push(format!("사용 한도를 반영하지 않은 하네스(이 PC 의 PATH 에 실행 파일 없음): {}. 실행 파일을 설치한 뒤 {CTX_RERUN}.", skipped.join(", ")));
    }
    let texts = settings_texts(dest, &present, laid_down)?;
    let mut documents: Vec<(&'static str, JValue)> = Vec::new();
    for (relpath, text) in &texts {
        documents.push((relpath, parse_settings(relpath, text).map_err(CtxFailure::Refused)?));
    }
    let document = |relpath: &str| documents.iter().find(|(name, _)| *name == relpath).map(|(_, document)| document).expect("읽은 설정 파일");
    let mut models: Vec<(String, String)> = Vec::new();
    let mut projects: Vec<(CtxHarness, JValue)> = Vec::new();
    for harness in &present {
        let rule = rule(*harness);
        let mut project: Vec<(String, &JValue)> = vec![(rule.tracked.to_string(), document(rule.tracked))];
        if let Some(local) = rule.local {
            project.push((local.to_string(), document(local)));
        }
        let reversed: Vec<&JValue> = project.iter().rev().map(|(_, document)| *document).collect();
        projects.push((*harness, merged(&reversed)));
        if rule.model_limits {
            let global = opencode_global_documents(&opencode_global_config_dir(context.env)?)?;
            let global: Vec<(String, &JValue)> = global.iter().map(|(label, document)| (label.clone(), document)).collect();
            models = opencode_targets(&project, &global).map_err(CtxFailure::Refused)?;
        }
    }
    let mut entries: Vec<(CtxHarness, CtxEntry)> = Vec::new();
    for (harness, project) in &projects {
        if let Some(computed) = harness_entry(*harness, dest, values, project, &models, context, &mut notices)? {
            entries.push((*harness, computed));
        }
    }
    let planned = targets(&entries);
    let (changed, lines) = settings_edits(&texts, &planned).map_err(CtxFailure::Refused)?;
    for (harness, computed) in entries.iter_mut() {
        let rule = rule(*harness);
        let written = [Some(rule.tracked), rule.local].into_iter().flatten().filter_map(|relpath| planned.iter().find(|(name, _)| *name == relpath));
        computed.settings = written.flat_map(|(_, keys)| keys.iter().map(|(path, value)| (dotted(path), *value))).collect();
    }
    refuse_unwritable_places(dest, &changed)?;
    Ok(HarnessCtxPlan { values: values.to_vec(), entries, targets: planned, lines, notices })
}

/// 설치 기록에서 바뀐 파일을 증언하던 항목(기록 해시 == 옛 글 내용 해시) → 새 내용 해시로 바꾼 항목.
fn attested_entries(root: &Path, out: &Out, changed: &[(&'static str, String, String)]) -> Result<Vec<(String, ShippedEntry)>, ReceiptError> {
    let Some(receipt) = load_install_receipt(root, out)? else { return Ok(Vec::new()) };
    let mut attested = Vec::new();
    for (relpath, old, new) in changed {
        let Some(entry) = receipt.shipped.get(*relpath) else { continue };
        if entry.sha256() != Some(content_sha256(old.as_bytes()).as_str()) {
            continue;
        }
        let digest = content_sha256(new.as_bytes());
        let updated = match entry.clone() {
            ShippedEntry::AdapterConfig { template, template_sha256, version, .. } => ShippedEntry::AdapterConfig { sha256: digest, template, template_sha256, version },
            ShippedEntry::EngineOwned { .. } => ShippedEntry::EngineOwned { sha256: digest },
            other => other,
        };
        attested.push((relpath.to_string(), updated));
    }
    Ok(attested)
}

/// `_harness_ctx_write` — 바뀐 설정 파일을 원자 쓰기하고, 쓴 파일 가운데 기록이 증언하던 것의 해시를 기록한 뒤, 쓰지 못한 파일이 있으면
/// 멈춘다. 쓰기 실패마다 경고 한 줄(표준 오류). 설치 기록을 읽지 못하면 쓰기 전에 쓰기 단계 실패다(앞 단계가 쓴 파일은 부르는 쪽이 적는다).
fn write_settings(home: &pm_core::home::Home, root: &DestRoot, out: &Out, changed: &[(&'static str, String, String)]) -> Result<Vec<String>, CtxFailure> {
    let attested = attested_entries(root.path(), out, changed)
        .map_err(|error| CtxFailure::WriteStage(HarnessCtxError { violations: vec![error.to_string()], written: Vec::new() }))?;
    let mut written = Vec::new();
    let mut failed = Vec::new();
    for (relpath, _, new) in changed {
        match write_dest_atomic(root, relpath, new.as_bytes()) {
            Ok(()) => written.push(relpath.to_string()),
            Err(error) => {
                out.err_line(&format!("경고: 어댑터 config 교체 실패 ({relpath}: {error}) — 기존 내용을 보존합니다."));
                failed.push(relpath.to_string());
            }
        }
    }
    let mut violations = Vec::new();
    if !failed.is_empty() {
        violations.push(format!("{} 를 쓰지 못했습니다 — 그 파일의 기존 내용은 그대로입니다.", failed.join(", ")));
    }
    let set: Vec<(String, ShippedEntry)> = attested.into_iter().filter(|(relpath, _)| written.contains(relpath)).collect();
    if !set.is_empty() {
        let names: Vec<String> = set.iter().map(|(relpath, _)| relpath.clone()).collect();
        if let Err(error) = write_install_receipt(home, &ReceiptPatch { harnesses: None, set, remove: Vec::new() }) {
            let reason = match error {
                PmError::Engine(error) => format!("{}: {}", error.kind, error.detail),
                PmError::Reject(text) => text,
            };
            out.err_line(&format!("경고: 설치 기록 갱신 실패 ({reason})"));
            violations.push(format!(
                "{} 는 반영했지만 어댑터 설정 기록에서 확인하지 못했습니다 — 기록 파일 경로({INSTALL_RECEIPT_RELPATH})의 쓰기 권한을 확인한 뒤 다시 실행하십시오.",
                names.join(", ")
            ));
        }
    }
    if violations.is_empty() {
        Ok(written)
    } else {
        Err(CtxFailure::WriteStage(HarnessCtxError { violations, written }))
    }
}

/// `_ctx_record_unchanged` — 지금 기록이 `applied_at` 밖에서 같은가. 없거나(NotFound·NotADirectory) 풀리지 않으면 새로 쓴다. 그 밖 OS 오류는
/// 그 오류다(부르는 쪽이 쓰기 단계 실패로 낸다).
fn record_unchanged_on_disk(path: &Path, record: &JValue) -> Result<bool, FsError> {
    let bytes = match read_bytes(path) {
        Ok(bytes) => bytes,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(false),
        Err(error) => return Err(error),
    };
    let Ok(text) = std::str::from_utf8(&bytes) else { return Ok(false) };
    Ok(loads(text).is_ok_and(|previous| record_unchanged(&previous, record)))
}

/// `apply_harness_ctx` — 계획의 관리 키 값을 그 순간의 설정 글에 넣어 쓰고 기록을 남긴다. (바꾼 파일, 바뀐 줄). local.conf 쓰기 잠금 안에서
/// 부른다(다시 잡지 않는다). 계획한 하네스 중 추적 설정 파일이 없어진 것은 쓰지도 기록하지도 않는다. 이 단계의 실패는 `WriteStage` 다.
pub fn apply(home: &pm_core::home::Home, root: &DestRoot, out: &Out, planned: &HarnessCtxPlan, clock: &dyn Clock) -> Result<(Vec<String>, Vec<String>), CtxFailure> {
    let dest = root.path();
    let mut entries = Vec::new();
    for (harness, computed) in &planned.entries {
        if is_file(&place(dest, rule(*harness).tracked))? {
            entries.push((*harness, computed.clone()));
        }
    }
    let as_write_stage = |failure: CtxFailure| match failure {
        CtxFailure::Refused(error) => CtxFailure::WriteStage(error),
        other => other,
    };
    let harnesses: Vec<CtxHarness> = entries.iter().map(|(harness, _)| *harness).collect();
    let texts = settings_texts(dest, &harnesses, &[]).map_err(as_write_stage)?;
    let (changed, lines) = settings_edits(&texts, &planned.targets).map_err(CtxFailure::WriteStage)?;
    let mut written = if changed.is_empty() { Vec::new() } else { write_settings(home, root, out, &changed)? };
    let record = record_document(&ctx_input_values(&planned.values), &now_utc(clock), &entries);
    match record_unchanged_on_disk(&place(dest, CTX_BUDGET_RELPATH), &record) {
        Ok(true) => return Ok((written, lines)),
        Ok(false) => {}
        Err(error) => {
            let violation = format!("압축 한도 기록({CTX_BUDGET_RELPATH})을 읽지 못했습니다 ({error}) — 그 파일의 읽기 권한을 확인한 뒤 다시 실행하십시오.");
            return Err(CtxFailure::WriteStage(HarnessCtxError { violations: vec![violation], written }));
        }
    }
    let mut payload = dumps(&record, JsonLayout::Indent2);
    payload.push('\n');
    if let Err(error) = write_dest_atomic(root, CTX_BUDGET_RELPATH, payload.as_bytes()) {
        out.err_line(&format!("경고: 어댑터 config 교체 실패 ({CTX_BUDGET_RELPATH}: {error}) — 기존 내용을 보존합니다."));
        return Err(CtxFailure::WriteStage(HarnessCtxError { violations: vec![format!("압축 한도 기록({CTX_BUDGET_RELPATH})을 쓰지 못했습니다.")], written }));
    }
    written.push(CTX_BUDGET_RELPATH.to_string());
    Ok((written, lines))
}

/// `_print_harness_ctx_apply` — 알림(표준 오류) → local.conf 쓰기 잠금 안 쓰기 → `  ✓ 하네스 설정 반영: {줄}`(설치·add-harness·수용·갱신 쓰기).
/// 쓴 파일(홈 상대)을 돌려준다.
pub fn write_and_print(home: &pm_core::home::Home, root: &DestRoot, out: &Out, planned: &HarnessCtxPlan, clock: &dyn Clock) -> Result<Vec<String>, CtxFailure> {
    for notice in &planned.notices {
        out.err_line(notice);
    }
    let applied = crate::fs::local_conf_write_lock(&home.local_conf, || Ok(apply(home, root, out, planned, clock)))?;
    let (written, lines) = applied?;
    for line in lines {
        out.line(&format!("  ✓ 하네스 설정 반영: {line}"));
    }
    Ok(written)
}

/// 갱신 dry-run — 알림과 `[dry-run] 하네스 설정 반영 예정: {줄}`(계획 때 글로 낸 줄).
pub fn print_preview(out: &Out, planned: &HarnessCtxPlan) {
    for notice in &planned.notices {
        out.err_line(notice);
    }
    for line in &planned.lines {
        out.line(&format!("[dry-run] 하네스 설정 반영 예정: {line}"));
    }
}

// ── 현황 ─────────────────────────────────────────────────────────────────

/// `_settings_documents` — 추적 설정 파일과 PC 전용 파일(없으면 빈 문서)의 문서. 못 읽거나 풀지 못하면 위반.
fn settings_documents(root: &Path, harness: CtxHarness) -> Result<Vec<(&'static str, JValue)>, CtxFailure> {
    let rule = rule(harness);
    let mut documents = vec![(rule.tracked, parse_settings(rule.tracked, &read_text(&place(root, rule.tracked), rule.tracked)?).map_err(CtxFailure::Refused)?)];
    if let Some(local) = rule.local {
        let path = place(root, local);
        let document = if is_file(&path)? { parse_settings(local, &read_text(&path, local)?).map_err(CtxFailure::Refused)? } else { JValue::Obj(Vec::new()) };
        documents.push((local, document));
    }
    Ok(documents)
}

/// JSON 으로 낼 수 없는 값(NaN·±Infinity)을 그 글로 바꾼 사본(설계 D9). TOML 날짜·시각은 읽기가 이미 글로 준다(D8).
fn json_safe(value: &JValue) -> JValue {
    match value {
        JValue::Float(number) if number.is_nan() => JValue::Str("NaN".into()),
        JValue::Float(number) if number.is_infinite() => JValue::Str(if *number > 0.0 { "Infinity" } else { "-Infinity" }.into()),
        JValue::Arr(items) => JValue::Arr(items.iter().map(json_safe).collect()),
        JValue::Obj(pairs) => JValue::Obj(pairs.iter().map(|(key, item)| (key.clone(), json_safe(item))).collect()),
        other => other.clone(),
    }
}

/// 같음 규칙(`_harness_ctx_same`) — 기록 값과 설정 값.
fn same_json(found: Option<&JValue>, record: &JValue) -> bool {
    found.is_some_and(|actual| matches!(actual, JValue::Bool(_)) == matches!(record, JValue::Bool(_)) && py_eq(actual, record))
}

/// 기록 모델 행 → (조회 행, 기록 출처 글)(출처 한 줄용). 기록 읽기가 꼴을 확인했다(opencode 행은 `source` 글이 있다).
fn record_row(model: &JValue) -> Option<(ModelRow, String)> {
    let basis = model.get("basis")?;
    let int = |key: &str| basis.get(key).and_then(JValue::as_int);
    let basis = if basis.get("auto_compact_threshold").is_some() {
        Basis::Claude { model_window: int("model_window")?, auto_compact_threshold: int("auto_compact_threshold")? }
    } else if basis.get("percent").is_some() {
        Basis::Codex { context_window: int("context_window")?, max_context_window: int("max_context_window"), model_context_window: int("model_context_window"), percent: int("percent")? }
    } else {
        Basis::Opencode { context: int("context")?, output: int("output")?, input: int("input") }
    };
    let source = model.get("basis")?.get("source").and_then(JValue::as_str).unwrap_or_default().to_string();
    let row = ModelRow { id: model.get("id")?.as_str()?.into(), provider: model.get("provider")?.as_str()?.into(), c: model.get("C")?.as_int()?, basis };
    Some((row, source))
}

fn error_status(reason: String) -> JValue {
    JValue::Obj(vec![("status".into(), JValue::Str("error".into())), ("reason".into(), JValue::Str(reason))])
}

/// `ctx_budget_status` — 하네스마다 `{"status": "ok", …}` 또는 `{"status": "error", "reason"}`(`CTX_HARNESSES` 차례). 조회·쓰기·git 0.
pub fn ctx_budget_status(root: &Path, values: &[(String, String)], env: &Env, cwd: &Path) -> Result<JValue, EngineError> {
    let installed = crate::install_fill::installed_harnesses(env, cwd)?;
    let mut result = Vec::new();
    for harness in CtxHarness::ALL {
        let relpath = rule(harness).tracked;
        let (record, entry) = match ctx_record_entry(root, values, harness)? {
            Ok(found) => found,
            Err(error) => {
                let reason = if !is_file(&place(root, relpath))? {
                    format!(
                        "{} 설정 파일({relpath})이 이 홈에 없어 사용 한도를 반영하지 않습니다. 이 하네스를 쓰려면 `pm config add-harness {}` 를 실행하십시오.",
                        harness.as_str(),
                        harness.as_str()
                    )
                } else if !installed.contains(&harness.as_str()) {
                    format!("이 PC 의 PATH 에 {} 실행 파일이 없어 사용 한도를 반영하지 않았습니다. 실행 파일을 설치한 뒤 {CTX_RERUN}.", harness.as_str())
                } else {
                    error.0
                };
                result.push((harness.as_str().to_string(), error_status(reason)));
                continue;
            }
        };
        let documents = match settings_documents(root, harness) {
            Ok(documents) => documents,
            Err(CtxFailure::Refused(error)) => {
                result.push((harness.as_str().to_string(), error_status(error.violations.join(" "))));
                continue;
            }
            Err(CtxFailure::Engine(error)) => return Err(error),
            Err(other) => return Err(EngineError::new("RuntimeError", format!("{other:?}"))),
        };
        let mut mismatch = Vec::new();
        if let Some(JValue::Obj(settings)) = entry.get("settings") {
            for (shown, recorded) in settings {
                let path = undotted(shown);
                let relpath = settings_relpath(harness, &path);
                let document = documents.iter().find(|(name, _)| *name == relpath).map(|(_, document)| document).expect("하네스의 설정 문서");
                let found = key_value(document, &path);
                if !same_json(found, recorded) {
                    mismatch.push(JValue::Obj(vec![
                        ("path".into(), JValue::Str(shown.clone())),
                        ("file".into(), found.map_or(JValue::Null, json_safe)),
                        ("record".into(), recorded.clone()),
                    ]));
                }
            }
        }
        let models: Vec<(ModelRow, String)> = match entry.get("models") {
            Some(JValue::Arr(models)) => models.iter().filter_map(record_row).collect(),
            _ => Vec::new(),
        };
        let smallest = models.iter().fold(None::<&(ModelRow, String)>, |best, row| match best {
            Some(best) if best.0.c <= row.0.c => Some(best),
            _ => Some(row),
        });
        let view = ctx_budget_view(&record, &entry, harness, None);
        let text = |value: &str| JValue::Str(value.to_string());
        let mut pairs: Vec<(String, JValue)> = vec![
            ("status".into(), text("ok")),
            ("E".into(), JValue::Int(view.e.into())),
            ("P".into(), JValue::Int(view.p.into())),
            ("checkpoint".into(), JValue::Int(view.checkpoint.into())),
            ("precompact".into(), JValue::Int(view.precompact.into())),
            ("checkpoint_at_pct".into(), JValue::Int(view.thresholds.checkpoint_at_pct.into())),
            ("precompact_at_pct".into(), JValue::Int(view.thresholds.precompact_at_pct.into())),
            ("models".into(), JValue::Arr(view.models.iter().map(|name| text(name)).collect())),
            ("applied_at".into(), text(&view.applied_at)),
            ("warning".into(), JValue::Null),
        ];
        pairs.push(("C".into(), entry.get("C").cloned().unwrap_or(JValue::Null)));
        pairs.push(("basis_text".into(), smallest.map_or(JValue::Null, |(row, source)| text(&basis_text_from(row, source)))));
        pairs.push(("settings_mismatch".into(), JValue::Arr(mismatch)));
        result.push((harness.as_str().to_string(), JValue::Obj(pairs)));
    }
    Ok(JValue::Obj(result))
}

#[cfg(test)]
#[path = "harness_ctx_tests.rs"]
mod tests;
