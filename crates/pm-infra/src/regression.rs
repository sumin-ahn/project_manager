//! 회귀 기록의 대상 트리 판정과 기록 일치 판정 (Python `app/regression.py`).
//!
//! 대상 트리의 검증 값 해소(`verification`)를 회귀 기록에 잇고, 기록 읽기와 판정(같은 트리·HEAD·명령의 green), 슬롯별 회귀 상태,
//! 플랫폼 칸 실행을 맡는다. 기록은 없음만 "없음"이고 손상·객체 아님·키 모음 다름은 엔진 오류다(다른 동작 D2·D3). 대여 기록에서
//! 활성 슬롯을 찾다 만난 손상도 엔진 오류다(D4). 슬롯 폴더에서 git 을 부르기 전에 `.git` 을 확인한다(`slot_worktree_at`).

use crate::clock::{now_utc, Clock};
use crate::ctx::Ctx;
use crate::fs::{is_absent, read_text, FsError};
use crate::git::git_head_at;
use crate::lease_store::{session_name, LeaseReadError};
use crate::paths::{display, leases_file, normalize_absolute, slot_path};
use crate::regression_store::{regression_flag_for, resolve_regression_flag, LiveTestMode};
use crate::shell_run::run_tee;
use crate::stores::local_config_file;
use crate::verification::{resolve, tree_target, VerifyTarget, VerifyTargetError};
use crate::worktree_pool::{slot_worktree_at, SlotOpError, SlotRefusal};
use pm_core::conf_schema::platform_test_commands;
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::identity_args::{normalize_slot_value, path_component_rejection, Workspace, WorkspaceResolutionError};
use pm_core::platform::Os;
use pm_core::regression_rules::{
    core_record_green, core_record_shape_problem, core_record_stale, platform_cell_verdict, short, top_level_problem, Fields,
};
use pm_core::task_rules::validate_task_name;
use pm_core::verify_rules::{Resolved, SlotRecord, VerifyNotationError, VerifyValue};
use pm_pycompat::pyjson::{loads, py_repr_value, py_str_value, JValue, JsonErrorKind};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Rust 판에만 있는 회귀 기록 형식 오류의 이름(R2-06 `대여 기록` 과 같은 꼴).
const REGRESSION_RECORD_ERROR: &str = "회귀 기록";
/// 대여 행 상태·역할.
const LEASED: &str = "leased";
const ROLE_WORK: &str = "work";
const ROLE_READONLY: &str = "readonly";
/// 플랫폼 칸에 넘기는 환경 이름.
const PLATFORM_ENV: &str = "PM_QA_PLATFORM";
const EXPECTED_HEAD_ENV: &str = "PM_QA_EXPECTED_HEAD";
/// 앞 칸이 red 라 돌지 않은 칸의 사유.
const PREVIOUS_PLATFORM_RED: &str = "previous-platform-red";

/// `os.path.abspath(base / given)` — `given` 이 상대면 `base` 기준, 글자만 정리한다(링크를 따르지 않는다).
pub fn absolute_text(base: &Path, given: &str) -> PathBuf {
    normalize_absolute(&base.join(given))
}

/// 대상 트리의 검증 판정 — `target` None 은 검증 대상 아님(PM 홈이 담은 등록 저장소 없음).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeVerification {
    pub target: Option<VerifyTarget>,
    pub resolved: Option<Resolved>,
}

/// `tree_verification` 의 실패 — 대상 트리가 아님, 저장된 값의 표기 오류(둘 다 부르는 쪽이 `[중단] <글>` 로 낸다), 엔진 오류.
#[derive(Debug)]
pub enum TreeVerificationError {
    Target(VerifyTargetError),
    Notation(VerifyNotationError),
    Pm(PmError),
}

impl From<SlotOpError> for TreeVerificationError {
    fn from(error: SlotOpError) -> Self {
        match error {
            SlotOpError::Refused(SlotRefusal::VerifyNotation(error)) => TreeVerificationError::Notation(error),
            SlotOpError::Refused(refusal) => TreeVerificationError::Pm(EngineError::new(refusal.type_name(), refusal.to_string()).into()),
            SlotOpError::Pm(error) => TreeVerificationError::Pm(error),
        }
    }
}

