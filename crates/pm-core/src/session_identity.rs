//! 세션 정체성의 출처와 하네스 세션이 연 task 찾기 (Python `domain/session_identity.py` 의 `IDENTITY_SOURCE_*`·`session_task`).

use crate::session_rules::PM_NAME;
use pm_pycompat::pyfmt::py_strip;
use pm_pycompat::pyjson::JValue;

/// 핸드오프·완료 기록의 무인자 정체성이 어디서 왔는가.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentitySource {
    /// 현재 폴더가 대여 행의 슬롯 안.
    CwdLease,
    /// 활성 task 가 하나뿐.
    SingleActiveTask,
    Unresolved,
}

impl IdentitySource {
    /// 사람에게 보이는 출처 글(Python 상수 값).
    pub fn as_str(self) -> &'static str {
        match self {
            IdentitySource::CwdLease => "cwd→lease",
            IdentitySource::SingleActiveTask => "단일 활성 task",
            IdentitySource::Unresolved => "정체성 미해소",
        }
    }
}

/// 세션 task 를 찾지 못한 까닭(Python `SESSION_TASK_REASON_*`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionTaskMiss {
    NoSession,
    NoTask { session: String },
    ManyTasks { session: String, names: Vec<String> },
}

impl SessionTaskMiss {
    /// 사람에게 보이는 사유 글.
    pub fn reason(&self) -> String {
        match self {
            SessionTaskMiss::NoSession => "세션 ID 없음".to_string(),
            SessionTaskMiss::NoTask { session } => format!("이 세션이 연 task 없음 (세션 {session})"),
            SessionTaskMiss::ManyTasks { session, names } => format!("이 세션이 연 task 여럿 (세션 {session}: {})", names.join(", ")),
        }
    }
}

/// 세션 기록 행들에서 이 하네스 세션이 연 task 를 찾는다 — 세션 task 를 찾는 규칙은 이것 하나다.
///
/// 세션 ID 를 앞뒤 공백을 떼어 비면 `NoSession`. 이름이 `pm` 이고 `session` 값(앞뒤 공백 뗌)이 세션 ID 와 같은 행이 정확히 하나일
/// 때만 그 `task`(떼지 않은 글)다. 객체가 아니거나 task·세션 값이 글이 아니거나 task 가 공백뿐인 행은 세지 않는다. 여럿이면 task 를
/// 정렬해 사유에 넣는다.
pub fn session_task(rows: &[JValue], session_id: Option<&str>) -> Result<String, SessionTaskMiss> {
    let wanted = session_id.map(py_strip).unwrap_or("");
    if wanted.is_empty() {
        return Err(SessionTaskMiss::NoSession);
    }
    let mut names: Vec<String> = rows
        .iter()
        .filter(|row| matches!(row, JValue::Obj(_)))
        .filter_map(|row| {
            if row.get("name")?.as_str()? != PM_NAME {
                return None;
            }
            let name = row.get("task")?.as_str()?;
            let session = row.get("session")?.as_str()?;
            (!py_strip(name).is_empty() && py_strip(session) == wanted).then(|| name.to_string())
        })
        .collect();
    names.sort();
    match names.len() {
        0 => Err(SessionTaskMiss::NoTask { session: wanted.to_string() }),
        1 => Ok(names.remove(0)),
        _ => Err(SessionTaskMiss::ManyTasks { session: wanted.to_string(), names }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_pycompat::pyjson::loads;

    /// 기대값은 Python `session_identity.session_task` 실측.
    #[test]
    fn session_task_counts_only_text_rows_of_the_session() {
        let rows = |text: &str| match loads(text).unwrap() {
            JValue::Arr(rows) => rows,
            other => panic!("{other:?}"),
        };
        let reason = |result: Result<String, SessionTaskMiss>| result.unwrap_err().reason();
        let table = rows(r#"[{"name": "pm", "task": "main", "session": " s-main "}, {"name": "pm", "task": "b", "session": "s-2"}, {"name": "pm", "task": "a", "session": "s-2"},
            {"name": "pm", "task": 5, "session": "s-x"}, {"name": "pm", "task": "   ", "session": "s-x"}, {"name": "pm", "task": "n", "session": 7}, "row", null,
            {"name": "developer", "task": "main", "session": "s-dev"}, {"name": "pm", "task": " sp ", "session": "s-sp"}]"#);
        assert_eq!(session_task(&table, Some("s-main")), Ok("main".into()));
        assert_eq!(session_task(&table, Some("  s-main \n")), Ok("main".into()));
        assert_eq!(session_task(&table, Some("s-sp")), Ok(" sp ".into()), "이름은 떼지 않는다");
        assert_eq!(reason(session_task(&table, Some("s-2"))), "이 세션이 연 task 여럿 (세션 s-2: a, b)");
        assert_eq!(reason(session_task(&table, Some(" s-x"))), "이 세션이 연 task 없음 (세션 s-x)");
        assert_eq!(reason(session_task(&table, Some("s-dev"))), "이 세션이 연 task 없음 (세션 s-dev)", "역할 세션은 task 를 열지 않는다");
        assert_eq!(reason(session_task(&table, Some("s-zzz"))), "이 세션이 연 task 없음 (세션 s-zzz)");
        for missing in [None, Some(""), Some(" \u{3000}\t")] {
            assert_eq!(session_task(&table, missing), Err(SessionTaskMiss::NoSession));
            assert_eq!(SessionTaskMiss::NoSession.reason(), "세션 ID 없음");
        }
    }
}
