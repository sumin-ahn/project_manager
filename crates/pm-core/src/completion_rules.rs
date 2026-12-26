//! 완료 조건 절 판정 (Python `app/completion_check.py` 의 `_DOD_*` 와 `_dod_section_texts`·`_dod_heading_mismatch`·`_dod_open_items`).

use crate::markdown_text::{section_text, section_texts, without_fenced_code};
use crate::ticket_rules::DISPOSITION_KINDS;
use pm_pycompat::pyfmt::{py_repr_str, py_splitlines, py_strip};
use regex::Regex;
use std::sync::OnceLock;

/// `_DOD_SECTION`.
pub const DOD_SECTION: &str = "## 완료 조건";
/// `_DOD_CHECKED_MARKS`.
const DOD_CHECKED_MARKS: [&str; 2] = ["x", "X"];
/// `_DOD_DEFERRED_MARK`.
const DOD_DEFERRED_MARK: &str = ">";
/// `_DOD_VALUE_FORMS` (완료 기록의 DoD 선검사 글도 쓴다).
pub const DOD_VALUE_FORMS: &str = "`- [x] <원문>` 또는 `- [>] <원문> (이월: <사유·귀속>)`";

/// `_DOD_CHECKBOX_RE` — `^\s*[-*+]\s+\[(?P<mark>[^\[\]]*)\](?![\(\[])\s?(?P<text>.*)$`. 전방 부정 탐색은 표식 뒤 글자를 직접 본다.
fn checkbox_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\A\s*[-*+]\s+\[(?P<mark>[^\[\]]*)\](?P<rest>.*)\z").expect("체크박스 정규식")
    })
}

/// `_DOD_DEFERRED_REASON_RE` — `\(이월:\s*\S[^)]*\)`.
fn deferred_reason_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\(이월:\s*\S[^)]*\)").expect("이월 사유 정규식"))
}

/// 체크박스 한 줄의 (표식, 글). `](` 나 `][` 로 이어지는 링크 꼴은 체크박스가 아니다. 표식 뒤 공백 하나는 뗀다(`\s?`).
fn checkbox(line: &str) -> Option<(String, String)> {
    let found = checkbox_re().captures(line)?;
    let rest = &found["rest"];
    if rest.starts_with('(') || rest.starts_with('[') {
        return None;
    }
    let text = match rest.chars().next() {
        // `\s?` — regex crate 의 `\s` 와 같은 글자 종류(Unicode White_Space).
        Some(first) if first.is_whitespace() => &rest[first.len_utf8()..],
        _ => rest,
    };
    Some((found["mark"].to_string(), text.to_string()))
}

/// `_complete_check` 의 로그 확인 — `\b{티켓}\b` 가 로그 글에 있는가.
pub fn log_mentions(log: &str, tid: &str) -> bool {
    Regex::new(&format!(r"\b{}\b", regex::escape(tid))).expect("이스케이프한 티켓 ID 정규식").is_match(log)
}

/// `_dod_section_texts` — `## 완료 조건` 절 전부(정확 일치).
pub fn dod_section_texts(body: &str) -> Vec<String> {
    section_texts(body, DOD_SECTION, true)
}

/// `_dod_heading_mismatch` — 이름 규칙에 안 맞는 `## 완료 조건…` 헤딩 줄(앞뒤 공백 뗌).
pub fn dod_heading_mismatch(body: &str) -> Option<String> {
    if section_text(body, DOD_SECTION, true).is_some() {
        return None;
    }
    let stripped = without_fenced_code(body);
    py_splitlines(&stripped, false).into_iter().find(|line| line.starts_with(DOD_SECTION)).map(|line| py_strip(line).to_string())
}

/// 완료 조건의 체크박스 글들. 이 티켓에서 하지 않기로 넘긴 항목은 뺀다.
pub fn dod_items(body: &str) -> Vec<String> {
    let joined = dod_section_texts(body).join("\n");
    let items = py_splitlines(&joined, false).into_iter().filter_map(checkbox).filter(|(mark, _)| py_strip(mark) != DOD_DEFERRED_MARK);
    items.map(|(_, text)| py_strip(&text).to_string()).filter(|text| !text.is_empty()).collect()
}

/// 까닭을 적고 뺀 완료 조건의 글. 까닭이 없는 것은 `dod_open_items` 가 막는다.
pub fn dropped_items(body: &str) -> Vec<String> {
    let joined = dod_section_texts(body).join("\n");
    let items = py_splitlines(&joined, false).into_iter().filter_map(checkbox).filter(|(mark, _)| py_strip(mark) == DOD_DEFERRED_MARK);
    items.map(|(_, text)| py_strip(&text).to_string()).filter(|text| deferred_reason_re().is_match(text)).collect()
}

