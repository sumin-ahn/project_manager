//! `board list` 뷰 멤버십 판정 (Python `app/ticket_access.py` 의 판정 부분 — 입력은 이미 읽은 값).

use crate::areas_rules::row_get;
use pm_pycompat::pyfmt::{py_str, py_strip};
use pm_pycompat::pyyaml::Value;
use crate::ticket_rules::{claimed_by_user, created_by_session, created_by_user, slot_matches, ticket_prefix, PyTypeError};

pub type AreaRow = Vec<(String, String)>;

/// 한 번의 `list` 실행이 공유하는 판정 입력.
pub struct ViewInputs<'a> {
    pub areas: &'a [AreaRow],
    pub my_user: Option<&'a str>,
    pub my_slot: Option<&'a str>,
    pub area_owner_in_use: bool,
    pub multi_user: bool,
}

/// `fm.get(key) or ""` 를 문자열로 — 참 값인데 문자열이 아니면 파이썬은 뒤 연산에서 TypeError 를 낸다.
pub fn str_or_empty(fm: &Value, key: &str) -> Result<String, PyTypeError> {
    match fm.get(key) {
        None => Ok(String::new()),
        Some(v) if !v.truthy() => Ok(String::new()),
        Some(Value::Str(s)) => Ok(s.clone()),
        Some(other) => Err(PyTypeError(format!(
            "argument of type '{}' is not iterable",
            other.type_name()
        ))),
    }
}

/// `_area_owner_in_use`.
pub fn area_owner_in_use(areas: &[AreaRow]) -> bool {
    areas.iter().any(|row| !py_strip(row_get(row, "area_owner").unwrap_or("")).is_empty())
}

/// `_distinct_area_owners`.
pub fn distinct_area_owners(areas: &[AreaRow]) -> usize {
    let mut owners: Vec<&str> = areas
        .iter()
        .map(|row| py_strip(row_get(row, "area_owner").unwrap_or("")))
        .filter(|o| !o.is_empty())
        .collect();
    owners.sort();
    owners.dedup();
    owners.len()
}

/// `_distinct_ticket_users` 의 한 티켓 몫 — created_by·claimed_by 의 user 토큰.
pub fn ticket_users(fm: &Value) -> Result<Vec<String>, PyTypeError> {
    let mut users = Vec::new();
    if let Some(u) = created_by_user(fm.get("created_by")) {
        users.push(u);
    }
    if let Some(u) = claimed_by_user(&str_or_empty(fm, "claimed_by")?) {
        users.push(u);
    }
    Ok(users)
}

/// `_ticket_area_owner`.
fn ticket_area_owner(inputs: &ViewInputs, tid: &str) -> Option<String> {
    match ticket_prefix(tid) {
        None => {
            if inputs.areas.len() == 1 {
                row_get(&inputs.areas[0], "area_owner").filter(|o| !o.is_empty()).map(str::to_string)
            } else {
                None
            }
        }
        Some(prefix) => inputs
            .areas
            .iter()
            .find(|row| row_get(row, "prefix") == Some(prefix.as_str()))
            .and_then(|row| row_get(row, "area_owner"))
            .filter(|o| !o.is_empty())
            .map(str::to_string),
    }
}

/// `_ticket_owner`.
fn ticket_owner(inputs: &ViewInputs, fm: &Value) -> Option<String> {
    let tid = match fm.get("id") {
        Some(v) if v.truthy() => py_str(v),
        _ => String::new(),
    };
    let area_owner = if inputs.area_owner_in_use { ticket_area_owner(inputs, &tid) } else { None };
    area_owner.or_else(|| created_by_user(fm.get("created_by")))
}

/// `_ticket_is_mine`.
pub fn ticket_is_mine(
    inputs: &ViewInputs,
    status: &str,
    fm: &Value,
    my_slot: Option<&str>,
    multi_user: bool,
    slot_scoped: bool,
) -> Result<bool, PyTypeError> {
    // 파이썬은 my_slot 이 None 이면 `token == None` 이라 어떤 claim 과도 맞지 않는다.
    let matches_slot = |cb: &str| my_slot.is_some_and(|slot| slot_matches(cb, slot));
    let cb = str_or_empty(fm, "claimed_by")?;
    if !cb.is_empty() {
        match claimed_by_user(&cb) {
            Some(cb_user) => {
                if inputs.my_user == Some(cb_user.as_str()) && (!slot_scoped || matches_slot(&cb)) {
                    return Ok(true);
                }
            }
            None => {
                if !multi_user && matches_slot(&cb) {
                    return Ok(true);
                }
            }
        }
    }
    if status == "open" {
        let owner = ticket_owner(inputs, fm);
        if let (Some(me), Some(owner)) = (inputs.my_user.filter(|u| !u.is_empty()), owner.as_deref()) {
            return Ok(owner == me);
        }
        return Ok(!multi_user);
    }
    Ok(false)
}

