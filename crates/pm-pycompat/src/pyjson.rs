//! 파이썬 `json.loads(s, object_pairs_hook=...)`(CPython C 스캐너)와 같은 값·오류 문구를 내는 JSON 파서와
//! `json.dumps(ensure_ascii=False, separators=(",", ":"))` 문자열 표기.
//!
//! 리뷰 블록의 손상 사유가 `show` 출력에 그대로 나오므로(“JSON 파싱 실패: <파이썬 오류 문구>”) 오류
//! 위치와 문구까지 CPython 3.12 `_json.c` 를 따른다. 위치는 코드 포인트 기준이다.
//!
//! 배열·객체 겹침은 [`JSON_MAX_NESTING_DEPTH`] 까지만 읽는다. 파서와 읽은 값을 다루는 함수가 모두 되부름이라
//! 깊은 글이 스택을 넘겨 프로세스를 죽이지 않게 읽는 자리에서 막는다(Python 은 약 9,997 까지 읽는다. 알려진 차이).

use crate::pyfmt::py_repr_str;
use std::cell::Cell;

/// 배열·객체 겹침 깊이 상한. 넘으면 그 여는 괄호 자리의 디코드 오류로 끝난다.
pub const JSON_MAX_NESTING_DEPTH: usize = 128;

#[derive(Debug, Clone, PartialEq)]
pub enum JValue {
    Null,
    Bool(bool),
    Int(i128),
    /// i128 을 넘는 정수 — 파이썬은 임의 정밀도라 값을 글자로 보존한다.
    BigInt(String),
    Float(f64),
    Str(String),
    Arr(Vec<JValue>),
    Obj(Vec<(String, JValue)>),
}

impl JValue {
    pub fn get(&self, key: &str) -> Option<&JValue> {
        match self {
            JValue::Obj(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            JValue::Str(s) => Some(s),
            _ => None,
        }
    }
    /// 파이썬 `isinstance(v, int) and not isinstance(v, bool)` 이면 그 값.
    pub fn as_int(&self) -> Option<i128> {
        match self {
            JValue::Int(i) => Some(*i),
            _ => None,
        }
    }
    pub fn is_int(&self) -> bool {
        matches!(self, JValue::Int(_) | JValue::BigInt(_))
    }
}

/// `json.loads` 실패의 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonErrorKind {
    /// 파이썬도 같은 글로 거부하는 입력(디코드 오류, 중복 키).
    Invalid,
    /// 겹침 깊이가 [`JSON_MAX_NESTING_DEPTH`] 를 넘었다 — Rust 판만 읽지 못하는 입력이다(파이썬은 약 9,997 까지 읽는다).
    TooDeep,
    /// 짝 없는 대리 코드 escape(`\ud800`) — Rust 판만 읽지 못하는 입력이다(파이썬 str 은 담는다).
    LoneSurrogate,
}

/// `json.loads` 실패 — `message` 는 파이썬 `str(exc)` 그대로의 문구.
#[derive(Debug, Clone, PartialEq)]
pub struct JsonError {
    pub message: String,
    pub kind: JsonErrorKind,
}

impl JsonError {
    fn invalid(message: String) -> Self {
        JsonError { message, kind: JsonErrorKind::Invalid }
    }
}

impl std::fmt::Display for JsonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

struct Scanner<'a> {
    s: &'a [char],
    /// 있으면 object_pairs_hook 처럼 중복 키를 거부하고 그 키로 만든 글을 낸다, 없으면 `dict(pairs)`(뒤 값이 첫 자리에 남는다).
    duplicate_message: Option<fn(&str) -> String>,
    /// 지금 들어가 있는 배열·객체 수.
    depth: Cell<usize>,
}