/// `tree_verification(home, tree)` — 대상 트리를 저장소·슬롯에 맞추고 적용 검증 값을 해소한다.
pub fn tree_verification(ctx: &Ctx, tree: &Path) -> Result<TreeVerification, TreeVerificationError> {
    let target = tree_target(ctx, tree)?.map_err(TreeVerificationError::Target)?;
    let Some((repo, slot)) = target else { return Ok(TreeVerification { target: None, resolved: None }) };
    let resolved = resolve(ctx, &repo, slot.as_deref())?;
    Ok(TreeVerification { target: Some((repo, slot)), resolved: Some(resolved) })
}

/// `applied_command(resolved)` — 적용 값이 명령 실행이면 그 명령.
pub fn applied_command(resolved: Option<&Resolved>) -> Option<&str> {
    match resolved.and_then(|resolved| resolved.value.as_ref()) {
        Some(VerifyValue::Command(command)) => Some(command),
        _ => None,
    }
}

/// 대여 기록 파일의 최상위 객체(없으면 None). JSON 디코드 오류는 `Err(Ok(글))`(Python `JSONDecodeError`), 그 밖은 엔진 오류.
fn read_lease_document(path: &Path) -> Result<Result<Option<JValue>, String>, EngineError> {
    let text = match read_text(path) {
        Ok(text) => text,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(Ok(None)),
        Err(error) => return Err(error.into()),
    };
    match loads(&text) {
        Ok(data) => Ok(Ok(Some(data))),
        Err(error) if error.kind == JsonErrorKind::Invalid => Ok(Err(error.message)),
        Err(error) => Err(LeaseReadError::Unsupported { path: display(path), error }.into()),
    }
}

/// `_leased_regression_workspaces(home)` — 대여 기록의 leased work 행을 회귀 대상 작업공간으로 확인하고 슬롯 순으로 늘어놓는다.
/// 기록이 없으면 빈 목록, 형식 오류는 거절(`[중단] <글>`), task 이름 규칙 위반은 엔진 오류다(Python traceback).
pub fn leased_regression_workspaces(home: &Home) -> Result<Result<Vec<Workspace>, WorkspaceResolutionError>, EngineError> {
    let path = leases_file(home);
    let shown = display(&path);
    let reject = |text: String| Ok(Err(WorkspaceResolutionError(text)));
    let data = match read_lease_document(&path)? {
        Ok(None) => return Ok(Ok(Vec::new())),
        Ok(Some(data)) => data,
        Err(_) => return reject(format!("회귀 작업공간 슬롯 대여 기록 JSON 손상: {shown}")),
    };
    let rows = match (&data, data.get("leases")) {
        (JValue::Obj(_), None) => Vec::new(),
        (JValue::Obj(_), Some(JValue::Arr(rows))) => rows.clone(),
        _ => return reject(format!("회귀 작업공간 슬롯 대여 기록 형식 오류: {shown}")),
    };
    let mut found: Vec<Workspace> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for row in &rows {
        if !matches!(row, JValue::Obj(_)) {
            return reject(format!("회귀 작업공간 행 형식 오류: {shown}"));
        }
        if row.get("state") != Some(&JValue::Str(LEASED.into())) {
            continue;
        }
        let raw_slot = row.get("slot");
        let slot = match raw_slot {
            Some(JValue::Str(text)) => normalize_slot_value(text),
            _ => String::new(),
        };
        if slot.is_empty() || slot.split('/').any(|part| path_component_rejection(part).is_some()) {
            return reject(format!("회귀 작업공간 경로 오류: {}", py_repr_value(row)));
        }
        if !seen.insert(slot.clone()) {
            return reject(format!("회귀 작업공간 중복: {slot}"));
        }
        let role = match row.get("role") {
            None => ROLE_WORK,
            Some(JValue::Str(role)) if role == ROLE_WORK || role == ROLE_READONLY => role,
            Some(_) => return reject(format!("회귀 작업공간 역할 오류: {}", py_repr_value(row))),
        };
        if role == ROLE_READONLY {
            continue;
        }
        let (Some(JValue::Str(session)), Some(JValue::Str(repo))) = (row.get("session"), row.get("repo")) else {
            return reject(format!("회귀 작업공간 소유·repo 오류: {}", py_repr_value(row)));
        };
        if session.is_empty() || repo.is_empty() {
            return reject(format!("회귀 작업공간 소유·repo 오류: {}", py_repr_value(row)));
        }
        validate_task_name(session, &[], Os::CURRENT).map_err(|error| EngineError::new("InvalidTaskName", error.to_string()))?;
        found.push(Workspace { slot, repo: Some(repo.clone()), session: Some(session.clone()), readonly: false });
    }
    found.sort_by(|a, b| a.slot.cmp(&b.slot));
    Ok(Ok(found))
}

