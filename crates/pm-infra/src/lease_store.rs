//! 대여 기록(`worktree-leases.json`) 읽기와 세션·사용자 해소 (Python `infra/lease_store.py` 일부).
//!
//! 대여 기록은 3단계 `pool_store` 가 원자 교체로 쓰는 파일이고 2단계는 잠금 없이 읽기만 한다.
//! "없음" 은 없는 경로와 중간이 폴더가 아닌 경로뿐이고, 그 밖의 읽기 실패와 형식 실패는 값으로 접지 않고 오류로 올린다
//! (Python 판은 빈 값으로 접는다).

use crate::env::Env;
use crate::fs::{is_absent, read_text, FsError};
use crate::git::{GitError, GitRunner, BOARD_GIT_TIMEOUT};
use crate::paths::{display, leases_file, SlotValueError};
use crate::pool_store::read_records;
use crate::stores::local_config;
use pm_core::conf_schema;
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_core::identity_args::{
    identity_coordinates, normalize_slot_value, resolve_workspace_rows, row_slot_numbers, slot_number_for_repo, slot_path_name, Identity,
    RecordStatus, SlotPathResolution, SlotPathStatus, Workspace, WorkspaceResolutionError,
};
use pm_core::worktree_records::SlotResolutionError;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use pm_pycompat::pyjson::{loads, py_str_or_empty, py_str_value, py_truthy, JValue, JsonError, JsonErrorKind};
use std::collections::BTreeMap;
use std::path::Path;

/// 대여 기록 형식 실패와 Rust 판만 읽지 못하는 글의 엔진 오류 이름(Rust 판에만 있는 오류).
const LEASE_RECORD_ERROR: &str = "대여 기록";
/// 겹침 깊이 초과의 엔진 오류 이름 — Python 이 자기 한계에서 내는 것과 같은 이름(리뷰 기록 블록과 같다).
const TOO_DEEP_ERROR: &str = "깊이 초과";
/// `git config user.email` 이 키 없음으로 끝날 때의 종료 코드.
const GIT_CONFIG_KEY_ABSENT: i32 = 1;
/// `git config user.email` 이 0·1 밖으로 끝났을 때의 엔진 오류 이름(Rust 판에만 있는 오류).
const GIT_CONFIG_ERROR: &str = "git 설정";

/// 대여 기록 읽기 실패.
#[derive(Debug)]
pub enum LeaseReadError {
    /// 없음·중간이 폴더 아님 밖의 OS 오류, UTF-8 이 아닌 글.
    Fs(FsError),
    /// Python 도 읽지 못하는 글 — JSON 디코드 오류(CPython 글), 최상위가 객체가 아님, `leases` 가 배열이 아님,
    /// `leased` 행의 참인 session 이 글이 아님.
    Format { path: String, detail: String },
    /// Rust 판만 읽지 못하는 글 — 겹침 깊이 128 초과, 짝 없는 대리 코드.
    Unsupported { path: String, error: JsonError },
}

impl LeaseReadError {
    pub fn type_name(&self) -> &'static str {
        match self {
            LeaseReadError::Fs(error) => error.type_name(),
            LeaseReadError::Format { .. } => LEASE_RECORD_ERROR,
            LeaseReadError::Unsupported { error, .. } => match error.kind {
                JsonErrorKind::TooDeep => TOO_DEEP_ERROR,
                JsonErrorKind::LoneSurrogate | JsonErrorKind::Invalid => LEASE_RECORD_ERROR,
            },
        }
    }
}

impl std::fmt::Display for LeaseReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LeaseReadError::Fs(error) => write!(f, "{error}"),
            LeaseReadError::Format { path, detail } => write!(f, "대여 기록 형식 오류: {path}: {detail}"),
            LeaseReadError::Unsupported { path, error } => write!(f, "대여 기록을 읽지 못했다: {path}: {error}"),
        }
    }
}

impl From<LeaseReadError> for EngineError {
    fn from(error: LeaseReadError) -> Self {
        match error {
            LeaseReadError::Fs(error) => error.into(),
            other => EngineError::new(other.type_name(), other.to_string()),
        }
    }
}

/// 대여 기록 최상위 객체의 키·값(순서 그대로). 파일이 없으면 None. `_read_records_raw_strict` 와 `_load_lease_rows` 의 읽기 몫.
pub(crate) fn load_lease_record(path: &Path) -> Result<Option<Vec<(String, JValue)>>, LeaseReadError> {
    let text = match read_text(path) {
        Ok(text) => text,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(None),
        Err(error) => return Err(LeaseReadError::Fs(error)),
    };
    let shown = display(path);
    let data = loads(&text).map_err(|error| match error.kind {
        JsonErrorKind::Invalid => LeaseReadError::Format { path: shown.clone(), detail: error.message },
        JsonErrorKind::TooDeep | JsonErrorKind::LoneSurrogate => LeaseReadError::Unsupported { path: shown.clone(), error },
    })?;
    match data {
        JValue::Obj(top) => Ok(Some(top)),
        _ => Err(LeaseReadError::Format { path: shown, detail: "최상위 값이 객체가 아니다".into() }),
    }
}

/// `_load_lease_rows(leases_file)` — `leases` 배열의 행(거르지 않는다). 파일이 없으면 None, `leases` 키가 없으면 빈 목록.
pub fn load_lease_rows(path: &Path) -> Result<Option<Vec<JValue>>, LeaseReadError> {
    let Some(top) = load_lease_record(path)? else { return Ok(None) };
    match top.into_iter().find(|(key, _)| key == "leases").map(|(_, value)| value) {
        None => Ok(Some(Vec::new())),
        Some(JValue::Arr(rows)) => Ok(Some(rows)),
        Some(_) => Err(LeaseReadError::Format { path: display(path), detail: "leases 가 배열이 아니다".into() }),
    }
}

/// `leased_sessions(leases_file)` — `state` 가 정확히 `"leased"` 인 행의 비지 않은 session. 파일이 없으면 빈 목록.
/// 참인 session 이 글이 아니면 형식 오류다(Python 판은 그 값을 그대로 세션으로 돌려준다).
pub fn leased_sessions(path: &Path) -> Result<Vec<String>, LeaseReadError> {
    let Some(rows) = load_lease_rows(path)? else { return Ok(Vec::new()) };
    let mut sessions = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        if row.get("state") != Some(&JValue::Str("leased".into())) {
            continue;
        }
        match row.get("session") {
            Some(JValue::Str(session)) if !session.is_empty() => sessions.push(session.clone()),
            Some(value) if py_truthy(value) => {
                return Err(LeaseReadError::Format {
                    path: display(path),
                    detail: format!("leases[{index}].session 이 글이 아니다"),
                })
            }
            _ => {}
        }
    }
    Ok(sessions)
}

/// `session_name(home, override)` — 비지 않은 override > `PM_SESSION_NAME` > `CLAUDE_SESSION_NAME` > 대여 기록의
/// leased 행이 정확히 하나면 그 session > None.
pub fn session_name(home: &Home, env: &Env, override_: Option<&str>) -> Result<Option<String>, EngineError> {
    if let Some(value) = override_.filter(|value| !value.is_empty()) {
        return Ok(Some(value.to_string()));
    }
    for key in ["PM_SESSION_NAME", "CLAUDE_SESSION_NAME"] {
        if let Some(value) = env.get(key)?.filter(|value| !value.is_empty()) {
            // 하네스가 물려준 환경은 이름을 바꾼 뒤에도 옛 이름이다. 읽지 못하는 기록은 그것을 쓰는 명령이 말한다.
            return Ok(Some(read_records(home).map_or_else(|_| value.to_string(), |records| records.task_now(value).to_string())));
        }
    }
    let leased = leased_sessions(&leases_file(home))?;
    Ok(if leased.len() == 1 { leased.into_iter().next() } else { None })
}