enum Fail {
    /// `raise_errmsg(msg, pystr, pos)` → JSONDecodeError
    Decode(&'static str, usize),
    /// `StopIteration(idx)` → raw_decode 가 "Expecting value" 로 바꾼다.
    Stop(usize),
    /// object_pairs_hook 의 ValueError — 문구 그대로.
    Hook(String),
    /// 겹침 깊이 상한을 넘은 여는 괄호의 자리.
    TooDeep(usize),
    /// 짝 없는 대리 코드(값).
    LoneSurrogate(u32),
}

fn is_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

fn decode_error(s: &[char], msg: &str, pos: usize) -> JsonError {
    let before = &s[..pos.min(s.len())];
    let lineno = before.iter().filter(|c| **c == '\n').count() + 1;
    let colno = match before.iter().rposition(|c| *c == '\n') {
        Some(nl) => pos - nl,
        None => pos + 1,
    };
    JsonError::invalid(format!("{msg}: line {lineno} column {colno} (char {pos})"))
}

/// `json.loads(text, object_pairs_hook=_pm_review_json_object)` — 모든 깊이에서 중복 키를 거부한다.
pub fn loads_rejecting_duplicates(text: &str) -> Result<JValue, JsonError> {
    loads_impl(text, Some(review_duplicate_message))
}

/// 중복 키를 거부하되 그 글은 부르는 쪽이 정한다(`message(키)`, 부르는 쪽의 object_pairs_hook 이 던지는 `ValueError` 글).
pub fn loads_rejecting_duplicates_with(text: &str, message: fn(&str) -> String) -> Result<JValue, JsonError> {
    loads_impl(text, Some(message))
}

/// `_pm_review_json_object` 의 중복 키 글.
fn review_duplicate_message(key: &str) -> String {
    format!("duplicate JSON member: {}", py_repr_str(key))
}

/// `json.loads(text)` — 중복 키는 뒤 값이 첫 자리에 남는다.
pub fn loads(text: &str) -> Result<JValue, JsonError> {
    loads_impl(text, None)
}

fn loads_impl(text: &str, duplicate_message: Option<fn(&str) -> String>) -> Result<JValue, JsonError> {
    let chars: Vec<char> = text.chars().collect();
    if chars.first() == Some(&'\u{feff}') {
        return Err(decode_error(&chars, "Unexpected UTF-8 BOM (decode using utf-8-sig)", 0));
    }
    let sc = Scanner { s: &chars, duplicate_message, depth: Cell::new(0) };
    let mut idx = 0;
    while idx < chars.len() && is_ws(chars[idx]) {
        idx += 1;
    }
    let (value, mut end) = match sc.scan_once(idx) {
        Ok(v) => v,
        Err(Fail::Decode(msg, pos)) => return Err(decode_error(&chars, msg, pos)),
        Err(Fail::Stop(pos)) => return Err(decode_error(&chars, "Expecting value", pos)),
        Err(Fail::Hook(msg)) => return Err(JsonError::invalid(msg)),
        Err(Fail::LoneSurrogate(code)) => {
            return Err(JsonError {
                message: format!("짝 없는 대리 코드 \\u{code:04x} 는 지원하지 않는다"),
                kind: JsonErrorKind::LoneSurrogate,
            })
        }
        Err(Fail::TooDeep(pos)) => {
            let msg = format!("JSON 겹침 깊이가 {JSON_MAX_NESTING_DEPTH} 을 넘는다");
            return Err(JsonError { kind: JsonErrorKind::TooDeep, ..decode_error(&chars, &msg, pos) });
        }
    };
    while end < chars.len() && is_ws(chars[end]) {
        end += 1;
    }
    if end != chars.len() {
        return Err(decode_error(&chars, "Extra data", end));
    }
    Ok(value)
}

impl Scanner<'_> {
    fn at(&self, i: usize) -> Option<char> {
        self.s.get(i).copied()
    }

    fn starts(&self, i: usize, word: &str) -> bool {
        let w: Vec<char> = word.chars().collect();
        self.s.len() >= i + w.len() && self.s[i..i + w.len()] == w[..]
    }

    fn scan_once(&self, idx: usize) -> Result<(JValue, usize), Fail> {
        let Some(c) = self.at(idx) else { return Err(Fail::Stop(idx)) };
        match c {
            '"' => self.scanstring(idx + 1).map(|(s, e)| (JValue::Str(s), e)),
            '{' => self.nested(idx, Self::parse_object),
            '[' => self.nested(idx, Self::parse_array),
            'n' if self.starts(idx, "null") => Ok((JValue::Null, idx + 4)),
            't' if self.starts(idx, "true") => Ok((JValue::Bool(true), idx + 4)),
            'f' if self.starts(idx, "false") => Ok((JValue::Bool(false), idx + 5)),
            'N' if self.starts(idx, "NaN") => Ok((JValue::Float(f64::NAN), idx + 3)),
            'I' if self.starts(idx, "Infinity") => Ok((JValue::Float(f64::INFINITY), idx + 8)),
            '-' if self.starts(idx, "-Infinity") => Ok((JValue::Float(f64::NEG_INFINITY), idx + 9)),
            _ => self.match_number(idx),
        }
    }

    /// 배열·객체 하나에 들어간다. `open` 은 여는 괄호 자리.
    fn nested(&self, open: usize, parse: fn(&Self, usize) -> Result<(JValue, usize), Fail>) -> Result<(JValue, usize), Fail> {
        let depth = self.depth.get() + 1;
        if depth > JSON_MAX_NESTING_DEPTH {
            return Err(Fail::TooDeep(open));
        }
        self.depth.set(depth);
        let result = parse(self, open + 1);
        self.depth.set(depth - 1);
        result
    }

    fn match_number(&self, start: usize) -> Result<(JValue, usize), Fail> {
        let s = self.s;
        let end_idx = s.len() as isize - 1;
        let mut idx = start;
        if s[idx] == '-' {
            idx += 1;
            if idx as isize > end_idx {
                return Err(Fail::Stop(start));
            }
        }
        let digit = |i: usize| s.get(i).is_some_and(|c| c.is_ascii_digit());
        match s[idx] {
            '1'..='9' => {
                idx += 1;
                while digit(idx) {
                    idx += 1;
                }
            }
            '0' => idx += 1,
            _ => return Err(Fail::Stop(start)),
        }
        let mut is_float = false;
        if (idx as isize) < end_idx && s[idx] == '.' && digit(idx + 1) {
            is_float = true;
            idx += 2;
            while digit(idx) {
                idx += 1;
            }
        }
        if (idx as isize) < end_idx && (s[idx] == 'e' || s[idx] == 'E') {
            let e_start = idx;
            idx += 1;
            if (idx as isize) < end_idx && (s[idx] == '-' || s[idx] == '+') {
                idx += 1;
            }
            while digit(idx) {
                idx += 1;
            }
            if s[idx - 1].is_ascii_digit() {
                is_float = true;
            } else {
                idx = e_start;
            }
        }
        let text: String = s[start..idx].iter().collect();
        let value = if is_float {
            JValue::Float(text.parse().unwrap_or(f64::NAN))
        } else {
            match text.parse::<i128>() {
                Ok(i) => JValue::Int(i),
                Err(_) => JValue::BigInt(text),
            }
        };
        Ok((value, idx))
    }

