//! pm_state 세션 식별 절과 task log 의 차수 추론 (Python `domain/session_history.py`).

use crate::exit::EngineError;
use crate::identity_args::TASK_PM_STATE_EMPTY_MARKER;
use crate::ticket_rules::py_decimal_u64;
use pm_pycompat::pyfmt::{py_isspace, py_repr_str};
use regex::Regex;
use std::sync::OnceLock;

/// `TRIGGER_SESSION_PLACEHOLDER` — 차수를 모를 때 보이는 글(Rust 값은 `None`).
pub const TRIGGER_SESSION_PLACEHOLDER: &str = "?";
/// `_SESSION_SECTION_MARKER` — 세션 식별 절의 표준 제목.
pub const SESSION_SECTION_MARKER: &str = "## 세션 식별 (현재까지 사용된 이름)";
/// `_SESSION_MARKER_NORMALIZED` — 제목에서 공백·`#`·괄호를 뺀 글에 들어 있어야 하는 조각.
const SESSION_MARKER_NORMALIZED: &str = "세션식별";
/// `_MARKER_STRIP_CHARS`.
const MARKER_STRIP_CHARS: [char; 5] = ['#', '(', ')', '（', '）'];

fn regex(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("상수 정규식"))
}

/// 절 후보 `^##(?!#).*$`(여러 줄). 둘러보기를 `##` 뒤 첫 글자가 `#`·줄바꿈이 아님(또는 줄 끝)으로 바꿨다.
fn h2_line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"(?m)^##(?:[^#\n].*)?$")
}

/// 절 끝 `^###? `(여러 줄).
fn section_end_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"(?m)^###? ")
}

/// `_PM_SESSION_MARKER_RE` — `  - **N차**` 줄.
pub(crate) fn pm_session_marker_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"(?m)^  - \*\*(\d+차)\*\*[^\n]*$")
}

/// `_TASK_HANDOFF_HEADER_RE`.
fn task_handoff_header_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"(?m)^## \[\d{4}-\d{2}-\d{2}\]\s+handoff\s*\|\s*PM\s+(?P<num>\d+)차\s+\(task:(?P<task>[^)]+)\).*$")
}

/// `세션 차수가 u64 범위를 넘는다: '<숫자 글>'`(Rust 판만, D2).
pub(crate) fn session_overflow(digits: &str) -> EngineError {
    EngineError::new("OverflowError", format!("세션 차수가 u64 범위를 넘는다: {}", py_repr_str(digits)))
}

/// `\d` 열 차수를 읽는다. 넘치면 `OverflowError`.
pub(crate) fn session_number(digits: &str) -> Result<u64, EngineError> {
    py_decimal_u64(digits).ok_or_else(|| session_overflow(digits))
}

/// 차수 + 1. 넘치면 `OverflowError`.
pub(crate) fn next_session(number: u64, digits: &str) -> Result<u64, EngineError> {
    number.checked_add(1).ok_or_else(|| session_overflow(digits))
}

/// 세션 식별 절 — 글과 pm_state 안의 바이트 자리(`text == &pm_state[start..end]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionSection<'a> {
    pub text: &'a str,
    pub start: usize,
    pub end: usize,
}

/// `_normalize_h2_header` — 공백(Python `isspace`)·`#`·괄호를 뺀 글.
fn normalize_h2_header(line: &str) -> String {
    line.chars().filter(|&c| !py_isspace(c) && !MARKER_STRIP_CHARS.contains(&c)).collect()
}

/// 절 하나의 자리: 제목 줄 처음부터 다음 `##`·`###` 머리 앞(없으면 글 끝)까지.
fn section_bounds(text: &str, start: usize, header_end: usize) -> SessionSection<'_> {
    let end = section_end_re().find(&text[header_end..]).map_or(text.len(), |found| header_end + found.start());
    SessionSection { text: &text[start..end], start, end }
}

/// `_extract_session_section` — `##`(셋째 글자가 `#` 아님) 제목 가운데 정규화한 글에 `세션식별` 이 든 줄이 후보다. 후보 가운데
/// `  - **N차**` entry 를 가진 첫 절, 없으면 첫 후보. 후보가 없으면 None.
pub fn extract_session_section(pm_state_text: &str) -> Option<SessionSection<'_>> {
    let candidates: Vec<SessionSection> = h2_line_re()
        .find_iter(pm_state_text)
        .filter(|line| normalize_h2_header(line.as_str()).contains(SESSION_MARKER_NORMALIZED))
        .map(|line| section_bounds(pm_state_text, line.start(), line.end()))
        .collect();
    candidates.iter().find(|section| pm_session_marker_re().is_match(section.text)).or(candidates.first()).copied()
}

