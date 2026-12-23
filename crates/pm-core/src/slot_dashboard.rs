//! 슬롯 대시보드 절 읽기·그리기·고쳐 쓰기 (Python `domain/dashboard.py`). 파일 잠금은 pm-infra `handoff_claims::dashboard_lock` 이다.
//!
//! 대시보드 절은 `## <열쇠>` 머리부터 다음 `## ` 머리 앞까지다. 고쳐 쓰기는 자기 절 밖 바이트를 바꾸지 않는다.

use pm_pycompat::pyfmt::{py_isspace, py_rstrip, py_splitlines, py_strip};
use regex::Regex;
use std::sync::OnceLock;

/// 대시보드 본문 한 줄 값의 글자 상한(바이트가 아니다).
pub const DASHBOARD_LINE_MAX_CHARS: usize = 200;
/// `_DASHBOARD_HEADER` — 새 대시보드 파일의 머리글.
const DASHBOARD_HEADER: &str = "# slot 대시보드 (수정형·현재 상태 기록·타 슬롯 byte 불변)\n";

fn heading_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^## (.+?)[ \t]*$").expect("상수 정규식"))
}

fn next_heading_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^## ").expect("상수 정규식"))
}

/// `parse_dashboard_sections` — `[(열쇠, 본문)]`. 열쇠는 머리 글의 앞뒤 공백을 뗀 것, 본문은 머리 다음부터 다음 머리 앞까지에서
/// 앞뒤 `\n` 과 끝 공백을 뗀 것. 첫 머리 앞 글은 버린다.
pub fn parse_dashboard_sections(text: &str) -> Vec<(&str, &str)> {
    let heads: Vec<regex::Captures> = heading_re().captures_iter(text).collect();
    heads
        .iter()
        .enumerate()
        .map(|(index, caps)| {
            let whole = caps.get(0).expect("전체 맞음");
            let key = py_strip(caps.get(1).expect("열쇠 묶음").as_str());
            let body_end = heads.get(index + 1).map_or(text.len(), |next| next.get(0).expect("전체 맞음").start());
            (key, py_rstrip(text[whole.end()..body_end].trim_matches('\n')))
        })
        .collect()
}

/// Python `str.split()` 의 마디(공백 글자는 `str.isspace`).
fn split_whitespace(text: &str) -> impl Iterator<Item = &str> {
    text.split(py_isspace).filter(|part| !part.is_empty())
}

/// `_flatten_dashboard_value` — 줄마다 앞뒤 공백을 떼고 빈 줄을 버린 뒤 공백 하나로 이은 한 줄. 200글자를 넘으면 199글자에서 끝 공백을
/// 떼고 `…` 를 붙인다.
fn flatten_value(value: &str) -> String {
    let parts: Vec<&str> = py_splitlines(value, false).into_iter().map(py_strip).filter(|part| !part.is_empty()).collect();
    let flat = parts.join(" ");
    let flat = py_strip(&flat);
    if flat.chars().count() <= DASHBOARD_LINE_MAX_CHARS {
        return flat.to_string();
    }
    let head: String = flat.chars().take(DASHBOARD_LINE_MAX_CHARS - 1).collect();
    format!("{}…", py_rstrip(&head))
}

/// `_sanitize_dashboard_key` — `#` 를 공백으로 바꾸고 공백(줄바꿈 포함)을 하나로 접은 한 줄 열쇠.
fn sanitize_key(session: &str) -> String {
    split_whitespace(&session.replace('#', " ")).collect::<Vec<_>>().join(" ")
}

/// `render_dashboard_section` — `## <열쇠>`, 빈 줄, 차수·요약 줄과 claim 이 있으면 claimed 줄, 끝 줄바꿈 하나.
pub fn render_dashboard_section<S: AsRef<str>>(session: &str, session_num: u64, session_summary: &str, claimed_tickets: &[S], date: &str) -> String {
    let mut body = vec![format!("- 차수: PM {session_num}차 ({date})"), format!("- 세션 요약: {}", flatten_value(session_summary))];
    if !claimed_tickets.is_empty() {
        let joined = claimed_tickets.iter().map(AsRef::as_ref).collect::<Vec<_>>().join(", ");
        body.push(format!("- claimed: {}", flatten_value(&joined)));
    }
    format!("## {}\n\n{}\n", sanitize_key(session), body.join("\n"))
}

/// `upsert_dashboard_section` — 같은 열쇠 절을 `section` 으로 바꾸거나(다음 절이 있으면 빈 줄 하나를 두고 그 뒤는 그대로) 없으면 끝에
/// 붙인다. 공백뿐인 대시보드는 머리글부터 만든다.
pub fn upsert_dashboard_section(dashboard_text: &str, session: &str, section: &str) -> String {
    let core = if section.ends_with('\n') { section.to_string() } else { format!("{section}\n") };
    let key = sanitize_key(session);
    let heading = Regex::new(&format!(r"(?m)^## {}[ \t]*$", regex::escape(&key))).expect("열쇠는 escape 를 지난다");
    if let Some(found) = heading.find(dashboard_text) {
        let before = &dashboard_text[..found.start()];
        return match next_heading_re().find(&dashboard_text[found.end()..]) {
            None => format!("{before}{core}"),
            Some(next) => format!("{before}{core}\n{}", &dashboard_text[found.end() + next.start()..]),
        };
    }
    if py_strip(dashboard_text).is_empty() {
        return format!("{DASHBOARD_HEADER}\n{core}");
    }
    format!("{}\n\n{core}", dashboard_text.trim_end_matches('\n'))
}