/// `_in_default_view` — 무인자 `list` 의 세션 스트림 멤버십.
pub fn in_default_view(
    inputs: &ViewInputs,
    status: &str,
    fm: &Value,
    my_user: Option<&str>,
    multi_user: bool,
) -> Result<bool, PyTypeError> {
    let probe = ViewInputs { my_user, ..*inputs };
    let Some(my_session) = inputs.my_slot.filter(|s| !s.is_empty()) else {
        return ticket_is_mine(&probe, status, fm, Some(""), multi_user, false);
    };
    if status == "open" {
        let created_by = match fm.get("created_by") {
            Some(v) if v.truthy() => py_strip(&py_str(v)).to_string(),
            _ => String::new(),
        };
        if created_by_session(&created_by).as_deref() != Some(my_session) {
            return Ok(false);
        }
        let created_user = if created_by.contains('/') {
            created_by_user(Some(&Value::Str(created_by.clone())))
        } else {
            None
        };
        if let (Some(me), Some(cu)) = (my_user, created_user) {
            return Ok(cu == me);
        }
        return Ok(!multi_user);
    }
    let claimed_by = str_or_empty(fm, "claimed_by")?;
    if !slot_matches(&claimed_by, my_session) {
        return Ok(false);
    }
    if let (Some(me), Some(cu)) = (my_user, claimed_by_user(&claimed_by)) {
        return Ok(cu == me);
    }
    Ok(!multi_user)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ticket_rules::parse_ticket_text;

    fn fm(text: &str) -> Value {
        parse_ticket_text(&format!("---\n{text}\n---\n"), "t").unwrap().0
    }

    #[test]
    fn mine_view_user_first() {
        let areas: Vec<AreaRow> = vec![];
        let inputs = ViewInputs { areas: &areas, my_user: Some("alice"), my_slot: None, area_owner_in_use: false, multi_user: true };
        let claimed = fm("id: T-1\nclaimed_by: alice/mytask");
        assert!(ticket_is_mine(&inputs, "claimed", &claimed, Some("mytask"), true, true).unwrap());
        assert!(!ticket_is_mine(&inputs, "claimed", &claimed, Some("other"), true, true).unwrap());
        let bob = fm("id: T-2\nclaimed_by: bob/other");
        assert!(!ticket_is_mine(&inputs, "claimed", &bob, Some("mytask"), true, true).unwrap());
        // 소유 미해소 open: 다중 사용자는 제외, 단일 사용자는 포함.
        let open = fm("id: T-3\ncreated_by:");
        assert!(!ticket_is_mine(&inputs, "open", &open, Some(""), true, false).unwrap());
        assert!(ticket_is_mine(&inputs, "open", &open, Some(""), false, false).unwrap());
    }

    #[test]
    fn default_view_binds_session_and_user() {
        let areas: Vec<AreaRow> = vec![];
        let inputs = ViewInputs { areas: &areas, my_user: Some("alice"), my_slot: Some("main"), area_owner_in_use: false, multi_user: true };
        assert!(in_default_view(&inputs, "open", &fm("id: T-1\ncreated_by: alice/main"), Some("alice"), true).unwrap());
        assert!(!in_default_view(&inputs, "open", &fm("id: T-1\ncreated_by: bob/main"), Some("alice"), true).unwrap());
        assert!(!in_default_view(&inputs, "open", &fm("id: T-1\ncreated_by: alice/other"), Some("alice"), true).unwrap());
        assert!(in_default_view(&inputs, "claimed", &fm("id: T-1\nclaimed_by: alice/main"), Some("alice"), true).unwrap());
    }
}

/// `identity_args.validate_task_name` — 위반이면 파이썬 `InvalidTaskName` 문구.
pub fn validate_task_name(name: &str, registered_repos: &[String]) -> Result<(), String> {
    let fail = |reason: &str| Err(format!("부적합 task 명 {} — {reason}", pm_pycompat::pyfmt::py_repr_str(name)));
    if name.is_empty() || pm_pycompat::pyfmt::py_strip(name).is_empty() {
        return fail("빈 이름(공백 포함)");
    }
    if name.chars().any(pm_pycompat::pyfmt::py_isspace) {
        return fail("공백·탭 등 whitespace 불가 (CLI/relay `--task <task>` 인자 경계 파손 방지)");
    }
    if name.contains('(') || name.contains(')') {
        return fail("괄호 `(`·`)` 불가 (log 헤더 태그 `(task:<task>)` delimiter 파손 방지)");
    }
    if name.contains('/') || name.contains('\\') {
        return fail("path separator(`/`·`\\`) 불가 — 단일 이름이어야");
    }
    if name.starts_with('.') {
        return fail("선행 `.` 불가(숨김/`.`/`..` 상대경로 traversal 방지)");
    }
    // `Path(name).name != name` — 구분자를 이미 걸렀으므로 Windows 드라이브 접두(`C:x`)만 남는다.
    if cfg!(windows) && name.chars().nth(1) == Some(':') {
        return fail("단일 path 컴포넌트가 아님");
    }
    for repo in registered_repos {
        let re = regex::Regex::new(&format!(r"^{}_\d+$", regex::escape(repo))).expect("예약 패턴");
        if re.is_match(name) || name.strip_suffix('\n').is_some_and(|n| re.is_match(n)) {
            return fail("슬롯 폴더 이름 패턴(<repo>_<N>)");
        }
    }
    Ok(())
}
