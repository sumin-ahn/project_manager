//! JSONC 키 경로 편집 (Python `domain/jsonc.py` 의 `_jsonc_set_value`·`_jsonc_insert_member` 등과 `app/harness_ctx.py` 의
//! `_jsonc_remove_member`·`_jsonc_cut_member`, R7-05 설계 5.3절).
//!
//! 위치는 주석을 가린 사본(`jsonc::mask_jsonc_comments`, 글자 수가 원본과 같다)에서 찾고 원본의 같은 글자 자리를 고친다. 다시 직렬화하지
//! 않으므로 주석·키 차례·들여쓰기·줄바꿈 꼴이 그대로 남는다. 자리와 오류 글의 오프셋은 글자(code point) 단위다(Python `str` 과 같다).

use crate::harness_ctx_rules::CtxValue;
use crate::jsonc::mask_jsonc_comments;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use pm_pycompat::pyjson::{dumps_str, loads, JValue};
use std::fmt;

const WHITESPACE: [char; 4] = [' ', '\t', '\r', '\n'];
const INDENT_STEP: &str = "  ";

/// 편집 거부(Python `ValueError` 글).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsoncEditError(pub String);

impl fmt::Display for JsoncEditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

type Edit<T> = Result<T, JsoncEditError>;

fn fail<T>(message: impl Into<String>) -> Edit<T> {
    Err(JsoncEditError(message.into()))
}

/// 객체 멤버 하나의 좌표 — 키 따옴표 시작·값 글의 [시작, 끝).
#[derive(Clone, Debug)]
struct Member {
    key: String,
    key_start: usize,
    value_start: usize,
    value_end: usize,
}

fn slice(chars: &[char], start: usize, end: usize) -> String {
    chars[start.min(chars.len())..end.min(chars.len())].iter().collect()
}

fn skip_whitespace(masked: &[char], mut index: usize) -> usize {
    while index < masked.len() && WHITESPACE.contains(&masked[index]) {
        index += 1;
    }
    index
}

/// `_jsonc_value_end` — 값 글 시작 → 끝(배타). 문자열·중첩 괄호를 존중한다.
fn value_end(masked: &[char], start: usize) -> Edit<usize> {
    let length = masked.len();
    if start >= length {
        return fail("jsonc 값 자리가 비어 있다(파일 끝)");
    }
    let first = masked[start];
    let mut index = start + 1;
    if first == '"' {
        while index < length {
            if masked[index] == '\\' {
                index += 2;
                continue;
            }
            if masked[index] == '"' {
                return Ok(index + 1);
            }
            index += 1;
        }
        return fail(format!("jsonc 문자열이 닫히지 않았다 (오프셋 {start})"));
    }
    if first == '{' || first == '[' {
        let (mut depth, mut in_string) = (1usize, false);
        while index < length {
            let c = masked[index];
            if in_string {
                if c == '\\' {
                    index += 2;
                    continue;
                }
                if c == '"' {
                    in_string = false;
                }
            } else if c == '"' {
                in_string = true;
            } else if c == '{' || c == '[' {
                depth += 1;
            } else if c == '}' || c == ']' {
                depth -= 1;
                if depth == 0 {
                    return Ok(index + 1);
                }
            }
            index += 1;
        }
        return fail(format!("jsonc 괄호가 닫히지 않았다 (오프셋 {start})"));
    }
    let stops = |c: char| c == ',' || c == '}' || c == ']' || WHITESPACE.contains(&c);
    while index < length && !stops(masked[index]) {
        index += 1;
    }
    if stops(first) {
        return fail(format!("jsonc 값 자리에 값이 없다 (오프셋 {start})"));
    }
    Ok(index)
}

