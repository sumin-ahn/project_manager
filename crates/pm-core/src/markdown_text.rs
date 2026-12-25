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

const COMMENT_OPEN: &str = "<!--";
const COMMENT_CLOSE: &str = "-->";

/// 코드 블록과 인라인 코드 밖의 `<!-- … -->` 를 뺀 글. 나머지 바이트는 그대로다. 닫히지 않은 주석은 글로 둔다.
pub fn without_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut fence: Option<&str> = None;
    let mut rest = text;
    while !rest.is_empty() {
        let end = rest.find('\n').map_or(rest.len(), |at| at + 1);
        let line = &rest[..end];
        let mark = ["```", "~~~"].into_iter().find(|mark| line.trim_start().starts_with(mark));
        if fence.is_some() || mark.is_some() {
            fence = match fence {
                Some(open) if mark == Some(open) => None,
                Some(open) => Some(open),
                None => mark,
            };
            out.push_str(line);
            rest = &rest[end..];
            continue;
        }
        let code = inline_code_re().find_iter(line).map(|code| code.range()).collect::<Vec<_>>();
        let open = line.match_indices(COMMENT_OPEN).map(|(at, _)| at).find(|at| !code.iter().any(|code| code.contains(at)));
        let close = open.and_then(|open| rest[open..].find(COMMENT_CLOSE).map(|close| (open, open + close + COMMENT_CLOSE.len())));
        match close {
            Some((open, close)) => {
                out.push_str(&rest[..open]);
                rest = &rest[close..];
            }
            None => {
                out.push_str(line);
                rest = &rest[end..];
            }
        }
    }
    out
}

/// 코드 블록 밖의 `## ` 줄로 나눈 글. 앞말과 (제목 줄, 그 아래 글)이고 모두 이으면 원문이다.
pub fn split_sections(text: &str) -> (String, Vec<(String, String)>) {
    let (mut preamble, mut sections, mut fence) = (String::new(), Vec::<(String, String)>::new(), None);
    for line in text.split_inclusive('\n') {
        let mark = ["```", "~~~"].into_iter().find(|mark| line.trim_start().starts_with(mark));
        if fence.is_none() && line.starts_with(SECTION_HEADING_PREFIX) {
            sections.push((line.to_string(), String::new()));
            continue;
        }
        fence = match (fence, mark) {
            (None, mark) => mark,
            (Some(open), Some(mark)) if open == mark => None,
            (open, _) => open,
        };
        sections.last_mut().map_or(&mut preamble, |(_, body)| body).push_str(line);
    }
    (preamble, sections)
}

/// 제목 줄의 이름. `## ` 와 끝의 괄호를 뗀다.
pub fn section_name(heading: &str) -> &str {
    let name = heading.strip_prefix(SECTION_HEADING_PREFIX).unwrap_or(heading).trim();
    name.strip_suffix(')').and_then(|rest| rest.rfind(" (")).map_or(name, |at| name[..at].trim_end())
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
    fn comments_outside_code_are_removed_and_the_rest_is_kept() {
        assert_eq!(without_comments("a <!-- x\n## 가짜 --> b\r\n<!-- y --><!-- z -->c"), "a  b\r\nc");
        let code = "```\n<!-- 예 -->\n```\n`<!--` 는 여는 표시 -->\n<!-- 닫지 않음\n";
        assert_eq!(without_comments(code), code);
    }

    #[test]
    fn sections_split_outside_fences_and_names_drop_the_parenthesis() {
        let text = "앞\n## 하나 (DRAFT — 발행은 PM)\n```\n## 코드\n```\n## 둘\n끝";
        let (preamble, sections) = split_sections(text);
        assert_eq!((preamble.as_str(), sections.len()), ("앞\n", 2));
        assert_eq!(sections[0].1, "```\n## 코드\n```\n");
        assert_eq!(sections.iter().map(|(heading, _)| section_name(heading)).collect::<Vec<_>>(), ["하나", "둘"]);
    }

    #[test]
    fn strip_code_blanks_fences_then_inline_spans() {
        assert_eq!(strip_code("a `[x](y.md)` b\n```\n[[T-1]]\n```\nc"), "a   b\n \nc");
        assert_eq!(strip_code("~~~\nz\n~~~"), " ");
    }
}