/// 절 안 `  - **N차**` entry 한 줄(절 글 안 바이트 자리와 차수).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SessionEntry<'a> {
    pub start: usize,
    pub end: usize,
    /// `N차` 글.
    pub label: &'a str,
    pub number: u64,
}

/// `_find_pm_session_entries` — 절 안 entry, 차수 순(같은 차수는 글 순서). 차수가 u64 를 넘으면 `OverflowError`.
pub(crate) fn pm_session_entries(section_text: &str) -> Result<Vec<SessionEntry<'_>>, EngineError> {
    let mut entries = pm_session_marker_re()
        .captures_iter(section_text)
        .map(|caps| {
            let whole = caps.get(0).expect("전체 맞음");
            let label = caps.get(1).expect("차수 묶음").as_str();
            let digits = label.strip_suffix('차').expect("정규식이 `차` 로 끝낸다");
            Ok(SessionEntry { start: whole.start(), end: whole.end(), label, number: session_number(digits)? })
        })
        .collect::<Result<Vec<_>, EngineError>>()?;
    entries.sort_by_key(|entry| entry.number);
    Ok(entries)
}

/// `infer_next_session_num` — 세션 식별 절 entry 의 최고 차수 + 1. 절이 없거나 entry 가 없으면 None(Python `"?"`), 단 entry 가
/// 없고 빈 표식이 있으면 1.
pub fn infer_next_session_num(pm_state_text: &str) -> Result<Option<u64>, EngineError> {
    let Some(section) = extract_session_section(pm_state_text) else { return Ok(None) };
    let entries = pm_session_entries(section.text)?;
    let Some(highest) = entries.last() else {
        return Ok(section.text.contains(TASK_PM_STATE_EMPTY_MARKER).then_some(1));
    };
    next_session(highest.number, highest.label.trim_end_matches('차')).map(Some)
}

/// log 의 같은 `(task:<task>)` handoff 머리 가운데 가장 높은 차수와 그 글.
fn task_log_highest<'a>(log_text: &'a str, task: &str) -> Result<Option<(u64, &'a str)>, EngineError> {
    let mut log_highest: Option<(u64, &str)> = None;
    for caps in task_handoff_header_re().captures_iter(log_text) {
        if &caps["task"] != task {
            continue;
        }
        let digits = caps.name("num").expect("차수 묶음").as_str();
        let number = session_number(digits)?;
        if log_highest.is_none_or(|(highest, _)| number > highest) {
            log_highest = Some((number, digits));
        }
    }
    Ok(log_highest)
}

/// log 의 같은 `(task:<task>)` handoff 최고 차수(없으면 None). 다리가 v1 클론의 닫힌 task 행에 닫은 차수로 채운다.
pub fn task_log_highest_session(log_text: &str, task: &str) -> Result<Option<u64>, EngineError> {
    Ok(task_log_highest(log_text, task)?.map(|(number, _)| number))
}

/// `infer_next_task_session_num` — 닫은 차수(핸드오프 종료 기록이 남긴 값)가 있으면 그 차수(같은 차수 다시 실행). 없으면 pm_state 의 다음
/// 차수와 log 의 같은 `(task:<task>)` handoff 최고 차수 + 1 가운데 큰 값. 둘 다 없으면 None. pm_state·log 읽기 오류는 닫은 차수가 있어도 낸다.
pub fn infer_next_task_session_num(
    pm_state_text: Option<&str>,
    log_text: Option<&str>,
    task: &str,
    closed_session: Option<u64>,
) -> Result<Option<u64>, EngineError> {
    let state_next = match pm_state_text {
        Some(text) => infer_next_session_num(text)?,
        None => None,
    };
    let log_highest = task_log_highest(log_text.unwrap_or(""), task)?;
    if let Some(closed) = closed_session {
        return Ok(Some(closed));
    }
    let Some((highest, digits)) = log_highest else { return Ok(state_next) };
    let log_next = next_session(highest, digits)?;
    Ok(Some(state_next.map_or(log_next, |state| state.max(log_next))))
}