/// 대여 기록 형식 오류(엔진 오류, D4).
fn lease_format(home: &Home, detail: String) -> EngineError {
    LeaseReadError::Format { path: display(&leases_file(home)), detail }.into()
}

/// `_active_slot_path(home, session)` — 그 세션(없으면 `session_name`)의 leased 행 슬롯 폴더. 기록이 없거나 맞는 행이 없으면 None.
/// 기록 손상·행이 객체 아님·맞는 행의 slot 이 비었거나 글이 아님은 엔진 오류다(D4).
pub fn active_slot_path(ctx: &Ctx, session: Option<&str>) -> Result<Option<PathBuf>, EngineError> {
    let path = leases_file(&ctx.home);
    let data = match read_lease_document(&path)? {
        Ok(None) => return Ok(None),
        Ok(Some(data)) => data,
        Err(message) => return Err(lease_format(&ctx.home, message)),
    };
    let rows = match (&data, data.get("leases")) {
        (JValue::Obj(_), None) => Vec::new(),
        (JValue::Obj(_), Some(JValue::Arr(rows))) => rows.clone(),
        (JValue::Obj(_), Some(_)) => return Err(lease_format(&ctx.home, "leases 가 배열이 아니다".into())),
        (other, _) => return Err(lease_format(&ctx.home, top_level_problem(other))),
    };
    let session = match session {
        Some(session) => Some(session.to_string()),
        None => session_name(&ctx.home, ctx.env, None)?,
    };
    let Some(session) = session.filter(|session| !session.is_empty()) else { return Ok(None) };
    for (index, row) in rows.iter().enumerate() {
        if !matches!(row, JValue::Obj(_)) {
            return Err(lease_format(&ctx.home, format!("leases[{index}] 가 객체가 아니다")));
        }
        if row.get("session") != Some(&JValue::Str(session.clone())) || row.get("state") != Some(&JValue::Str(LEASED.into())) {
            continue;
        }
        return match row.get("slot") {
            Some(JValue::Str(slot)) if !slot.is_empty() => Ok(Some(slot_path(&ctx.home, slot))),
            _ => Err(lease_format(&ctx.home, format!("leases[{index}].slot 이 비었거나 글이 아니다"))),
        };
    }
    Ok(None)
}

/// `_record(head, status, rc, tree, command, session=)` — core 기록 한 건(작업공간 기록은 `session` 더함).
pub fn core_record(head: &str, status: &str, rc: JValue, tree: &str, command: &str, session: Option<&str>, clock: &dyn Clock) -> JValue {
    let text = |value: &str| JValue::Str(value.to_string());
    let mut fields = vec![
        ("head".to_string(), text(head)),
        ("status".to_string(), text(status)),
        ("rc".to_string(), rc),
        ("conf_anchor".to_string(), text(tree)),
        ("command".to_string(), text(command)),
        ("ts".to_string(), text(&now_utc(clock))),
    ];
    if let Some(session) = session {
        fields.push(("session".to_string(), text(session)));
    }
    JValue::Obj(fields)
}

fn record_error(flag: &Path, detail: impl std::fmt::Display) -> EngineError {
    EngineError::new(REGRESSION_RECORD_ERROR, format!("회귀 기록 형식 오류: {}: {detail}", display(flag)))
}

/// 회귀 기록 하나의 판정 — 없음, 읽을 수 있음, 깨짐(JSON 아님·객체 아님·키 모음 다름·UTF-8 아님, 읽을 때 낼 엔진 오류).
#[derive(Debug)]
pub(crate) enum CoreRecord {
    Absent,
    Readable(Vec<(String, JValue)>),
    Broken(EngineError),
}

