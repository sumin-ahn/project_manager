//! 정체성 인자 해소와 task 이름 판정 (Python `domain/identity_args.py` 1~172행).
//!
//! 슬롯·작업 폴더 해석(173~542행)은 R2-06 이 `lease_store` 와 함께 옮긴다. clap `--repo`·`--slot` 정의는 R2-09.

use crate::exit::EngineError;
use crate::platform::Os;
use crate::ticket_rules::py_decimal_value;
use pm_pycompat::pyfmt::{py_isspace, py_repr_str, py_strip};
use pm_pycompat::pyjson::{py_str_or_empty, JValue};
use std::collections::BTreeSet;
use std::fmt;

/// `TASK_PM_STATE_EMPTY_MARKER` — 완료 세션이 아직 없는 task pm_state 의 세션 식별 절 표식(첫 핸드오프가 1차 entry 로 바꾼다).
pub const TASK_PM_STATE_EMPTY_MARKER: &str = "  - (아직 완료된 task 세션 없음)";

/// `Identity.kind` — 위치 인자가 무엇을 지목하는가.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentityKind {
    /// `--repo X --slot N` 둘 다.
    Slot,
    /// `--repo X` 만.
    Repo,
    /// 위치 인자 없음.
    None,
}

/// `parse_identity` 의 결과. 정체성은 `task` 하나이고 위치 인자는 정체성을 만들지 않는다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub kind: IdentityKind,
    pub repo: Option<String>,
    pub slot: Option<i64>,
    pub task: Option<String>,
}

/// `parse_identity` 의 `ValueError`. 표시는 Python 문구 그대로다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentityError(&'static str);

const SLOT_WITHOUT_REPO: &str = "--slot 은 --repo 필수 — --repo <name> --slot <N>";
const SLOT_BELOW_ONE: &str = "--slot 은 1 이상의 슬롯 번호여야 한다 (work/<repo>_<N>).";
const FIRST_SLOT_NUMBER: i64 = 1;

impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

/// `parse_identity(args)` — 인자 값을 직접 받는다.
pub fn parse_identity(repo: Option<&str>, slot: Option<i64>, task: Option<&str>) -> Result<Identity, IdentityError> {
    if slot.is_some() && repo.is_none() {
        return Err(IdentityError(SLOT_WITHOUT_REPO));
    }
    if slot.is_some_and(|n| n < FIRST_SLOT_NUMBER) {
        return Err(IdentityError(SLOT_BELOW_ONE));
    }
    let kind = match (repo, slot) {
        (Some(_), Some(_)) => IdentityKind::Slot,
        (Some(_), None) => IdentityKind::Repo,
        _ => IdentityKind::None,
    };
    Ok(Identity { kind, repo: repo.map(str::to_string), slot, task: task.map(str::to_string) })
}

/// `is_reserved_task_name` — 등록 repo `R` 마다 `^R_\d+$`(Python `re.match`, `$` 는 끝 줄바꿈 앞도 받는다).
pub fn is_reserved_task_name(name: &str, registered_repos: &[String]) -> bool {
    reserved_by(name, registered_repos).is_some()
}

/// 예약 패턴에 맞은 첫 등록 repo(Python 두 검사 함수가 등록 순서대로 본다).
fn reserved_by<'a>(name: &str, registered_repos: &'a [String]) -> Option<&'a str> {
    registered_repos
        .iter()
        .find(|repo| {
            let pattern = regex::Regex::new(&format!(r"^{}_\d+$", regex::escape(repo))).expect("예약 패턴");
            pattern.is_match(name) || name.strip_suffix('\n').is_some_and(|stripped| pattern.is_match(stripped))
        })
        .map(String::as_str)
}

/// `InvalidTaskName` — 표시는 `부적합 task 명 <repr> — <reason>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidTaskName {
    pub name: String,
    pub reason: String,
}

impl fmt::Display for InvalidTaskName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "부적합 task 명 {} — {}", py_repr_str(&self.name), self.reason)
    }
}

/// task 이름 검사가 걸린 자리. 검사 순서는 Python `validate_task_name`·`task_rules._validate_task_name` 이 같고 이유 글만 다르다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TaskNameProblem {
    Empty,
    Whitespace,
    Paren,
    Separator,
    LeadingDot,
    NotSingleComponent,
    /// 예약 패턴에 맞은 등록 repo.
    Reserved(String),
}