/// `_jsonc_object_members` — `{` 자리 → (멤버, 닫는 `}` 자리). 후행 쉼표를 받는다.
fn object_members(masked: &[char], open_index: usize) -> Edit<(Vec<Member>, usize)> {
    let mut members = Vec::new();
    let mut index = skip_whitespace(masked, open_index + 1);
    loop {
        if index >= masked.len() {
            return fail(format!("jsonc 객체가 닫히지 않았다 (오프셋 {open_index})"));
        }
        if masked[index] == '}' {
            return Ok((members, index));
        }
        if masked[index] != '"' {
            return fail(format!("jsonc 객체 키 자리에 문자열이 없다 (오프셋 {index})"));
        }
        let key_end = value_end(masked, index)?;
        let key = match loads(&slice(masked, index, key_end)) {
            Ok(JValue::Str(key)) => key,
            Ok(_) => return fail(format!("jsonc 객체 키 자리에 문자열이 없다 (오프셋 {index})")),
            Err(error) => return fail(error.to_string()),
        };
        let colon = skip_whitespace(masked, key_end);
        if colon >= masked.len() || masked[colon] != ':' {
            return fail(format!("jsonc 키 {} 뒤에 `:` 가 없다 (오프셋 {colon})", py_repr_str(&key)));
        }
        let value_start = skip_whitespace(masked, colon + 1);
        let value_stop = value_end(masked, value_start)?;
        members.push(Member { key: key.clone(), key_start: index, value_start, value_end: value_stop });
        index = skip_whitespace(masked, value_stop);
        if index < masked.len() && masked[index] == ',' {
            index = skip_whitespace(masked, index + 1);
            continue;
        }
        if index < masked.len() && masked[index] == '}' {
            return Ok((members, index));
        }
        return fail(format!("jsonc 멤버 {} 뒤에 `,` 나 `}}` 가 없다 (오프셋 {index})", py_repr_str(&key)));
    }
}

/// `_jsonc_member_text` — 멤버 하나의 글(남은 조각은 한 줄에 멤버 하나인 중첩 객체).
fn member_text(path: &[String], literal: &str, indent: &str, newline: &str) -> String {
    let key = dumps_str(&path[0]);
    if path.len() == 1 {
        return format!("{key}: {literal}");
    }
    let inner = format!("{indent}{INDENT_STEP}");
    format!("{key}: {{{newline}{inner}{}{newline}{indent}}}", member_text(&path[1..], literal, &inner, newline))
}

/// `_jsonc_inline_member_text` — 한 줄에 늘어선 객체에 넣는 멤버.
fn inline_member_text(path: &[String], literal: &str) -> String {
    let key = dumps_str(&path[0]);
    if path.len() == 1 {
        return format!("{key}: {literal}");
    }
    format!("{key}: {{{}}}", inline_member_text(&path[1..], literal))
}

fn line_start(chars: &[char], offset: usize) -> usize {
    chars[..offset.min(chars.len())].iter().rposition(|c| *c == '\n').map_or(0, |at| at + 1)
}

/// `_jsonc_line_indent` — `offset` 이 든 줄의 앞 공백.
fn line_indent(chars: &[char], offset: usize) -> String {
    let start = line_start(chars, offset);
    chars[start..].iter().take_while(|c| **c == ' ' || **c == '\t').collect()
}

fn find_open(masked: &[char]) -> Edit<usize> {
    let open_index = skip_whitespace(masked, 0);
    if open_index >= masked.len() || masked[open_index] != '{' {
        return fail("jsonc 최상위가 객체가 아니다");
    }
    Ok(open_index)
}

fn newline_of(text: &str) -> &'static str {
    if text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

/// `_jsonc_set_value` — 키 경로에 값을 쓴다. (새 글, 옛 값 글 또는 None). 키가 있으면 마지막 같은 키의 값 자리만 바꾸고, 없으면 그 객체의
/// 마지막 멤버 뒤에 넣는다(경로 중간의 없는 객체는 차례로 만든다). 경로가 객체가 아닌 값을 지나거나 문법이 깨졌으면 거부한다.
pub fn set_value(text: &str, path: &[String], value: &CtxValue) -> Edit<(String, Option<String>)> {
    set_literal(text, path, &value.literal())
}

