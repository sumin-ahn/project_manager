//! 위임 라운드 기록 읽기와 티켓 자리 (Python `infra/delegate_records.py` 의 읽기 몫).
//!
//! `delegate-rounds.jsonl` 을 쓴 순서대로 읽고 행마다 형식을 확인한다. 파일이 없으면(`NotFound` 만) 빈 목록, 읽기 실패와 UTF-8
//! 아님은 `DelegateError` 다. 손상 행은 경고 한 줄 뒤 건너뛴다.

use crate::fs::{read_bytes, utf8_error_message, FsError};
use crate::out::Out;
use crate::paths::display;
use pm_core::delegate_errors::DelegateError;
use pm_core::exit::EngineError;
use pm_core::ticket_rules::is_valid_ticket_id;
use pm_pycompat::pyfmt::{py_splitlines, py_strip};
use pm_pycompat::pyjson::{loads, JValue, JsonErrorKind};
use regex::Regex;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

/// `TICKET_COPY_ROLES` — 라운드 파일을 남기는 역할(라운드 파일 이름이 받는 역할 집합과 같다).
pub const TICKET_COPY_ROLES: [&str; 5] = ["developer", "code-reviewer", "architect", "researcher", "additional-reviewer"];
/// `TICKET_COPY_REL_ROOT` 의 마디.
pub const TICKET_COPY_REL_ROOT: [&str; 3] = [".project_manager", ".local", "delegate-ticket-copies"];
/// `DELEGATE_ROUNDS_RECORD_REL_PATH` 의 마디.
const RECORD_REL_PATH: [&str; 3] = [".project_manager", ".local", "delegate-rounds.jsonl"];
const REQUIRED_FIELDS: [&str; 9] = ["ticket", "role", "ordinal", "run_id", "copy", "board_rel", "prepared_at", "collected_at", "cluster"];
const OPTIONAL_FIELDS: [&str; 5] = ["abandoned_at", "owner_pid", "superseded_by_ordinal", "discard_reason", "base_rev"];

/// `DelegateError` 와 그 밖의 엔진 오류.
#[derive(Debug)]
pub enum DelegateRecordsError {
    Delegate(DelegateError),
    Engine(EngineError),
}

impl From<DelegateRecordsError> for EngineError {
    fn from(error: DelegateRecordsError) -> Self {
        match error {
            DelegateRecordsError::Delegate(error) => error.into(),
            DelegateRecordsError::Engine(error) => error,
        }
    }
}

fn run_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[0-9a-f]{32}\z").expect("run_id 정규식"))
}

pub(crate) fn cluster_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\AC-[A-Za-z0-9][A-Za-z0-9._-]*\z").expect("묶음 id 정규식"))
}

fn joined(base: &Path, parts: &[&str]) -> PathBuf {
    parts.iter().fold(base.to_path_buf(), |path, part| path.join(part))
}

/// `_delegate_rounds_record_path(pm_home)` — 부르는 쪽이 이미 풀어 둔 PM 홈을 받는다.
pub fn record_path(pm_home: &Path) -> PathBuf {
    joined(pm_home, &RECORD_REL_PATH)
}

fn non_empty_str(value: &JValue) -> bool {
    matches!(value, JValue::Str(text) if !text.is_empty())
}

/// Python `isinstance(v, int) and not isinstance(v, bool) and v > 0`.
fn positive_int(value: &JValue) -> bool {
    match value {
        JValue::Int(number) => *number > 0,
        JValue::BigInt(text) => !text.starts_with('-'),
        _ => false,
    }
}

/// `_is_valid_discard_reason`.
pub(crate) fn valid_discard_reason(value: &JValue) -> bool {
    matches!(value, JValue::Str(text) if !py_strip(text).is_empty() && !text.contains('\n') && !text.contains('\r'))
}

/// `".." in PurePosixPath(text).parts`.
fn has_parent_part(text: &str) -> bool {
    text.split('/').any(|part| part == "..")
}

