//! log 항목 경계 가르기 (Python `domain/log_entries.py`).

use regex::Regex;
use std::sync::OnceLock;

/// `_ENTRY_RE` — 줄 머리 `## [YYYY-MM-DD]`(`\d` 는 유니코드 숫자).
fn entry_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^## \[(\d{4}-\d{2}-\d{2})\]").expect("상수 정규식"))
}

/// `split_entries` — `(앞말, [(날짜, 항목 글)])`. 항목 글은 자기 머리부터 다음 머리 앞(마지막은 글 끝)까지이고, 앞말과 항목을
/// 이으면 원문이다. 항목이 없으면 글 전체가 앞말이다.
pub fn split_entries(text: &str) -> (&str, Vec<(&str, &str)>) {
    let heads: Vec<(usize, &str)> = entry_re()
        .captures_iter(text)
        .map(|caps| (caps.get(0).expect("전체 맞음").start(), caps.get(1).expect("날짜 묶음").as_str()))
        .collect();
    let Some(&(first, _)) = heads.first() else { return (text, Vec::new()) };
    let entries = heads
        .iter()
        .enumerate()
        .map(|(index, &(start, date))| {
            let end = heads.get(index + 1).map_or(text.len(), |&(next, _)| next);
            (date, &text[start..end])
        })
        .collect();
    (&text[..first], entries)
}

#[cfg(test)]
mod tests {
    //! Python `test_pm_log.py` 의 `split_entries` 시험 4개.
    use super::*;

    const HEADER: &str = "# Project Log\n\n> append-only 설명.\n\n";
    const ENTRY_A: &str = "## [2026-06-10] ticket | T-0001 첫 작업\n본문 A\n\n";
    const ENTRY_B: &str = "## [2026-06-12] handoff | PM 인계 — 한글\n본문 B\n\n";
    const ENTRY_C: &str = "## [2026-06-14] lint | board lint clean\n본문 C\n";

    #[test]
    fn split_entries_zero() {
        let text = "# Project Log\n\n> entry 없음\n";
        assert_eq!(split_entries(text), (text, vec![]));
    }

    #[test]
    fn split_entries_one() {
        let text = format!("{HEADER}{ENTRY_A}");
        assert_eq!(split_entries(&text), (HEADER, vec![("2026-06-10", ENTRY_A)]));
    }

    #[test]
    fn split_entries_many_preserves_preamble_and_order() {
        let text = format!("{HEADER}{ENTRY_A}{ENTRY_B}{ENTRY_C}");
        let (preamble, entries) = split_entries(&text);
        assert_eq!(preamble, HEADER);
        assert_eq!(entries.iter().map(|(date, _)| *date).collect::<Vec<_>>(), ["2026-06-10", "2026-06-12", "2026-06-14"]);
        let joined: String = std::iter::once(preamble).chain(entries.iter().map(|(_, entry)| *entry)).collect();
        assert_eq!(joined, text);
        assert_eq!(entries.last().unwrap().1, ENTRY_C, "마지막 항목은 글 끝까지");
    }

    #[test]
    fn split_entries_no_preamble() {
        let text = format!("{ENTRY_A}{ENTRY_B}");
        let (preamble, entries) = split_entries(&text);
        assert_eq!(preamble, "");
        assert_eq!(entries.len(), 2);
        // 날짜 꼴이 아니거나 줄 머리가 아니면 항목이 아니다(설계 6.7절).
        let odd = "x\n## [2026-6-10] a\n ## [2026-06-10] b\r## [2026-06-10] c\n";
        assert_eq!(split_entries(odd), (odd, vec![]));
    }
}