#[cfg(test)]
pub(crate) mod tests {
    //! Python 시험 12개: `test_handoff_trigger` 1, `test_pm_bootstrap_parsers` 2, `test_pm_handoff` 8, `test_pm_handoff_failsoft` 1.
    use super::*;

    pub(crate) const PREAMBLE: &str = "# PM State\n\n";
    pub(crate) const NEXT_HEADER: &str = "## 진행 중인 의사결정\n\n표 내용.\n";
    pub(crate) const POINTER_1_3: &str = "  - 이전 차 (PM 1차~3차) = `log/current.md` handoff entry 단일 진실.\n";
    pub(crate) const MARKER_VARIANTS: [&str; 3] = [
        "## 세션 식별 (이번 세션까지 쓴 이름)",
        "##  세션  식별  (현재까지 사용된 이름)",
        "## 세션 식별 (현재까지 사용된 이름)   ",
    ];
    /// 채택자 실제 모양(2칸 공백 + 괄호 안 글이 다른 제목, 앞뒤로 다른 절).
    pub(crate) const ADOPTER_PM_STATE: &str = concat!(
        "---\ntitle: PM State\n---\n\n# PM State — sample_dev\n\n## 현재 세션 요약\n\n이번 세션 작업 내용.\n\n",
        "##  세션 식별  (지금까지 쓴 PM 이름)\n\n최근 N 차 (sliding window, 기본 3 차):\n",
        "  - **7차** (2026-07-01 · 결제 파이프라인): 결제 파이프라인 정리.\n",
        "  - **8차** (2026-07-03 · 리팩터): 리팩터 작업.\n",
        "  - **9차** (2026-07-05 · 버그픽스): 버그픽스 작업.\n",
        "  - 이전 차 (PM 4차~6차) = `log/current.md` handoff entry 단일 진실.\n\n## 진행 중인 의사결정\n\n표 내용.\n",
    );

    /// Python `_state(*entries, pointer, trailing_header)`.
    pub(crate) fn state(entries: &[&str], pointer: &str, trailing_header: bool) -> String {
        state_with_marker("## 세션 식별 (현재까지 사용된 이름)", entries, pointer, trailing_header)
    }

    pub(crate) fn state_with_marker(marker: &str, entries: &[&str], pointer: &str, trailing_header: bool) -> String {
        let mut doc = format!("{PREAMBLE}{marker}\n\n최근 N 차 (sliding window, 기본 3 차):\n{}{pointer}", entries.concat());
        if trailing_header {
            doc.push('\n');
            doc.push_str(NEXT_HEADER);
        }
        doc
    }

    /// Python `_entry(num, summary)`.
    pub(crate) fn entry(num: u64) -> String {
        format!("  - **{num}차** (2026-06-1{} · 세션 요약): 세션 요약.\n", num % 10)
    }

    #[test]
    fn infer_next_session_num_from_window() {
        let fixture = "# PM State\n\n## 세션 식별 (현재까지 사용된 이름)\n\n최근 N 차 (sliding window, 기본 3 차):\n  - **4차** (2026-06-14 · 직전 세션 요약): 직전 PM 세션.\n  - 이전 차 (PM 1차~3차) = `log/current.md` handoff entry 단일 진실.\n\n## 진행 중인 의사결정\n";
        assert_eq!(infer_next_session_num(fixture).unwrap(), Some(5));
        let no_entry = "# PM State\n\n## 세션 식별 (현재까지 사용된 이름)\n\n최근 N 차 (sliding window, 기본 3 차):\n\n## 진행 중인 의사결정\n";
        assert_eq!(infer_next_session_num(no_entry).unwrap(), None);
        assert_eq!(infer_next_session_num("# no section").unwrap(), None);
    }

    #[test]
    fn infer_session_num_returns_next_number() {
        let text = "---\ntitle: PM State\n---\n\n## 세션 식별 (현재까지 사용된 이름)\n\n최근 N 차 (sliding window, 기본 3 차):\n  - **40차** (2026-06-27 · 요약): 요약.\n  - **41차** (2026-06-27 · 요약): 요약.\n  - 이전 차 (PM 1차~39차) = log.\n\n## 진행 중인 의사결정\n\n| 항목 | 상태 |\n|---|---|\n| x | y |\n\n## 다른 절\n- 내용.\n";
        assert_eq!(infer_next_session_num(text).unwrap(), Some(42));
    }