/// `_delegate_rounds_record_row` — 형식이 맞으면 Ok(()), 아니면 그 행의 `DelegateError` 글. 해시할 수 없는 역할 값은
/// Python 처럼 `TypeError` 엔진 오류다.
pub(crate) fn check_row(row: &JValue, line_number: usize) -> Result<Result<(), String>, EngineError> {
    let JValue::Obj(pairs) = row else { return Ok(Err(format!("위임 라운드 기록 schema 불일치: line={line_number}"))) };
    let has = |key: &str| pairs.iter().any(|(name, _)| name == key);
    let known = |key: &str| REQUIRED_FIELDS.contains(&key) || OPTIONAL_FIELDS.contains(&key);
    if !REQUIRED_FIELDS.iter().all(|key| has(key)) || !pairs.iter().all(|(key, _)| known(key)) {
        return Ok(Err(format!("위임 라운드 기록 schema 불일치: line={line_number}")));
    }
    let get = |key: &str| row.get(key).expect("필수 키를 확인했다");
    let mismatch = || Ok(Err(format!("위임 라운드 기록 값 형식 불일치: line={line_number}")));
    // Python 의 `or` 사슬은 ticket 을 먼저 본다 — ticket 이 틀리면 role 을 보지 않아 해시할 수 없는 role 도 TypeError 가 아니다.
    // 사슬에서 예외를 낼 수 있는 자리는 role 의 `in frozenset` 하나뿐이고 나머지는 참거짓만 낸다.
    let ticket_ok = matches!(get("ticket"), JValue::Str(ticket) if is_valid_ticket_id(ticket));
    if !ticket_ok {
        return mismatch();
    }
    let role_ok = match get("role") {
        JValue::Arr(_) | JValue::Obj(_) => {
            let kind = if matches!(get("role"), JValue::Arr(_)) { "list" } else { "dict" };
            return Err(EngineError::new("형식 오류", format!("비교 열쇠로 쓸 수 없는 값이다 ({kind})")));
        }
        JValue::Str(role) => TICKET_COPY_ROLES.contains(&role.as_str()),
        _ => false,
    };
    let run_id_ok = matches!(get("run_id"), JValue::Str(run_id) if run_id_re().is_match(run_id));
    let copy_ok = matches!(get("copy"), JValue::Str(copy) if Path::new(copy).is_absolute());
    let board_rel_ok = matches!(get("board_rel"),
        JValue::Str(rel) if !rel.is_empty() && !Path::new(rel).is_absolute() && !has_parent_part(rel));
    let collected_ok = matches!(get("collected_at"), JValue::Null) || non_empty_str(get("collected_at"));
    let optional_ok = |key: &str, check: &dyn Fn(&JValue) -> bool| row.get(key).is_none_or(check);
    let valid = role_ok
        && positive_int(get("ordinal"))
        && run_id_ok
        && copy_ok
        && board_rel_ok
        && non_empty_str(get("prepared_at"))
        && collected_ok
        && optional_ok("abandoned_at", &non_empty_str)
        && optional_ok("owner_pid", &positive_int)
        && optional_ok("superseded_by_ordinal", &positive_int)
        && optional_ok("discard_reason", &valid_discard_reason)
        && matches!(get("cluster"), JValue::Str(text) if cluster_id_re().is_match(text));
    if valid { Ok(Ok(())) } else { mismatch() }
}

/// `_delegate_rounds_records(pm_home)` — 쓴 순서대로의 형식이 맞는 행.
pub(crate) fn records(pm_home: &Path, out: &Out) -> Result<Vec<JValue>, DelegateRecordsError> {
    let path = record_path(pm_home);
    let shown = display(&path);
    let raw = match read_bytes(&path) {
        Ok(raw) => raw,
        Err(FsError::Io { error, .. }) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(DelegateRecordsError::Delegate(DelegateError::new(format!("위임 라운드 기록 읽기 실패: {shown}: {error}")))),
    };
    let text = std::str::from_utf8(&raw).map_err(|error| {
        DelegateRecordsError::Delegate(DelegateError::new(format!("위임 라운드 기록 비-UTF8: {shown}: {}", utf8_error_message(&raw, &error))))
    })?;
    let mut rows = Vec::new();
    for (index, line) in py_splitlines(text, false).into_iter().enumerate() {
        let line_number = index + 1;
        if py_strip(line).is_empty() {
            continue;
        }
        let problem = match loads(line) {
            Ok(row) => match check_row(&row, line_number).map_err(DelegateRecordsError::Engine)? {
                Ok(()) => {
                    rows.push(row);
                    continue;
                }
                Err(problem) => problem,
            },
            Err(error) if error.kind == JsonErrorKind::Invalid => error.message,
            Err(error) => {
                return Err(DelegateRecordsError::Engine(EngineError::new(
                    if error.kind == JsonErrorKind::TooDeep { "깊이 초과" } else { "위임 라운드 기록" },
                    format!("위임 라운드 기록을 읽지 못했다: {shown}: line={line_number}: {}", error.message),
                )))
            }
        };
        out.err_line(&format!("경고: 위임 라운드 기록 손상 행 건너뜀: {shown}: line={line_number} · {problem}"));
    }
    Ok(rows)
}