/// 회귀 기록 하나를 판정한다. `Err` 는 읽기의 OS 오류뿐이다(다리는 깨진 기록만 지운다).
pub(crate) fn classify_core_record(flag: &Path, workspace: bool) -> Result<CoreRecord, EngineError> {
    let text = match read_text(flag) {
        Ok(text) => text,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(CoreRecord::Absent),
        Err(error @ FsError::Decode(_)) => return Ok(CoreRecord::Broken(error.into())),
        Err(error) => return Err(error.into()),
    };
    let data = match loads(&text) {
        Ok(data) => data,
        Err(error) => return Ok(CoreRecord::Broken(record_error(flag, error.message))),
    };
    let JValue::Obj(fields) = data else { return Ok(CoreRecord::Broken(record_error(flag, top_level_problem(&data)))) };
    if let Some(problem) = core_record_shape_problem(&fields, workspace) {
        return Ok(CoreRecord::Broken(record_error(flag, problem)));
    }
    Ok(CoreRecord::Readable(fields))
}

/// 회귀 기록 하나 — 없으면 None. JSON 아님·객체 아님·키 모음 다름(`workspace` 면 `session` 더한 키)은 엔진 오류다(D2·D3). UTF-8 이
/// 아닌 글은 `UnicodeDecodeError` 엔진 오류다.
pub fn read_core_record(flag: &Path, workspace: bool) -> Result<Option<Vec<(String, JValue)>>, EngineError> {
    match classify_core_record(flag, workspace)? {
        CoreRecord::Absent => Ok(None),
        CoreRecord::Readable(fields) => Ok(Some(fields)),
        CoreRecord::Broken(error) => Err(error),
    }
}

fn get<'a>(data: &'a Fields, key: &str) -> Option<&'a JValue> {
    data.iter().find(|(name, _)| name == key).map(|(_, value)| value)
}

/// 슬롯 회귀 상태(`_SlotRegressionState.state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotState {
    Green,
    Red,
    Stale,
    Missing,
}

impl SlotState {
    pub fn as_str(self) -> &'static str {
        match self {
            SlotState::Green => "green",
            SlotState::Red => "red",
            SlotState::Stale => "stale",
            SlotState::Missing => "missing",
        }
    }
}

fn workspace_parts(workspace: &Workspace) -> (&str, Option<&str>) {
    (workspace.slot.as_str(), workspace.session.as_deref())
}

/// `_regression_slot_state(home, workspace, command)` — 작업공간 기록의 상태와 기록 rc. 기록 자리가 무효면 `red`·`broken-sidecar`,
/// 기록이 없으면 missing, HEAD 를 읽지 못하거나 다른 트리·HEAD·명령·작업공간이면 stale. 명령은 실행하지 않는다.
pub fn regression_slot_state(ctx: &Ctx, workspace: &Workspace, command: &str) -> Result<(SlotState, Option<JValue>), EngineError> {
    let (slot, session) = workspace_parts(workspace);
    let tree = slot_path(&ctx.home, slot);
    slot_worktree_at(&tree).map_err(slot_check_error)?;
    let (base, mode) = resolve_regression_flag(&ctx.home, ctx.git, &tree)?;
    if mode == LiveTestMode::Broken {
        return Ok((SlotState::Red, Some(JValue::Str("broken-sidecar".into()))));
    }
    let flag = regression_flag_for(&ctx.home, session, base.parent(), Some(slot));
    let Some(data) = read_core_record(&flag, true)? else { return Ok((SlotState::Missing, None)) };
    let rc = get(&data, "rc").cloned();
    let head = git_head_at(ctx.git, &tree)?;
    if head.is_empty() || core_record_stale(&data, &display(&tree), &head, command, session).is_some() {
        return Ok((SlotState::Stale, rc));
    }
    Ok((if core_record_green(&data) { SlotState::Green } else { SlotState::Red }, rc))
}

/// 슬롯 확인 실패를 엔진 오류로(거절 갈래는 없다 — `slot_worktree_at` 은 엔진 오류만 낸다).
pub fn slot_check_error(error: SlotOpError) -> EngineError {
    match error {
        SlotOpError::Pm(PmError::Engine(error)) => error,
        SlotOpError::Pm(PmError::Reject(text)) => EngineError::new("RuntimeError", text),
        SlotOpError::Refused(refusal) => EngineError::new(refusal.type_name(), refusal.to_string()),
    }
}