    fn scanstring(&self, mut end: usize) -> Result<(String, usize), Fail> {
        let s = self.s;
        let len = s.len();
        let begin = end - 1;
        let mut out = String::new();
        loop {
            let mut c = '\0';
            let mut next = end;
            while next < len {
                c = s[next];
                if c == '"' || c == '\\' {
                    break;
                } else if (c as u32) <= 0x1f {
                    return Err(Fail::Decode("Invalid control character at", next));
                }
                next += 1;
            }
            if next >= len || !(c == '"' || c == '\\') {
                return Err(Fail::Decode("Unterminated string starting at", begin));
            }
            out.extend(&s[end..next]);
            next += 1;
            if c == '"' {
                end = next;
                break;
            }
            if next == len {
                return Err(Fail::Decode("Unterminated string starting at", begin));
            }
            let esc = s[next];
            if esc != 'u' {
                end = next + 1;
                let ch = match esc {
                    '"' => '"',
                    '\\' => '\\',
                    '/' => '/',
                    'b' => '\x08',
                    'f' => '\x0c',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    _ => return Err(Fail::Decode("Invalid \\escape", end - 2)),
                };
                out.push(ch);
            } else {
                next += 1;
                end = next + 4;
                if end >= len {
                    return Err(Fail::Decode("Invalid \\uXXXX escape", next - 1));
                }
                let hex4 = |from: usize| -> Option<u32> {
                    let t: String = s[from..from + 4].iter().collect();
                    if t.chars().all(|c| c.is_ascii_hexdigit()) {
                        u32::from_str_radix(&t, 16).ok()
                    } else {
                        None
                    }
                };
                let Some(mut code) = hex4(next) else {
                    return Err(Fail::Decode("Invalid \\uXXXX escape", end - 5));
                };
                next = end;
                if (0xd800..=0xdbff).contains(&code)
                    && end + 6 < len
                    && s[next] == '\\'
                    && s[next + 1] == 'u'
                {
                    end += 6;
                    let Some(low) = hex4(next + 2) else {
                        return Err(Fail::Decode("Invalid \\uXXXX escape", end - 5));
                    };
                    if (0xdc00..=0xdfff).contains(&low) {
                        code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
                    } else {
                        end -= 6;
                    }
                }
                match char::from_u32(code) {
                    Some(ch) => out.push(ch),
                    // 파이썬 str 은 짝 없는 대리 코드를 담지만 Rust String 은 담지 못한다(알려진 차이).
                    None => return Err(Fail::LoneSurrogate(code)),
                }
            }
        }
        Ok((out, end))
    }

    fn skip_ws(&self, mut idx: usize) -> usize {
        while idx < self.s.len() && is_ws(self.s[idx]) {
            idx += 1;
        }
        idx
    }

    fn parse_object(&self, idx: usize) -> Result<(JValue, usize), Fail> {
        let mut idx = self.skip_ws(idx);
        let mut pairs: Vec<(String, JValue)> = Vec::new();
        if self.at(idx) != Some('}') {
            loop {
                if self.at(idx) != Some('"') {
                    return Err(Fail::Decode("Expecting property name enclosed in double quotes", idx));
                }
                let (key, next) = self.scanstring(idx + 1)?;
                idx = self.skip_ws(next);
                if self.at(idx) != Some(':') {
                    return Err(Fail::Decode("Expecting ':' delimiter", idx));
                }
                idx = self.skip_ws(idx + 1);
                let (value, next) = self.scan_once(idx)?;
                pairs.push((key, value));
                idx = self.skip_ws(next);
                if self.at(idx) == Some('}') {
                    break;
                }
                if self.at(idx) != Some(',') {
                    return Err(Fail::Decode("Expecting ',' delimiter", idx));
                }
                idx = self.skip_ws(idx + 1);
            }
        }
        if let Some(message) = self.duplicate_message {
            // object_pairs_hook: 같은 키가 다시 나오면 ValueError.
            let mut seen: Vec<&str> = Vec::new();
            for (key, _) in &pairs {
                if seen.contains(&key.as_str()) {
                    return Err(Fail::Hook(message(key)));
                }
                seen.push(key);
            }
            return Ok((JValue::Obj(pairs), idx + 1));
        }
        let mut merged: Vec<(String, JValue)> = Vec::new();
        for (key, value) in pairs {
            match merged.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) => slot.1 = value,
                None => merged.push((key, value)),
            }
        }
        Ok((JValue::Obj(merged), idx + 1))
    }

    fn parse_array(&self, idx: usize) -> Result<(JValue, usize), Fail> {
        let mut idx = self.skip_ws(idx);
        let mut items = Vec::new();
        if self.at(idx) != Some(']') {
            loop {
                let (value, next) = self.scan_once(idx)?;
                items.push(value);
                idx = self.skip_ws(next);
                if self.at(idx) == Some(']') {
                    break;
                }
                if self.at(idx) != Some(',') {
                    return Err(Fail::Decode("Expecting ',' delimiter", idx));
                }
                idx = self.skip_ws(idx + 1);
            }
        }
        Ok((JValue::Arr(items), idx + 1))
    }
}

/// `json.dumps(s, ensure_ascii=False)` — 문자열 하나의 JSON 표기.
pub fn dumps_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `json.dumps(value, ensure_ascii=False, ...)` 의 꼴.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsonLayout {
    /// `indent=2` — 원소마다 줄을 바꾸고 겹침마다 두 칸 들여 쓴다. 원소 사이는 `,`, 키 뒤는 `: `. 빈 배열·객체는 `[]`·`{}`.
    Indent2,
    /// 들여쓰기 없음 — 한 줄. 원소 사이는 `, `, 키 뒤는 `: `.
    OneLine,
    /// `separators=(",", ":")` — 한 줄. 원소 사이는 `,`, 키 뒤는 `:`.
    Compact,
}

