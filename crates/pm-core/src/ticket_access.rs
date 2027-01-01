//! `board list` 뷰 멤버십 판정 (Python `app/ticket_access.py` 의 판정 부분 — 입력은 이미 읽은 값).

use crate::areas_rules::{row_for_prefix, row_get};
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
        Some(other) => Err(PyTypeError(format!("글이 아니다 ({})", other.type_name()))),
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
pub fn ticket_area_owner(inputs: &ViewInputs, tid: &str) -> Option<String> {
    match ticket_prefix(tid) {
        None => {
            if inputs.areas.len() == 1 {
                row_get(&inputs.areas[0], "area_owner").filter(|o| !o.is_empty()).map(str::to_string)
            } else {
                None
            }
        }
        Some(prefix) => row_for_prefix(inputs.areas, &prefix)
            .and_then(|row| row_get(row, "area_owner"))
            .filter(|o| !o.is_empty())
            .map(str::to_string),
    }
}

/// `_ticket_owner`.
pub fn ticket_owner(inputs: &ViewInputs, fm: &Value) -> Option<String> {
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
    if matches!(status, "draft" | "open") {
        // task 하나의 목록은 만든 task 로 가른다. task 가 적히지 않은 옛 티켓은 어느 것인지 몰라 사용자만 본다.
        let maker = str_or_empty(fm, "created_by")?;
        if slot_scoped && maker.contains('/') && !matches_slot(&maker) {
            return Ok(false);
        }
        let owner = ticket_owner(inputs, fm);
        if let (Some(me), Some(owner)) = (inputs.my_user.filter(|u| !u.is_empty()), owner.as_deref()) {
            return Ok(owner == me);
        }
        return Ok(!multi_user);
    }
    Ok(false)
}

/// 이 task 의 지난 이름(`names` 의 둘째부터)으로 적힌 칸을 지금 이름(첫째)으로 본 머리말. 끝난 티켓은 바꾼 뒤에도 옛 이름으로 적혀 있다.
pub fn with_task_now(fm: Value, names: &[String]) -> Value {
    let Some((now, former)) = names.split_first().filter(|(_, former)| !former.is_empty()) else { return fm };
    let Value::Map(pairs) = fm else { return fm };
    let seen = |(key, value): (Value, Value)| {
        let owner = matches!(key.as_str(), Some("claimed_by" | "created_by")).then(|| value.as_str().and_then(|value| value.rsplit_once('/'))).flatten();
        let moved = owner.filter(|(_, task)| former.iter().any(|name| name == task)).map(|(user, _)| Value::Str(format!("{user}/{now}")));
        (key, moved.unwrap_or(value))
    };
    Value::Map(pairs.into_iter().map(seen).collect())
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
    if matches!(status, "draft" | "open") {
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
        // 이름을 바꾸기 앞에 끝난 티켓도 같은 task 의 것이다.
        let done = fm("id: T-1\nclaimed_by: alice/old");
        let names = ["main".to_string(), "old".to_string()];
        assert!(!in_default_view(&inputs, "done", &with_task_now(done.clone(), &names[..1]), Some("alice"), true).unwrap());
        assert!(in_default_view(&inputs, "done", &with_task_now(done, &names), Some("alice"), true).unwrap());
        assert!(!in_default_view(&inputs, "open", &fm("id: T-1\ncreated_by: alice/other"), Some("alice"), true).unwrap());
        assert!(in_default_view(&inputs, "claimed", &fm("id: T-1\nclaimed_by: alice/main"), Some("alice"), true).unwrap());
    }
}