/// 두 task 이름 검사의 공통 순서. `os` 는 `Path(name).name != name` 판정의 경로 규칙이다.
pub(crate) fn task_name_problem(name: &str, registered_repos: &[String], os: Os) -> Option<TaskNameProblem> {
    if name.is_empty() || py_strip(name).is_empty() {
        return Some(TaskNameProblem::Empty);
    }
    if name.chars().any(py_isspace) {
        return Some(TaskNameProblem::Whitespace);
    }
    if name.contains('(') || name.contains(')') {
        return Some(TaskNameProblem::Paren);
    }
    if name.contains('/') || name.contains('\\') {
        return Some(TaskNameProblem::Separator);
    }
    if name.starts_with('.') {
        return Some(TaskNameProblem::LeadingDot);
    }
    // 구분자·선행 `.` 를 이미 걸렀으므로 `Path(name).name != name` 은 Windows 드라이브 접두(`C:x`)뿐이다.
    if os == Os::Windows && name.chars().nth(1) == Some(':') {
        return Some(TaskNameProblem::NotSingleComponent);
    }
    reserved_by(name, registered_repos).map(|repo| TaskNameProblem::Reserved(repo.to_string()))
}

/// 두 검사에 같은 이유 글.
pub(crate) const TASK_NAME_EMPTY: &str = "빈 이름(공백 포함)";
pub(crate) const TASK_NAME_PAREN: &str = "괄호 `(`·`)` 불가 (log 헤더 태그 `(task:<task>)` delimiter 파손 방지)";
pub(crate) const TASK_NAME_SEPARATOR: &str = "path separator(`/`·`\\`) 불가 — 단일 이름이어야";
pub(crate) const TASK_NAME_LEADING_DOT: &str = "선행 `.` 불가(숨김/`.`/`..` 상대경로 traversal 방지)";
pub(crate) const TASK_NAME_NOT_SINGLE_COMPONENT: &str = "단일 path 컴포넌트가 아님";

/// `validate_task_name(name, registered_repos)`. `os` 는 `Path(name).name != name` 판정의 경로 규칙이다.
pub fn validate_task_name(name: &str, registered_repos: &[String], os: Os) -> Result<(), InvalidTaskName> {
    let Some(problem) = task_name_problem(name, registered_repos, os) else { return Ok(()) };
    let reason = match problem {
        TaskNameProblem::Empty => TASK_NAME_EMPTY,
        TaskNameProblem::Whitespace => "공백·탭 등 whitespace 불가 (CLI/relay `--task <task>` 인자 경계 파손 방지)",
        TaskNameProblem::Paren => TASK_NAME_PAREN,
        TaskNameProblem::Separator => TASK_NAME_SEPARATOR,
        TaskNameProblem::LeadingDot => TASK_NAME_LEADING_DOT,
        TaskNameProblem::NotSingleComponent => TASK_NAME_NOT_SINGLE_COMPONENT,
        TaskNameProblem::Reserved(_) => "슬롯 폴더 이름 패턴(<repo>_<N>)",
    };
    Err(InvalidTaskName { name: name.to_string(), reason: reason.to_string() })
}

/// `_PATH_COMPONENT_SEPARATORS`.
const PATH_COMPONENT_SEPARATORS: [char; 2] = ['/', '\\'];
/// `_PATH_COMPONENT_FORBIDDEN_CHARS` — Windows 파일 이름 금지 문자(드라이브 표기의 `:` 포함).
const PATH_COMPONENT_FORBIDDEN_CHARS: &str = "<>:\"|?*";
/// `_PATH_COMPONENT_DOT_NAMES`.
const PATH_COMPONENT_DOT_NAMES: [&str; 2] = [".", ".."];
/// 제어 문자의 끝(이 값 미만).
const CONTROL_CHAR_END: u32 = 32;

/// `_PATH_COMPONENT_RESERVED_NAMES` — Windows 예약 장치 이름(`COM1`~`COM9`·`LPT1`~`LPT9` 포함).
fn reserved_device_name(stem: &str) -> bool {
    if matches!(stem, "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    let digits = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"));
    matches!(digits, Some(digit) if digit.len() == 1 && ('1'..='9').contains(&digit.chars().next().unwrap_or('0')))
}