fn text_of<'a>(row: &'a JValue, key: &str) -> &'a str {
    match row.get(key) {
        Some(JValue::Str(text)) => text,
        _ => "",
    }
}

/// `ticket_copy_records(pm_home, ticket=, uncollected=)` — copy 별 마지막 행을 준비 시각 최신순으로(같은 시각은 처음 나온 순서).
pub fn ticket_copy_records(
    pm_home: &Path,
    out: &Out,
    ticket: Option<&str>,
    uncollected: bool,
) -> Result<Vec<JValue>, DelegateRecordsError> {
    let mut latest: Vec<(String, JValue)> = Vec::new();
    for row in records(pm_home, out)? {
        let copy = text_of(&row, "copy").to_string();
        match latest.iter_mut().find(|(key, _)| *key == copy) {
            Some((_, slot)) => *slot = row,
            None => latest.push((copy, row)),
        }
    }
    let mut rows: Vec<JValue> = latest
        .into_iter()
        .map(|(_, row)| row)
        .filter(|row| ticket.is_none_or(|ticket| text_of(row, "ticket") == ticket))
        .filter(|row| !uncollected || (row.get("collected_at") == Some(&JValue::Null) && row.get("abandoned_at").is_none()))
        .collect();
    // sorted(key=prepared_at, reverse=True) — 뒤집고 안정 정렬한 뒤 다시 뒤집는다.
    rows.reverse();
    rows.sort_by(|a, b| text_of(a, "prepared_at").cmp(text_of(b, "prepared_at")));
    rows.reverse();
    Ok(rows)
}

/// `_cluster_run_relative_dir(cluster, run_id)` — `<뿌리>/<묶음>/<run_id>`(슬롯 뿌리 기준 상대 경로).
pub fn cluster_run_relative_dir(cluster: &str, run_id: &str) -> PathBuf {
    let root: PathBuf = TICKET_COPY_REL_ROOT.iter().collect();
    root.join(cluster).join(run_id)
}

/// `_ticket_run_relative_dir(cluster, run_id, ticket)` — `<뿌리>/<묶음>/<run_id>/<티켓>`.
pub fn ticket_run_relative_dir(cluster: &str, run_id: &str, ticket: &str) -> PathBuf {
    cluster_run_relative_dir(cluster, run_id).join(ticket)
}

/// `_is_valid_cluster_id(text)`.
pub fn is_valid_cluster_id(text: &str) -> bool {
    cluster_id_re().is_match(text)
}

/// `_row_ticket_relative_dir(row)` — `<뿌리>/<묶음>/<run_id>/<티켓>`. 형식 검사를 지난 행(묶음 칸이 필수)만 받는다. 묶음 칸 없는 v1.10 행은
/// 다리가 채우고, 다리 뒤 다시 보이면 손상 행으로 건너뛴다.
pub fn row_ticket_relative_dir(row: &JValue) -> PathBuf {
    ticket_run_relative_dir(text_of(row, "cluster"), text_of(row, "run_id"), text_of(row, "ticket"))
}