#[cfg(test)]
mod tests {
    //! Python `test_slot_dashboard.py` 의 순수 함수 시험 16개. 슬롯 이름은 `project_manager_1`·`billing_2` 다.
    use super::*;

    const DATE: &str = "2026-07-10";
    const NO_CLAIMS: [&str; 0] = [];

    fn sec(session: &str, num: u64, summary: &str) -> String {
        render_dashboard_section(session, num, summary, &NO_CLAIMS, DATE)
    }

    #[test]
    fn render_section_heading_and_core_lines() {
        let text = render_dashboard_section("project_manager_1", 52, "요약 A", &NO_CLAIMS, DATE);
        assert!(text.starts_with("## project_manager_1\n\n"));
        assert!(text.contains("- 차수: PM 52차 (2026-07-10)") && text.contains("- 세션 요약: 요약 A"));
        assert!(text.ends_with('\n') && !text.ends_with("\n\n"));
    }

    #[test]
    fn render_section_claimed_lines() {
        let text = render_dashboard_section("project_manager_1", 52, "summary", &["T-0260", "T-0251"], DATE);
        assert!(text.contains("- claimed: T-0260, T-0251"));
    }

    #[test]
    fn render_section_omits_empty_claimed() {
        let text = render_dashboard_section("project_manager_1", 1, "w", &NO_CLAIMS, DATE);
        let body = text.split_once("\n\n").unwrap().1;
        assert_eq!(body.trim().matches('\n').count(), 1);
        assert!(!text.contains("claimed:") && !text.contains("다음:"));
    }

    #[test]
    fn render_section_flattens_multiline_session_summary() {
        let text = render_dashboard_section("project_manager_1", 1, "line1\n## injected heading\nline2", &NO_CLAIMS, DATE);
        assert!(!text.contains("\n## injected heading"));
        assert!(text.contains("- 세션 요약: line1 ## injected heading line2"));
        assert_eq!(text.matches("\n## ").count(), 0);
    }

    #[test]
    fn render_section_char_cap() {
        let text = render_dashboard_section("project_manager_1", 1, &"x".repeat(500), &NO_CLAIMS, DATE);
        let line = text.lines().find(|line| line.starts_with("- 세션 요약:")).unwrap();
        let value = &line["- 세션 요약: ".len()..];
        assert!(value.ends_with('…'));
        assert!(value.chars().count() <= DASHBOARD_LINE_MAX_CHARS);
        // 상한은 글자 수다(바이트가 아니다): 한글 200글자는 그대로, 201글자는 199글자 + `…`.
        assert_eq!(flatten_value(&"가".repeat(200)), "가".repeat(200));
        assert_eq!(flatten_value(&"가".repeat(201)), format!("{}…", "가".repeat(199)));
        assert_eq!(flatten_value(&format!("{}  {}", "a".repeat(198), "b".repeat(5))), format!("{}…", "a".repeat(198)));
    }

    #[test]
    fn upsert_lazy_create_on_empty() {
        let doc = upsert_dashboard_section("", "project_manager_1", &sec("project_manager_1", 1, "w"));
        assert!(doc.starts_with(DASHBOARD_HEADER) && doc.contains("## project_manager_1"));
        assert_eq!(upsert_dashboard_section(" \n", "a", "## a\n"), format!("{DASHBOARD_HEADER}\n## a\n"));
    }

    #[test]
    fn upsert_overwrite_own_section_replaces_content() {
        let doc = upsert_dashboard_section("", "project_manager_1", &sec("project_manager_1", 1, "OLD"));
        let doc2 = upsert_dashboard_section(&doc, "project_manager_1", &sec("project_manager_1", 2, "NEW"));
        assert!(doc2.contains("NEW") && !doc2.contains("OLD"));
        assert_eq!(doc2.matches("## project_manager_1").count(), 1);
    }

    #[test]
    fn upsert_idempotent_same_section() {
        let section = sec("project_manager_1", 1, "w");
        let doc = upsert_dashboard_section("", "project_manager_1", &section);
        assert_eq!(upsert_dashboard_section(&doc, "project_manager_1", &section), doc);
    }