/// `path_component_rejection(value)` — POSIX·Windows 공통으로 안전한 단일 경로 마디가 아니면 사유 글.
pub fn path_component_rejection(value: &str) -> Option<String> {
    if value.is_empty() {
        return Some("빈 값(경로 마디가 아니다)".to_string());
    }
    let quoted = py_repr_str(value);
    if value != py_strip(value) {
        return Some(format!("{quoted} — 앞뒤 공백은 경로 마디로 안전하지 않다"));
    }
    for separator in PATH_COMPONENT_SEPARATORS {
        if value.contains(separator) {
            return Some(format!("{quoted} — 경로구분자({})를 포함한 값은 단일 마디가 아니다", py_repr_str(&separator.to_string())));
        }
    }
    let bad: BTreeSet<char> = value.chars().filter(|c| PATH_COMPONENT_FORBIDDEN_CHARS.contains(*c)).collect();
    if !bad.is_empty() {
        let joined: String = bad.into_iter().collect();
        return Some(format!("{quoted} — Windows 금지 문자({joined})를 포함한다(드라이브 표기 `C:` 포함)"));
    }
    if value.chars().any(|c| (c as u32) < CONTROL_CHAR_END) {
        return Some(format!("{quoted} — 제어문자를 포함한다"));
    }
    if PATH_COMPONENT_DOT_NAMES.contains(&value) {
        return Some(format!("{quoted} — 현재/상위 마디는 이름이 아니다"));
    }
    if value.ends_with('.') || value.ends_with(' ') {
        return Some(format!("{quoted} — 끝의 `.`/공백은 Windows 가 잘라 다른 마디가 된다"));
    }
    let stem = value.split('.').next().unwrap_or_default();
    if reserved_device_name(&stem.to_uppercase()) {
        return Some(format!("{quoted} — Windows 예약 장치 이름이다"));
    }
    None
}

/// 대여 기록 읽기의 판정값(`RECORD_OK`·`RECORD_MISSING`). 읽기·형식 실패는 엔진 오류라 값이 없다(Python `RECORD_UNREADABLE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordStatus {
    Ok,
    Missing,
}

impl RecordStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            RecordStatus::Ok => "ok",
            RecordStatus::Missing => "ledger-missing",
        }
    }
}

/// `slot_number_for_repo(repo, value)` — 글 전체가 `<repo>_<N>` 이면 N(`\d` 는 유니코드 10진, 값은 Python `int`).
/// u64 를 넘으면 `OverflowError` 엔진 오류(Rust 판만).
pub fn slot_number_for_repo(repo: &str, text: &str) -> Result<Option<u64>, EngineError> {
    let pattern = regex::Regex::new(&format!(r"\A{}_(\d+)\z", regex::escape(repo))).expect("슬롯 번호 패턴");
    let Some(found) = pattern.captures(text) else { return Ok(None) };
    let mut number: u64 = 0;
    for c in found[1].chars() {
        let digit = py_decimal_value(c).expect("정규식이 고른 숫자");
        number = number
            .checked_mul(10)
            .and_then(|n| n.checked_add(u64::from(digit)))
            .ok_or_else(|| EngineError::new("OverflowError", format!("슬롯 번호가 u64 범위를 넘는다: {}", py_repr_str(text))))?;
    }
    Ok(Some(number))
}

/// `normalize_slot_value(value)` 의 글 몫 — 앞뒤 공백을 떼고(Python `strip`) `\` 를 `/` 로, 끝 `/` 를 뗀다(한 글자는 남김).
pub fn normalize_slot_value(text: &str) -> String {
    let mut text = py_strip(text).replace('\\', "/");
    while text.chars().count() > 1 && text.ends_with('/') {
        text.pop();
    }
    text
}

/// `slot_path_name(value)` — 슬롯 경로 값의 마지막 마디(OS 무관). `work/A_1` → `A_1`, `.` → `.`, 빈 값 → 빈 글.
pub fn slot_path_name(text: &str) -> String {
    let normalized = normalize_slot_value(text);
    normalized.rsplit('/').next().unwrap_or_default().to_string()
}

/// `slot_path_resolution` 의 판정. Python 의 "읽을 수 없음"(`SLOT_PATH_RECORD_UNREADABLE`)은 없다(읽기 실패는 엔진 오류).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotPathStatus {
    /// 활성 행 하나가 그 번호를 점유한다(경로가 있다).
    Ok,
    /// 정상 대여 기록에 그 번호를 점유한 활성 행이 없다.
    RowAbsent,
    /// 같은 번호를 서로 다른 경로가 주장한다.
    Conflict,
    /// 대여 기록 파일이 없다.
    RecordMissing,
}