    #[test]
    fn infer_session_num_no_section_returns_placeholder() {
        assert_eq!(infer_next_session_num("## 다른 절\n- 내용\n").unwrap(), None);
        // 21자리 차수는 넘침 오류다(D2, Python 은 큰 정수).
        let huge = state(&["  - **184467440737095516150차** x\n"], "", false);
        let error = infer_next_session_num(&huge).unwrap_err();
        assert_eq!((error.kind.as_str(), error.detail.as_str()), ("OverflowError", "세션 차수가 u64 범위를 넘는다: '184467440737095516150'"));
        let max = state(&["  - **18446744073709551615차** x\n"], "", false);
        assert_eq!(infer_next_session_num(&max).unwrap_err().kind, "OverflowError", "+1 넘침");
    }

    #[test]
    fn extract_session_section_returns_text_and_offsets() {
        let doc = state(&[&entry(4)], POINTER_1_3, true);
        let section = extract_session_section(&doc).unwrap();
        assert!(section.text.starts_with(SESSION_SECTION_MARKER));
        assert_eq!(&doc[section.start..section.end], section.text);
        assert_eq!(doc.find(SESSION_SECTION_MARKER), Some(section.start));
    }

    #[test]
    fn extract_session_section_absent_returns_none() {
        assert_eq!(extract_session_section("# no session marker here\n"), None);
    }

    #[test]
    fn extract_session_section_stops_at_next_header() {
        let doc = state(&[&entry(4)], POINTER_1_3, true);
        let section = extract_session_section(&doc).unwrap();
        assert!(!section.text.contains("진행 중인 의사결정"));
        assert!(section.text.contains("**4차**") && section.text.contains("이전 차 (PM 1차~3차)"));
        // `###` 하위 절도 절 끝이고, `###` 제목은 후보가 아니다(설계 민감도 1).
        let nested = format!("{PREAMBLE}### 세션 식별 메모\n\n  - **9차** 메모\n\n## 세션 식별 (현재까지 사용된 이름)\n\n{}### 하위\n뒤\n", entry(4));
        let section = extract_session_section(&nested).unwrap();
        assert!(section.text.starts_with(SESSION_SECTION_MARKER), "{:?}", section.text);
        assert!(!section.text.contains("하위") && !section.text.contains("**9차**"));
    }

    #[test]
    fn extract_session_section_extends_to_eof_when_no_next_header() {
        let doc = state(&[&entry(4)], POINTER_1_3, false);
        let section = extract_session_section(&doc).unwrap();
        assert_eq!(section.end, doc.len());
        assert!(section.text.contains("**4차**"));
    }

    #[test]
    fn extract_session_section_matches_anchor_variants() {
        for marker in MARKER_VARIANTS {
            let doc = state_with_marker(marker, &[&entry(4)], POINTER_1_3, true);
            let section = extract_session_section(&doc).unwrap();
            assert!(section.text.starts_with(marker), "{marker:?}");
            assert_eq!(&doc[section.start..section.end], section.text);
            assert!(!section.text.contains("진행 중인 의사결정") && section.text.contains("**4차**"));
        }
    }

    #[test]
    fn extract_session_section_adopter_shape() {
        assert!(!ADOPTER_PM_STATE.contains(SESSION_SECTION_MARKER));
        let section = extract_session_section(ADOPTER_PM_STATE).unwrap();
        assert!(section.text.contains("**9차**"));
        assert!(!section.text.contains("현재 세션 요약") && !section.text.contains("진행 중인 의사결정"));
    }

    #[test]
    fn extract_session_section_prefers_entry_bearing_among_multiple_matches() {
        let text = "# PM State\n\n## 세션 식별 규칙\n\n이름은 <repo>_<N> 로 짓는다 — 설명만 있는 절.\n\n## 세션 식별 (현재까지 사용된 이름)\n\n  - **3차** (2026-07-01 · 정리): 정리.\n\n## 다음 절\n\n내용.\n";
        let section = extract_session_section(text).unwrap();
        assert!(section.text.contains("**3차**") && !section.text.contains("설명만 있는 절"));
        let no_entry = "## 세션 식별 규칙\n\n설명.\n\n## 딴 절\n\n내용.\n";
        assert!(extract_session_section(no_entry).unwrap().text.contains("설명."));
    }

