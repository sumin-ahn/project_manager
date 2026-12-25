//! log 의 인계 머리에서 task 의 차수 읽기 (Python `domain/session_history.py`).

use crate::exit::EngineError;
use crate::ticket_rules::py_decimal_u64;
use pm_pycompat::pyfmt::py_repr_str;
use regex::Regex;
use std::sync::OnceLock;

/// `_TASK_HANDOFF_HEADER_RE`.
pub(crate) fn task_handoff_header_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^## \[\d{4}-\d{2}-\d{2}\]\s+handoff\s*\|\s*PM\s+(?P<num>\d+)차\s+\(task:(?P<task>[^)]+)\).*$").expect("상수 정규식"))
}

/// `세션 차수가 u64 범위를 넘는다: '<숫자 글>'`(Rust 판만, D2).
pub(crate) fn session_overflow(digits: &str) -> EngineError {
    EngineError::new("범위 초과", format!("세션 차수가 u64 범위를 넘는다: {}", py_repr_str(digits)))
}

/// `\d` 열 차수를 읽는다. 넘치면 `OverflowError`.
pub(crate) fn session_number(digits: &str) -> Result<u64, EngineError> {
    py_decimal_u64(digits).ok_or_else(|| session_overflow(digits))
}

/// `names`(그 task 의 지금 이름과 지난 이름들) 가운데 하나로 적힌 인계 머리의 가장 높은 차수(없으면 None).
pub fn task_log_highest_session(log_text: &str, names: &[String]) -> Result<Option<u64>, EngineError> {
    let numbers = task_handoff_header_re().captures_iter(log_text).filter(|caps| names.iter().any(|name| *name == caps["task"])).map(|caps| session_number(&caps["num"]));
    Ok(numbers.collect::<Result<Vec<_>, _>>()?.into_iter().max())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_highest_number_of_this_task_wins() {
        let head = |number: &str, task: &str| format!("## [2026-12-01] handoff | PM {number}차 (task:{task}) → 다음 PM 세션\n");
        let log = [head("3", "main"), head("12", "main"), head("7", "main"), head("99", "doc"), "## [2026-12-01] fix | PM 50차 (task:main)\n".into()].concat();
        let names = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<Vec<_>>();
        assert_eq!(task_log_highest_session(&log, &names(&["main"])).unwrap(), Some(12));
        assert_eq!(task_log_highest_session(&log, &names(&["main", "doc"])).unwrap(), Some(99), "지난 이름의 항목도 센다");
        assert_eq!(task_log_highest_session(&log, &names(&["mai"])).unwrap(), None);
        assert_eq!(task_log_highest_session(&head("99999999999999999999", "main"), &names(&["main"])).unwrap_err().kind, "범위 초과");
    }
}