/// `_git_config_email(home)` — `git -C <홈 뿌리> config user.email`. git 이 없거나(PATH 에 없음, 찾은 뒤 사라짐) 키가 없으면
/// (종료 코드 1) None, 값이 비면 None. 그 밖의 종료 코드와 실행 실패(시간 초과 등)는 엔진 오류다.
pub fn git_config_email(home: &Home, git: &dyn GitRunner) -> Result<Option<String>, EngineError> {
    let output = match git.run(&home.root, &["config", "user.email"], &[], Some(BOARD_GIT_TIMEOUT)) {
        Ok(output) => output,
        Err(GitError::Missing) => return Ok(None),
        Err(GitError::Spawn { error, .. }) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    match output.code {
        0 => Ok(Some(py_strip(&output.stdout).to_string()).filter(|email| !email.is_empty())),
        GIT_CONFIG_KEY_ABSENT => Ok(None),
        code => {
            let error = EngineError::new(
                GIT_CONFIG_ERROR,
                format!("git config user.email 이 종료 코드 {code} 으로 끝났다 (폴더: {})", display(&home.root)),
            );
            let cause = py_strip(&output.stderr);
            Err(if cause.is_empty() { error } else { error.caused_by(cause) })
        }
    }
}

/// `user_name(home, override)` — 비지 않은 override > local.conf 의 비지 않은 `identity.user` > `git config user.email` > None.
pub fn user_name(home: &Home, git: &dyn GitRunner, override_: Option<&str>) -> Result<Option<String>, EngineError> {
    if let Some(value) = override_.filter(|value| !value.is_empty()) {
        return Ok(Some(value.to_string()));
    }
    let conf = local_config(home)?;
    if let Some(user) = conf_schema::get(&conf, "identity.user").filter(|user| !user.is_empty()) {
        return Ok(Some(user.to_string()));
    }
    git_config_email(home, git)
}

/// `identity_tag(home, session_override, user_override)` — `<user>/<pm>`, user 미상이면 `<pm>`, pm 미상이면 user.
pub fn identity_tag(
    home: &Home,
    env: &Env,
    git: &dyn GitRunner,
    session_override: Option<&str>,
    user_override: Option<&str>,
) -> Result<Option<String>, EngineError> {
    let pm = session_name(home, env, session_override)?;
    let user = user_name(home, git, user_override)?;
    Ok(match (pm, user) {
        (None, user) => user,
        (Some(pm), Some(user)) => Some(format!("{user}/{pm}")),
        (Some(pm), None) => Some(pm),
    })
}

/// `_CODEX_HARNESS_SESSION_MARKERS` — 값이 비지 않으면 Codex 하네스 안이다.
const CODEX_HARNESS_SESSION_MARKERS: [&str; 2] = ["CODEX_THREAD_ID", "CODEX_CI"];
/// Codex 의 스킬 진입 접두와 그 밖(slash)의 접두.
const CODEX_SKILL_PREFIX: &str = "$";
const SLASH_SKILL_PREFIX: &str = "/";

/// `_runtime_skill_entry_prefix()` — Codex 표지 변수 가운데 비지 않은 값이 있으면 `$`, 아니면 `/`.
pub fn runtime_skill_entry_prefix(env: &Env) -> &'static str {
    let codex = CODEX_HARNESS_SESSION_MARKERS.iter().any(|key| env.get_os(key).is_some_and(|value| !value.is_empty()));
    if codex { CODEX_SKILL_PREFIX } else { SLASH_SKILL_PREFIX }
}

/// `_runtime_skill_entry(skill)` — 사용자에게 보일 이 하네스의 PM 스킬 호출 표기.
pub fn runtime_skill_entry(env: &Env, skill: &str) -> String {
    format!("{}{skill}", runtime_skill_entry_prefix(env))
}

/// 객체 행만(Python `isinstance(row, dict)`).
fn object_rows(rows: Vec<JValue>) -> Vec<JValue> {
    rows.into_iter().filter(|row| matches!(row, JValue::Obj(_))).collect()
}

/// `_read_lease_rows_status(leases_file)` — 파일이 없으면 (Missing, 빈 목록), 읽으면 (Ok, 객체 행). 읽기·형식 실패는 오류다
/// (Python 판의 `ledger-unreadable` 상태가 없다).
pub fn read_lease_rows_status(path: &Path) -> Result<(RecordStatus, Vec<JValue>), LeaseReadError> {
    Ok(match load_lease_rows(path)? {
        None => (RecordStatus::Missing, Vec::new()),
        Some(rows) => (RecordStatus::Ok, object_rows(rows)),
    })
}

/// `_lease_dict_rows(leases_file)` — 객체 행만. 파일이 없으면 빈 목록, 읽기·형식 실패는 오류다.
pub fn lease_dict_rows(path: &Path) -> Result<Vec<JValue>, LeaseReadError> {
    Ok(load_lease_rows(path)?.map(object_rows).unwrap_or_default())
}

/// `resolve_task_workspace` 실패 — 해소 거절(`[중단]`)과 대여 기록 읽기 실패(엔진 오류), 번호 넘침 같은 엔진 오류.
#[derive(Debug)]
pub enum WorkspaceLookupError {
    Resolution(WorkspaceResolutionError),
    Read(LeaseReadError),
    Engine(EngineError),
}

/// `resolve_task_workspace(identity, leases_file)` — task 보유 집합과 명시 repo/slot 좌표를 조인한다. 대여 기록 읽기 실패는
/// 엔진 오류다(Python 판의 `ledger-unreadable` 거절 갈래가 없다, 다른 동작 6).
pub fn resolve_task_workspace(identity: &Identity, leases_file: &Path, env: &Env) -> Result<Workspace, WorkspaceLookupError> {
    let (status, rows) = read_lease_rows_status(leases_file).map_err(WorkspaceLookupError::Read)?;
    let skill = runtime_skill_entry(env, "pm-env");
    resolve_workspace_rows(identity, status, &rows, &display(leases_file), &skill)
        .map_err(WorkspaceLookupError::Engine)?
        .map_err(WorkspaceLookupError::Resolution)
}

/// 명령 처음에 한 번 읽은 대여 기록의 `leases` 행(파일이 없으면 None). 손상은 읽을 때 오류로 끝나 쓰기 전에 드러난다.
/// Python 은 같은 기록을 쓰기 뒤에 여러 번 실패 열기로 읽는다(다른 동작 4·5·6).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LeaseRows(pub Option<Vec<JValue>>);

impl LeaseRows {
    /// 객체 행만(`_lease_dict_rows`).
    pub fn dict_rows(&self) -> impl Iterator<Item = &JValue> {
        self.0.iter().flatten().filter(|row| matches!(row, JValue::Obj(_)))
    }

    /// 기록 파일이 있었는가.
    pub fn present(&self) -> bool {
        self.0.is_some()
    }
}

/// 대여 기록 `leases` 행을 한 번 읽는다 — 파일이 없으면 빈 기록, 그 밖의 읽기·형식 실패는 오류.
pub fn read_lease_rows_once(home: &Home) -> Result<LeaseRows, LeaseReadError> {
    Ok(LeaseRows(load_lease_rows(&leases_file(home))?))
}

/// `task_prefix(name, leases_file)` — `tasks` 에서 그 이름 task 의 접두(빈 글·null 은 None). 파일이 없으면 None, 손상은 오류
/// (Python 은 None 으로 접는다, 다른 동작 4).
pub fn task_prefix(home: &Home, name: &str) -> Result<Option<String>, LeaseReadError> {
    let tasks = crate::pool_store::read_tasks(home)?;
    Ok(tasks.into_iter().find(|task| task.name == name).and_then(|task| task.prefix).filter(|prefix| !prefix.is_empty()))
}

/// `session_coordinates(session, leases_file)` — 그 session 을 가진 행의 좌표 `(repo, 번호)`, 행이 없으면 이름 나누기.
pub fn session_coordinates(rows: &LeaseRows, session: Option<&str>) -> Result<(Option<String>, Option<u64>), EngineError> {
    let Some(session) = session.filter(|session| !session.is_empty()) else { return Ok((None, None)) };
    let matching: Vec<JValue> =
        rows.dict_rows().filter(|row| row.get("session").and_then(JValue::as_str) == Some(session)).cloned().collect();
    identity_coordinates(session, &matching)
}

/// `repo_slot_state_counts(repo, leases_file)` — 그 저장소 행을 `state` 값별로 센다(없거나 빈 글·글 아님은 `leased`).
/// 기록 파일이 없으면 None(슬롯 줄을 내지 않는다).
pub fn repo_slot_state_counts(rows: &LeaseRows, repo: &str) -> Option<BTreeMap<String, usize>> {
    rows.present().then(|| {
        let mut counts = BTreeMap::new();
        for row in rows.dict_rows().filter(|row| row.get("repo").and_then(JValue::as_str) == Some(repo)) {
            let state = row.get("state").and_then(JValue::as_str).filter(|state| !state.is_empty()).unwrap_or("leased");
            *counts.entry(state.to_string()).or_insert(0) += 1;
        }
        counts
    })
}

// ── 대여 기록의 작업 트리 후보 (R4-03, Python `_registered_worktrees`) ────────────────

