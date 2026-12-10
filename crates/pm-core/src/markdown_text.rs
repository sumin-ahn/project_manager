//! 마크다운 본문 판독 (Python `domain/markdown_text.py`): 개행 정규화, 이름으로 찾는 `## ` 절, 코드 span·fence 제거.

use pm_pycompat::pyfmt::py_splitlines;
use regex::Regex;
use std::sync::OnceLock;

const BOM: char = '\u{feff}';
const SECTION_HEADING_PREFIX: &str = "## ";

/// 맨 앞 BOM 하나를 뗀다 (`_without_bom`).
pub fn without_bom(text: &str) -> &str {
    text.strip_prefix(BOM).unwrap_or(text)
}

/// 개행 표기를 LF 로 (`_normalized_newlines`).
pub fn normalized_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// fenced(``` … ``` · ~~~ … ~~~, 여러 줄·비탐욕) 코드 (`_FENCED_CODE_RE`).
fn fenced_code_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)```.*?```|~~~.*?~~~").expect("펜스 정규식"))
}

/// 한 줄 inline 코드 (`_INLINE_CODE_RE`).
fn inline_code_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"`[^`\n]*`").expect("inline 정규식"))
}

/// `_FENCED_CODE_RE.sub("", text)` — 펜스 코드를 지운 글.
pub fn without_fenced_code(text: &str) -> String {
    fenced_code_re().replace_all(text, "").into_owned()
}

/// `_section_text(body, heading, exact=)` — 첫 절 본문, 없으면 None.
pub fn section_text(body: &str, heading: &str, exact: bool) -> Option<String> {
    section_texts(body, heading, exact).into_iter().next()
}

/// `_section_texts(body, heading, exact=)` — 그 이름의 모든 절 본문(다음 `## ` 헤딩 직전까지). 펜스는 먼저 지운다.
/// `exact` 면 헤딩 줄이 그 이름이거나 괄호 부제만 붙어야 한다.
pub fn section_texts(body: &str, heading: &str, exact: bool) -> Vec<String> {
    let stripped = fenced_code_re().replace_all(body, "");
    let lines = py_splitlines(&stripped, false);
    let exact_re = exact.then(|| {
        Regex::new(&format!(r"^{}(?:\s*\(.*\))?\s*$", regex::escape(heading))).expect("헤딩 정규식")
    });
    let matches = |line: &str| match &exact_re {
        Some(re) => re.is_match(line),
        None => line.starts_with(heading),
    };
    let mut sections = Vec::new();
    for (start, line) in lines.iter().enumerate() {
        if !matches(line) {
            continue;
        }
        let end = (start + 1..lines.len())
            .find(|&i| lines[i].starts_with(SECTION_HEADING_PREFIX))
            .unwrap_or(lines.len());
        sections.push(lines[start + 1..end].join("\n"));
    }
    sections
}

/// `_strip_code` — 코드 fence 를 먼저, 그다음 inline 코드를 공백 하나로 바꾼다.
pub fn strip_code(text: &str) -> String {
    let without_fences = fenced_code_re().replace_all(text, " ");
    inline_code_re().replace_all(&without_fences, " ").into_owned()
}

/// `_FENCED_CODE_RE.sub(" ", text)` — 펜스 코드만 공백 하나로 바꾼 글(본문 인용 찾기의 입력, 인라인 코드는 남긴다).
pub fn strip_fenced(text: &str) -> String {
    fenced_code_re().replace_all(text, " ").into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bom_and_newlines() {
        assert_eq!(without_bom("\u{feff}\u{feff}a"), "\u{feff}a");
        assert_eq!(without_bom("a"), "a");
        assert_eq!(normalized_newlines("a\r\nb\rc\n"), "a\nb\nc\n");
    }

    #[test]
    fn section_exact_accepts_only_name_or_parenthesized_subtitle() {
        let body = "## 설계 검토 이력\n가짜\n## 설계 (DRAFT — 초안)\n진짜\n## 다음\n끝\n";
        assert_eq!(section_text(body, "## 설계", true).as_deref(), Some("진짜"));
        assert_eq!(section_text(body, "## 설계", false).as_deref(), Some("가짜"));
        assert_eq!(section_text(body, "## 없음", true), None);
    }

    #[test]
    fn section_ignores_headings_inside_fences_and_collects_every_section() {
        let body = "## 완료 조건\n- [x] a\n```\n## 완료 조건\n- [ ] 예시\n```\n## 메모\nx\n## 완료 조건\n- [ ] b\n";
        assert_eq!(section_texts(body, "## 완료 조건", false), ["- [x] a\n", "- [ ] b"]);
    }

    #[test]
    fn strip_code_blanks_fences_then_inline_spans() {
        assert_eq!(strip_code("a `[x](y.md)` b\n```\n[[T-1]]\n```\nc"), "a   b\n \nc");
        assert_eq!(strip_code("~~~\nz\n~~~"), " ");
    }
}