/// Python `Path.parts` 의 글 목록.
pub fn path_parts(path: &Path) -> Vec<String> {
    path.components()
        .filter(|component| !matches!(component, Component::CurDir))
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_core::round_rules::ROLE_LABELS;

    /// `test_ticket_rounds.py::test_round_roles_match_the_delegate_round_role_authority`. `qa` 는 역할 세션만 맡는다.
    #[test]
    fn round_roles_match_the_delegate_round_role_authority() {
        let mut copy_roles = TICKET_COPY_ROLES.to_vec();
        copy_roles.sort_unstable();
        let mut labels: Vec<&str> = ROLE_LABELS.iter().map(|(role, _)| *role).filter(|role| *role != "qa").collect();
        labels.sort_unstable();
        assert_eq!(copy_roles, labels);
    }

    #[test]
    fn row_checks_follow_python_rules() {
        // `copy` 는 그 OS 의 절대 경로여야 한다(Python `Path.is_absolute` 와 같음, Windows 에서 `/x/y` 는 절대 경로가 아니다).
        let copy = if cfg!(windows) { "C:/x/y" } else { "/x/y" };
        let good = format!(
            r#"{{"ticket":"T-0001","role":"developer","ordinal":1,"run_id":"0123456789abcdef0123456789abcdef","copy":"{copy}","board_rel":"a/b","prepared_at":"t","collected_at":null,"cluster":"C-T-0001"}}"#
        );
        let good = good.as_str();
        assert_eq!(check_row(&loads(good).unwrap(), 1).unwrap(), Ok(()));
        let bad = good.replace("\"ordinal\":1", "\"ordinal\":true");
        assert!(check_row(&loads(&bad).unwrap(), 2).unwrap().unwrap_err().contains("값 형식 불일치: line=2"));
        let extra = good.replace("\"collected_at\":null", "\"collected_at\":null,\"x\":1");
        assert!(check_row(&loads(&extra).unwrap(), 3).unwrap().unwrap_err().contains("schema 불일치"));
        let list_role = good.replace("\"developer\"", "[1]");
        assert_eq!(check_row(&loads(&list_role).unwrap(), 4).unwrap_err().detail, "비교 열쇠로 쓸 수 없는 값이다 (list)");
        // ticket 이 틀린 행은 role 이 목록·사전이어도 값 형식 불일치다(Python: DelegateError, 경고 뒤 그 행 건너뜀).
        for role in ["[1]", "{\"a\":1}"] {
            let broken = good.replace("\"T-0001\"", "123").replace("\"developer\"", role);
            assert_eq!(check_row(&loads(&broken).unwrap(), 5).unwrap(), Err("위임 라운드 기록 값 형식 불일치: line=5".to_string()));
        }
        let dict_role = good.replace("\"developer\"", "{\"a\":1}");
        assert_eq!(check_row(&loads(&dict_role).unwrap(), 6).unwrap_err().detail, "비교 열쇠로 쓸 수 없는 값이다 (dict)");
        assert!(has_parent_part("a/../b") && !has_parent_part("a/..b"));
    }

    /// 기본 9키 행에 `extra` 칸(JSON 조각, `,"k":v` 꼴)을 붙인 행.
    fn row_with(extra: &str) -> JValue {
        let copy = if cfg!(windows) { "C:/x/y" } else { "/x/y" };
        loads(&format!(
            r#"{{"ticket":"T-0001","role":"developer","ordinal":1,"run_id":"0123456789abcdef0123456789abcdef","copy":"{copy}","board_rel":"a/b","prepared_at":"t","collected_at":null,"cluster":"C-T-0001"{extra}}}"#
        ))
        .unwrap()
    }

    fn value_mismatch(extra: &str) -> bool {
        check_row(&row_with(extra), 1).unwrap() == Err("위임 라운드 기록 값 형식 불일치: line=1".to_string())
    }

    /// 선택 키 둘(`abandoned_at`, `owner_pid`)과 폐기 사유를 받는다(Python `test_ticket_abandon.py::test_record_row_accepts_the_two_optional_keys`,
    /// `test_record_row_accepts_a_discard_reason`).
    #[test]
    fn record_row_accepts_optional_keys_and_a_discard_reason() {
        assert_eq!(check_row(&row_with(r#","abandoned_at":"2026-08-22T01:00:00+00:00","owner_pid":4242"#), 1).unwrap(), Ok(()));
        assert_eq!(check_row(&row_with(r#","abandoned_at":"2026-09-02T01:00:00+00:00","discard_reason":"티켓 폐기""#), 1).unwrap(), Ok(()));
    }

    /// 읽을 값 없는 폐기 사유, null·빈 `abandoned_at`, 생존 조회가 없음으로 읽는 `owner_pid`(0·음수·불·글·null)는 기록 경계에서 값 형식
    /// 불일치다(Python `test_record_row_rejects_discard_reasons_without_a_readable_value`, `test_record_row_rejects_null_or_empty_abandoned_at`,
    /// `test_record_row_rejects_owner_pid_values_that_query_as_absent`).
    #[test]
    fn record_row_rejects_unreadable_optional_values() {
        for bad in ["null", r#""""#, r#""   ""#, r#""첫 줄\n둘째 줄""#, "5"] {
            assert!(value_mismatch(&format!(r#","discard_reason":{bad}"#)), "discard_reason {bad}");
        }
        for bad in ["null", r#""""#] {
            assert!(value_mismatch(&format!(r#","abandoned_at":{bad}"#)), "abandoned_at {bad}");
        }
        for bad in ["0", "-1", "true", r#""4242""#, "null"] {
            assert!(value_mismatch(&format!(r#","owner_pid":{bad}"#)), "owner_pid {bad}");
        }
    }

    /// 필수 키가 빠진 행은 schema 불일치다(Python `test_record_row_still_rejects_missing_required_keys`). 묶음 칸 없는 v1.10 행도 필수 키가
    /// 빠진 행이다(옛 사본 자리 갈래 지움, 다리 B27 이 먼저 채운다).
    #[test]
    fn record_row_rejects_missing_required_keys() {
        for key in ["collected_at", "cluster"] {
            let JValue::Obj(pairs) = row_with("") else { unreachable!("객체 행") };
            let without: Vec<(String, JValue)> = pairs.into_iter().filter(|(name, _)| name != key).collect();
            assert_eq!(check_row(&JValue::Obj(without), 7).unwrap(), Err("위임 라운드 기록 schema 불일치: line=7".to_string()), "{key}");
        }
        for bad in ["null", r#""""#, r#""T-0001""#, "1"] {
            let JValue::Obj(mut pairs) = row_with("") else { unreachable!("객체 행") };
            pairs.retain(|(name, _)| name != "cluster");
            pairs.push(("cluster".to_string(), loads(bad).unwrap()));
            assert_eq!(check_row(&JValue::Obj(pairs), 1).unwrap(), Err("위임 라운드 기록 값 형식 불일치: line=1".to_string()), "{bad}");
        }
    }

    /// 행의 티켓 자리는 묶음 자리 하나뿐이다(옛 `<뿌리>/<티켓>/<run_id>` 갈래 없음).
    #[test]
    fn row_ticket_dir_is_the_cluster_place() {
        let expected: PathBuf = [".project_manager", ".local", "delegate-ticket-copies", "C-T-0001", "0123456789abcdef0123456789abcdef", "T-0001"].iter().collect();
        assert_eq!(row_ticket_relative_dir(&row_with("")), expected);
    }

    /// 묶음 칸 없는 행은 읽을 때 손상 행 경고 뒤 건너뛴다(다른 동작 D7).
    #[test]
    fn records_skip_rows_without_a_cluster() {
        let dir = crate::tempdir::TempDir::new();
        let path = record_path(dir.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let JValue::Obj(mut pairs) = row_with("") else { unreachable!("객체 행") };
        let good = pm_pycompat::pyjson::dumps(&JValue::Obj(pairs.clone()), pm_pycompat::pyjson::JsonLayout::Compact);
        pairs.retain(|(name, _)| name != "cluster");
        let old = pm_pycompat::pyjson::dumps(&JValue::Obj(pairs), pm_pycompat::pyjson::JsonLayout::Compact);
        std::fs::write(&path, format!("{old}\n{good}\n")).unwrap();
        let (out, err) = crate::board_git::testhome::captured();
        let rows = records(dir.path(), &out).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get("cluster"), Some(&JValue::Str("C-T-0001".into())));
        assert!(err.text().contains("위임 라운드 기록 손상 행 건너뜀") && err.text().contains("line=1 · 위임 라운드 기록 schema 불일치: line=1"), "{}", err.text());
    }
}
