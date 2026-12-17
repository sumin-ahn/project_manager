//! TOML 최상위 정수 키 줄 편집 (Python `app/harness_ctx.py` 의 `_toml_first_table_header`·`_toml_set_top_level_integer`, R7-05 설계 5.3절).
//!
//! 최상위 구간은 첫 실제 표 머리 줄 앞까지다. 표 머리 꼴 줄 가운데 그 앞부분이 TOML 로 풀리는(`pytomllib::loads`) 첫 줄이 실제 머리다 —
//! 여러 줄 문자열·배열 안의 같은 꼴 줄을 건너뛴다. 값 자리만 바꾸거나 한 줄을 넣고, 결과가 맞는지는 부르는 쪽이 다시 풀어 확인한다.
//! Python 과 다른 곳: 작은따옴표 키(`'키' = 값`) 줄도 그 키로 본다(Python 은 한 줄을 더 넣어 같은 키 두 번으로 거부된다, 설계 D7).

use pm_pycompat::pyfmt::{py_isspace, py_strip};
use pm_pycompat::pytomllib;
use std::ops::Range;

/// `[A-Za-z0-9_-]+`, `"(?:[^"\\\r\n]|\\.)*"`, `'[^'\r\n]*'` 가운데 하나 — 끝 자리.
fn simple_key(line: &[char], start: usize) -> Option<usize> {
    let bare = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    match line.get(start)? {
        '"' => {
            let mut index = start + 1;
            loop {
                match line.get(index)? {
                    '"' => return Some(index + 1),
                    '\\' => {
                        line.get(index + 1)?;
                        index += 2;
                    }
                    '\r' | '\n' => return None,
                    _ => index += 1,
                }
            }
        }
        '\'' => {
            let close = line[start + 1..].iter().position(|c| *c == '\'' || *c == '\r' || *c == '\n')?;
            (line[start + 1 + close] == '\'').then_some(start + close + 2)
        }
        c if bare(*c) => Some(start + line[start..].iter().take_while(|c| bare(**c)).count()),
        _ => None,
    }
}

fn blanks(line: &[char], mut index: usize) -> usize {
    while matches!(line.get(index), Some(' ' | '\t')) {
        index += 1;
    }
    index
}

/// 점으로 이은 키 — 끝 자리.
fn dotted_key(line: &[char], start: usize) -> Option<usize> {
    let mut end = simple_key(line, start)?;
    loop {
        let dot = blanks(line, end);
        if line.get(dot) != Some(&'.') {
            return Some(end);
        }
        match simple_key(line, blanks(line, dot + 1)) {
            Some(next) => end = next,
            None => return Some(end),
        }
    }
}

/// 줄 하나(줄바꿈 뺌)가 표 머리 꼴인가 — `[ \t]*(\[키\]|\[\[키\]\])[ \t]*(#…)?\r?`.
fn is_table_header_line(line: &[char]) -> bool {
    let mut index = blanks(line, 0);
    if line.get(index) != Some(&'[') {
        return false;
    }
    let array = line.get(index + 1) == Some(&'[');
    index += if array { 2 } else { 1 };
    let Some(end) = dotted_key(line, blanks(line, index)) else { return false };
    index = blanks(line, end);
    let closing: &[char] = if array { &[']', ']'] } else { &[']'] };
    if !line[index..].starts_with(closing) {
        return false;
    }
    index = blanks(line, index + closing.len());
    if line.get(index) == Some(&'#') {
        index += line[index..].iter().take_while(|c| **c != '\r').count();
    }
    if line.get(index) == Some(&'\r') {
        index += 1;
    }
    index == line.len()
}

/// 줄의 (시작 바이트, 줄바꿈 뺀 끝 바이트).
fn lines(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = 0;
    for (index, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            spans.push((start, index));
            start = index + 1;
        }
    }
    spans.push((start, text.len()));
    spans
}

/// `_toml_first_table_header` — 첫 실제 표 머리 줄의 바이트 구간(줄바꿈 뺌).
pub fn first_table_header(text: &str) -> Option<Range<usize>> {
    lines(text).into_iter().find_map(|(start, end)| {
        let line: Vec<char> = text[start..end].chars().collect();
        (is_table_header_line(&line) && pytomllib::loads(&text[..start]).is_ok()).then_some(start..end)
    })
}