/// `SlotPathResolution` — 번호 → 경로 해소 결과와 판정 사유.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotPathResolution {
    pub status: SlotPathStatus,
    pub path: Option<String>,
    pub detail: String,
}

/// 슬롯 경로 값의 접두(`work/`).
const WORK_PREFIX: &str = "work/";

/// `_row_slot_numbers(repo, slot, session)` — 대여 기록 행 하나가 이 repo 에서 점유한 슬롯 번호(경로 값 ∪ session 값).
pub fn row_slot_numbers(repo: &str, slot: Option<&JValue>, session: Option<&JValue>) -> Result<BTreeSet<u64>, EngineError> {
    let mut numbers = BTreeSet::new();
    let slot_text = normalize_slot_value(&py_str_or_empty(slot));
    if slot_text.starts_with(&format!("{WORK_PREFIX}{repo}_")) {
        if let Some(number) = slot_number_for_repo(repo, &slot_text[WORK_PREFIX.len()..])? {
            numbers.insert(number);
        }
    }
    if let Some(number) = slot_number_for_repo(repo, &py_str_or_empty(session))? {
        numbers.insert(number);
    }
    Ok(numbers)
}

/// 작업공간 해소 결과(Python `Workspace`). `slot` 은 `work/<repo>_<N>` 꼴의 상대 경로다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspace {
    pub slot: String,
    pub repo: Option<String>,
    pub session: Option<String>,
    pub readonly: bool,
}

/// `_LEASE_ROLE_READONLY` — 무소유가 정상인 공유 슬롯 역할.
const LEASE_ROLE_READONLY: &str = "readonly";
/// 대여 기록 행 역할의 기본값.
const LEASE_ROLE_WORK: &str = "work";
/// 대여 기록 행 상태의 기본값과 보유 상태.
const LEASE_STATE_LEASED: &str = "leased";

/// `WorkspaceResolutionError` — 작업공간 해소 실패(미보유·모호·모순). 부르는 쪽이 `[중단] {글}` 로 낸다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceResolutionError(pub String);

impl fmt::Display for WorkspaceResolutionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn field<'a>(row: &'a JValue, key: &str) -> Option<&'a JValue> {
    row.get(key)
}

fn is_str(value: Option<&JValue>, text: &str) -> bool {
    matches!(value, Some(JValue::Str(found)) if found == text)
}

/// Python `{row}` — 대여 기록 행(객체)의 repr.
fn row_repr(row: &JValue) -> String {
    match row {
        JValue::Obj(pairs) if pairs.is_empty() => "{}".to_string(),
        other => py_str_or_empty(Some(other)),
    }
}