    /// Python `test_pm_bootstrap_parsers.py` 의 차수 고르기·맞추기(`test_parse_last_handoff_session_num_*` 넷,
    /// `test_reconcile_session_num_falls_back_to_log`·`test_reconcile_session_num_state_only_and_both_unresolved`) — log 는 그 task 의
    /// handoff 머리만 보고(뒤에 붙은 note·complete 는 차수가 아니다) 여럿이면 가장 높은 차수다. handoff 가 없으면 pm_state 차수, pm_state 가
    /// 없으면 log 차수, 둘 다 없으면 없음이다.
    #[test]
    fn task_log_number_is_the_highest_own_handoff_and_falls_back_either_way() {
        let state = "# pm_state\n\n## 세션 식별 (현재까지 사용된 이름)\n  - **41차** state\n";
        let log = concat!(
            "# log\n\n## [2026-06-14] handoff | PM 7차 (task:job1) 인계 — 다음 우선순위\n- a.\n\n",
            "## [2026-07-02] handoff | PM 47차 (task:job1) → 다음 PM 세션\n- b.\n\n",
            "## [2026-07-03] note | PM 99차 (task:job1) 메모\n- c.\n\n## [2026-07-04] complete | T-0001 (task:job1)\n",
        );
        assert_eq!(infer_next_task_session_num(None, Some(log), "job1", None).unwrap(), Some(48));
        assert_eq!(infer_next_task_session_num(Some(state), Some(log), "job1", None).unwrap(), Some(48));
        let no_handoff = "# log\n\n## [2026-07-03] note | PM 99차 (task:job1)\n\n## [2026-07-04] complete | T-0001\n";
        assert_eq!(infer_next_task_session_num(None, Some(no_handoff), "job1", None).unwrap(), None);
        assert_eq!(infer_next_task_session_num(Some(state), Some(no_handoff), "job1", None).unwrap(), Some(42));
        assert_eq!(infer_next_task_session_num(Some(state), None, "job1", None).unwrap(), Some(42));
    }

    /// K4: 닫은 차수가 있으면 그 차수다(log 에 그 차수가 없고 다른 task 의 더 큰 항목이 있어도). 없으면 max(pm_state 다음, log 최고 + 1) 이고
    /// 닫힌 행이라고 log 최고 차수를 다시 내지 않는다(옛 `task_released` 규칙 없음).
    #[test]
    fn task_session_inference_advances_after_bootstrap_and_reruns_the_closed_session() {
        let state = "# pm_state\n\n## 세션 식별 (현재까지 사용된 이름)\n  - **1차** stale state\n";
        let log = "# log\n\n## [2026-08-07] handoff | PM 3차 (task:job1) → 다음 PM 세션\n## [2026-08-08] handoff | PM 9차 (task:other) → 다음\n";
        assert_eq!(infer_next_task_session_num(Some(state), Some(log), "job1", None).unwrap(), Some(4));
        assert_eq!(infer_next_task_session_num(Some(state), Some(log), "job1", Some(5)).unwrap(), Some(5));
        assert_eq!(infer_next_task_session_num(Some(state), Some(log), "job1", Some(3)).unwrap(), Some(3));
        assert_eq!(infer_next_task_session_num(None, None, "job1", Some(2)).unwrap(), Some(2));
        // 태그 안 공백은 다른 task 이고, pm_state 가 앞서 있으면 그 값이다.
        let spaced = "## [2026-08-07] handoff | PM 9차 (task:job1 ) → 다음 PM 세션\n";
        assert_eq!(infer_next_task_session_num(Some(state), Some(spaced), "job1", None).unwrap(), Some(2));
        assert_eq!(infer_next_task_session_num(None, None, "job1", None).unwrap(), None);
        assert_eq!(task_log_highest_session(log, "job1").unwrap(), Some(3));
        assert_eq!(task_log_highest_session(log, "job2").unwrap(), None);
        // 읽기 오류(차수 넘침)는 닫은 차수가 있어도 낸다.
        let overflow = "## [2026-08-07] handoff | PM 99999999999999999999차 (task:job1) → 다음\n";
        assert!(infer_next_task_session_num(None, Some(overflow), "job1", Some(2)).is_err());
    }

    #[test]
    fn extract_session_section_none_when_anchor_absent() {
        let text = "# PM State\n\n## 현재 세션 요약\n\n세션 식별 절이 없는 채택자 pm_state.\n\n## 진행 중인 의사결정\n\n표 내용.\n";
        assert_eq!(extract_session_section(text), None);
    }
}