/// `set_value` 와 같되 값의 글을 그대로 받는다.
pub(crate) fn set_literal(text: &str, path: &[String], literal: &str) -> Edit<(String, Option<String>)> {
    if path.is_empty() {
        return fail("jsonc 키 경로가 비어 있다");
    }
    let chars: Vec<char> = text.chars().collect();
    let masked: Vec<char> = mask_jsonc_comments(text).chars().collect();
    let newline = newline_of(text);
    let mut open_index = find_open(&masked)?;
    for (depth, key) in path.iter().enumerate() {
        let (members, close_index) = object_members(&masked, open_index)?;
        let Some(member) = members.iter().rev().find(|member| member.key == *key) else {
            return Ok((insert_member(&chars, open_index, close_index, &members, &path[depth..], literal, newline), None));
        };
        if depth == path.len() - 1 {
            let old = slice(&chars, member.value_start, member.value_end);
            let new_text = format!("{}{literal}{}", slice(&chars, 0, member.value_start), slice(&chars, member.value_end, chars.len()));
            return Ok((new_text, Some(old)));
        }
        if masked[member.value_start] != '{' {
            return fail(format!("jsonc `{}` 가 객체가 아니다 — 그 아래에 쓸 수 없다", path[..=depth].join(".")));
        }
        open_index = member.value_start;
    }
    unreachable!("경로 마지막 조각에서 돌아간다")
}

/// `_jsonc_insert_member` — 객체에 `path[0]` 멤버를 넣은 글.
fn insert_member(chars: &[char], open_index: usize, close_index: usize, members: &[Member], path: &[String], literal: &str, newline: &str) -> String {
    if let Some(last) = members.last() {
        let start = line_start(chars, last.key_start);
        let sibling_indent = slice(chars, start, last.key_start);
        let piece = if !sibling_indent.trim_matches([' ', '\t']).is_empty() {
            format!(", {}", inline_member_text(path, literal))
        } else {
            format!(",{newline}{sibling_indent}{}", member_text(path, literal, &sibling_indent, newline))
        };
        return format!("{}{piece}{}", slice(chars, 0, last.value_end), slice(chars, last.value_end, chars.len()));
    }
    let parent_indent = line_indent(chars, open_index);
    let indent = format!("{parent_indent}{INDENT_STEP}");
    let member = format!("{newline}{indent}{}", member_text(path, literal, &indent, newline));
    let inside = slice(chars, open_index + 1, close_index);
    if !inside.trim_matches(WHITESPACE).is_empty() {
        // 빈 객체 안에 주석만 있다 — 주석을 지우지 않게 여는 괄호 바로 뒤에 넣는다.
        return format!("{}{member}{}", slice(chars, 0, open_index + 1), slice(chars, open_index + 1, chars.len()));
    }
    format!("{}{member}{newline}{parent_indent}{}", slice(chars, 0, open_index + 1), slice(chars, close_index, chars.len()))
}

/// `_jsonc_remove_member` — 키 경로의 멤버를 지운다. (새 글, 지운 값 글 또는 None). 같은 키가 여럿이면 모두 지운다. 멤버가 한 줄을
/// 차지하면 그 줄(끝 주석 포함)을, 아니면 멤버와 구분 쉼표를 지운다. 비게 된 부모는 둔다. 경로 중간이 없거나 객체가 아니면 지울 것이 없다.
pub fn remove_member(text: &str, path: &[String]) -> Edit<(String, Option<String>)> {
    let mut chars: Vec<char> = text.chars().collect();
    let mut masked: Vec<char> = mask_jsonc_comments(text).chars().collect();
    let mut open_index = find_open(&masked)?;
    for (depth, key) in path.iter().enumerate() {
        let (mut members, _) = object_members(&masked, open_index)?;
        let found: Vec<usize> = members.iter().enumerate().filter(|(_, member)| member.key == *key).map(|(index, _)| index).collect();
        let Some(&last) = found.last() else { return Ok((text.to_string(), None)) };
        if depth < path.len() - 1 {
            open_index = members[last].value_start;
            if masked[open_index] != '{' {
                return Ok((text.to_string(), None));
            }
            continue;
        }
        let old = slice(&chars, members[last].value_start, members[last].value_end);
        let mut target = Some(last);
        while let Some(index) = target {
            chars = cut_member(&chars, &masked, &members, index)?;
            let current: String = chars.iter().collect();
            masked = mask_jsonc_comments(&current).chars().collect();
            members = object_members(&masked, open_index)?.0;
            target = members.iter().rposition(|member| member.key == *key);
        }
        return Ok((chars.into_iter().collect(), Some(old)));
    }
    Ok((text.to_string(), None))
}