/// `lease_store.resolve_task_workspace` 의 순수 몫 — 읽은 대여 기록 행(객체)과 상태로 task 의 작업공간 하나를 고른다.
/// `leases_file` 은 표시용 경로, `skill_entry` 는 이 하네스의 `pm-env` 스킬 표기다.
pub fn resolve_workspace_rows(
    identity: &Identity,
    status: RecordStatus,
    rows: &[JValue],
    leases_file: &str,
    skill_entry: &str,
) -> Result<Result<Workspace, WorkspaceResolutionError>, EngineError> {
    let task = identity.task.as_deref().unwrap_or("");
    let task_repr = py_repr_str(task);
    let reject = |text: String| Ok(Err(WorkspaceResolutionError(text)));
    if status != RecordStatus::Ok {
        return reject(format!("task {task_repr} 슬롯 대여 기록을 읽을 수 없다: {leases_file} ({})", status.as_str()));
    }
    let active: Vec<&JValue> = rows
        .iter()
        .filter(|row| match field(row, "state") {
            None => true,
            state => is_str(state, LEASE_STATE_LEASED),
        })
        .collect();
    let held = |row: &&JValue| is_str(field(row, "session"), task);
    let repo = identity.repo.as_deref().unwrap_or("");
    let mut candidates: Vec<&JValue> = Vec::new();
    for row in &active {
        let chosen = match identity.kind {
            // Python `and` 의 짧은 평가 — repo 가 같은 행만 번호를 푼다(번호 넘침은 엔진 오류).
            IdentityKind::Slot if is_str(field(row, "repo"), repo) => {
                let numbers = row_slot_numbers(repo, field(row, "slot"), field(row, "session"))?;
                identity.slot.and_then(|slot| u64::try_from(slot).ok()).is_some_and(|slot| numbers.contains(&slot))
            }
            IdentityKind::Slot => false,
            IdentityKind::Repo => held(row) && is_str(field(row, "repo"), repo),
            IdentityKind::None => held(row),
        };
        if chosen {
            candidates.push(row);
        }
    }
    if candidates.is_empty() {
        return reject(format!(
            "선택 작업공간은 task {task_repr} 보유가 아니거나 보유 작업공간이 없다. 기존 leased 슬롯의 --repo <repo> --slot <N>을 지정하거나 {skill_entry} alloc으로 먼저 대여하라."
        ));
    }
    if candidates.len() != 1 {
        return reject(format!(
            "task {task_repr} 작업공간 {}개가 해소돼 모호하다. 암묵 선택 없이 --repo <repo> --slot <N>으로 기존 슬롯을 명시하라.",
            candidates.len()
        ));
    }
    let row = candidates[0];
    let raw_slot = field(row, "slot");
    let slot = normalize_slot_value(&py_str_or_empty(raw_slot));
    let row_repo = match field(row, "repo") {
        Some(JValue::Str(text)) if !text.is_empty() => Some(text.as_str()),
        _ => None,
    };
    let role = match field(row, "role") {
        None => Some(LEASE_ROLE_WORK),
        Some(JValue::Str(text)) if text == LEASE_ROLE_WORK || text == LEASE_ROLE_READONLY => Some(text.as_str()),
        Some(_) => None,
    };
    let (Some(row_repo), Some(role)) = (row_repo, role) else {
        return reject(format!("task {task_repr} 작업공간의 경로·repo·role을 해소할 수 없다: {}", row_repr(row)));
    };
    if !matches!(raw_slot, Some(JValue::Str(_))) || slot.is_empty() {
        return reject(format!("task {task_repr} 작업공간의 경로·repo·role을 해소할 수 없다: {}", row_repr(row)));
    }
    let same_slot = rows.iter().filter(|other| normalize_slot_value(&py_str_or_empty(field(other, "slot"))) == slot).count();
    if same_slot != 1 {
        return reject(format!("작업공간 {slot}의 기록 행이 중복돼 소유·좌표를 확정할 수 없다"));
    }
    let numbers = row_slot_numbers(row_repo, raw_slot, field(row, "session"))?;
    if identity.kind == IdentityKind::Slot {
        let wanted: BTreeSet<u64> = identity.slot.and_then(|slot| u64::try_from(slot).ok()).into_iter().collect();
        if numbers != wanted {
            return reject(format!("작업공간 {slot}의 repo/slot 번호가 서로 일치하지 않는다"));
        }
    }
    let readonly = role == LEASE_ROLE_READONLY;
    if !readonly && !held(&row) {
        return reject(format!("작업공간 {slot}은 task {task_repr} 보유가 아니다, 소유검사 거부"));
    }
    let session = match field(row, "session") {
        Some(value) if pm_pycompat::pyjson::py_truthy(value) => Some(py_str_or_empty(Some(value))),
        _ => None,
    };
    Ok(Ok(Workspace { slot, repo: Some(row_repo.to_string()), session, readonly }))
}

/// `no_work_folder_fix()` — 작업 폴더가 없는 홈에 붙이는 해결 방법 한 줄(모든 소비자가 같은 글을 쓴다).
pub fn no_work_folder_fix() -> &'static str {
    "작업 폴더가 없다 — `pm-config worktree add <repo> --user-ack <repo>` 로 먼저 만들어라."
}

/// `NO_WORK_FOLDER_FIX` — 대여 기록에 행이 없을 때의 안내(앞말 + [`no_work_folder_fix`]).
pub const NO_WORK_FOLDER_FIX: &str =
    "이 홈의 슬롯 대여 기록에 행이 하나도 없으면 작업 폴더가 없다 — `pm-config worktree add <repo> --user-ack <repo>` 로 먼저 만들어라.";

