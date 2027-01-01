//! 부트스트랩이 읽는 log 의 마지막 항목과 자기 task 의 마지막 handoff (Python `app/bootstrap_history.py` 의
//! `parse_log_last_entry`·`extract_slot_handoff_entry`·`last_handoff_header_line`, task 세션 갈래만).
//!
//! 세션 정체성은 늘 `task:<task>` 다. 슬롯 태그·무태그 handoff 를 자기 것으로 보는 갈래(슬롯·솔로 세션)는 옮기지 않는다(C5).

use crate::bootstrap_rules::{handoff_entry_owned, handoff_headers};
use crate::handoff_text::TASK_TAG_PREFIX;
use crate::log_entries::split_entries;
use pm_pycompat::pyfmt::{py_rstrip, py_strip};
use regex::Regex;
use std::sync::OnceLock;

/// log 항목 하나의 머리 칸(날짜·종류·제목)과 본문. 본문은 자기 task handoff 를 고를 때만 채운다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry<'a> {
    pub date: &'a str,
    pub kind: &'a str,
    pub title: &'a str,
    pub body: Option<&'a str>,
}

/// `## [YYYY-MM-DD] 종류 | 제목` 머리(Python `re.MULTILINE` 과 같이 줄 끝은 `\n` 앞이다).
fn entry_header_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^## \[(\d{4}-\d{2}-\d{2})\]\s+(\S+)\s+\|\s+(.+)$").expect("상수 정규식"))
}

/// 항목의 머리로 읽히는 한 줄인가.
pub fn is_entry_header(line: &str) -> bool {
    !line.contains('\n') && entry_header_re().is_match(line)
}

/// `parse_log_last_entry(log_text)` — 마지막 머리의 날짜·종류·제목(앞뒤 공백을 뗌). 머리가 없으면 None.
pub fn parse_log_last_entry(log: &str) -> Option<LogEntry<'_>> {
    let caps = entry_header_re().captures_iter(log).last()?;
    Some(LogEntry {
        date: caps.get(1).expect("날짜 묶음").as_str(),
        kind: caps.get(2).expect("종류 묶음").as_str(),
        title: py_strip(caps.get(3).expect("제목 묶음").as_str()),
        body: None,
    })
}

/// 이 머리의 태그가 `names`(지금 이름과 지난 이름들) 가운데 하나의 것인가.
fn owned(tag: Option<&str>, names: &[String]) -> bool {
    names.iter().any(|name| handoff_entry_owned(tag, &format!("{TASK_TAG_PREFIX}{name}")))
}

/// `extract_slot_handoff_entry(home, log_text, bound_session="task:<task>")` — 항목으로 나눈 log 에서 첫 handoff 머리의 태그가 이
/// task 인 마지막 항목. 머리 칸은 그 항목의 마지막 머리이고 본문은 항목 글의 끝 공백을 뗀 것이다. 없으면 None.
pub fn task_handoff_entry<'a>(log: &'a str, names: &[String]) -> Option<LogEntry<'a>> {
    let (_, entries) = split_entries(log);
    let selected = entries
        .into_iter()
        .filter(|(_, text)| handoff_headers(text).first().is_some_and(|header| owned(header.tag, names)))
        .last()?
        .1;
    let mut entry = parse_log_last_entry(selected)?;
    entry.body = Some(py_rstrip(selected));
    Some(entry)
}

/// `last_handoff_header_line(home, log_text, bound_session="task:<task>")` — 이 task 의 마지막 handoff 머리 줄 전체(사용자 연속성의
/// `git log -S` 찾을 글). 없으면 None.
pub fn last_handoff_header_line<'a>(log: &'a str, names: &[String]) -> Option<&'a str> {
    handoff_headers(log).into_iter().filter(|header| owned(header.tag, names)).last().map(|header| header.line)
}

#[cfg(test)]
mod tests {
    //! 같은 입력의 Python 결과 대조는 비교 자료 `bootstrap` 묶음(`tests/logrule_parity.rs`)이 본다. 여기는 자기 task 고르기 둘.
    use super::*;

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    const LOG: &str = "# Log\n\n## [2026-08-01] handoff | PM 1차 (task:alpha) → 다음 PM 세션\n\n- alpha 1차 본문\n\n\
        ## [2026-08-02] handoff | PM 1차 (task:beta) → 다음 PM 세션\n\n- beta 본문\n\n\
        ## [2026-08-03] handoff | PM 9차 → 다음 PM 세션\n\n- 무태그 본문\n\n\
        ## [2026-08-04] complete | T-0001 — 완료 (task:alpha)\n";

    /// Python `test_task_ignores_untagged_and_slot_tagged_log` 의 고르기 몫 — 다른 task 태그와 무태그 handoff 를 고르지 않는다.
    #[test]
    fn task_handoff_entry_picks_only_own_tag() {
        let entry = task_handoff_entry(LOG, &names(&["alpha"])).unwrap();
        assert_eq!((entry.date, entry.kind), ("2026-08-01", "handoff"));
        assert_eq!(entry.title, "PM 1차 (task:alpha) → 다음 PM 세션");
        assert_eq!(entry.body, Some("## [2026-08-01] handoff | PM 1차 (task:alpha) → 다음 PM 세션\n\n- alpha 1차 본문"));
        assert_eq!(task_handoff_entry(LOG, &names(&["beta"])).unwrap().date, "2026-08-02");
        assert_eq!(task_handoff_entry(LOG, &names(&["new", "beta"])).unwrap().date, "2026-08-02", "지난 이름의 항목");
        assert_eq!(task_handoff_entry(LOG, &names(&["gamma"])), None);
        // 이름이 앞부분만 같은 task(`alph`)는 남의 것이다.
        assert_eq!(task_handoff_entry(LOG, &names(&["alph"])), None);
    }

    #[test]
    fn last_handoff_header_line_is_own_full_line() {
        assert_eq!(last_handoff_header_line(LOG, &names(&["alpha"])), Some("## [2026-08-01] handoff | PM 1차 (task:alpha) → 다음 PM 세션"));
        assert_eq!(last_handoff_header_line(LOG, &names(&["gamma"])), None);
        assert_eq!(parse_log_last_entry(LOG).unwrap().kind, "complete");
        assert_eq!(parse_log_last_entry("# 빈 log\n"), None);
    }
}