/// `_dod_open_items` — done 을 막는 완료 조건 사유(모두 통과하면 빈 목록).
pub fn dod_open_items(body: &str) -> Vec<String> {
    let sections = dod_section_texts(body);
    if sections.is_empty() {
        return vec![match dod_heading_mismatch(body) {
            None => format!(
                "DoD 절 부재: `{DOD_SECTION}` 절이 없어 완료를 판정할 항목이 하나도 없다 — 절을 채우고 각 항목을 {DOD_VALUE_FORMS} 로 마감하라"
            ),
            Some(heading) => format!(
                "DoD 절 헤딩 형식: {} — 절을 식별할 수 없어 미체크 항목을 판정하지 못한다. `{DOD_SECTION}` 또는 `{DOD_SECTION} (부제)` 형식으로 쓰라",
                py_repr_str(&heading)
            ),
        }];
    }
    let mut problems = Vec::new();
    let (mut checkbox_count, mut deferred_count) = (0usize, 0usize);
    let joined = sections.join("\n");
    for line in py_splitlines(&joined, false) {
        let Some((mark, text)) = checkbox(line) else { continue };
        checkbox_count += 1;
        let mark = py_strip(&mark).to_string();
        let text = py_strip(&text).to_string();
        if DOD_CHECKED_MARKS.contains(&mark.as_str()) {
            continue;
        }
        if mark == DOD_DEFERRED_MARK {
            if deferred_reason_re().is_match(&text) {
                deferred_count += 1;
            } else {
                problems.push(format!(
                    "DoD 이월 사유 누락: {} — 이월은 같은 줄에 `(이월: <사유·귀속>)` 필수",
                    py_repr_str(&text)
                ));
            }
            continue;
        }
        let unknown = if mark.is_empty() { String::new() } else { format!("마커 `[{mark}]` 는 통과 형식이 아니다 · ") };
        problems.push(format!("DoD 미체크: {} — {unknown}{DOD_VALUE_FORMS} 로 마감하라", py_repr_str(&text)));
    }
    if checkbox_count == 0 {
        problems.push(format!(
            "DoD 체크박스 0개: `{DOD_SECTION}` 절에 기계로 판정할 항목이 없다(산문 DoD) — 각 항목을 {DOD_VALUE_FORMS} 형식으로 적어라"
        ));
    } else if deferred_count == checkbox_count {
        problems.push(format!(
            "DoD 전량 이월(사유 있는 이월 {deferred_count} / 체크박스 {checkbox_count}개): 구현된 항목이 하나도 없다 — done 이 아니라 **처분**이다. 병합·폐기라면 `pm board discard <ID> {} --reason <사유>` 로 종결하라(부분 이월은 `[x]` 가 하나 이상일 때 통과한다)",
            DISPOSITION_KINDS.join("|")
        ));
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_deferred_and_open_items() {
        let body = "## 완료 조건 (DoD)\n- [x] 됨\n- [ ] 안 됨\n- [>] 넘김 (이월: R2-10)\n- [>] 사유 없음\n* [ x ] 공백 표식\n- [?] 모름\n- [링크](x.md)\n";
        let problems = dod_open_items(body);
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert!(problems[0].starts_with("DoD 미체크: '안 됨'"));
        assert!(problems[1].starts_with("DoD 이월 사유 누락: '사유 없음'"));
        assert!(problems[2].contains("마커 `[?]`"));
        assert_eq!(dropped_items(body), ["넘김 (이월: R2-10)"]);
    }

    /// 정규식 공백은 regex crate 의 `\s` 다(공통 규칙). U+001C~U+001F 는 공백이 아니라 Python 과 갈린다(다른 동작 16):
    /// 줄 머리 `\x1f` 인 줄과 표식 뒤 `\x1f` 는 체크박스가 아니고, `(이월:\x1f)` 는 사유가 있다.
    #[test]
    fn unit_separators_are_not_whitespace() {
        assert_eq!(checkbox("\x1f- [ ] 검사"), None);
        assert_eq!(checkbox("-\x1f[ ] 검사"), None);
        assert_eq!(checkbox("- [ ]\x1f검사"), Some((" ".to_string(), "\x1f검사".to_string())));
        let body = "## 완료 조건\n- [x] a\n- [>] x (이월:\x1f)\n";
        assert!(dod_open_items(body).is_empty(), "{:?}", dod_open_items(body));
    }

    #[test]
    fn heading_rules() {
        assert!(dod_open_items("## 메모\nx\n")[0].starts_with("DoD 절 부재"));
        let mismatch = dod_open_items("## 완료 조건 (DoD) — 부제\n- [ ] a\n");
        assert!(mismatch[0].starts_with("DoD 절 헤딩 형식: '## 완료 조건 (DoD) — 부제'"), "{mismatch:?}");
        assert!(dod_open_items("## 완료 조건\n산문\n")[0].starts_with("DoD 체크박스 0개"));
        assert!(dod_open_items("## 완료 조건\n- [>] a (이월: b)\n")[0].starts_with("DoD 전량 이월"));
        assert!(dod_open_items("## 완료 조건\n- [x] a\n```\n- [ ] 펜스 안\n```\n").is_empty());
    }
}