/// `_identity_coordinates(key, rows)` — 정체성 키의 재접속 좌표 `(repo, 번호)`. 행이 있으면 행 값이 먼저이고, 행이 없으면 키를
/// `rpartition("_")` 로 나눈다(꼬리가 10진 숫자일 때만). 행의 repo 가 하나가 아니면 둘 다 None, 번호가 하나가 아니면 번호만 None.
/// 꼬리의 숫자는 유니코드 10진(`\d`)만 받는다. u64 를 넘으면 `OverflowError` 엔진 오류(Rust 판만).
pub fn identity_coordinates(key: &str, rows: &[JValue]) -> Result<(Option<String>, Option<u64>), EngineError> {
    if rows.is_empty() {
        let Some((head, tail)) = key.rsplit_once('_') else { return Ok((None, None)) };
        if head.is_empty() || tail.is_empty() || !tail.chars().all(|c| py_decimal_value(c).is_some()) {
            return Ok((None, None));
        }
        return Ok(slot_number_for_repo(head, key)?.map_or((None, None), |number| (Some(head.to_string()), Some(number))));
    }
    let mut repos: Vec<&str> = rows.iter().filter_map(|row| row.get("repo").and_then(JValue::as_str)).filter(|repo| !repo.is_empty()).collect();
    repos.sort_unstable();
    repos.dedup();
    let [repo] = repos[..] else { return Ok((None, None)) };
    let mut numbers = BTreeSet::new();
    for row in rows {
        numbers.extend(row_slot_numbers(repo, row.get("slot"), row.get("session"))?);
    }
    let number = if numbers.len() == 1 { numbers.into_iter().next() } else { None };
    Ok((Some(repo.to_string()), number))
}

#[cfg(test)]
mod tests {
    //! Python `tests/test_identity_args.py` 의 옮김 15개(설계 라운드 시험 대응표).
    use super::*;