/// `_registered_worktrees(pm_home)` — 대여 기록 행의 슬롯 가운데 폴더와 `.git` 이 있는 것(링크를 푼 경로, 차례대로·중복 없음).
/// 대여 기록이 없으면 빈 목록, 읽기·형식 실패는 `TargetRepoResolutionError`(Python 글 셋)다. 폴더가 없는 슬롯은 뺀다. 폴더는
/// 있는데 `.git` 이 없는 슬롯은 조용히 빼지 않고 엔진 오류다(R3-04 `slot_worktree` 의 글, 그 폴더에서 git 을 부르지 않는다).
pub fn registered_worktrees(pm_home: &Path) -> Result<Vec<std::path::PathBuf>, crate::paths::PathError> {
    use crate::paths::{PathError, TargetRepoResolutionError};
    let records = pm_home.join(".project_manager").join(".local").join("worktree-leases.json");
    let shown = display(&records);
    let refused = |text: String| PathError::TargetRepo(TargetRepoResolutionError(text));
    let text = match read_text(&records) {
        Ok(text) => text,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(Vec::new()),
        Err(error) => return Err(refused(format!("슬롯 대여 기록 파일 읽기 실패: {shown} ({error})"))),
    };
    let data = loads(&text).map_err(|error| refused(format!("슬롯 대여 기록 파일 읽기 실패: {shown} ({})", error.message)))?;
    let Some(JValue::Arr(rows)) = data.get("leases") else {
        return Err(refused(format!("슬롯 대여 기록 파일 형식 오류: {shown}")));
    };
    let mut found = std::collections::BTreeSet::new();
    for (index, row) in rows.iter().enumerate() {
        let Some(JValue::Str(slot)) = row.get("slot") else {
            return Err(refused(format!("슬롯 대여 기록 파일 leases[{index}] 형식 오류: {shown}")));
        };
        let candidate = crate::paths::resolve_from_process(&pm_home.join(slot))?;
        if !crate::fs::is_dir(&candidate).map_err(EngineError::from)? {
            continue;
        }
        if !crate::board_git::path_exists(&candidate.join(crate::repo_coordinates::SLOT_GIT_MARKER)).map_err(EngineError::from)? {
            return Err(EngineError::new("실행 오류", crate::repo_coordinates::slot_without_git_detail(slot, &candidate)).into());
        }
        found.insert(candidate);
    }
    Ok(found.into_iter().collect())
}

/// 대여 행이 활성(leased)인가 — `state` 키가 없으면 활성(Python `row.get("state", "leased") == "leased"`).
fn row_is_active(row: &JValue) -> bool {
    match row.get("state") {
        None => true,
        Some(JValue::Str(state)) => state == LEASED_STATE,
        Some(_) => false,
    }
}

fn row_repo_is(row: &JValue, repo: &str) -> bool {
    matches!(row.get("repo"), Some(JValue::Str(found)) if found == repo)
}

/// 대여 행 보유 상태.
const LEASED_STATE: &str = "leased";

/// `slot_path_resolution(repo, number, leases_file)` — `repo` 의 슬롯 번호 `number` 를 점유한 활성 행의 slot 경로 값과 판정.
/// 번호 점유는 `_row_slot_numbers`(경로 값 ∪ session 값). 같은 번호를 서로 다른 경로가 주장하면 `Conflict`. 대여 기록 읽기·
/// 형식 실패는 오류다(Python 의 "읽을 수 없음" 판정이 없다).
pub fn slot_path_resolution(repo: &str, number: u64, leases_file: &Path) -> Result<SlotPathResolution, EngineError> {
    let (status, rows) = read_lease_rows_status(leases_file).map_err(EngineError::from)?;
    if status == RecordStatus::Missing {
        return Ok(SlotPathResolution {
            status: SlotPathStatus::RecordMissing,
            path: None,
            detail: format!("슬롯 대여 기록을 읽을 수 없다({})", display(leases_file)),
        });
    }
    let mut slots = std::collections::BTreeSet::new();
    for row in rows.iter().filter(|row| row_repo_is(row, repo) && row_is_active(row)) {
        if row_slot_numbers(repo, row.get("slot"), row.get("session"))?.contains(&number) {
            let slot = normalize_slot_value(&py_str_or_empty(row.get("slot")));
            if !slot.is_empty() {
                slots.insert(slot);
            }
        }
    }
    let quoted = py_repr_str(repo);
    Ok(match slots.len() {
        1 => SlotPathResolution { status: SlotPathStatus::Ok, path: slots.into_iter().next(), detail: String::new() },
        0 => SlotPathResolution {
            status: SlotPathStatus::RowAbsent,
            path: None,
            detail: format!("repo {quoted} 의 활성 행 중 슬롯 번호 {number} 를 점유한 행이 없다"),
        },
        count => SlotPathResolution {
            status: SlotPathStatus::Conflict,
            path: None,
            detail: format!(
                "repo {quoted} 슬롯 번호 {number} 를 서로 다른 경로 {count}개({})가 주장한다 — 기록이 서로 어긋나 임의로 고르지 않는다",
                slots.into_iter().collect::<Vec<_>>().join(", ")
            ),
        },
    })
}

/// `resolve_actor_workspace(repo, leases_file)` — `repo` 의 활성 슬롯이 하나면 그 행(정체성은 행의 session, 경로는 행의 slot).
/// 활성 슬롯이 없거나 대여 기록 파일이 없으면 None. 둘 이상이거나 같은 슬롯 행들의 session 이 서로 다르면 거절. 대여 기록
/// 읽기·형식 실패는 엔진 오류다(Python 은 None, 설계 W8).
pub fn resolve_actor_workspace(repo: &str, leases_file: &Path) -> Result<Option<Workspace>, SlotValueError> {
    let mut by_slot: Vec<(String, Vec<JValue>)> = Vec::new();
    for row in lease_dict_rows(leases_file).map_err(EngineError::from)?.into_iter().filter(|row| row_repo_is(row, repo) && row_is_active(row)) {
        let slot = normalize_slot_value(&py_str_or_empty(row.get("slot")));
        if slot.is_empty() {
            continue;
        }
        match by_slot.iter_mut().find(|(known, _)| *known == slot) {
            Some((_, rows)) => rows.push(row),
            None => by_slot.push((slot, vec![row])),
        }
    }
    let quoted = py_repr_str(repo);
    if by_slot.len() > 1 {
        let mut keyed = Vec::new();
        for (slot, _) in &by_slot {
            keyed.push((slot_number_for_repo(repo, &slot_path_name(slot))?.unwrap_or(0), slot.clone()));
        }
        keyed.sort();
        let listing: Vec<String> = keyed.into_iter().map(|(_, slot)| slot).collect();
        return Err(SlotValueError::Refused(SlotResolutionError(format!(
            "repo {quoted} 활성 슬롯 {}개({}) 중 하나로 특정할 수 없다 — `--slot <N>` 으로 명시하라.",
            by_slot.len(),
            listing.join(", ")
        ))));
    }
    let Some((_, rows)) = by_slot.into_iter().next() else { return Ok(None) };
    let mut sessions: Vec<String> = rows.iter().map(|row| py_repr_str(&py_str_or_empty(row.get("session")))).collect();
    sessions.sort();
    sessions.dedup();
    if sessions.len() > 1 {
        return Err(SlotValueError::Refused(SlotResolutionError(format!(
            "repo {quoted} 슬롯 {} 에 session 이 서로 다른 기록 행이 {}개({}) — 기록이 서로 어긋나 임의로 고르지 않는다. `--slot <N>` 으로 \
             명시하거나 슬롯 대여 기록을 정리하라.",
            json_repr(rows[0].get("slot")),
            sessions.len(),
            sessions.join(", ")
        ))));
    }
    let row = &rows[0];
    let repo_value = match row.get("repo") {
        Some(value) if py_truthy(value) => py_str_value(Some(value)),
        _ => repo.to_string(),
    };
    Ok(Some(Workspace {
        slot: py_str_value(row.get("slot")),
        repo: Some(repo_value),
        session: row.get("session").filter(|value| py_truthy(value)).map(|value| py_str_value(Some(value))),
        readonly: matches!(row.get("role"), Some(JValue::Str(role)) if role == "readonly"),
    }))
}

/// 대여 행 값의 Python `repr`(글이면 따옴표 꼴, 그 밖은 `str`).
fn json_repr(value: Option<&JValue>) -> String {
    match value {
        Some(JValue::Str(text)) => py_repr_str(text),
        other => py_str_value(other),
    }
}

// ── 슬롯 주인 (R4-06, Python `app/hooks.py` 의 `_slot_record_rows`·`slot_containing`) ──────────────────

/// 위임 하네스에 슬롯 주인 task 를 실어 보내는 환경 변수(슬롯 쓰기 가드가 세션 ID 대신 이 값으로 판정한다).
pub const SLOT_WRITE_DELEGATE_TASK_ENV: &str = "PM_DELEGATE_TASK";
/// 슬롯 폴더 뿌리(`<PM 홈>/work/<repo>_<N>`).
const SLOT_ROOT_DIRNAME: &str = "work";

/// PM 홈 뿌리의 대여 기록 자리(`<PM 홈>/.project_manager/.local/worktree-leases.json`).
fn slot_records_path(pm_home: &Path) -> std::path::PathBuf {
    pm_home.join(".project_manager").join(".local").join("worktree-leases.json")
}