/// `slot_record_state(home, workspace, command)` — 슬롯의 최근 회귀 기록 판정(핸드오프·부트스트랩 표시용, 명령은 실행하지 않는다).
/// 단일 기록(그 슬롯의 것일 때)과 작업공간 기록 가운데 `ts` 가 늦은 것을 읽는다.
pub fn slot_record_state(ctx: &Ctx, workspace: &Workspace, command: &str) -> Result<SlotRecord, EngineError> {
    let (slot, session) = workspace_parts(workspace);
    let tree = slot_path(&ctx.home, slot);
    slot_worktree_at(&tree).map_err(slot_check_error)?;
    let tree_text = display(&tree);
    let (single_flag, mode) = resolve_regression_flag(&ctx.home, ctx.git, &tree)?;
    if mode == LiveTestMode::Broken {
        return Ok(SlotRecord::Stale { rc: JValue::Null, reason: "보호 훅 engine-root 기록 자리가 무효다".into(), head: None });
    }
    let single = read_core_record(&single_flag, false)?;
    let walked = read_core_record(&regression_flag_for(&ctx.home, session, single_flag.parent(), Some(slot)), true)?;
    let mut candidates: Vec<(Vec<(String, JValue)>, Option<&str>)> = Vec::new();
    if let Some(single) = single.filter(|data| get(data, "conf_anchor") == Some(&JValue::Str(tree_text.clone()))) {
        candidates.push((single, None));
    }
    if let Some(walked) = walked {
        candidates.push((walked, session));
    }
    let ts = |data: &Fields| match get(data, "ts") {
        Some(value) if pm_pycompat::pyjson::py_truthy(value) => py_str_value(Some(value)),
        _ => String::new(),
    };
    let mut chosen: Option<(Vec<(String, JValue)>, Option<&str>)> = None;
    for candidate in candidates {
        if chosen.as_ref().is_none_or(|(best, _)| ts(&candidate.0) > ts(best)) {
            chosen = Some(candidate);
        }
    }
    let Some((data, record_session)) = chosen else { return Ok(SlotRecord::Missing) };
    let rc = get(&data, "rc").cloned().unwrap_or(JValue::Null);
    let head = git_head_at(ctx.git, &tree)?;
    if head.is_empty() {
        return Ok(SlotRecord::Stale { rc, reason: format!("{tree_text} 의 HEAD 해소 실패"), head: None });
    }
    if let Some(reason) = core_record_stale(&data, &tree_text, &head, command, record_session) {
        return Ok(SlotRecord::Stale { rc, reason, head: Some(head) });
    }
    Ok(if core_record_green(&data) { SlotRecord::Green { rc, head } } else { SlotRecord::Red { rc, head } })
}

/// `_core_record_problem` — core 기록이 대상 트리의 HEAD `head` 에서 그 명령으로 잰 green 인가(아니면 사유). 끝에 트리 HEAD 를 다시
/// 읽어 견준다.
pub fn core_record_problem(ctx: &Ctx, data: &Fields, tree: &str, head: &str, command: &str) -> Result<Option<String>, EngineError> {
    if let Some(stale) = core_record_stale(data, tree, head, command, None) {
        return Ok(Some(stale));
    }
    if !core_record_green(data) {
        return Ok(Some(format!("RED (rc={})", py_str_value(get(data, "rc")))));
    }
    if git_head_at(ctx.git, Path::new(tree))? != head {
        return Ok(Some("대상 트리 HEAD 불일치".into()));
    }
    Ok(None)
}

/// 플랫폼 선언을 읽거나 확인할 수 없음(파일 읽기 실패, 선언 오류). 부르는 쪽이 `platform 설정 오류: <글>` 로 기록한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformConfigError(pub String);

impl std::fmt::Display for PlatformConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// `_platform_test_commands(home, cwd)` — 그 트리 `.project_manager/local.conf` 의 플랫폼 선언(선언 순서의 이름·명령).
pub fn platform_test_commands_at(tree: &Path) -> Result<Vec<(String, String)>, PlatformConfigError> {
    let conf = tree.join(".project_manager").join("local.conf");
    let values = local_config_file(&conf).map_err(|error| PlatformConfigError(error.to_string()))?;
    platform_test_commands(&values).map_err(|error| PlatformConfigError(error.to_string()))
}

/// 플랫폼 칸 실행 결과 — 기록 칸들, 모두 통과했는가, 첫 실패 칸의 rc(통과면 0).
#[derive(Debug, Clone, PartialEq)]
pub struct PlatformRun {
    pub cells: Vec<JValue>,
    pub passed: bool,
    pub rc: JValue,
}