    fn repos(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    /// 다른 동작 — 행 없는 키의 꼬리 번호는 슬롯 폴더 번호와 같은 규칙(Python `\d`, 유니코드 10진)이다. Python `isdigit` 은
    /// 위 첨자·동그라미 숫자도 참이라 `int()` 가 `ValueError` 로 터지지만, Rust 는 번호 아님(좌표 없음)이다. 10진 숫자는 같다.
    #[test]
    fn identity_coordinates_tail_uses_slot_number_rule() {
        for (key, want) in [("code_3", Some(3)), ("code_\u{663}", Some(3)), ("code_\u{ff13}", Some(3))] {
            assert_eq!(identity_coordinates(key, &[]).unwrap(), (Some("code".to_string()), want), "{key}");
        }
        for key in ["code_\u{b2}", "code_\u{2460}", "code_", "_3", "code"] {
            assert_eq!(identity_coordinates(key, &[]).unwrap(), (None, None), "{key}");
        }
    }

    #[test]
    fn parse_identity_repo_and_slot_yields_slot_kind() {
        let identity = parse_identity(Some("myproj"), Some(3), None).unwrap();
        assert_eq!(identity.kind, IdentityKind::Slot);
        assert_eq!((identity.repo.as_deref(), identity.slot, identity.task), (Some("myproj"), Some(3), None));
    }

    #[test]
    fn parse_identity_repo_alone_yields_repo_kind() {
        let identity = parse_identity(Some("myproj"), None, None).unwrap();
        assert_eq!(identity.kind, IdentityKind::Repo);
        assert_eq!((identity.repo.as_deref(), identity.slot, identity.task), (Some("myproj"), None, None));
    }

    #[test]
    fn parse_identity_no_args_yields_none_kind() {
        let identity = parse_identity(None, None, None).unwrap();
        assert_eq!(identity, Identity { kind: IdentityKind::None, repo: None, slot: None, task: None });
    }

    #[test]
    fn parse_identity_slot_without_repo_fails_loud() {
        let error = parse_identity(None, Some(1), None).unwrap_err();
        assert_eq!(error.to_string(), "--slot 은 --repo 필수 — --repo <name> --slot <N>");
    }

    #[test]
    fn parse_identity_slot_below_one_fails_loud() {
        for bad in [0, -1] {
            let error = parse_identity(Some("A"), Some(bad), None).unwrap_err();
            assert_eq!(error.to_string(), "--slot 은 1 이상의 슬롯 번호여야 한다 (work/<repo>_<N>).");
        }
    }

    #[test]
    fn parse_identity_returns_discriminated_value_not_bare_string() {
        let identity = parse_identity(Some("A"), Some(1), None).unwrap();
        assert!(matches!(identity.kind, IdentityKind::Slot));
    }

    #[test]
    fn parse_identity_task_is_orthogonal_to_slot() {
        let task_only = parse_identity(None, None, Some("myjob")).unwrap();
        assert_eq!((task_only.kind, task_only.task.as_deref()), (IdentityKind::None, Some("myjob")));
        assert_eq!((task_only.repo, task_only.slot), (None, None));
        let with_slot = parse_identity(Some("A"), Some(2), Some("myjob")).unwrap();
        assert_eq!(with_slot.kind, IdentityKind::Slot);
        assert_eq!((with_slot.repo.as_deref(), with_slot.slot, with_slot.task.as_deref()), (Some("A"), Some(2), Some("myjob")));
    }

    #[test]
    fn parse_identity_task_absent_is_none() {
        assert_eq!(parse_identity(Some("A"), Some(1), None).unwrap().task, None);
        assert_eq!(parse_identity(None, None, None).unwrap().task, None);
    }

    #[test]
    fn is_reserved_task_name_rejects_registered_repo_slot_pattern() {
        let registered = repos(&["project_manager", "finance"]);
        assert!(is_reserved_task_name("project_manager_1", &registered));
        assert!(is_reserved_task_name("finance_12", &registered));
        assert!(is_reserved_task_name("my_repo_3", &repos(&["my_repo"])));
    }

    #[test]
    fn is_reserved_task_name_allows_free_format() {
        let registered = repos(&["project_manager", "finance"]);
        for ok in ["payments-refactor", "project_manager", "sikdan_2", "hotfix", "job_v2_thing"] {
            assert!(!is_reserved_task_name(ok, &registered), "{ok}");
        }
        assert!(!is_reserved_task_name("finance_prod", &registered));
        assert!(!is_reserved_task_name("finance", &registered));
    }

    #[test]
    fn f6_slot_only_without_repo_rejected_at_parse() {
        let error = parse_identity(None, Some(3), Some("job8")).unwrap_err();
        assert!(error.to_string().contains("--repo"));
    }

    #[test]
    fn validate_task_name_rejects_unsafe() {
        let bad = ["", "   ", "a b", "a\tb", "foo)bar", "(x)", "a/b", "a\\b", ".hidden", "..", ".", "sub/name"];
        for name in bad {
            for os in [Os::Windows, Os::Other] {
                assert!(validate_task_name(name, &[], os).is_err(), "{name:?} {os:?}");
            }
        }
        let error = validate_task_name("a b", &[], Os::Other).unwrap_err();
        assert_eq!(
            error.to_string(),
            "부적합 task 명 'a b' — 공백·탭 등 whitespace 불가 (CLI/relay `--task <task>` 인자 경계 파손 방지)"
        );
    }

    #[test]
    fn validate_task_name_accepts_safe() {
        for ok in ["job1", "payments-refactor", "결제_리팩터", "a_2_3", "T-0355work"] {
            assert_eq!(validate_task_name(ok, &[], Os::Other), Ok(()));
            assert_eq!(validate_task_name(ok, &repos(&["other"]), Os::Windows), Ok(()));
        }
    }

    #[test]
    fn validate_task_name_rejects_reserved_slot_pattern() {
        let error = validate_task_name("project_manager_1", &repos(&["project_manager"]), Os::Other).unwrap_err();
        assert!(error.to_string().contains("폴더 이름 패턴"));
        assert!(!error.to_string().contains("슬롯 세션"));
        assert_eq!(validate_task_name("project_manager_1", &repos(&["finance"]), Os::Other), Ok(()));
    }

    #[test]
    fn t0962_identity_has_no_session_and_slot_helpers_are_gone() {
        let identity = parse_identity(Some("proj"), Some(3), None).unwrap();
        assert_eq!(
            (identity.kind, identity.repo.as_deref(), identity.slot, identity.task),
            (IdentityKind::Slot, Some("proj"), Some(3), None)
        );
    }

    #[test]
    fn windows_drive_prefix_is_not_a_single_component() {
        assert_eq!(validate_task_name("C:x", &[], Os::Windows).unwrap_err().reason, "단일 path 컴포넌트가 아님");
        assert_eq!(validate_task_name("C:x", &[], Os::Other), Ok(()));
    }

    #[test]
    fn slot_numbers_follow_python_and_overflow_is_an_error() {
        assert_eq!(slot_number_for_repo("A", "A_3").unwrap(), Some(3));
        assert_eq!(slot_number_for_repo("A", "A_007").unwrap(), Some(7));
        assert_eq!(slot_number_for_repo("A", "A_\u{ff11}\u{0663}").unwrap(), Some(13), "유니코드 10진");
        assert_eq!(slot_number_for_repo("a.b", "a.b_1").unwrap(), Some(1));
        for text in ["axb_1", "A_", "A_1\n", "A_1x", " A_1", "B_1", "A__1"] {
            assert_eq!(slot_number_for_repo(if text == "axb_1" { "a.b" } else { "A" }, text).unwrap(), None, "{text:?}");
        }
        assert_eq!(slot_number_for_repo("A", &format!("A_{}", u64::MAX)).unwrap(), Some(u64::MAX));
        let error = slot_number_for_repo("A", &format!("A_{}", "9".repeat(20))).unwrap_err();
        assert_eq!((error.kind.as_str(), error.detail.as_str()), ("OverflowError", "슬롯 번호가 u64 범위를 넘는다: 'A_99999999999999999999'"));
        let row = row_slot_numbers("A", Some(&JValue::Str(format!("work/A_{}", "9".repeat(20)))), None).unwrap_err();
        assert_eq!(row.kind, "OverflowError");
    }

    #[test]
    fn normalize_slot_value_and_row_numbers() {
        assert_eq!(normalize_slot_value("  work\\A_1\\ "), "work/A_1");
        assert_eq!(normalize_slot_value("work/A_1///"), "work/A_1");
        assert_eq!(normalize_slot_value("/"), "/");
        assert_eq!(normalize_slot_value("//"), "/");
        assert_eq!(normalize_slot_value(""), "");
        let text = |value: &str| JValue::Str(value.to_string());
        let numbers = |slot: Option<&JValue>, session: Option<&JValue>| row_slot_numbers("A", slot, session).unwrap().into_iter().collect::<Vec<_>>();
        assert_eq!(numbers(Some(&text("work/A_2/")), Some(&text("A_5"))), [2, 5]);
        assert_eq!(numbers(Some(&text(".")), Some(&text("A_1"))), [1]);
        assert_eq!(numbers(Some(&text("work/B_2")), Some(&JValue::Null)), Vec::<u64>::new());
        assert_eq!(numbers(Some(&JValue::Int(3)), None), Vec::<u64>::new());
        assert_eq!(numbers(None, Some(&JValue::Bool(true))), Vec::<u64>::new());
        assert_eq!(RecordStatus::Ok.as_str(), "ok");
        assert_eq!(RecordStatus::Missing.as_str(), "ledger-missing");
    }

    #[test]
    fn no_work_folder_fix_text() {
        assert_eq!(no_work_folder_fix(), "작업 폴더가 없다 — `pm-config worktree add <repo> --user-ack <repo>` 로 먼저 만들어라.");
        assert_eq!(NO_WORK_FOLDER_FIX, format!("이 홈의 슬롯 대여 기록에 행이 하나도 없으면 {}", no_work_folder_fix()));
    }

    #[test]
    fn path_component_rejection_reasons() {
        assert_eq!(path_component_rejection("code_1"), None);
        assert_eq!(path_component_rejection(""), Some("빈 값(경로 마디가 아니다)".to_string()));
        assert_eq!(path_component_rejection("a/b").unwrap(), "'a/b' — 경로구분자('/')를 포함한 값은 단일 마디가 아니다");
        assert_eq!(path_component_rejection("a\\b").unwrap(), "'a\\\\b' — 경로구분자('\\\\')를 포함한 값은 단일 마디가 아니다");
        assert_eq!(path_component_rejection("*a:").unwrap(), "'*a:' — Windows 금지 문자(*:)를 포함한다(드라이브 표기 `C:` 포함)");
        assert_eq!(path_component_rejection("nul.txt").unwrap(), "'nul.txt' — Windows 예약 장치 이름이다");
        assert_eq!(path_component_rejection("COM0"), None);
        assert_eq!(path_component_rejection("..").unwrap(), "'..' — 현재/상위 마디는 이름이 아니다");
    }

    /// `slot_path_name` — 끝 빗금·백슬래시·앞뒤 공백을 정규화한 뒤 마지막 마디.
    #[test]
    fn slot_path_name_takes_the_last_component() {
        for (value, want) in [
            ("work/A_1", "A_1"),
            ("work/A_1/", "A_1"),
            ("work\\A_1", "A_1"),
            (" work/A_1 ", "A_1"),
            ("D:/x/A_1", "A_1"),
            ("A_1", "A_1"),
            (".", "."),
            ("/", ""),
            ("", ""),
        ] {
            assert_eq!(slot_path_name(value), want, "{value:?}");
        }
    }
}