/// 한 단계 들여쓰기(`indent=2`).
const INDENT_UNIT: &str = "  ";

/// `json.dumps(value, ensure_ascii=False[, indent=2])` — 키는 넣은 순서, 실수는 Python `repr`, NaN·무한은 `NaN`·`Infinity`·
/// `-Infinity`. 끝 줄바꿈은 붙이지 않는다(파일 쓰기가 붙인다).
pub fn dumps(value: &JValue, layout: JsonLayout) -> String {
    let mut out = String::new();
    write_value(&mut out, value, layout, 0, dumps_str);
    out
}

/// `json.dumps(value[, indent=2])` 의 기본 `ensure_ascii=True` 꼴 — `dumps` 와 같고 글자만 ASCII 로 적는다(`dumps_str_ascii`).
pub fn dumps_ascii(value: &JValue, layout: JsonLayout) -> String {
    let mut out = String::new();
    write_value(&mut out, value, layout, 0, dumps_str_ascii);
    out
}

/// `json.dumps(s)`(ensure_ascii=True) — 글자 하나의 JSON 표기. `"`·`\\`·`\n`·`\r`·`\t`·`\b`·`\f` 는 짧은 꼴이고, 그 밖에 공백(0x20)~`~`(0x7e)
/// 밖의 글자는 소문자 `\uXXXX`(U+10000 이상은 대리 쌍 둘)다. DEL(0x7f)도 이스케이프한다.
pub fn dumps_str_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            c => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
    out
}

fn write_value(out: &mut String, value: &JValue, layout: JsonLayout, level: usize, text: fn(&str) -> String) {
    match value {
        JValue::Null => out.push_str("null"),
        JValue::Bool(true) => out.push_str("true"),
        JValue::Bool(false) => out.push_str("false"),
        JValue::Int(number) => out.push_str(&number.to_string()),
        JValue::BigInt(text) => out.push_str(text),
        JValue::Float(number) if number.is_nan() => out.push_str("NaN"),
        JValue::Float(number) if number.is_infinite() => out.push_str(if *number > 0.0 { "Infinity" } else { "-Infinity" }),
        JValue::Float(number) => out.push_str(&crate::pyyaml::py_float_repr(*number)),
        JValue::Str(string) => out.push_str(&text(string)),
        JValue::Arr(items) if items.is_empty() => out.push_str("[]"),
        JValue::Obj(pairs) if pairs.is_empty() => out.push_str("{}"),
        JValue::Arr(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                separate(out, layout, level + 1, index == 0);
                write_value(out, item, layout, level + 1, text);
            }
            close(out, layout, level, ']');
        }
        JValue::Obj(pairs) => {
            out.push('{');
            for (index, (key, item)) in pairs.iter().enumerate() {
                separate(out, layout, level + 1, index == 0);
                out.push_str(&text(key));
                out.push_str(if layout == JsonLayout::Compact { ":" } else { ": " });
                write_value(out, item, layout, level + 1, text);
            }
            close(out, layout, level, '}');
        }
    }
}

/// 원소 앞 — 첫 원소가 아니면 구분, 들여쓰기 2 면 줄바꿈과 `level` 단계 들여쓰기.
fn separate(out: &mut String, layout: JsonLayout, level: usize, first: bool) {
    match layout {
        JsonLayout::Indent2 => {
            if !first {
                out.push(',');
            }
            out.push('\n');
            out.push_str(&INDENT_UNIT.repeat(level));
        }
        JsonLayout::OneLine => {
            if !first {
                out.push_str(", ");
            }
        }
        JsonLayout::Compact => {
            if !first {
                out.push(',');
            }
        }
    }
}

/// 닫는 괄호 — 들여쓰기 2 면 줄바꿈과 `level` 단계 들여쓰기 뒤.
fn close(out: &mut String, layout: JsonLayout, level: usize, bracket: char) {
    if layout == JsonLayout::Indent2 {
        out.push('\n');
        out.push_str(&INDENT_UNIT.repeat(level));
    }
    out.push(bracket);
}

/// Python `bool(value)`.
pub fn py_truthy(value: &JValue) -> bool {
    match value {
        JValue::Null => false,
        JValue::Bool(flag) => *flag,
        JValue::Int(number) => *number != 0,
        JValue::BigInt(_) => true,
        JValue::Float(number) => *number != 0.0,
        JValue::Str(text) => !text.is_empty(),
        JValue::Arr(items) => !items.is_empty(),
        JValue::Obj(items) => !items.is_empty(),
    }
}

/// Python `str(value or "")` — 없음·거짓 값은 빈 글, 글은 그대로, 그 밖은 Python 표기(`True`, 정수, 실수 repr, `inf`·`nan`,
/// 배열·객체는 repr).
pub fn py_str_or_empty(value: Option<&JValue>) -> String {
    match value {
        None => String::new(),
        Some(value) if !py_truthy(value) => String::new(),
        Some(JValue::Str(text)) => text.clone(),
        Some(other) => py_repr_value(other),
    }
}

/// Python `str(value)` — 없음·null 은 `None`, 글은 그대로, 그 밖은 Python 표기(`True`, 정수, 실수 repr, 배열·객체는 repr).
pub fn py_str_value(value: Option<&JValue>) -> String {
    match value {
        None => "None".into(),
        Some(JValue::Str(text)) => text.clone(),
        Some(other) => py_repr_value(other),
    }
}