    #[test]
    fn upsert_other_section_byte_invariant() {
        let doc = upsert_dashboard_section("", "project_manager_1", &sec("project_manager_1", 1, "A_old"));
        let doc = upsert_dashboard_section(&doc, "billing_2", &sec("billing_2", 5, "B_summary"));
        let region = |text: &str| text[text.find("## billing_2").unwrap()..].to_string();
        let before = region(&doc);
        let doc2 = upsert_dashboard_section(&doc, "project_manager_1", &sec("project_manager_1", 2, "A_new"));
        assert_eq!(region(&doc2), before);
        assert!(doc2.contains("A_new") && !doc2.contains("A_old"));
        // 가운데 절을 바꾸면 앞뒤 바이트가 그대로다(뒤 절 앞 빈 줄은 하나로 맞춘다).
        let three = "# h\n\n## a\n\nold\n\n\n## b\n\nkeep\r\n";
        assert_eq!(upsert_dashboard_section(three, "a", "## a\n\nnew"), "# h\n\n## a\n\nnew\n\n## b\n\nkeep\r\n");
    }

    #[test]
    fn upsert_heading_exact_match_no_prefix_clobber() {
        let doc = upsert_dashboard_section("", "project_manager_1", &sec("project_manager_1", 1, "one"));
        let doc = upsert_dashboard_section(&doc, "project_manager_10", &sec("project_manager_10", 3, "ten"));
        let ten = |text: &str| text[text.find("## project_manager_10").unwrap()..].to_string();
        let before = ten(&doc);
        let doc2 = upsert_dashboard_section(&doc, "project_manager_1", &sec("project_manager_1", 2, "one_new"));
        assert_eq!(ten(&doc2), before);
        assert!(doc2.contains("one_new"));
        // 열쇠의 정규식 글자는 글자 그대로 맞춘다(`a.b` 가 `axb` 절을 잡지 않는다, 설계 민감도 9).
        let dotted = upsert_dashboard_section("## axb\n\nkeep\n", "a.b", "## a.b\n\nnew\n");
        assert_eq!(dotted, "## axb\n\nkeep\n\n## a.b\n\nnew\n");
        let plus = upsert_dashboard_section("## a+\n\nold\n", "a+", "## a+\n\nnew\n");
        assert_eq!(plus, "## a+\n\nnew\n");
    }

    #[test]
    fn upsert_append_keeps_existing_sections() {
        let doc = upsert_dashboard_section("", "project_manager_1", &sec("project_manager_1", 1, "a"));
        let doc2 = upsert_dashboard_section(&doc, "billing_2", &sec("billing_2", 2, "b"));
        let keys: Vec<&str> = parse_dashboard_sections(&doc2).into_iter().map(|(key, _)| key).collect();
        assert_eq!(keys, ["project_manager_1", "billing_2"]);
    }

    #[test]
    fn parse_round_trip_two_sections() {
        let doc = upsert_dashboard_section("", "project_manager_1", &sec("project_manager_1", 1, "summaryA"));
        let doc = upsert_dashboard_section(&doc, "billing_2", &sec("billing_2", 2, "summaryB"));
        let parsed = parse_dashboard_sections(&doc);
        assert_eq!(parsed.iter().map(|(key, _)| *key).collect::<Vec<_>>(), ["project_manager_1", "billing_2"]);
        assert!(parsed[0].1.contains("summaryA") && parsed[1].1.contains("summaryB"));
        assert!(!parsed[0].1.starts_with('\n') && !parsed[0].1.contains("## project_manager_1"));
    }

    #[test]
    fn parse_ignores_preamble() {
        let parsed = parse_dashboard_sections("# slot 대시보드\n\n## project_manager_1\n\n- 차수: PM 1차\n");
        assert_eq!(parsed, [("project_manager_1", "- 차수: PM 1차")]);
        // `###` 는 머리가 아니고, CRLF 머리는 열쇠 끝 `\r` 을 뗀다(본문 앞 `\r\n` 은 그대로).
        assert_eq!(parse_dashboard_sections("## a \t\r\n\r\nbody\n### sub\n"), [("a", "\r\nbody\n### sub")]);
    }

    #[test]
    fn parse_empty_returns_empty() {
        assert!(parse_dashboard_sections("").is_empty());
        assert!(parse_dashboard_sections("# preamble only\n").is_empty());
    }

    #[test]
    fn render_section_sanitizes_session_key() {
        let text = render_dashboard_section("evil\n## injected", 1, "w", &NO_CLAIMS, DATE);
        assert!(text.starts_with("## evil injected\n"));
        assert_eq!(text.matches("\n## ").count(), 0);
        assert_eq!(parse_dashboard_sections(&text).len(), 1);
    }

    #[test]
    fn upsert_render_sanitize_consistent() {
        let raw = "slot\nx";
        let doc = upsert_dashboard_section("", raw, &render_dashboard_section(raw, 1, "v1", &NO_CLAIMS, DATE));
        let doc2 = upsert_dashboard_section(&doc, raw, &render_dashboard_section(raw, 2, "v2", &NO_CLAIMS, DATE));
        assert_eq!(doc2.matches("## slot x").count(), 1);
        assert!(doc2.contains("v2") && !doc2.contains("v1"));
    }
}