fn cell(name: &str, command: &str, head: JValue, status: &str, rc: JValue, collected: JValue, clock: &dyn Clock) -> JValue {
    let text = |value: &str| JValue::Str(value.to_string());
    JValue::Obj(vec![
        ("name".into(), text(name)),
        ("command".into(), text(command)),
        ("head".into(), head),
        ("status".into(), text(status)),
        ("rc".into(), rc),
        ("collected".into(), collected),
        ("ts".into(), text(&now_utc(clock))),
    ])
}

/// `_run_platform_cells` — 선언 순서대로 칸을 돌리고(`PM_QA_PLATFORM`·`PM_QA_EXPECTED_HEAD` 를 더한 환경) 결과 줄과 호스트 HEAD 로
/// 판정한다. 첫 red 뒤 칸은 `not-run`·`previous-platform-red` 다.
pub fn run_platform_cells(ctx: &Ctx, commands: &[(String, String)], cwd: &Path, expected_head: &str) -> Result<PlatformRun, EngineError> {
    let mut cells = Vec::new();
    let shown_cwd = display(cwd);
    for (index, (name, command)) in commands.iter().enumerate() {
        ctx.out.line(&format!("regression platform[{name}]: $ {command}  (cwd={shown_cwd})"));
        let output = run_tee(ctx, cwd, command, &[(PLATFORM_ENV, name), (EXPECTED_HEAD_ENV, expected_head)])?;
        let host_head = git_head_at(ctx.git, cwd)?;
        let verdict = platform_cell_verdict(name, expected_head, output.rc, &output.stdout, &host_head);
        cells.push(cell(name, command, verdict.head.clone(), verdict.status, verdict.rc.clone(), verdict.collected.clone(), ctx.clock));
        if verdict.passed {
            ctx.out.line(&format!(
                "regression platform[{name}]: pass · collected {} · HEAD {} (rc=0)",
                py_str_value(Some(&verdict.collected)),
                short(expected_head)
            ));
            continue;
        }
        let note = if verdict.note.is_empty() { String::new() } else { format!(" — {}", verdict.note) };
        ctx.out.line(&format!("regression platform[{name}]: {} (rc={}){note}", verdict.status, py_str_value(Some(&verdict.rc))));
        for (pending_name, pending_command) in &commands[index + 1..] {
            let not_run = JValue::Str(PREVIOUS_PLATFORM_RED.into());
            cells.push(cell(pending_name, pending_command, JValue::Str(expected_head.into()), "not-run", not_run, JValue::Null, ctx.clock));
            ctx.out.line(&format!("regression platform[{pending_name}]: not-run (rc={PREVIOUS_PLATFORM_RED})"));
        }
        return Ok(PlatformRun { cells, passed: false, rc: verdict.rc });
    }
    Ok(PlatformRun { cells, passed: true, rc: JValue::Int(0) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree_pool::fake::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// D2 — 손상(JSON 아님)·객체 아님·UTF-8 아님 기록은 stale·missing 이 아니라 엔진 오류(기록 경로를 말한다). 없음만 None.
    #[test]
    fn damaged_core_record_is_engine_error() {
        let home = PoolHome::new();
        let flag = home.root().join(".project_manager/.local/regression.json");
        assert_eq!(read_core_record(&flag, false).unwrap(), None);
        write(&flag, "{not json");
        let error = read_core_record(&flag, false).unwrap_err();
        assert_eq!(error.kind, REGRESSION_RECORD_ERROR);
        assert!(error.detail.starts_with(&format!("회귀 기록 형식 오류: {}: Expecting", display(&flag))), "{}", error.detail);
        write(&flag, "[1, 2]");
        assert!(read_core_record(&flag, false).unwrap_err().detail.ends_with("최상위가 list 다"));
        std::fs::write(&flag, b"{\"head\": \"\xff\"}").unwrap();
        assert_eq!(read_core_record(&flag, false).unwrap_err().kind, "UnicodeDecodeError");
    }

    /// D3 — 키 모음이 다른 옛 기록(`scope`·`collected`, core 의 `platforms`, 작업공간 기록의 `session` 빠짐)은 엔진 오류.
    #[test]
    fn old_key_record_is_engine_error() {
        let home = PoolHome::new();
        let flag = home.root().join(".project_manager/.local/regression.json");
        let base = r#""head": "h", "status": "pass", "rc": 0, "conf_anchor": "/x", "command": "c", "ts": "t""#;
        write(&flag, &format!("{{{base}}}"));
        assert!(read_core_record(&flag, false).unwrap().is_some());
        for extra in [r#", "scope": "all""#, r#", "collected": 3"#, r#", "platforms": []"#] {
            write(&flag, &format!("{{{base}{extra}}}"));
            let error = read_core_record(&flag, false).unwrap_err();
            assert!(error.detail.contains("키가 다르다 ("), "{extra}: {}", error.detail);
        }
        write(&flag, &format!("{{{base}}}"));
        assert!(read_core_record(&flag, true).unwrap_err().detail.contains("키가 다르다"));
    }

    /// D4 — 활성 슬롯 찾기의 대여 기록 손상·행이 객체 아님·맞는 행의 빈 slot 은 None 이 아니라 대여 기록 형식 오류. 없음·맞는 행 없음은
    /// None, 맞는 행은 슬롯 폴더.
    #[test]
    fn active_slot_path_rejects_damaged_leases() {
        let home = PoolHome::new();
        let git = FakeGit::new();
        let ctx = home.ctx(&git);
        assert_eq!(active_slot_path(&ctx, Some("t1")).unwrap(), None);
        let leases = leases_file(&home.home);
        let cases = [
            ("{broken", "대여 기록 형식 오류"),
            ("[1]", "최상위가 list 다"),
            (r#"{"leases": [1]}"#, "leases[0] 가 객체가 아니다"),
            (r#"{"leases": [{"session": "t1", "state": "leased", "slot": ""}]}"#, "leases[0].slot 이 비었거나 글이 아니다"),
            (r#"{"leases": [{"session": "t1", "state": "leased"}]}"#, "leases[0].slot 이 비었거나 글이 아니다"),
        ];
        for (text, needle) in cases {
            write(&leases, text);
            let error = active_slot_path(&ctx, Some("t1")).unwrap_err();
            assert!(error.detail.contains(needle) && error.detail.contains("대여 기록 형식 오류"), "{text}: {}", error.detail);
        }
        write(&leases, r#"{"leases": [{"session": "t2", "state": "leased", "slot": "work/R_2"}, {"session": "t1", "state": "idle", "slot": "work/R_1"}]}"#);
        assert_eq!(active_slot_path(&ctx, Some("t1")).unwrap(), None);
        assert_eq!(active_slot_path(&ctx, Some("t2")).unwrap(), Some(slot_path(&home.home, "work/R_2")));
    }

    /// Python `test_board_per_repo.py` 의 활성 슬롯 시험 — 기록 없음, 세션 다름, leased 아님은 None, 매칭은 슬롯 절대 경로, 여럿이면 첫 행.
    #[test]
    fn active_slot_path_matches_session_leased() {
        let home = PoolHome::new();
        let git = FakeGit::new();
        let ctx = home.ctx(&git);
        write(&leases_file(&home.home), r#"{"leases": [{"session": "t1", "state": "leased", "slot": "work/R_1"}]}"#);
        assert_eq!(active_slot_path(&ctx, Some("t1")).unwrap(), Some(slot_path(&home.home, "work/R_1")));
    }

    #[test]
    fn active_slot_path_absent_records_returns_none() {
        let home = PoolHome::new();
        let git = FakeGit::new();
        assert_eq!(active_slot_path(&home.ctx(&git), Some("t1")).unwrap(), None);
    }

    #[test]
    fn active_slot_path_session_mismatch_returns_none() {
        let home = PoolHome::new();
        let git = FakeGit::new();
        write(&leases_file(&home.home), r#"{"leases": [{"session": "t2", "state": "leased", "slot": "work/R_1"}]}"#);
        assert_eq!(active_slot_path(&home.ctx(&git), Some("t1")).unwrap(), None);
    }

    #[test]
    fn active_slot_path_non_leased_returns_none() {
        let home = PoolHome::new();
        let git = FakeGit::new();
        write(&leases_file(&home.home), r#"{"leases": [{"session": "t1", "state": "idle", "slot": "work/R_1"}]}"#);
        assert_eq!(active_slot_path(&home.ctx(&git), Some("t1")).unwrap(), None);
    }

    #[test]
    fn active_slot_path_first_match_wins() {
        let home = PoolHome::new();
        let git = FakeGit::new();
        write(
            &leases_file(&home.home),
            r#"{"leases": [{"session": "t1", "state": "leased", "slot": "work/R_1"}, {"session": "t1", "state": "leased", "slot": "work/R_2"}]}"#,
        );
        assert_eq!(active_slot_path(&home.ctx(&git), Some("t1")).unwrap(), Some(slot_path(&home.home, "work/R_1")));
    }

    /// Python `test_active_slot_none_session_ignores_corrupt_null_row` — 세션이 없으면 `session: null` 행과 맞추지 않는다.
    #[test]
    fn active_slot_none_session_ignores_corrupt_null_row() {
        let home = PoolHome::new();
        let git = FakeGit::new();
        write(&leases_file(&home.home), r#"{"leases": [{"session": null, "state": "leased", "slot": "work/R_1"}]}"#);
        assert_eq!(active_slot_path(&home.ctx(&git), None).unwrap(), None);
    }

    /// 회귀 작업공간 — 형식 오류는 거절 글, readonly 는 빼고, 슬롯 순으로 늘어놓는다.
    #[test]
    fn leased_workspaces_validate_rows() {
        let home = PoolHome::new();
        let leases = leases_file(&home.home);
        assert_eq!(leased_regression_workspaces(&home.home).unwrap().unwrap(), Vec::new());
        write(&leases, r#"{"leases": [{"slot": "work/R_2", "repo": "R", "session": "b", "state": "leased"}, {"slot": "work/R_1", "repo": "R", "session": "a", "state": "leased"}, {"slot": "work/R_3", "repo": "R", "session": "c", "state": "leased", "role": "readonly"}, {"slot": "work/R_4", "state": "idle"}]}"#);
        let found = leased_regression_workspaces(&home.home).unwrap().unwrap();
        assert_eq!(found.iter().map(|ws| ws.slot.as_str()).collect::<Vec<_>>(), ["work/R_1", "work/R_2"]);
        let shown = display(&leases);
        let rejects = [
            ("{x", format!("회귀 작업공간 슬롯 대여 기록 JSON 손상: {shown}")),
            (r#"{"leases": {}}"#, format!("회귀 작업공간 슬롯 대여 기록 형식 오류: {shown}")),
            (r#"{"leases": [3]}"#, format!("회귀 작업공간 행 형식 오류: {shown}")),
            (r#"{"leases": [{"slot": "work/../x", "state": "leased"}]}"#, "회귀 작업공간 경로 오류: {'slot': 'work/../x', 'state': 'leased'}".to_string()),
            (
                r#"{"leases": [{"slot": "work/a", "repo": "R", "session": "s", "state": "leased"}, {"slot": "work/a/", "repo": "R", "session": "s", "state": "leased"}]}"#,
                "회귀 작업공간 중복: work/a".to_string(),
            ),
            (r#"{"leases": [{"slot": "work/a", "state": "leased", "role": "x"}]}"#, "회귀 작업공간 역할 오류: {'slot': 'work/a', 'state': 'leased', 'role': 'x'}".to_string()),
            (r#"{"leases": [{"slot": "work/a", "state": "leased", "repo": "R"}]}"#, "회귀 작업공간 소유·repo 오류: {'slot': 'work/a', 'state': 'leased', 'repo': 'R'}".to_string()),
        ];
        for (text, want) in rejects {
            write(&leases, text);
            assert_eq!(leased_regression_workspaces(&home.home).unwrap().unwrap_err().0, want, "{text}");
        }
        write(&leases, r#"{"leases": [{"slot": "work/a", "repo": "R", "session": "a b", "state": "leased"}]}"#);
        assert_eq!(leased_regression_workspaces(&home.home).unwrap_err().kind, "InvalidTaskName");
    }

    /// 플랫폼 선언 읽기 — 파일이 없으면 빈 목록, 선언 오류는 `PlatformConfigError`.
    #[test]
    fn platform_commands_come_from_the_tree_conf() {
        let home = PoolHome::new();
        let tree = home.root().join("tree");
        assert_eq!(platform_test_commands_at(&tree).unwrap(), Vec::new());
        write(&tree.join(".project_manager/local.conf"), "qa.platforms=linux,win\ntest.linux.cmd=a\ntest.win.cmd=b\n");
        assert_eq!(platform_test_commands_at(&tree).unwrap(), vec![("linux".into(), "a".into()), ("win".into(), "b".into())]);
        write(&tree.join(".project_manager/local.conf"), "qa.platforms=linux\n");
        assert!(platform_test_commands_at(&tree).unwrap_err().0.contains("test.linux.cmd"));
    }
}