/// 최상위 키 줄 — `^[ \t]*(KEY|"KEY"|'KEY')[ \t]*=[ \t]*(값=[^\s#]+)` 의 값 바이트 구간.
fn key_value_span(text: &str, line_start: usize, region_end: usize, key: &str) -> Option<Range<usize>> {
    let rest = &text[line_start..region_end];
    let mut index = rest.len() - rest.trim_start_matches([' ', '\t']).len();
    let quoted = [key.to_string(), format!("\"{key}\""), format!("'{key}'")];
    let matched = quoted.iter().find(|form| rest[index..].starts_with(form.as_str()))?;
    index += matched.len();
    index = rest.len() - rest[index..].trim_start_matches([' ', '\t']).len();
    rest[index..].strip_prefix('=')?;
    index += 1;
    index = rest.len() - rest[index..].trim_start_matches([' ', '\t']).len();
    let value_length: usize = rest[index..].chars().take_while(|c| !py_isspace(*c) && *c != '#').map(char::len_utf8).sum();
    (value_length > 0).then(|| line_start + index..line_start + index + value_length)
}

/// `_toml_set_top_level_integer` — 최상위 키 줄의 값 자리만 정수로 바꾼다(마지막 줄). 없으면 첫 표 머리 줄 바로 위의 빈 줄들 앞에 한 줄을
/// 넣고, 표 머리가 없으면 끝에 붙인다. (새 글, 옛 값 글 또는 None).
pub fn set_top_level_integer(text: &str, key: &str, value: i128) -> (String, Option<String>) {
    let header = first_table_header(text);
    let region_end = header.as_ref().map_or(text.len(), |range| range.start);
    let found = lines(text)
        .into_iter()
        .filter(|(start, _)| *start < region_end)
        .filter_map(|(start, _)| key_value_span(text, start, region_end, key))
        .next_back();
    if let Some(span) = found {
        let old = text[span.clone()].to_string();
        return (format!("{}{value}{}", &text[..span.start], &text[span.end..]), Some(old));
    }
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut line = format!("{key} = {value}{newline}");
    let Some(header) = header else {
        if !text.is_empty() && !text.ends_with('\n') {
            line.insert_str(0, newline);
        }
        return (format!("{text}{line}"), None);
    };
    let mut insert_at = header.start;
    while insert_at > 0 && text.as_bytes()[insert_at - 1] == b'\n' {
        let previous_end = insert_at - 1;
        let previous_start = text[..previous_end].rfind('\n').map_or(0, |at| at + 1);
        if !py_strip(&text[previous_start..previous_end]).is_empty() {
            break;
        }
        insert_at = previous_start;
    }
    (format!("{}{line}{}", &text[..insert_at], &text[insert_at..]), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "model_auto_compact_token_limit";

    fn set(text: &str, value: i128) -> (String, Option<String>) {
        set_top_level_integer(text, KEY, value)
    }

    fn header(text: &str) -> Option<(usize, String)> {
        first_table_header(text).map(|range| (range.start, text[range].to_string()))
    }

    /// 설계 실측 t1~t17(t7 은 Rust 결과, D7) — 표 안 같은 이름 키를 고치지 않음, 빈 줄 앞에 넣음, CRLF, 큰따옴표 키와 끝 주석, 여러 줄 문자열
    /// 안 머리, 배열·문자열 값은 그 자리만 바꿔 다시 풀기가 거부, 마지막 같은 키, 들여쓴 키, 점 키는 다른 키.
    #[test]
    fn set_top_level_integer_matches_measured_cases() {
        let some = |text: &str| Some(text.to_string());
        assert_eq!(set("a = 1\nmodel_auto_compact_token_limit = 180000\n[t]\nmodel_auto_compact_token_limit = 5\n", 170_000),
            ("a = 1\nmodel_auto_compact_token_limit = 170000\n[t]\nmodel_auto_compact_token_limit = 5\n".into(), some("180000")));
        assert_eq!(set("a = 1\n\n\n[t]\nb = 2\n", 170_000), ("a = 1\nmodel_auto_compact_token_limit = 170000\n\n\n[t]\nb = 2\n".into(), None));
        assert_eq!(set("a = 1", 170_000), ("a = 1\nmodel_auto_compact_token_limit = 170000\n".into(), None));
        assert_eq!(set("", 170_000), ("model_auto_compact_token_limit = 170000\n".into(), None));
        assert_eq!(set("a = 1\r\n\r\n[t]\r\nb = 2\r\n", 170_000), ("a = 1\r\nmodel_auto_compact_token_limit = 170000\r\n\r\n[t]\r\nb = 2\r\n".into(), None));
        assert_eq!(set("\"model_auto_compact_token_limit\" = 180_000 # 주석\n", 170_000),
            ("\"model_auto_compact_token_limit\" = 170000 # 주석\n".into(), some("180_000")));
        assert_eq!(set("'model_auto_compact_token_limit' = 180000\n", 170_000), ("'model_auto_compact_token_limit' = 170000\n".into(), some("180000")));
        assert_eq!(set("x = \"\"\"\n[not]\n\"\"\"\n[t]\n", 1), ("x = \"\"\"\n[not]\n\"\"\"\nmodel_auto_compact_token_limit = 1\n[t]\n".into(), None));
        assert_eq!(set("model_auto_compact_token_limit = [1, 2]\n", 1), ("model_auto_compact_token_limit = 1 2]\n".into(), some("[1,")));
        assert_eq!(set("model_auto_compact_token_limit = \"x y\"\n", 1), ("model_auto_compact_token_limit = 1 y\"\n".into(), some("\"x")));
        assert_eq!(set("model_auto_compact_token_limit = 1\nmodel_auto_compact_token_limit = 2\n", 3),
            ("model_auto_compact_token_limit = 1\nmodel_auto_compact_token_limit = 3\n".into(), some("2")));
        assert_eq!(set("  model_auto_compact_token_limit=1\n", 3), ("  model_auto_compact_token_limit=3\n".into(), some("1")));
        assert_eq!(set("a=1\n[t] # c\n", 3), ("a=1\nmodel_auto_compact_token_limit = 3\n[t] # c\n".into(), None));
        assert_eq!(set("a=1\n[[t]]\n", 3), ("a=1\nmodel_auto_compact_token_limit = 3\n[[t]]\n".into(), None));
        assert_eq!(set("a = \n[t]\n", 3), ("a = \n[t]\nmodel_auto_compact_token_limit = 3\n".into(), None));
        assert_eq!(set("x.model_auto_compact_token_limit = 1\n", 3), ("x.model_auto_compact_token_limit = 1\nmodel_auto_compact_token_limit = 3\n".into(), None));
        assert_eq!(set("a=1\n\r\n[t]\n", 3), ("a=1\nmodel_auto_compact_token_limit = 3\r\n\r\n[t]\n".into(), None));
    }

    /// 설계 실측 h1~h5 — 첫 실제 표 머리(여러 줄 값 안의 머리 꼴은 건너뜀, 공백 든 점 키, 따옴표 키, 앞뒤 공백).
    #[test]
    fn first_table_header_matches_measured_cases() {
        assert_eq!(header("x = \"\"\"\n[a]\n\"\"\"\n[b]\n"), Some((16, "[b]".into())));
        assert_eq!(header("x = [\n[1],\n]\n[c]\n"), Some((13, "[c]".into())));
        assert_eq!(header("[ a . b ]\n"), Some((0, "[ a . b ]".into())));
        assert_eq!(header("[\"q.k\"]\n"), Some((0, "[\"q.k\"]".into())));
        assert_eq!(header("a = 1\n  [d]  \n"), Some((6, "  [d]  ".into())));
        assert_eq!(header("a = 1\n[a]]\n[x,]\n[ ]\n[\"x]\n"), None);
        assert_eq!(header("[t]\r\n"), Some((0, "[t]\r".into())));
    }

    /// `toml_bracket_lines_inside_multiline_values_are_not_the_first_table`(옮김).
    #[test]
    fn toml_bracket_lines_inside_multiline_values_are_not_the_first_table() {
        let text = "notes = \"\"\"\n[profiles.fake]\n\"\"\"\nlist = [\n  [1, 2],\n]\n\n[profiles.real]\nmodel_auto_compact_token_limit = 9\n";
        let (edited, old) = set(text, 180_000);
        assert_eq!(old, None);
        assert_eq!(edited, text.replace("\n\n[profiles.real]", "\nmodel_auto_compact_token_limit = 180000\n\n[profiles.real]"));
        assert!(pytomllib::loads(&edited).is_ok());
    }

    /// `apply_codex_config_crlf_and_quoted_table_headers`(옮김) — CRLF 파일과 따옴표 표 머리에서 CRLF 줄을 넣고 표 안 키는 그대로.
    #[test]
    fn apply_codex_config_crlf_and_quoted_table_headers() {
        let text = "# head\r\nmodel = \"m\"\r\n\r\n[\"profiles\".'x y']\r\nmodel_auto_compact_token_limit = 7\r\n";
        let (edited, old) = set(text, 180_000);
        assert_eq!(old, None);
        assert_eq!(edited, "# head\r\nmodel = \"m\"\r\nmodel_auto_compact_token_limit = 180000\r\n\r\n[\"profiles\".'x y']\r\nmodel_auto_compact_token_limit = 7\r\n");
    }
}