/// `_slot_record_rows(pm_home)` — 대여 기록(`records`)의 (leases 행, sessions 행). `leases` 가 배열이 아니거나 `sessions`(없으면 빈
/// 목록)가 배열이 아니거나 객체가 아닌 행이 있으면 형식 오류다(빈 기록으로 흘려 쓰기를 통과시키지 않는다. Python 판은 객체가 아닌
/// 행을 걸러 그 슬롯의 주인 판정이 꺼졌다, R7-02 D2). 파일이 없으면 OS 오류다(부르는 쪽이 먼저 있음을 본다).
pub fn slot_record_rows(records: &Path) -> Result<(Vec<JValue>, Vec<JValue>), LeaseReadError> {
    let shown = display(records);
    let not_lists = || LeaseReadError::Format { path: shown.clone(), detail: "leases·sessions 가 list 가 아니다".into() };
    let top = load_lease_record(records)?.ok_or_else(|| {
        LeaseReadError::Fs(FsError::io(std::io::Error::from(std::io::ErrorKind::NotFound), records))
    })?;
    let field = |name: &str| top.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone());
    let (Some(JValue::Arr(leases)), Some(JValue::Arr(sessions))) = (field("leases"), field("sessions").or(Some(JValue::Arr(Vec::new())))) else {
        return Err(not_lists());
    };
    for (name, rows) in [("leases", &leases), ("sessions", &sessions)] {
        if let Some(index) = rows.iter().position(|row| !matches!(row, JValue::Obj(_))) {
            return Err(LeaseReadError::Format { path: shown.clone(), detail: format!("{name}[{index}] 이 객체가 아니다") });
        }
    }
    Ok((leases, sessions))
}

/// `repo_slot_numbers(repo, leases_file)` — `repo` 의 활성(`state` 가 `"leased"` 이거나 없음) 행이 점유한 슬롯 번호(경로 값과
/// session 값, 정렬, 겹침 없음). 파일이 없으면 None, 활성 행이 없으면 빈 목록. 깨진 JSON·형식 오류·객체가 아닌 행은 오류다(Python
/// 판은 None, R7-02 D2).
pub fn repo_slot_numbers(repo: &str, leases_file: &Path) -> Result<Option<Vec<u64>>, EngineError> {
    let Some(rows) = load_lease_rows(leases_file)? else { return Ok(None) };
    let mut numbers = std::collections::BTreeSet::new();
    for (index, row) in rows.iter().enumerate() {
        if !matches!(row, JValue::Obj(_)) {
            return Err(LeaseReadError::Format { path: display(leases_file), detail: format!("leases[{index}] 이 객체가 아니다") }.into());
        }
        if row.get("repo").and_then(JValue::as_str) != Some(repo) {
            continue;
        }
        if row.get("state").is_some_and(|state| state.as_str() != Some("leased")) {
            continue;
        }
        numbers.extend(row_slot_numbers(repo, row.get("slot"), row.get("session"))?);
    }
    Ok(Some(numbers.into_iter().collect()))
}

/// `slot_containing(pm_home, path)` — `pm_home` 의 슬롯 가운데 `path` 를 담은 것의 (대여 기록 행, 세션 행들). 슬롯 밖이거나 대여
/// 기록이 없거나 그 슬롯 행이 없으면 None. 두 경로는 실경로로 견준다. `path` 는 절대 경로다(부르는 쪽의 작업 폴더).
pub fn slot_containing(pm_home: &Path, path: &Path) -> Result<Option<(JValue, Vec<JValue>)>, LeaseReadError> {
    let resolved = crate::paths::resolve_lenient(path).map_err(|error| LeaseReadError::Format { path: display(path), detail: error.detail })?;
    let work = pm_home.join(SLOT_ROOT_DIRNAME);
    let work = crate::paths::resolve_lenient(&work).map_err(|error| LeaseReadError::Format { path: display(&work), detail: error.detail })?;
    let Ok(relative) = resolved.strip_prefix(&work) else { return Ok(None) };
    let Some(first) = relative.components().next() else { return Ok(None) };
    let records = slot_records_path(pm_home);
    if !crate::fs::is_file(&records).map_err(LeaseReadError::Fs)? {
        return Ok(None);
    }
    let (leases, sessions) = slot_record_rows(&records)?;
    let key = format!("{SLOT_ROOT_DIRNAME}/{}", first.as_os_str().to_string_lossy());
    let row = leases.into_iter().find(|row| row.get("slot").and_then(JValue::as_str) == Some(key.as_str()));
    Ok(row.map(|row| (row, sessions)))
}