/// Python `repr(value)`(`str` 과 같은 값은 그 글). 안쪽 글은 `py_repr_str`.
pub fn py_repr_value(value: &JValue) -> String {
    match value {
        JValue::Null => "None".into(),
        JValue::Bool(flag) => (if *flag { "True" } else { "False" }).into(),
        JValue::Int(number) => number.to_string(),
        JValue::BigInt(text) => text.clone(),
        JValue::Float(number) if number.is_nan() => "nan".into(),
        JValue::Float(number) if number.is_infinite() => (if *number > 0.0 { "inf" } else { "-inf" }).into(),
        JValue::Float(number) => crate::pyyaml::py_float_repr(*number),
        JValue::Str(text) => py_repr_str(text),
        JValue::Arr(items) => format!("[{}]", items.iter().map(py_repr_value).collect::<Vec<_>>().join(", ")),
        JValue::Obj(pairs) => format!(
            "{{{}}}",
            pairs.iter().map(|(key, item)| format!("{}: {}", py_repr_str(key), py_repr_value(item))).collect::<Vec<_>>().join(", ")
        ),
    }
}

/// 수 값의 Python 비교 꼴 — 참거짓은 0·1 정수다.
enum PyNumber<'a> {
    Int(i128),
    Big(&'a str),
    Float(f64),
}

fn py_number(value: &JValue) -> Option<PyNumber<'_>> {
    match value {
        JValue::Bool(flag) => Some(PyNumber::Int(i128::from(*flag))),
        JValue::Int(number) => Some(PyNumber::Int(*number)),
        JValue::BigInt(text) => Some(PyNumber::Big(text)),
        JValue::Float(number) => Some(PyNumber::Float(*number)),
        _ => None,
    }
}

/// 정수와 실수의 Python `==` — 실수가 유한한 정수 값일 때만 그 정수 값으로 견준다(Python 은 정확히 견준다).
fn int_text_equals_float(text: &str, number: f64) -> bool {
    // `-0.0` 은 0 이다(`{:.0}` 은 `-0` 을 찍는다).
    let number = if number == 0.0 { 0.0 } else { number };
    number.is_finite() && number.fract() == 0.0 && format!("{number:.0}") == text
}