/// `_jsonc_cut_member` — 멤버 `members[index]` 와 그 구분 쉼표를 뺀 글.
fn cut_member(chars: &[char], masked: &[char], members: &[Member], index: usize) -> Edit<Vec<char>> {
    let member = &members[index];
    let line_begin = line_start(chars, member.key_start);
    let own_line = py_strip(&slice(masked, line_begin, member.key_start)).is_empty();
    let mut after = member.value_end;
    while after < masked.len() && (masked[after] == ' ' || masked[after] == '\t') {
        after += 1;
    }
    let has_comma = after < masked.len() && masked[after] == ',';
    if has_comma {
        after += 1;
    }
    let (start, end) = if own_line {
        let line_end = masked[after.min(masked.len())..].iter().position(|c| *c == '\n').map(|offset| after + offset);
        let rest_blank = py_strip(&slice(masked, after, line_end.unwrap_or(masked.len()))).is_empty();
        if rest_blank {
            (line_begin, line_end.map_or(chars.len(), |at| at + 1))
        } else {
            (member.key_start, skip_whitespace(masked, after))
        }
    } else {
        let mut end = after;
        while end < masked.len() && (masked[end] == ' ' || masked[end] == '\t') {
            end += 1;
        }
        (member.key_start, end)
    };
    let joined = |parts: &[(usize, usize)]| -> Vec<char> { parts.iter().flat_map(|(from, to)| chars[*from.min(&chars.len())..*to.min(&chars.len())].iter().copied()).collect() };
    if !has_comma && index > 0 {
        // 마지막 멤버 — 앞 멤버 뒤의 쉼표를 지운다(한 줄에 여럿이면 앞 멤버 끝부터 지운다).
        let previous_end = members[index - 1].value_end;
        if !own_line {
            return Ok(joined(&[(0, previous_end), (member.value_end, chars.len())]));
        }
        let Some(comma) = masked[previous_end..].iter().position(|c| *c == ',').map(|offset| previous_end + offset) else {
            return fail(format!("jsonc 멤버 {} 앞의 `,` 를 찾지 못했다 (오프셋 {previous_end})", py_repr_str(&member.key)));
        };
        return Ok(joined(&[(0, comma), (comma + 1, start), (end, chars.len())]));
    }
    Ok(joined(&[(0, start), (end, chars.len())]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    fn set(text: &str, parts: &[&str], value: CtxValue) -> Result<(String, Option<String>), String> {
        set_value(text, &path(parts), &value).map_err(|error| error.0)
    }

    fn cut(text: &str, parts: &[&str]) -> (String, Option<String>) {
        remove_member(text, &path(parts)).unwrap()
    }

    fn ok(text: &str, old: Option<&str>) -> Result<(String, Option<String>), String> {
        Ok((text.to_string(), old.map(str::to_string)))
    }

    /// 설계 실측 j1~j16(probe_edits.txt, Python 결과 그대로).
    #[test]
    fn set_value_matches_measured_cases() {
        let five = CtxValue::Int(5);
        assert_eq!(set("{\n  \"a\": 1, // c\n  \"b\": 2\n}\n", &["a"], five), ok("{\n  \"a\": 5, // c\n  \"b\": 2\n}\n", Some("1")));
        assert_eq!(set("{\n  \"a\": 1\n}\n", &["b", "c"], five), ok("{\n  \"a\": 1,\n  \"b\": {\n    \"c\": 5\n  }\n}\n", None));
        assert_eq!(set("{}\n", &["p", "q"], five), ok("{\n  \"p\": {\n    \"q\": 5\n  }\n}\n", None));
        assert_eq!(set("{ // c\n}\n", &["p"], five), ok("{\n  \"p\": 5 // c\n}\n", None));
        assert_eq!(set("{\"a\": {\"b\": 1}}", &["a", "c"], five), ok("{\"a\": {\"b\": 1, \"c\": 5}}", None));
        assert_eq!(set("{\r\n  \"a\": 1\r\n}\r\n", &["b"], five), ok("{\r\n  \"a\": 1,\r\n  \"b\": 5\r\n}\r\n", None));
        assert_eq!(set("{\"a\": 1}", &["a", "b"], five), Err("jsonc `a` 가 객체가 아니다 — 그 아래에 쓸 수 없다".into()));
        assert_eq!(set("{\"a\": 1, \"a\": 2}", &["a"], five), ok("{\"a\": 1, \"a\": 5}", Some("2")));
        assert_eq!(set("{\n  \"a\": 1,\n}\n", &["b"], five), ok("{\n  \"a\": 1,\n  \"b\": 5,\n}\n", None));
        assert_eq!(set("{\"a\": true}", &["a"], CtxValue::Bool(false)), ok("{\"a\": false}", Some("true")));
        assert_eq!(set("[1]", &["a"], five), Err("jsonc 최상위가 객체가 아니다".into()));
        assert_eq!(set("{\n\t\"a\": {\n\t\t\"b\": 1\n\t}\n}\n", &["a", "c"], CtxValue::Int(2)), ok("{\n\t\"a\": {\n\t\t\"b\": 1,\n\t\t\"c\": 2\n\t}\n}\n", None));
        assert_eq!(set("{\"\\u0061\": 1}", &["a"], CtxValue::Int(2)), ok("{\"\\u0061\": 2}", Some("1")));
        assert_eq!(set("{\"a\": 1", &["b"], five), Err("jsonc 멤버 'a' 뒤에 `,` 나 `}` 가 없다 (오프셋 7)".into()));
        assert_eq!(set("{ /* \"a\": 1 */ \"b\": 2 }", &["a"], CtxValue::Int(3)), ok("{ /* \"a\": 1 */ \"b\": 2, \"a\": 3 }", None));
        assert_eq!(set("{\n  \"x\": 1\n}\n", &["모델", "y"], CtxValue::Int(3)), ok("{\n  \"x\": 1,\n  \"모델\": {\n    \"y\": 3\n  }\n}\n", None));
        // 오류 글의 오프셋은 글자 수다(앞의 한글이 바이트로 세면 커진다).
        assert_eq!(set("{\"가\": 1 x}", &["b"], five), Err("jsonc 멤버 '가' 뒤에 `,` 나 `}` 가 없다 (오프셋 8)".into()));
        assert_eq!(set("{\"a\": \"x", &["a"], five), Err("jsonc 문자열이 닫히지 않았다 (오프셋 6)".into()));
        assert_eq!(set("{\"a\": [1", &["a"], five), Err("jsonc 괄호가 닫히지 않았다 (오프셋 6)".into()));
        assert_eq!(set("{\"a\" 1}", &["a"], five), Err("jsonc 키 'a' 뒤에 `:` 가 없다 (오프셋 5)".into()));
        assert_eq!(set("{a: 1}", &["a"], five), Err("jsonc 객체 키 자리에 문자열이 없다 (오프셋 1)".into()));
        assert_eq!(set("{\"a\":", &["a"], five), Err("jsonc 값 자리가 비어 있다(파일 끝)".into()));
        assert_eq!(set("{", &["a"], five), Err("jsonc 객체가 닫히지 않았다 (오프셋 0)".into()));
        assert_eq!(set("{\"a\": ,}", &["a"], five), Err("jsonc 값 자리에 값이 없다 (오프셋 6)".into()));
    }

    /// 설계 실측 r1~r10 — 한 줄 멤버는 줄째(끝 주석 포함), 한 줄에 여럿이면 멤버와 쉼표만, 같은 키는 모두, 비게 된 부모는 둔다.
    #[test]
    fn remove_member_matches_measured_cases() {
        assert_eq!(cut("{\n  \"a\": 1,\n  \"b\": 2\n}\n", &["a"]), ("{\n  \"b\": 2\n}\n".into(), Some("1".into())));
        assert_eq!(cut("{\n  \"a\": 1,\n  \"b\": 2\n}\n", &["b"]), ("{\n  \"a\": 1\n}\n".into(), Some("2".into())));
        assert_eq!(cut("{\n  \"a\": 1, // c\n  \"b\": 2\n}\n", &["a"]), ("{\n  \"b\": 2\n}\n".into(), Some("1".into())));
        assert_eq!(cut("{\"a\": 1, \"b\": 2, \"c\": 3}", &["b"]), ("{\"a\": 1, \"c\": 3}".into(), Some("2".into())));
        assert_eq!(cut("{\"a\": 1, \"b\": 2}", &["b"]), ("{\"a\": 1}".into(), Some("2".into())));
        assert_eq!(cut("{\n  \"a\": 1,\n  \"b\": 3,\n  \"a\": 2\n}\n", &["a"]), ("{\n  \"b\": 3\n}\n".into(), Some("2".into())));
        assert_eq!(cut("{\"a\": 1}", &["b"]), ("{\"a\": 1}".into(), None));
        assert_eq!(cut("{\"a\": 1}", &["a", "b"]), ("{\"a\": 1}".into(), None));
        assert_eq!(cut("{\n  \"a\": 1\n}\n", &["a"]), ("{\n}\n".into(), Some("1".into())));
        assert_eq!(cut("{\n  \"a\": 1, \"b\": 2\n}\n", &["a"]), ("{\n  \"b\": 2\n}\n".into(), Some("1".into())));
        assert_eq!(cut("{\"p\": {\"q\": 1}}", &["p", "q"]), ("{\"p\": {}}".into(), Some("1".into())));
        assert_eq!(remove_member("[]", &path(&["a"])).unwrap_err().0, "jsonc 최상위가 객체가 아니다");
    }

    /// `test_s9_install_runtime.py::shared_jsonc_preserves_offsets_comments_and_unrelated_bytes`(옮김) — 관리 키 밖 바이트(주석, 후행
    /// 쉼표, CRLF, 탭, 비ASCII, 문자열 안 `//`)는 그대로다.
    #[test]
    fn shared_jsonc_preserves_offsets_comments_and_unrelated_bytes() {
        let text = "// 머리 주석\r\n{\r\n\t\"$schema\": \"https://x//y\", /* 블록 */\r\n\t\"한글\": [1, 2,],\r\n\t\"compaction\": {\"reserved\": 1},\r\n}\r\n";
        let (edited, old) = set_value(text, &path(&["compaction", "reserved"]), &CtxValue::Int(15_000)).unwrap();
        assert_eq!(old.as_deref(), Some("1"));
        assert_eq!(edited, text.replace("{\"reserved\": 1}", "{\"reserved\": 15000}"));
        let (added, _) = set_value(&edited, &path(&["provider", "p", "models", "m", "limit", "input"]), &CtxValue::Int(9)).unwrap();
        assert!(added.starts_with(&edited[..edited.find("},\r\n}").unwrap() + 2]), "{added:?}");
        assert!(added.contains(",\r\n\t\"provider\": {\r\n\t  \"p\": {\r\n"), "{added:?}");
        let (removed, old) = remove_member(&added, &path(&["compaction", "reserved"])).unwrap();
        assert_eq!(old.as_deref(), Some("15000"));
        assert!(removed.contains("\"compaction\": {}"), "{removed:?}");
    }
}