/// `_delegate_task_env(home, cwd)` — `cwd` 가 task 가 잡은(`leased`, 행의 session 이 task 이름인) 슬롯이면 그 task 이름. 슬롯 밖이거나
/// 대여되지 않은 슬롯이면 None(그 위임의 슬롯 쓰기는 가드가 거부한다).
pub fn slot_owner_task(pm_home: &Path, cwd: &Path) -> Result<Option<String>, LeaseReadError> {
    let Some((row, _)) = slot_containing(pm_home, cwd)? else { return Ok(None) };
    if row.get("state").and_then(JValue::as_str) != Some("leased") {
        return Ok(None);
    }
    // 참인 session 이 글이 아니면 task 대조 앞에서 형식 오류다(`leased_sessions` 와 같은 규칙). 거짓 값은 주인 없음.
    let owner = match row.get("session") {
        Some(JValue::Str(name)) => name,
        Some(other) if py_truthy(other) => {
            return Err(LeaseReadError::Format { path: display(&slot_records_path(pm_home)), detail: format!("슬롯 session 이 글이 아니다: {other:?}") })
        }
        _ => return Ok(None),
    };
    let registered = load_lease_record(&slot_records_path(pm_home))?.unwrap_or_default().into_iter().any(|(key, value)| {
        let named = |task: &JValue| task.get("name").and_then(JValue::as_str) == Some(owner.as_str());
        key == "tasks" && matches!(&value, JValue::Arr(tasks) if tasks.iter().any(named))
    });
    Ok(registered.then(|| owner.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::scripted::{ok, ScriptedGit};
    use crate::git::RealGit;
    use crate::paths::home_at;
    use crate::tempdir::TempDir;
    use std::path::PathBuf;

    /// 슬롯 주인 판정 시험의 PM 홈 — 슬롯 넷(대여+task 있음, 쉼, 읽기 전용 대여·session 없음, 대여+session 만 task 이름).
    fn slot_owner_home(d: &TempDir) -> PathBuf {
        let root = d.path().join("pm");
        for slot in ["app_1", "app_2", "app_3", "app_4/src", "app_5"] {
            std::fs::create_dir_all(root.join("work").join(slot)).unwrap();
        }
        let records = root.join(".project_manager/.local/worktree-leases.json");
        std::fs::create_dir_all(records.parent().unwrap()).unwrap();
        std::fs::write(
            &records,
            r#"{"leases": [
                {"slot": "work/app_1", "repo": "app", "session": "alpha", "state": "leased"},
                {"slot": "work/app_2", "repo": "app", "session": "", "state": "idle"},
                {"slot": "work/app_3", "repo": "app", "session": "", "state": "leased", "role": "readonly"},
                {"slot": "work/app_4", "repo": "app", "session": "beta", "state": "leased"},
                {"slot": "work/app_5", "repo": "app", "session": "alpha", "state": "idle"}],
              "tasks": [{"name": "alpha"}, {"name": "beta"}],
              "sessions": [{"name": "pm", "task": "alpha", "session": "S-alpha"}, {"name": "pm", "task": "beta", "session": ""}]}"#,
        )
        .unwrap();
        root
    }

    /// Python `test_delegate_env_names_the_task_that_holds_the_slot` 의 판정 몫(위임 CLI 종단은 R4-09) — 대여된 슬롯과 그 하위는
    /// 주인 task, 쉬는 슬롯과 PM 홈 뿌리는 없음(S15).
    #[test]
    fn slot_containing_names_the_task_that_holds_the_slot() {
        let d = TempDir::new();
        let root = slot_owner_home(&d);
        assert_eq!(slot_owner_task(&root, &root.join("work/app_1")).unwrap().as_deref(), Some("alpha"));
        assert_eq!(slot_owner_task(&root, &root.join("work/app_4/src")).unwrap().as_deref(), Some("beta"));
        assert_eq!(slot_owner_task(&root, &root.join("work/app_2")).unwrap(), None);
        assert_eq!(slot_owner_task(&root, &root.join("work/app_3")).unwrap(), None);
        assert_eq!(slot_owner_task(&root, &root.join("work/app_5")).unwrap(), None, "task 이름이 남았어도 대여되지 않은 슬롯");
        assert_eq!(slot_owner_task(&root, &root).unwrap(), None);
        assert!(slot_containing(&root, &root.join("work")).unwrap().is_none(), "work 폴더 자신은 슬롯이 아니다");
        let (row, sessions) = slot_containing(&root, &root.join("work/app_2")).unwrap().unwrap();
        assert_eq!(row.get("state").and_then(JValue::as_str), Some("idle"));
        assert_eq!(sessions.len(), 2);
    }

    /// 대여된 슬롯 행의 참인 session 이 글이 아니면 같은 값의 task 가 없어도 형식 오류다. 거짓 값(null, 빈 글)은 주인 없음.
    #[test]
    fn slot_owner_task_rejects_a_leased_row_whose_session_is_not_text() {
        let d = TempDir::new();
        let root = slot_owner_home(&d);
        let records = root.join(".project_manager/.local/worktree-leases.json");
        let body = |session: &str| format!(r#"{{"leases": [{{"slot": "work/app_1", "repo": "app", "session": {session}, "state": "leased"}}], "tasks": [{{"name": "t1"}}]}}"#);
        for session in ["5", r#"["t1"]"#, "true"] {
            std::fs::write(&records, body(session)).unwrap();
            let error = slot_owner_task(&root, &root.join("work/app_1")).unwrap_err();
            assert!(matches!(error, LeaseReadError::Format { ref detail, .. } if detail.starts_with("슬롯 session 이 글이 아니다")), "{session}: {error}");
        }
        for session in ["null", r#""""#] {
            std::fs::write(&records, body(session)).unwrap();
            assert_eq!(slot_owner_task(&root, &root.join("work/app_1")).unwrap(), None, "{session}");
        }
    }

    /// 대여 기록이 없으면 슬롯이 없다. `leases`·`sessions` 가 배열이 아니면 빈 기록으로 읽지 않고 형식 오류다.
    #[test]
    fn slot_containing_rejects_a_record_whose_lists_are_not_lists() {
        let d = TempDir::new();
        let root = slot_owner_home(&d);
        let records = root.join(".project_manager/.local/worktree-leases.json");
        for body in [r#"{"leases": {}, "sessions": []}"#, r#"{"sessions": []}"#, r#"{"leases": [], "sessions": "x"}"#, "[]"] {
            std::fs::write(&records, body).unwrap();
            let error = slot_containing(&root, &root.join("work/app_1")).unwrap_err();
            assert!(matches!(error, LeaseReadError::Format { .. }), "{body}: {error}");
        }
        std::fs::write(&records, r#"{"leases": [{"slot": "work/app_1", "session": "alpha", "state": "leased"}]}"#).unwrap();
        assert_eq!(slot_owner_task(&root, &root.join("work/app_1")).unwrap(), None, "tasks 가 없으면 빈 목록");
        std::fs::remove_file(&records).unwrap();
        assert!(slot_containing(&root, &root.join("work/app_1")).unwrap().is_none());
    }

    const EMAIL_ARGV: [&str; 2] = ["config", "user.email"];

    fn record(text: &[u8]) -> (TempDir, PathBuf) {
        let d = TempDir::new();
        let p = d.path().join("worktree-leases.json");
        std::fs::write(&p, text).unwrap();
        (d, p)
    }

    fn rows_json(rows: &[&str]) -> Vec<u8> {
        format!("{{\"leases\": [{}]}}", rows.join(", ")).into_bytes()
    }

    /// 홈 하나(local.conf 내용, 대여 기록 바이트). None 이면 그 파일을 두지 않는다.
    fn home_with(conf: Option<&str>, leases: Option<&[u8]>) -> (TempDir, Home) {
        let d = TempDir::new();
        std::fs::create_dir_all(d.path().join(".project_manager/.local")).unwrap();
        let home = home_at(d.path(), None, None).unwrap();
        if let Some(conf) = conf {
            std::fs::write(&home.local_conf, conf).unwrap();
        }
        if let Some(leases) = leases {
            std::fs::write(leases_file(&home), leases).unwrap();
        }
        (d, home)
    }

    fn no_env() -> Env {
        Env::from_pairs(Vec::<(String, String)>::new())
    }

    fn email(answer: Result<crate::git::GitOutput, GitError>) -> ScriptedGit {
        let answer = std::cell::RefCell::new(Some(answer));
        ScriptedGit::new().answer(&EMAIL_ARGV, move || answer.borrow_mut().take().expect("한 번만 부른다"))
    }

    // ── test_identity_args.py 의 leased_sessions_* (옮김 4, 바꿔 옮김 2) ──

    #[test]
    fn leased_sessions_returns_only_leased_state() {
        let (_d, p) = record(&rows_json(&[
            r#"{"slot": "work/A_1", "repo": "A", "session": "A_1", "state": "leased"}"#,
            r#"{"slot": "work/A_2", "repo": "A", "session": "A_2", "state": "idle"}"#,
            r#"{"slot": "work/B_1", "repo": "B", "session": "B_1", "state": "leased"}"#,
        ]));
        assert_eq!(leased_sessions(&p).unwrap(), ["A_1", "B_1"]);
    }

    #[test]
    fn leased_sessions_excludes_empty_or_missing_session() {
        let (_d, p) = record(&rows_json(&[
            r#"{"slot": "work/A_1", "repo": "A", "session": "", "state": "leased"}"#,
            r#"{"slot": "work/A_2", "repo": "A", "state": "leased"}"#,
            r#"{"slot": "work/A_3", "repo": "A", "session": null, "state": "leased"}"#,
        ]));
        assert_eq!(leased_sessions(&p).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn leased_sessions_missing_state_key_is_excluded() {
        let (_d, p) = record(&rows_json(&[r#"{"slot": "work/A_1", "repo": "A", "session": "A_1"}"#]));
        assert_eq!(leased_sessions(&p).unwrap(), Vec::<String>::new());
        let (_d, p) = record(&rows_json(&[r#"{"session": "A_1", "state": "LEASED"}"#, "1", "\"x\"", "null"]));
        assert_eq!(leased_sessions(&p).unwrap(), Vec::<String>::new(), "대문자 state 와 객체 아닌 행");
    }

    #[test]
    fn leased_sessions_missing_file_returns_empty() {
        let d = TempDir::new();
        assert_eq!(leased_sessions(&d.path().join("absent.json")).unwrap(), Vec::<String>::new());
        assert!(load_lease_rows(&d.path().join("absent.json")).unwrap().is_none());
    }

    /// Python 판은 빈 목록으로 접는다(다른 동작 2). Rust 판은 형식 오류다.
    #[test]
    fn leased_sessions_corrupt_json_is_a_format_error() {
        let (_d, p) = record(b"{not valid json");
        let error = leased_sessions(&p).unwrap_err();
        assert!(matches!(error, LeaseReadError::Format { .. }));
        assert_eq!(error.type_name(), "대여 기록");
        assert_eq!(
            error.to_string(),
            format!("대여 기록 형식 오류: {}: Expecting property name enclosed in double quotes: line 1 column 2 (char 1)", display(&p))
        );
    }

    /// Python 판은 빈 목록으로 접는다(다른 동작 2). Rust 판은 형식 오류다.
    #[test]
    fn leased_sessions_schema_mismatch_is_a_format_error() {
        let (_d, p) = record(br#"["not", "a", "dict"]"#);
        let error = leased_sessions(&p).unwrap_err();
        assert_eq!(error.to_string(), format!("대여 기록 형식 오류: {}: 최상위 값이 객체가 아니다", display(&p)));
    }

    // ── 형식 실패, OS 오류, Rust 한계 ──

    #[test]
    fn every_format_failure_is_an_error_not_an_empty_list() {
        let cases: [(&[u8], &str); 6] = [
            (b"", "Expecting value: line 1 column 1 (char 0)"),
            (b"\xef\xbb\xbf{\"leases\": []}", "Unexpected UTF-8 BOM (decode using utf-8-sig): line 1 column 1 (char 0)"),
            (br#"{"leases": {}}"#, "leases 가 배열이 아니다"),
            (br#"{"leases": [{"state": "leased", "session": 5}]}"#, "leases[0].session 이 글이 아니다"),
            (br#"{"leases": [{"state": "idle"}, {"state": "leased", "session": ["a"]}]}"#, "leases[1].session 이 글이 아니다"),
            (br#"{"leases": [{"state": "leased", "session": true}]}"#, "leases[0].session 이 글이 아니다"),
        ];
        for (bytes, detail) in cases {
            let (_d, p) = record(bytes);
            let error = leased_sessions(&p).unwrap_err();
            assert!(matches!(error, LeaseReadError::Format { .. }), "{bytes:?}");
            assert_eq!(error.to_string(), format!("대여 기록 형식 오류: {}: {detail}", display(&p)));
            let engine = EngineError::from(error);
            assert_eq!(engine.kind, "대여 기록");
        }
        // 거짓인 session 과 leased 가 아닌 행의 글 아닌 session 은 건너뛴다(Python 과 같다).
        let (_d, p) = record(br#"{"leases": [{"state": "leased", "session": 0}, {"state": "leased", "session": false},
            {"state": "leased", "session": []}, {"state": "leased", "session": {}}, {"state": "idle", "session": 5}]}"#);
        assert_eq!(leased_sessions(&p).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn rust_limits_are_errors_with_their_own_names() {
        let deep = format!(r#"{{"leases": [], "x": {}{}}}"#, "[".repeat(129), "]".repeat(129));
        let (_d, p) = record(deep.as_bytes());
        let error = leased_sessions(&p).unwrap_err();
        assert!(matches!(error, LeaseReadError::Unsupported { .. }));
        assert_eq!(error.type_name(), "깊이 초과");
        assert_eq!(
            error.to_string(),
            format!("대여 기록을 읽지 못했다: {}: JSON 겹침 깊이가 128 을 넘는다: line 1 column 148 (char 147)", display(&p))
        );
        let deep_ok = format!(r#"{{"leases": [{{"state": "leased", "session": "s"}}], "x": {}{}}}"#, "[".repeat(127), "]".repeat(127));
        let (_d, p) = record(deep_ok.as_bytes());
        assert_eq!(leased_sessions(&p).unwrap(), ["s"], "깊이 128 은 읽는다");
        for text in [r#"{"leases": [], "x": "\ud800"}"#, r#"{"leases": [{"state": "leased", "session": "\udc00"}]}"#] {
            let (_d, p) = record(text.as_bytes());
            let error = leased_sessions(&p).unwrap_err();
            assert!(matches!(error, LeaseReadError::Unsupported { .. }), "{text}");
            assert_eq!(error.type_name(), "대여 기록");
            assert!(error.to_string().starts_with(&format!("대여 기록을 읽지 못했다: {}: 짝 없는 대리 코드 \\u", display(&p))));
        }
    }

    #[test]
    fn non_utf8_record_is_a_decode_error() {
        let (_d, p) = record(b"{\"leases\": [{\"state\": \"leased\", \"session\": \"\xff\"}]}");
        let error = EngineError::from(leased_sessions(&p).unwrap_err());
        assert_eq!(error.kind, "UTF-8 오류");
    }

    #[test]
    fn duplicate_keys_crlf_and_nan_read_like_python() {
        let (_d, p) = record(b"{\r\n \"leases\": [{\"state\": \"leased\", \"session\": \"s1\"}],\r\n \"x\": NaN, \"tasks\": {}}\r\n");
        assert_eq!(leased_sessions(&p).unwrap(), ["s1"]);
        let (_d, p) = record(br#"{"leases": [{"state": "leased", "session": "s1"}], "leases": []}"#);
        assert_eq!(leased_sessions(&p).unwrap(), Vec::<String>::new(), "중복 키는 뒤 값");
    }

    #[test]
    fn folder_in_place_is_an_os_error() {
        let d = TempDir::new();
        let p = d.path().join("worktree-leases.json");
        std::fs::create_dir(&p).unwrap();
        let error = leased_sessions(&p).unwrap_err();
        assert!(matches!(error, LeaseReadError::Fs(_)));
        #[cfg(unix)]
        assert_eq!((error.type_name(), error.to_string()),
                   ("OS 오류", format!("Is a directory (os error 21): {}", pm_pycompat::pyfmt::py_repr_str(&display(&p)))));
        #[cfg(windows)]
        assert_eq!(error.type_name(), "OS 오류");
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_record_is_a_permission_error() {
        use std::os::unix::fs::PermissionsExt;
        let (_d, p) = record(br#"{"leases": []}"#);
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = leased_sessions(&p);
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        let error = result.unwrap_err();
        assert_eq!(error.type_name(), "OS 오류");
        assert!(error.to_string().starts_with("Permission denied (os error 13): "), "{error}");
    }

    #[test]
    fn middle_of_the_path_being_a_file_is_absent() {
        let d = TempDir::new();
        std::fs::write(d.path().join("file"), "x").unwrap();
        let p = d.path().join("file").join("worktree-leases.json");
        assert!(load_lease_rows(&p).unwrap().is_none());
        assert_eq!(leased_sessions(&p).unwrap(), Vec::<String>::new());
    }

    // ── session_name 순서 ──

    #[test]
    fn session_name_order() {
        let one = rows_json(&[r#"{"state": "leased", "session": "s1"}"#]);
        let two = rows_json(&[r#"{"state": "leased", "session": "s1"}"#, r#"{"state": "leased", "session": "s2"}"#]);
        let (_d, home) = home_with(None, Some(&one));
        let both = Env::from_pairs([("PM_SESSION_NAME", "pm"), ("CLAUDE_SESSION_NAME", "claude")]);
        let claude = Env::from_pairs([("PM_SESSION_NAME", ""), ("CLAUDE_SESSION_NAME", "claude")]);
        assert_eq!(session_name(&home, &both, Some("task")).unwrap().as_deref(), Some("task"));
        assert_eq!(session_name(&home, &both, Some("")).unwrap().as_deref(), Some("pm"));
        assert_eq!(session_name(&home, &both, None).unwrap().as_deref(), Some("pm"));
        assert_eq!(session_name(&home, &claude, None).unwrap().as_deref(), Some("claude"));
        assert_eq!(session_name(&home, &no_env(), None).unwrap().as_deref(), Some("s1"), "단일 행");
        let (_d, home) = home_with(None, Some(&two));
        assert_eq!(session_name(&home, &no_env(), None).unwrap(), None, "두 행");
        let (_d, home) = home_with(None, None);
        assert_eq!(session_name(&home, &no_env(), None).unwrap(), None, "기록 없음");
        let (_d, home) = home_with(None, Some(b"{broken"));
        assert_eq!(session_name(&home, &both, None).unwrap().as_deref(), Some("pm"), "기록을 읽지 못해도 환경 변수의 이름이다");
        let error = session_name(&home, &no_env(), None).unwrap_err();
        assert_eq!(error.kind, "대여 기록");
        let (_d, home) = home_with(None, Some(br#"{"leases": [], "tasks": [{"name": "doc", "prefix": null, "formerly": ["pm"]}]}"#));
        assert_eq!(session_name(&home, &both, None).unwrap().as_deref(), Some("doc"), "환경 변수는 옛 이름이다");
    }

    // ── git config user.email ──

    #[test]
    fn git_config_email_exit_codes() {
        let (_d, home) = home_with(None, None);
        assert_eq!(git_config_email(&home, &email(ok(0, "  dev@example.com \n", ""))).unwrap().as_deref(), Some("dev@example.com"));
        assert_eq!(git_config_email(&home, &email(ok(0, " \n", ""))).unwrap(), None, "빈 값");
        assert_eq!(git_config_email(&home, &email(ok(1, "", ""))).unwrap(), None, "키 없음");
        let error = git_config_email(&home, &email(ok(128, "", "fatal: bad config line 1 in file x\n"))).unwrap_err();
        assert_eq!(error.kind, "git 설정");
        assert_eq!(error.detail, format!("git config user.email 이 종료 코드 128 으로 끝났다 (폴더: {})", display(&home.root)));
        assert_eq!(error.causes, ["fatal: bad config line 1 in file x"]);
        let silent = git_config_email(&home, &email(ok(3, "", ""))).unwrap_err();
        assert!(silent.causes.is_empty(), "표준 오류가 비면 원인 줄이 없다");
        let git = email(ok(1, "", ""));
        git_config_email(&home, &git).unwrap();
        let calls = git.calls.borrow();
        assert_eq!((&calls[0].0, calls[0].3), (&home.root, Some(BOARD_GIT_TIMEOUT)), "홈 뿌리에서 board git 의 시간 제한");
    }

    #[test]
    fn git_config_email_missing_git_is_none_and_timeout_is_an_error() {
        let (_d, home) = home_with(None, None);
        assert_eq!(git_config_email(&home, &email(Err(GitError::Missing))).unwrap(), None);
        let vanished = GitError::Spawn { program: PathBuf::from("/vanished/git"), error: std::io::ErrorKind::NotFound.into() };
        assert_eq!(git_config_email(&home, &email(Err(vanished))).unwrap(), None);
        let timeout = GitError::Timeout { argv: vec!["git".into()], after: BOARD_GIT_TIMEOUT };
        let error = git_config_email(&home, &email(Err(timeout))).unwrap_err();
        assert_eq!(error.kind, "시간 초과");
    }

    // ── test_board_identity.py 의 함수 시험 9개 ──

    /// git 을 부르면 패닉하는 실행기(표에 없는 호출).
    fn no_git() -> ScriptedGit {
        ScriptedGit::new()
    }

    #[test]
    fn user_name_local_conf_wins() {
        let (_d, home) = home_with(Some("identity.user=alice\n"), None);
        let git = email(ok(0, "bob@x.com\n", ""));
        assert_eq!(user_name(&home, &git, None).unwrap().as_deref(), Some("alice"));
        assert!(git.calls.borrow().is_empty(), "git 대체 조회를 부르지 않는다");
    }

    #[test]
    fn user_name_override_wins() {
        let (_d, home) = home_with(Some("identity.user=alice\n"), None);
        assert_eq!(user_name(&home, &no_git(), Some("carol")).unwrap().as_deref(), Some("carol"));
    }

    #[test]
    fn user_name_falls_back_to_git_email() {
        let (_d, home) = home_with(None, None);
        assert_eq!(user_name(&home, &email(ok(0, "dev@example.com\n", "")), None).unwrap().as_deref(), Some("dev@example.com"));
    }

    #[test]
    fn user_name_none_when_neither() {
        let (_d, home) = home_with(None, None);
        assert_eq!(user_name(&home, &email(ok(1, "", "")), None).unwrap(), None);
    }

    #[test]
    fn user_name_empty_conf_value_ignored() {
        let (_d, home) = home_with(Some("identity.user=\n"), None);
        assert_eq!(user_name(&home, &email(ok(0, "fallback@x.com\n", "")), None).unwrap().as_deref(), Some("fallback@x.com"));
    }

    /// 실제 실행기 — PATH 에 git 이 없으면 None.
    #[test]
    fn git_config_email_fail_soft_when_git_absent() {
        let (d, home) = home_with(None, None);
        let env = Env::from_pairs([("PATH", d.path().join("empty-bin").into_os_string())]);
        let git = RealGit::new(&env).unwrap();
        assert_eq!(git_config_email(&home, &git).unwrap(), None);
    }

    #[test]
    fn identity_tag_user_slash_slot() {
        let (_d, home) = home_with(Some("identity.user=alice\n"), None);
        let env = Env::from_pairs([("PM_SESSION_NAME", "pm-1")]);
        assert_eq!(identity_tag(&home, &env, &no_git(), None, None).unwrap().as_deref(), Some("alice/pm-1"));
    }

    #[test]
    fn identity_tag_slot_only_when_user_unknown() {
        let (_d, home) = home_with(Some(""), None);
        let env = Env::from_pairs([("PM_SESSION_NAME", "pm-1")]);
        assert_eq!(identity_tag(&home, &env, &email(ok(1, "", "")), None, None).unwrap().as_deref(), Some("pm-1"));
        assert_eq!(identity_tag(&home, &no_env(), &email(ok(0, "u@x\n", "")), None, None).unwrap().as_deref(), Some("u@x"),
                   "세션이 없으면 user 만");
    }

    #[test]
    fn identity_tag_honors_overrides() {
        let (_d, home) = home_with(None, None);
        let env = Env::from_pairs([("PM_SESSION_NAME", "pm-1")]);
        assert_eq!(identity_tag(&home, &env, &no_git(), Some("s2"), Some("u2")).unwrap().as_deref(), Some("u2/s2"));
    }

    // ── 기록 상태 읽기와 스킬 표기(이 티켓이 옮김) ──

    /// 다른 동작 3: 손상 기록은 "읽을 수 없음" 상태가 아니라 오류다.
    #[test]
    fn read_lease_rows_status_missing_ok_and_damaged() {
        let d = TempDir::new();
        let absent = d.path().join("absent.json");
        assert_eq!(read_lease_rows_status(&absent).unwrap(), (RecordStatus::Missing, Vec::new()));
        assert_eq!(lease_dict_rows(&absent).unwrap(), Vec::<JValue>::new());
        let (_d, p) = record(br#"{"leases": [1, "x", {"slot": "work/A_1"}, null, {}], "tasks": 3}"#);
        let objects = vec![loads(r#"{"slot": "work/A_1"}"#).unwrap(), JValue::Obj(Vec::new())];
        assert_eq!(read_lease_rows_status(&p).unwrap(), (RecordStatus::Ok, objects.clone()));
        assert_eq!(lease_dict_rows(&p).unwrap(), objects);
        let (_d, p) = record(b"{}");
        assert_eq!(read_lease_rows_status(&p).unwrap(), (RecordStatus::Ok, Vec::new()), "leases 키 없음은 읽힌 빈 기록");
        for (bytes, detail) in [(&b"[]"[..], "최상위 값이 객체가 아니다"), (b"{\"leases\": {}}", "leases 가 배열이 아니다")] {
            let (_d, p) = record(bytes);
            let expected = format!("대여 기록 형식 오류: {}: {detail}", display(&p));
            assert_eq!(read_lease_rows_status(&p).unwrap_err().to_string(), expected);
            assert_eq!(lease_dict_rows(&p).unwrap_err().to_string(), expected);
        }
        let folder = d.path().join("folder.json");
        std::fs::create_dir(&folder).unwrap();
        assert!(matches!(read_lease_rows_status(&folder).unwrap_err(), LeaseReadError::Fs(_)));
        assert!(matches!(lease_dict_rows(&folder).unwrap_err(), LeaseReadError::Fs(_)));
    }

    #[test]
    fn runtime_skill_entry_prefix_follows_codex_markers() {
        assert_eq!(runtime_skill_entry_prefix(&no_env()), "/");
        assert_eq!(runtime_skill_entry(&no_env(), "pm-worktree"), "/pm-worktree");
        for key in ["CODEX_THREAD_ID", "CODEX_CI"] {
            assert_eq!(runtime_skill_entry_prefix(&Env::from_pairs([(key, "1")])), "$", "{key}");
            assert_eq!(runtime_skill_entry_prefix(&Env::from_pairs([(key, "")])), "/", "빈 {key}");
        }
        assert_eq!(runtime_skill_entry(&Env::from_pairs([("CODEX_CI", ""), ("CODEX_THREAD_ID", "t")]), "pm-bootstrap"), "$pm-bootstrap");
        assert_eq!(runtime_skill_entry_prefix(&Env::from_pairs([("CODEX_SESSION", "x")])), "/");
    }

    fn write_leases(pm_home: &Path, body: &str) {
        let local = pm_home.join(".project_manager").join(".local");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::write(local.join("worktree-leases.json"), body).unwrap();
    }

    /// 대여 기록의 후보 슬롯: 없음은 빈 목록, 폴더와 `.git` 이 있는 슬롯만(중복 없이 차례대로), 폴더가 없는 슬롯은 뺀다.
    #[test]
    fn registered_worktrees_lists_leased_git_slots() {
        let d = TempDir::new();
        let pm_home = d.path().to_path_buf();
        assert_eq!(registered_worktrees(&pm_home).unwrap(), Vec::<std::path::PathBuf>::new());
        for slot in ["work/b_1", "work/a_1"] {
            std::fs::create_dir_all(pm_home.join(slot)).unwrap();
            std::fs::write(pm_home.join(slot).join(".git"), "gitdir: x\n").unwrap();
        }
        write_leases(&pm_home, r#"{"leases": [{"slot": "work/b_1"}, {"slot": "work/a_1", "state": "idle"}, {"slot": "work/b_1"}, {"slot": "work/gone_1"}]}"#);
        assert_eq!(registered_worktrees(&pm_home).unwrap(), [pm_home.join("work").join("a_1"), pm_home.join("work").join("b_1")]);
    }

    /// 폴더는 있는데 `.git` 이 없는 슬롯은 R3-04 `slot_worktree` 의 글로 끝난다. 함수는 git 실행기를 받지 않아 git 호출이 0 이고,
    /// 슬롯 폴더 위에 저장소(PM 홈)가 있어도 그 저장소를 슬롯으로 읽지 않는다. 형식 실패는 Python 글 셋.
    #[test]
    fn registered_worktrees_refuses_a_slot_folder_without_git() {
        let d = crate::board_git::testhome::PlainDir::new();
        let pm_home = d.path().to_path_buf();
        let env = crate::board_git::testhome::hermetic_env(&pm_home);
        crate::board_git::testhome::sh(&env, &pm_home, &["init", "-q"]);
        std::fs::create_dir_all(pm_home.join("work").join("bare_3")).unwrap();
        write_leases(&pm_home, r#"{"leases": [{"slot": "work/bare_3"}]}"#);
        let Err(crate::paths::PathError::Engine(error)) = registered_worktrees(&pm_home) else { panic!("엔진 오류여야 한다") };
        assert_eq!(error.kind, "실행 오류");
        assert_eq!(error.detail, crate::repo_coordinates::slot_without_git_detail("work/bare_3", &pm_home.join("work").join("bare_3")));
        assert!(error.detail.starts_with("슬롯 'work/bare_3' 의 폴더 "));
        let records = display(&pm_home.join(".project_manager").join(".local").join("worktree-leases.json"));
        let cases = [
            ("{", format!("슬롯 대여 기록 파일 읽기 실패: {records} (Expecting property name enclosed in double quotes: line 1 column 2 (char 1))")),
            ("[]", format!("슬롯 대여 기록 파일 형식 오류: {records}")),
            (r#"{"leases": {}}"#, format!("슬롯 대여 기록 파일 형식 오류: {records}")),
            (r#"{"leases": [{"slot": 3}]}"#, format!("슬롯 대여 기록 파일 leases[0] 형식 오류: {records}")),
            (r#"{"leases": [5]}"#, format!("슬롯 대여 기록 파일 leases[0] 형식 오류: {records}")),
        ];
        for (body, text) in cases {
            write_leases(&pm_home, body);
            let Err(crate::paths::PathError::TargetRepo(error)) = registered_worktrees(&pm_home) else { panic!("{body}") };
            assert_eq!(error.0, text);
        }
    }

    // ── R3-05 가 받은 정의: slot_path_resolution·resolve_actor_workspace ──

    /// 바꿔 옮김 `test_slot_path_resolution_distinguishes_four_judgments` — 기록 없음·행 없음·모순·정상 넷을 가르고, 손상 기록은
    /// 판정 값이 아니라 엔진 오류다(설계 W8, 다른 동작 D6).
    #[test]
    fn slot_path_resolution_distinguishes_judgments_and_fails_on_corruption() {
        let d = TempDir::new();
        let p = d.path().join("worktree-leases.json");
        assert_eq!(slot_path_resolution("A", 1, &p).unwrap().status, SlotPathStatus::RecordMissing);
        std::fs::write(&p, "{not valid json").unwrap();
        let error = slot_path_resolution("A", 1, &p).unwrap_err();
        assert_eq!(error.kind, "대여 기록", "{error:?}");
        std::fs::write(&p, rows_json(&[r#"{"slot": "work/A_2", "repo": "A", "session": "A_2", "state": "leased"}"#])).unwrap();
        let absent = slot_path_resolution("A", 1, &p).unwrap();
        assert_eq!((absent.status, absent.path), (SlotPathStatus::RowAbsent, None));
        assert_eq!(absent.detail, "repo 'A' 의 활성 행 중 슬롯 번호 1 를 점유한 행이 없다");
        std::fs::write(
            &p,
            rows_json(&[
                r#"{"slot": "work/A_1", "repo": "A", "session": "A_1", "state": "leased"}"#,
                r#"{"slot": "nested/A_1", "repo": "A", "session": "A_1", "state": "leased"}"#,
            ]),
        )
        .unwrap();
        let conflict = slot_path_resolution("A", 1, &p).unwrap();
        assert_eq!((conflict.status, conflict.path), (SlotPathStatus::Conflict, None));
        assert_eq!(
            conflict.detail,
            "repo 'A' 슬롯 번호 1 를 서로 다른 경로 2개(nested/A_1, work/A_1)가 주장한다 — 기록이 서로 어긋나 임의로 고르지 않는다"
        );
        // 홈 자신을 가리키는 행(`.`)은 session 값으로 번호를 점유한다. idle 행과 다른 저장소 행은 보지 않는다.
        std::fs::write(
            &p,
            rows_json(&[
                r#"{"slot": ".", "repo": "A", "session": "A_1"}"#,
                r#"{"slot": "work/A_1", "repo": "A", "session": "", "state": "idle"}"#,
                r#"{"slot": "work/B_1", "repo": "B", "session": "A_1", "state": "leased"}"#,
            ]),
        )
        .unwrap();
        let ok = slot_path_resolution("A", 1, &p).unwrap();
        assert_eq!((ok.status, ok.path.as_deref()), (SlotPathStatus::Ok, Some(".")));
    }

    fn actor(rows: &[&str]) -> Result<Option<Workspace>, SlotValueError> {
        let (_d, p) = record(&rows_json(rows));
        resolve_actor_workspace("A", &p)
    }

    fn refused(result: Result<Option<Workspace>, SlotValueError>) -> String {
        match result {
            Err(SlotValueError::Refused(refused)) => refused.0,
            other => panic!("거절이 아니다: {other:?}"),
        }
    }

    /// `test_actor_resolution_returns_task_name_session` — 행의 session(task 이름)과 slot 을 그대로 낸다. 활성 행이 없으면 None,
    /// 둘 이상이면 번호 순 목록의 거절, 같은 슬롯 행의 session 이 다르면 거절, 손상 기록은 엔진 오류(설계 W8).
    #[test]
    fn actor_workspace_uses_row_values_and_refuses_ambiguity() {
        let one = actor(&[r#"{"slot": "work/A_1", "repo": "A", "session": "pay-task", "state": "leased", "role": "readonly"}"#])
            .unwrap()
            .unwrap();
        assert_eq!(
            one,
            Workspace { slot: "work/A_1".into(), repo: Some("A".into()), session: Some("pay-task".into()), readonly: true }
        );
        assert_eq!(actor(&[r#"{"slot": "work/A_1", "repo": "A", "session": "", "state": "idle"}"#]).unwrap(), None);
        let (_d, missing) = record(b"");
        let missing = missing.with_file_name("absent.json");
        assert_eq!(resolve_actor_workspace("A", &missing).unwrap(), None);
        assert_eq!(
            refused(actor(&[
                r#"{"slot": "work/A_10", "repo": "A", "session": "x", "state": "leased"}"#,
                r#"{"slot": "work/A_2", "repo": "A", "session": "y"}"#,
            ])),
            "repo 'A' 활성 슬롯 2개(work/A_2, work/A_10) 중 하나로 특정할 수 없다 — `--slot <N>` 으로 명시하라."
        );
        assert_eq!(
            refused(actor(&[
                r#"{"slot": "work/A_1", "repo": "A", "session": "x", "state": "leased"}"#,
                r#"{"slot": "work/A_1/", "repo": "A", "session": "y", "state": "leased"}"#,
            ])),
            "repo 'A' 슬롯 'work/A_1' 에 session 이 서로 다른 기록 행이 2개('x', 'y') — 기록이 서로 어긋나 임의로 고르지 않는다. \
             `--slot <N>` 으로 명시하거나 슬롯 대여 기록을 정리하라."
        );
        let (_d, corrupt) = record(b"{\"leases\": [");
        assert!(matches!(resolve_actor_workspace("A", &corrupt), Err(SlotValueError::Engine(_))));
    }

    // ── repo_slot_numbers (R4-04 넘김, R7-02) ───────────────────────────────

    fn numbers(rows: &[&str]) -> Option<Vec<u64>> {
        let (_d, path) = record(&rows_json(rows));
        repo_slot_numbers("A", &path).unwrap()
    }

    /// Python `test_repo_slot_numbers_*` 다섯(겹침 빼고 정렬, 다른 repo 뺌, idle 뺌, state 없음은 leased, 맞는 행 없음은 빈 목록)과
    /// 파일 없음(None), 홈 행(`slot="."`)도 session 값으로 번호를 점유함(`test_home_row_number_field_and_paths_are_record_derived`).
    #[test]
    fn repo_slot_numbers_count_active_rows_of_the_repo() {
        assert_eq!(
            numbers(&[
                r#"{"slot": "work/A_2", "repo": "A", "session": "A_2", "state": "leased"}"#,
                r#"{"slot": "work/A_1", "repo": "A", "session": "A_1", "state": "leased"}"#,
                r#"{"slot": "work/A_1", "repo": "A", "session": "A_1", "state": "leased"}"#,
            ]),
            Some(vec![1, 2])
        );
        assert_eq!(
            numbers(&[r#"{"slot": "work/A_1", "repo": "A", "session": "A_1", "state": "leased"}"#, r#"{"slot": "work/B_1", "repo": "B", "session": "B_1", "state": "leased"}"#]),
            Some(vec![1])
        );
        assert_eq!(
            numbers(&[r#"{"slot": "work/A_1", "repo": "A", "session": "A_1", "state": "leased"}"#, r#"{"slot": "work/A_2", "repo": "A", "session": "A_2", "state": "idle"}"#]),
            Some(vec![1])
        );
        assert_eq!(numbers(&[r#"{"slot": "work/A_1", "repo": "A", "session": "A_1"}"#]), Some(vec![1]));
        assert_eq!(numbers(&[r#"{"slot": "work/B_1", "repo": "B", "session": "B_1", "state": "leased"}"#]), Some(vec![]));
        assert_eq!(numbers(&[r#"{"slot": ".", "repo": "A", "session": "A_1", "started": "t", "state": "leased", "bound": true}"#]), Some(vec![1]));
        let (_d, path) = record(b"");
        assert_eq!(repo_slot_numbers("A", &path.with_file_name("absent.json")).unwrap(), None);
    }

    /// 깨진 JSON·`leases` 가 배열 아님·객체가 아닌 행은 엔진 오류다(Python `…_corrupt_json_returns_none`·
    /// `…_schema_mismatch_returns_none`·`test_corrupt_records_does_not_downgrade_actor_resolution_to_a_guess` 의 None, R7-02 D2).
    #[test]
    fn repo_slot_numbers_broken_records_are_errors() {
        for (text, kind) in [
            (&b"{not valid json"[..], "대여 기록"),
            (br#"{"leases": "not-a-list"}"#, "대여 기록"),
            (br#"{"leases": [1]}"#, "대여 기록"),
        ] {
            let (_d, path) = record(text);
            let error = repo_slot_numbers("A", &path).unwrap_err();
            assert_eq!(error.kind, kind, "{}", String::from_utf8_lossy(text));
        }
    }

    /// 대여 행·세션 행에 객체가 아닌 값이 있으면 슬롯 주인 판정 기록 읽기는 형식 오류다(R7-02 D2).
    #[test]
    fn slot_record_rows_refuse_non_object_rows() {
        for (text, detail) in [
            (&br#"{"leases": [1], "sessions": []}"#[..], "leases[0] 이 객체가 아니다"),
            (br#"{"leases": [], "sessions": [{"name": "pm"}, "x"]}"#, "sessions[1] 이 객체가 아니다"),
            (br#"{"leases": [], "sessions": 1}"#, "leases·sessions 가 list 가 아니다"),
        ] {
            let (_d, path) = record(text);
            let Err(LeaseReadError::Format { detail: found, .. }) = slot_record_rows(&path) else { panic!("형식 오류가 아니다") };
            assert_eq!(found, detail);
        }
        let (_d, path) = record(br#"{"leases": [{"slot": "work/a_1"}]}"#);
        assert_eq!(slot_record_rows(&path).unwrap().1, Vec::<JValue>::new());
    }
}