/// Python `==`: 객체는 순서 무관, 수는 형을 넘어(true == 1 == 1.0), 배열은 순서대로, NaN 은 같지 않음.
pub fn py_eq(a: &JValue, b: &JValue) -> bool {
    if let (Some(left), Some(right)) = (py_number(a), py_number(b)) {
        return match (left, right) {
            (PyNumber::Int(x), PyNumber::Int(y)) => x == y,
            (PyNumber::Big(x), PyNumber::Big(y)) => x == y,
            (PyNumber::Int(_), PyNumber::Big(_)) | (PyNumber::Big(_), PyNumber::Int(_)) => false,
            (PyNumber::Float(x), PyNumber::Float(y)) => x == y,
            (PyNumber::Int(x), PyNumber::Float(y)) | (PyNumber::Float(y), PyNumber::Int(x)) => int_text_equals_float(&x.to_string(), y),
            (PyNumber::Big(x), PyNumber::Float(y)) | (PyNumber::Float(y), PyNumber::Big(x)) => int_text_equals_float(x, y),
        };
    }
    match (a, b) {
        (JValue::Null, JValue::Null) => true,
        (JValue::Str(x), JValue::Str(y)) => x == y,
        (JValue::Arr(x), JValue::Arr(y)) => x.len() == y.len() && x.iter().zip(y).all(|(left, right)| py_eq(left, right)),
        (JValue::Obj(x), JValue::Obj(y)) => {
            x.len() == y.len() && x.iter().all(|(key, left)| y.iter().any(|(other, right)| key == other && py_eq(left, right)))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `py_eq` — 객체 순서 무관, 1 == 1.0 == true, NaN 은 자신과도 다름, 글과 수는 다름.
    #[test]
    fn py_eq_follows_python_equality() {
        let parsed = |text: &str| loads(text).unwrap();
        assert!(py_eq(&parsed(r#"{"a": 1, "b": [true, null]}"#), &parsed(r#"{"b": [1, null], "a": 1.0}"#)));
        assert!(py_eq(&JValue::Bool(true), &JValue::Float(1.0)));
        assert!(py_eq(&JValue::Bool(false), &JValue::Int(0)));
        assert!(!py_eq(&JValue::Float(f64::NAN), &JValue::Float(f64::NAN)));
        assert!(!py_eq(&parsed("[1, 2]"), &parsed("[2, 1]")));
        assert!(!py_eq(&parsed(r#"{"a": 1}"#), &parsed(r#"{"a": 1, "b": 2}"#)));
        assert!(!py_eq(&JValue::Str("1".into()), &JValue::Int(1)));
        assert!(!py_eq(&JValue::Null, &JValue::Bool(false)));
        assert!(!py_eq(&JValue::Int(1), &JValue::Float(1.5)));
        assert!(py_eq(&JValue::BigInt("1267650600228229401496703205376".into()), &JValue::Float(2f64.powi(100))));
    }

    #[test]
    fn py_str_value_follows_python_str() {
        // 기대값은 CPython 3.12 `str(v)`.
        assert_eq!(py_str_value(None), "None");
        assert_eq!(py_str_value(Some(&JValue::Null)), "None");
        assert_eq!(py_str_value(Some(&JValue::Str("2".into()))), "2");
        assert_eq!(py_str_value(Some(&JValue::Str(String::new()))), "");
        assert_eq!(py_str_value(Some(&JValue::Str("it's".into()))), "it's");
        assert_eq!(py_str_value(Some(&JValue::Int(5))), "5");
        assert_eq!(py_str_value(Some(&JValue::Int(0))), "0");
        assert_eq!(py_str_value(Some(&JValue::Bool(false))), "False");
        assert_eq!(py_str_value(Some(&JValue::Float(1.0))), "1.0");
        assert_eq!(py_str_value(Some(&JValue::Arr(vec![JValue::Str("a".into())]))), "['a']");
    }

    /// `str(value)`·`repr(value)` — 기대값은 CPython 3.12 의 `str(json.loads(text))`·`repr(...)`.
    #[test]
    fn py_repr_value_follows_python_repr() {
        let cases = [
            ("{}", "{}", "{}"),
            ("[]", "[]", "[]"),
            ("null", "None", "None"),
            ("false", "False", "False"),
            ("0", "0", "0"),
            ("\"\"", "", "''"),
            ("\"a'b\"", "a'b", "\"a'b\""),
            ("\"가\\n\"", "가\n", "'가\\n'"),
            ("1e16", "1e+16", "1e+16"),
            (r#"{"providerID": "p", "id": 3, "v": [null, 1.5]}"#, "{'providerID': 'p', 'id': 3, 'v': [None, 1.5]}",
             "{'providerID': 'p', 'id': 3, 'v': [None, 1.5]}"),
        ];
        for (text, str_form, repr_form) in cases {
            let value = loads(text).unwrap();
            assert_eq!(py_str_value(Some(&value)), str_form, "{text}");
            assert_eq!(py_repr_value(&value), repr_form, "{text}");
        }
    }

    fn err(text: &str) -> String {
        loads_rejecting_duplicates(text).unwrap_err().message
    }

    /// 부르는 쪽 글 함수 — 플랫폼 결과 줄의 `duplicate member: <키>`(Python `ValueError(f"duplicate member: {key}")`). 안쪽 객체의
    /// 중복이 먼저 걸리는 차례(object_pairs_hook 은 안쪽 객체가 끝날 때 불린다)와 중복 없는 글의 값은 기본판과 같다.
    #[test]
    fn duplicate_message_comes_from_the_caller() {
        fn plain(key: &str) -> String {
            format!("duplicate member: {key}")
        }
        let error = loads_rejecting_duplicates_with(r#"{"a": 1, "a": 2}"#, plain).unwrap_err();
        assert_eq!((error.message.as_str(), error.kind), ("duplicate member: a", JsonErrorKind::Invalid));
        assert_eq!(loads_rejecting_duplicates_with(r#"{"a": 1, "b": {"c": 1, "c": 2}, "a": 3}"#, plain).unwrap_err().message, "duplicate member: c");
        assert_eq!(loads_rejecting_duplicates_with(r#"{"k'": 1, "k'": 2}"#, plain).unwrap_err().message, "duplicate member: k'");
        let text = r#"{"b": [1, {"x": null}], "a": "y"}"#;
        assert_eq!(loads_rejecting_duplicates_with(text, plain).unwrap(), loads_rejecting_duplicates(text).unwrap());
        assert_eq!(err(r#"{"a": 1, "a": 2}"#), "duplicate JSON member: 'a'");
    }

    #[test]
    fn parses_objects_in_order() {
        let v = loads_rejecting_duplicates("{\"b\": 1, \"a\": [true, null, \"x\", 1.5]}").unwrap();
        assert_eq!(
            v,
            JValue::Obj(vec![
                ("b".into(), JValue::Int(1)),
                (
                    "a".into(),
                    JValue::Arr(vec![
                        JValue::Bool(true),
                        JValue::Null,
                        JValue::Str("x".into()),
                        JValue::Float(1.5)
                    ])
                ),
            ])
        );
    }

    // 기대 문구는 CPython 3.12 `json.loads` 실측값이다.
    #[test]
    fn error_messages_match_cpython() {
        assert_eq!(err(""), "Expecting value: line 1 column 1 (char 0)");
        assert_eq!(err("{\"a\": }"), "Expecting value: line 1 column 7 (char 6)");
        assert_eq!(err("{\"a\" 1}"), "Expecting ':' delimiter: line 1 column 6 (char 5)");
        assert_eq!(err("{\"a\": 1 \"b\": 2}"), "Expecting ',' delimiter: line 1 column 9 (char 8)");
        assert_eq!(err("{\"a\": 1,}"), "Expecting property name enclosed in double quotes: line 1 column 9 (char 8)");
        assert_eq!(err("[1,]"), "Expecting value: line 1 column 4 (char 3)");
        assert_eq!(err("{\n  \"a\": \"x\n\"}"), "Invalid control character at: line 2 column 10 (char 11)");
        assert_eq!(err("\"abc"), "Unterminated string starting at: line 1 column 1 (char 0)");
        assert_eq!(err("\"a\\qb\""), "Invalid \\escape: line 1 column 3 (char 2)");
        assert_eq!(err("{} x"), "Extra data: line 1 column 4 (char 3)");
        assert_eq!(err("{\"a\": 1, \"a\": 2}"), "duplicate JSON member: 'a'");
        assert_eq!(err("\"\\u12\""), "Invalid \\uXXXX escape: line 1 column 3 (char 2)");
        assert_eq!(err("[1 2]"), "Expecting ',' delimiter: line 1 column 4 (char 3)");
        assert_eq!(err("-"), "Expecting value: line 1 column 1 (char 0)");
        assert_eq!(err("1e"), "Extra data: line 1 column 2 (char 1)");
        assert_eq!(err("{\"a\":1}{\"b\":2}"), "Extra data: line 1 column 8 (char 7)");
        assert_eq!(err("\u{feff}{}"), "Unexpected UTF-8 BOM (decode using utf-8-sig): line 1 column 1 (char 0)");
    }

    fn nested_arrays(depth: usize) -> String {
        format!("{}{}", "[".repeat(depth), "]".repeat(depth))
    }

    #[test]
    fn json_depth_limit_rejects_without_overflow() {
        // 상한 깊이는 두 함수 모두 읽는다(객체 겹침도).
        assert!(loads_rejecting_duplicates(&nested_arrays(JSON_MAX_NESTING_DEPTH)).is_ok());
        assert!(loads(&nested_arrays(JSON_MAX_NESTING_DEPTH)).is_ok());
        let objects = format!("{}1{}", "{\"a\":".repeat(JSON_MAX_NESTING_DEPTH), "}".repeat(JSON_MAX_NESTING_DEPTH));
        assert!(loads_rejecting_duplicates(&objects).is_ok());
        // 129번째 여는 괄호 자리(코드 포인트 128)의 오류다.
        assert_eq!(
            err(&nested_arrays(JSON_MAX_NESTING_DEPTH + 1)),
            "JSON 겹침 깊이가 128 을 넘는다: line 1 column 129 (char 128)"
        );
        assert_eq!(
            loads(&format!("\n {}", nested_arrays(JSON_MAX_NESTING_DEPTH + 1))).unwrap_err().message,
            "JSON 겹침 깊이가 128 을 넘는다: line 2 column 130 (char 130)"
        );
        // 깊이 초과만 따로 구분된다(부르는 쪽이 형식 실패와 다르게 다룬다).
        assert_eq!(loads(&nested_arrays(JSON_MAX_NESTING_DEPTH + 1)).unwrap_err().kind, JsonErrorKind::TooDeep);
        for invalid in ["{\"a\": }", "{\"a\": 1, \"a\": 2}", "[1,]"] {
            assert_eq!(loads_rejecting_duplicates(invalid).unwrap_err().kind, JsonErrorKind::Invalid, "{invalid}");
        }
        // 짝 없는 대리 코드는 따로 구분되고 글은 그대로다(두 함수 모두).
        for lone in [loads("\"\\ud800\"").unwrap_err(), loads_rejecting_duplicates("[\"a\\udc00\"]").unwrap_err()] {
            assert_eq!(lone.kind, JsonErrorKind::LoneSurrogate);
        }
        assert_eq!(loads("\"\\ud800\"").unwrap_err().message, "짝 없는 대리 코드 \\ud800 는 지원하지 않는다");
        // 상한을 한참 넘는 깊이도 스택을 넘지 않고 같은 오류로 끝난다. 스택은 Windows 주 스레드 크기(1 MiB)로 둔다.
        // 상한이 없어지면 위 129 단언이 먼저 실패하므로 스택 넘침(프로세스 중단)에 이르지 않고 시험 실패로 드러난다.
        let deep = std::thread::Builder::new()
            .stack_size(1024 * 1024)
            .spawn(|| loads_rejecting_duplicates(&nested_arrays(100_000)).map(|_| ()).map_err(|e| e.message))
            .expect("시험 스레드")
            .join();
        assert_eq!(
            deep.ok(),
            Some(Err("JSON 겹침 깊이가 128 을 넘는다: line 1 column 129 (char 128)".to_string()))
        );
    }

    #[test]
    fn dumps_matches_ensure_ascii_false() {
        assert_eq!(dumps_str("가\"\\\n\x01"), "\"가\\\"\\\\\\n\\u0001\"");
    }

    /// `separators=(",", ":")` — 공백 없는 구분자, ASCII 밖 글자는 그대로(`ensure_ascii=False`).
    #[test]
    fn compact_layout_has_no_spaces_and_keeps_non_ascii() {
        let value = loads(r#"{"a": [1, 2], "b": {"c": null}, "d": "가 나", "e": []}"#).unwrap();
        assert_eq!(dumps(&value, JsonLayout::Compact), r#"{"a":[1,2],"b":{"c":null},"d":"가 나","e":[]}"#);
        assert_eq!(dumps(&JValue::Obj(vec![]), JsonLayout::Compact), "{}");
    }

    #[test]
    fn dumps_layouts_empty_and_nested() {
        let value = loads(r#"{"a": [], "b": {}, "c": [1, {"d": [true, null]}], "e": "가"}"#).unwrap();
        assert_eq!(
            dumps(&value, JsonLayout::Indent2),
            "{\n  \"a\": [],\n  \"b\": {},\n  \"c\": [\n    1,\n    {\n      \"d\": [\n        true,\n        null\n      ]\n    }\n  ],\n  \"e\": \"가\"\n}"
        );
        assert_eq!(dumps(&value, JsonLayout::OneLine), r#"{"a": [], "b": {}, "c": [1, {"d": [true, null]}], "e": "가"}"#);
        for layout in [JsonLayout::Indent2, JsonLayout::OneLine] {
            assert_eq!(dumps(&JValue::Arr(vec![]), layout), "[]");
            assert_eq!(dumps(&JValue::Obj(vec![]), layout), "{}");
            assert_eq!(dumps(&JValue::Float(f64::NAN), layout), "NaN");
            assert_eq!(dumps(&JValue::Float(f64::NEG_INFINITY), layout), "-Infinity");
            assert_eq!(dumps(&JValue::Float(-0.0), layout), "-0.0");
            assert_eq!(dumps(&JValue::BigInt("-123456789012345678901234567890123456789012".into()), layout),
                       "-123456789012345678901234567890123456789012");
        }
    }

    /// 기대 글은 CPython 3.12 `json.dumps(s)`(기본 ensure_ascii=True) 실측이다.
    #[test]
    fn dumps_ascii_escapes_like_json_dumps_default() {
        let cases = [
            ("", r#""""#),
            ("plain ~", r#""plain ~""#),
            ("한글", r#""\ud55c\uae00""#),
            ("\u{1F600}", r#""\ud83d\ude00""#),
            ("\x7f \x01 \"q\" \\ é\u{2028}", r#""\u007f \u0001 \"q\" \\ \u00e9\u2028""#),
            ("\n\r\t\x08\x0c\x1f", r#""\n\r\t\b\f\u001f""#),
            ("\u{FFFF}\u{10000}\u{10FFFF}", r#""\uffff\ud800\udc00\udbff\udfff""#),
        ];
        for (text, expected) in cases {
            assert_eq!(dumps_str_ascii(text), expected, "{text:?}");
        }
    }

    /// 측정 `reg.bytes`(Python `json.dumps(record)`) — 한 줄, `, `·`: `, 키 차례 그대로, 키도 ASCII 로.
    #[test]
    fn dumps_ascii_matches_regression_record_bytes() {
        let value = JValue::Obj(vec![
            ("head".into(), JValue::Str("abc".into())),
            ("status".into(), JValue::Str("pass".into())),
            ("rc".into(), JValue::Int(0)),
            ("cmd".into(), JValue::Str("한글 \u{1F600} \x7f \x01 \"q\" \\ é\u{2028}\u{1F600}".into())),
            ("n".into(), JValue::Float(1.5)),
            ("l".into(), JValue::Arr(vec![JValue::Int(1), JValue::Null, JValue::Bool(true)])),
        ]);
        assert_eq!(
            dumps_ascii(&value, JsonLayout::OneLine),
            r#"{"head": "abc", "status": "pass", "rc": 0, "cmd": "\ud55c\uae00 \ud83d\ude00 \u007f \u0001 \"q\" \\ \u00e9\u2028\ud83d\ude00", "n": 1.5, "l": [1, null, true]}"#
        );
        let keyed = JValue::Obj(vec![("키".into(), JValue::Arr(vec![]))]);
        assert_eq!(dumps_ascii(&keyed, JsonLayout::OneLine), r#"{"\ud0a4": []}"#);
        assert_eq!(dumps_ascii(&keyed, JsonLayout::Indent2), "{\n  \"\\ud0a4\": []\n}");
    }

    /// Codex 훅 응답 꼴(R7-07) — Python `json.dumps(value, separators=(",", ":"))`(ensure_ascii=True) 실측.
    #[test]
    fn dumps_ascii_compact_matches_codex_hook_envelope_bytes() {
        let value = JValue::Obj(vec![
            ("decision".into(), JValue::Str("block".into())),
            ("reason".into(), JValue::Str("가\u{1F600}\x7f\x01\n\"\\".into())),
            ("hookSpecificOutput".into(), JValue::Obj(vec![("hookEventName".into(), JValue::Str("PreToolUse".into()))])),
            ("suppressOutput".into(), JValue::Bool(false)),
            ("empty".into(), JValue::Obj(vec![])),
            ("list".into(), JValue::Arr(vec![JValue::Int(1), JValue::Null])),
        ]);
        assert_eq!(
            dumps_ascii(&value, JsonLayout::Compact),
            r#"{"decision":"block","reason":"\uac00\ud83d\ude00\u007f\u0001\n\"\\","hookSpecificOutput":{"hookEventName":"PreToolUse"},"suppressOutput":false,"empty":{},"list":[1,null]}"#
        );
        assert_eq!(dumps_ascii(&JValue::Obj(vec![]), JsonLayout::Compact), "{}");
    }

    #[test]
    fn py_truthy_and_str_or_empty_follow_python() {
        let falsy = ["null", "false", "0", "0.0", "-0.0", "\"\"", "[]", "{}"];
        for text in falsy {
            let value = loads(text).unwrap();
            assert!(!py_truthy(&value), "{text}");
            assert_eq!(py_str_or_empty(Some(&value)), "", "{text}");
        }
        assert_eq!(py_str_or_empty(None), "");
        let cases = [
            ("true", "True"),
            ("5", "5"),
            ("-7", "-7"),
            ("123456789012345678901234567890123456789012", "123456789012345678901234567890123456789012"),
            ("1.5", "1.5"),
            ("1e16", "1e+16"),
            ("NaN", "nan"),
            ("Infinity", "inf"),
            ("-Infinity", "-inf"),
            ("\"work/A_1\"", "work/A_1"),
            ("\" 가 \"", " 가 "),
            (r#"["a", 1, true, null, 2.5, {"k": "v'"}, []]"#, r#"['a', 1, True, None, 2.5, {'k': "v'"}, []]"#),
            (r#"{"k": [false], "j": {}}"#, "{'k': [False], 'j': {}}"),
        ];
        for (text, expected) in cases {
            let value = loads(text).unwrap();
            assert!(py_truthy(&value), "{text}");
            assert_eq!(py_str_or_empty(Some(&value)), expected, "{text}");
        }
    }
}
