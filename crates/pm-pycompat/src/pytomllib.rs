//! Python 표준 `tomllib.loads` 를 같은 결과로 옮긴 TOML 1.0 읽기(CPython `Lib/tomllib/_parser.py` 의 차례와 오류 글).
//!
//! 새 crate 없이 쓴다(티켓 결정: 새 crate 의존을 더하지 않는다). 값은 `JValue` 다: 표는 `Obj`(넣은 차례), 배열은 `Arr`, 정수는
//! `Int`(i128 을 넘는 10진은 `BigInt`), 실수는 `Float`, 날짜·시각은 Python `str()` 꼴의 `Str` 이다(Python 은 `datetime` 개체다).
//! 오류 글은 tomllib `TOMLDecodeError` 와 같은 `{이유} (at line {줄}, column {글자})` 또는 `(at end of document)` 이고, 자리는
//! `\r\n` 을 `\n` 으로 바꾼 글의 코드 포인트 기준이다. Python 과 다른 곳: 겹침(배열·인라인 표, 표 머리·점 키 조각, 표 머리와 키 조각의
//! 합, 인라인 표 안 점 키 조각)이 [`TOML_MAX_NESTING_DEPTH`] 를 넘으면 `Nesting too deep` 오류다(Python 3.12 는 배열 400 겹을 읽고 500 겹에서
//! `RecursionError`, 표 머리 50,000 조각도 읽는다). 16·8·2진 정수가 i128 을 넘으면 `Integer too large` 오류다(Python 은 임의 정밀도).

use crate::pyfmt::py_repr_str;
use crate::pyjson::JValue;
use std::collections::BTreeMap;

/// 겹침 상한(배열·인라인 표와 키 조각을 함께 센다, 넘으면 오류). 읽기와 값 다루기가 되부름이라 스택을 지킨다.
pub const TOML_MAX_NESTING_DEPTH: usize = 80;
const TOO_DEEP: &str = "Nesting too deep";

/// `tomllib.TOMLDecodeError` — 이유와 자리(줄·글자, 끝이면 None).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TomlError {
    pub reason: String,
    /// (줄, 글자) 둘 다 1부터. 문서 끝이면 None.
    pub at: Option<(usize, usize)>,
}

impl std::fmt::Display for TomlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.at {
            Some((line, column)) => write!(f, "{} (at line {line}, column {column})", self.reason),
            None => write!(f, "{} (at end of document)", self.reason),
        }
    }
}

const FLAG_FROZEN: u8 = 1;
const FLAG_EXPLICIT_NEST: u8 = 2;

/// tomllib `Flags` 의 이름 나무 한 마디.
#[derive(Default)]
struct FlagNode {
    flags: u8,
    recursive: u8,
    nested: BTreeMap<String, FlagNode>,
}

#[derive(Default)]
struct Flags {
    root: BTreeMap<String, FlagNode>,
    pending: Vec<(Vec<String>, u8)>,
}

impl Flags {
    fn add_pending(&mut self, key: &[String], flag: u8) {
        self.pending.push((key.to_vec(), flag));
    }

    fn finalize_pending(&mut self) {
        for (key, flag) in std::mem::take(&mut self.pending) {
            self.set(&key, flag, false);
        }
    }

    fn unset_all(&mut self, key: &[String]) {
        let mut container = &mut self.root;
        for part in &key[..key.len() - 1] {
            match container.get_mut(part) {
                Some(node) => container = &mut node.nested,
                None => return,
            }
        }
        container.remove(&key[key.len() - 1]);
    }

    fn set(&mut self, key: &[String], flag: u8, recursive: bool) {
        let mut container = &mut self.root;
        for part in &key[..key.len() - 1] {
            container = &mut container.entry(part.clone()).or_default().nested;
        }
        let node = container.entry(key[key.len() - 1].clone()).or_default();
        if recursive {
            node.recursive |= flag;
        } else {
            node.flags |= flag;
        }
    }

    fn is(&self, key: &[String], flag: u8) -> bool {
        if key.is_empty() {
            return false;
        }
        let mut container = &self.root;
        for part in &key[..key.len() - 1] {
            let Some(node) = container.get(part) else { return false };
            if node.recursive & flag != 0 {
                return true;
            }
            container = &node.nested;
        }
        container.get(&key[key.len() - 1]).is_some_and(|node| (node.flags | node.recursive) & flag != 0)
    }
}

/// 읽는 동안의 값 나무(표·배열은 고칠 수 있게 따로 둔다).
enum Node {
    Table(Vec<(String, Node)>),
    List(Vec<Node>),
    Value(JValue),
}

impl Node {
    fn into_json(self) -> JValue {
        match self {
            Node::Table(pairs) => JValue::Obj(pairs.into_iter().map(|(key, node)| (key, node.into_json())).collect()),
            Node::List(items) => JValue::Arr(items.into_iter().map(Node::into_json).collect()),
            Node::Value(value) => value,
        }
    }
}

/// `NestedDict.get_or_create_nest` — 없으면 표를 만들고, `access_lists` 면 배열은 마지막 원소로 들어간다. 표가 아니면 None(KeyError).
fn nest_mut<'a>(table: &'a mut Vec<(String, Node)>, key: &[String], access_lists: bool) -> Option<&'a mut Vec<(String, Node)>> {
    let Some((first, rest)) = key.split_first() else { return Some(table) };
    let index = match table.iter().position(|(name, _)| name == first) {
        Some(index) => index,
        None => {
            table.push((first.clone(), Node::Table(Vec::new())));
            table.len() - 1
        }
    };
    let mut node = &mut table[index].1;
    if access_lists && matches!(node, Node::List(_)) {
        let Node::List(items) = node else { return None };
        node = items.last_mut()?;
    }
    match node {
        Node::Table(inner) => nest_mut(inner, rest, access_lists),
        _ => None,
    }
}

fn has_key(table: &[(String, Node)], key: &str) -> bool {
    table.iter().any(|(name, _)| name == key)
}

/// Python 튜플 `repr` — 원소 하나면 끝 쉼표.
fn key_repr(key: &[String]) -> String {
    let parts: Vec<String> = key.iter().map(|part| py_repr_str(part)).collect();
    if parts.len() == 1 {
        format!("({},)", parts[0])
    } else {
        format!("({})", parts.join(", "))
    }
}

fn is_ascii_ctrl(c: char) -> bool {
    (c as u32) < 32 || c as u32 == 127
}

fn illegal_basic(c: char) -> bool {
    is_ascii_ctrl(c) && c != '\t'
}

fn illegal_multiline(c: char) -> bool {
    is_ascii_ctrl(c) && c != '\t' && c != '\n'
}

fn is_bare_key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

fn is_ws(c: char) -> bool {
    c == ' ' || c == '\t'
}

struct Parser {
    src: Vec<char>,
    depth: usize,
}

type Step<T> = Result<(usize, T), TomlError>;

impl Parser {
    fn char_at(&self, pos: usize) -> Option<char> {
        self.src.get(pos).copied()
    }

    fn starts_with(&self, pos: usize, text: &str) -> bool {
        let mut index = pos;
        for c in text.chars() {
            if self.char_at(index) != Some(c) {
                return false;
            }
            index += 1;
        }
        true
    }

    fn slice(&self, start: usize, end: usize) -> String {
        self.src[start.min(self.src.len())..end.min(self.src.len())].iter().collect()
    }

    /// `suffixed_err(src, pos, msg)`.
    fn error(&self, pos: usize, reason: impl Into<String>) -> TomlError {
        let at = if pos >= self.src.len() {
            None
        } else {
            let before = &self.src[..pos];
            let line = before.iter().filter(|c| **c == '\n').count() + 1;
            let column = match before.iter().rposition(|c| *c == '\n') {
                Some(newline) => pos - newline,
                None => pos + 1,
            };
            Some((line, column))
        };
        TomlError { reason: reason.into(), at }
    }

    fn skip_while(&self, mut pos: usize, keep: impl Fn(char) -> bool) -> usize {
        while self.char_at(pos).is_some_and(&keep) {
            pos += 1;
        }
        pos
    }

    /// `skip_until(src, pos, expect, error_on=, error_on_eof=)`.
    fn skip_until(&self, pos: usize, expect: &str, error_on: fn(char) -> bool, error_on_eof: bool) -> Result<usize, TomlError> {
        let found = (pos..self.src.len()).find(|index| self.starts_with(*index, expect));
        let new_pos = match found {
            Some(index) => index,
            None if error_on_eof => {
                return Err(self.error(self.src.len(), format!("Expected {}", py_repr_str(expect))));
            }
            None => self.src.len(),
        };
        if let Some(bad) = (pos..new_pos).find(|index| error_on(self.src[*index])) {
            return Err(self.error(bad, format!("Found invalid character {}", py_repr_str(&self.src[bad].to_string()))));
        }
        Ok(new_pos)
    }

    fn skip_comment(&self, pos: usize) -> Result<usize, TomlError> {
        if self.char_at(pos) == Some('#') {
            return self.skip_until(pos + 1, "\n", illegal_basic, false);
        }
        Ok(pos)
    }

    fn skip_comments_and_array_ws(&self, mut pos: usize) -> Result<usize, TomlError> {
        loop {
            let before = pos;
            pos = self.skip_while(pos, |c| is_ws(c) || c == '\n');
            pos = self.skip_comment(pos)?;
            if pos == before {
                return Ok(pos);
            }
        }
    }

    fn parse_key_part(&self, pos: usize) -> Step<String> {
        match self.char_at(pos) {
            Some(c) if is_bare_key_char(c) => {
                let end = self.skip_while(pos, is_bare_key_char);
                Ok((end, self.slice(pos, end)))
            }
            Some('\'') => self.parse_literal_str(pos),
            Some('"') => self.parse_basic_str(pos + 1, false),
            _ => Err(self.error(pos, "Invalid initial character for a key part")),
        }
    }

    /// 키 조각도 겹침이다(표 머리·점 키 조각마다 표가 한 겹 생긴다). 지금 겹침과 조각 수의 합이 상한을 넘으면 그 조각 자리에서 오류다.
    fn parse_key(&self, pos: usize) -> Step<Vec<String>> {
        let (mut pos, part) = self.parse_key_part(pos)?;
        let mut key = vec![part];
        pos = self.skip_while(pos, is_ws);
        while self.char_at(pos) == Some('.') {
            pos = self.skip_while(pos + 1, is_ws);
            if self.depth + key.len() >= TOML_MAX_NESTING_DEPTH {
                return Err(self.error(pos, TOO_DEEP));
            }
            let (next, part) = self.parse_key_part(pos)?;
            key.push(part);
            pos = self.skip_while(next, is_ws);
        }
        Ok((pos, key))
    }

    /// `nested` 면(인라인 표 안) 점 키의 앞 조각들을 값의 겹침에 더해 센다 — 인라인 표마다 키 조각만큼 표가 겹친다.
    fn parse_key_value_pair(&mut self, pos: usize, nested: bool) -> Result<(usize, Vec<String>, Node), TomlError> {
        let (pos, key) = self.parse_key(pos)?;
        if self.char_at(pos) != Some('=') {
            return Err(self.error(pos, "Expected '=' after a key in a key/value pair"));
        }
        let pos = self.skip_while(pos + 1, is_ws);
        let extra = if nested { key.len() - 1 } else { 0 };
        self.depth += extra;
        let (pos, value) = self.parse_value(pos)?;
        self.depth -= extra;
        Ok((pos, key, value))
    }

    fn parse_literal_str(&self, pos: usize) -> Step<String> {
        let start = pos + 1;
        let end = self.skip_until(start, "'", illegal_basic, true)?;
        Ok((end + 1, self.slice(start, end)))
    }

    fn parse_hex_char(&self, pos: usize, length: usize) -> Step<String> {
        let text = self.slice(pos, pos + length);
        if text.chars().count() != length || !text.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(self.error(pos, "Invalid hex value"));
        }
        let end = pos + length;
        let value = u32::from_str_radix(&text, 16).map_err(|_| self.error(pos, "Invalid hex value"))?;
        match char::from_u32(value) {
            Some(c) => Ok((end, c.to_string())),
            None => Err(self.error(end, "Escaped character is not a Unicode scalar value")),
        }
    }

    fn parse_basic_str_escape(&self, pos: usize, multiline: bool) -> Step<String> {
        let escape = self.slice(pos, pos + 2);
        let mut pos = pos + 2;
        if multiline && matches!(escape.as_str(), "\\ " | "\\\t" | "\\\n") {
            if escape != "\\\n" {
                pos = self.skip_while(pos, is_ws);
                match self.char_at(pos) {
                    None => return Ok((pos, String::new())),
                    Some('\n') => pos += 1,
                    Some(_) => return Err(self.error(pos, "Unescaped '\\' in a string")),
                }
            }
            pos = self.skip_while(pos, |c| is_ws(c) || c == '\n');
            return Ok((pos, String::new()));
        }
        let replacement = match escape.as_str() {
            "\\u" => return self.parse_hex_char(pos, 4),
            "\\U" => return self.parse_hex_char(pos, 8),
            "\\b" => "\u{8}",
            "\\t" => "\t",
            "\\n" => "\n",
            "\\f" => "\u{c}",
            "\\r" => "\r",
            "\\\"" => "\"",
            "\\\\" => "\\",
            _ => return Err(self.error(pos, "Unescaped '\\' in a string")),
        };
        Ok((pos, replacement.to_string()))
    }

    /// `parse_basic_str(src, pos, multiline=)` — `pos` 는 여는 따옴표 뒤.
    fn parse_basic_str(&self, mut pos: usize, multiline: bool) -> Step<String> {
        let error_on: fn(char) -> bool = if multiline { illegal_multiline } else { illegal_basic };
        let mut result = String::new();
        let mut start = pos;
        loop {
            let Some(c) = self.char_at(pos) else { return Err(self.error(pos, "Unterminated string")) };
            if c == '"' {
                if !multiline {
                    result.push_str(&self.slice(start, pos));
                    return Ok((pos + 1, result));
                }
                if self.starts_with(pos, "\"\"\"") {
                    result.push_str(&self.slice(start, pos));
                    return Ok((pos + 3, result));
                }
                pos += 1;
                continue;
            }
            if c == '\\' {
                result.push_str(&self.slice(start, pos));
                let (next, escaped) = self.parse_basic_str_escape(pos, multiline)?;
                result.push_str(&escaped);
                pos = next;
                start = pos;
                continue;
            }
            if error_on(c) {
                return Err(self.error(pos, format!("Illegal character {}", py_repr_str(&c.to_string()))));
            }
            pos += 1;
        }
    }

    fn parse_multiline_str(&self, pos: usize, literal: bool) -> Step<String> {
        let mut pos = pos + 3;
        if self.char_at(pos) == Some('\n') {
            pos += 1;
        }
        let (delim, mut result) = if literal {
            let end = self.skip_until(pos, "'''", illegal_multiline, true)?;
            let text = self.slice(pos, end);
            pos = end + 3;
            ('\'', text)
        } else {
            let (end, text) = self.parse_basic_str(pos, true)?;
            pos = end;
            ('"', text)
        };
        for _ in 0..2 {
            if self.char_at(pos) != Some(delim) {
                return Ok((pos, result));
            }
            pos += 1;
            result.push(delim);
        }
        Ok((pos, result))
    }

    fn enter(&mut self, pos: usize) -> Result<(), TomlError> {
        self.depth += 1;
        if self.depth > TOML_MAX_NESTING_DEPTH {
            return Err(self.error(pos, TOO_DEEP));
        }
        Ok(())
    }

    fn parse_array(&mut self, pos: usize) -> Step<Node> {
        self.enter(pos)?;
        let mut items = Vec::new();
        let mut pos = self.skip_comments_and_array_ws(pos + 1)?;
        if self.char_at(pos) == Some(']') {
            self.depth -= 1;
            return Ok((pos + 1, Node::List(items)));
        }
        loop {
            let (next, value) = self.parse_value(pos)?;
            items.push(value);
            pos = self.skip_comments_and_array_ws(next)?;
            match self.char_at(pos) {
                Some(']') => {
                    self.depth -= 1;
                    return Ok((pos + 1, Node::List(items)));
                }
                Some(',') => {}
                _ => return Err(self.error(pos, "Unclosed array")),
            }
            pos = self.skip_comments_and_array_ws(pos + 1)?;
            if self.char_at(pos) == Some(']') {
                self.depth -= 1;
                return Ok((pos + 1, Node::List(items)));
            }
        }
    }

    fn parse_inline_table(&mut self, pos: usize) -> Step<Node> {
        self.enter(pos)?;
        let mut table: Vec<(String, Node)> = Vec::new();
        let mut flags = Flags::default();
        let mut pos = self.skip_while(pos + 1, is_ws);
        if self.char_at(pos) == Some('}') {
            self.depth -= 1;
            return Ok((pos + 1, Node::Table(table)));
        }
        loop {
            let (next, key, value) = self.parse_key_value_pair(pos, true)?;
            pos = next;
            let (parent, stem) = key.split_at(key.len() - 1);
            if flags.is(&key, FLAG_FROZEN) {
                return Err(self.error(pos, format!("Cannot mutate immutable namespace {}", key_repr(&key))));
            }
            let container = nest_mut(&mut table, parent, false);
            let Some(nest) = container else { return Err(self.error(pos, "Cannot overwrite a value")) };
            if has_key(nest, &stem[0]) {
                return Err(self.error(pos, format!("Duplicate inline table key {}", py_repr_str(&stem[0]))));
            }
            let container_value = matches!(value, Node::Table(_) | Node::List(_));
            nest.push((stem[0].clone(), value));
            pos = self.skip_while(pos, is_ws);
            match self.char_at(pos) {
                Some('}') => {
                    self.depth -= 1;
                    return Ok((pos + 1, Node::Table(table)));
                }
                Some(',') => {}
                _ => return Err(self.error(pos, "Unclosed inline table")),
            }
            if container_value {
                flags.set(&key, FLAG_FROZEN, true);
            }
            pos = self.skip_while(pos + 1, is_ws);
        }
    }

    fn digits_at(&self, pos: usize, count: usize) -> Option<u32> {
        let text = self.slice(pos, pos + count);
        (text.chars().count() == count && text.chars().all(|c| c.is_ascii_digit())).then(|| text.parse().ok()).flatten()
    }

    /// `_TIME_RE_STR` 를 `pos` 에서 맞춘다 — (끝, 시, 분, 초, 마이크로초).
    fn match_time(&self, pos: usize) -> Option<(usize, u32, u32, u32, u32)> {
        let hour = self.digits_at(pos, 2).filter(|hour| *hour <= 23)?;
        if self.char_at(pos + 2) != Some(':') {
            return None;
        }
        let minute = self.digits_at(pos + 3, 2).filter(|minute| *minute <= 59)?;
        if self.char_at(pos + 5) != Some(':') {
            return None;
        }
        let second = self.digits_at(pos + 6, 2).filter(|second| *second <= 59)?;
        let mut end = pos + 8;
        let mut micro = 0;
        if self.char_at(end) == Some('.') && self.char_at(end + 1).is_some_and(|c| c.is_ascii_digit()) {
            let digits_end = self.skip_while(end + 1, |c| c.is_ascii_digit());
            let digits: String = self.slice(end + 1, digits_end).chars().take(6).collect();
            micro = format!("{digits:0<6}").parse().unwrap_or(0);
            end = digits_end;
        }
        Some((end, hour, minute, second, micro))
    }

    /// `RE_DATETIME` 와 `match_to_datetime` — 날짜(그리고 시각·오프셋)를 Python `str()` 꼴 글로.
    fn match_datetime(&self, pos: usize) -> Option<Result<(usize, String), TomlError>> {
        let year = self.digits_at(pos, 4)?;
        if self.char_at(pos + 4) != Some('-') {
            return None;
        }
        let month = self.digits_at(pos + 5, 2).filter(|month| (1..=12).contains(month))?;
        if self.char_at(pos + 7) != Some('-') {
            return None;
        }
        let day = self.digits_at(pos + 8, 2).filter(|day| (1..=31).contains(day))?;
        let date_end = pos + 10;
        let date_text = format!("{year:04}-{month:02}-{day:02}");
        if day > days_in_month(year, month) || year == 0 {
            return Some(Err(self.error(pos, "Invalid date or datetime")));
        }
        let time = match self.char_at(date_end) {
            Some('T' | 't' | ' ') => self.match_time(date_end + 1),
            _ => None,
        };
        let Some((mut end, hour, minute, second, micro)) = time else { return Some(Ok((date_end, date_text))) };
        let mut text = format!("{date_text} {}", time_text(hour, minute, second, micro));
        match self.char_at(end) {
            Some('Z' | 'z') => {
                text.push_str("+00:00");
                end += 1;
            }
            Some(sign @ ('+' | '-')) => {
                let offset_hour = self.digits_at(end + 1, 2).filter(|hour| *hour <= 23);
                let offset_minute = self.digits_at(end + 4, 2).filter(|minute| *minute <= 59);
                if let (Some(offset_hour), Some(offset_minute), Some(':')) = (offset_hour, offset_minute, self.char_at(end + 3)) {
                    // Python `timezone(timedelta(0))` 의 글은 부호와 상관없이 `+00:00` 이다.
                    let sign = if offset_hour == 0 && offset_minute == 0 { '+' } else { sign };
                    text.push_str(&format!("{sign}{offset_hour:02}:{offset_minute:02}"));
                    end += 6;
                }
            }
            _ => {}
        }
        Some(Ok((end, text)))
    }

    /// `RE_NUMBER` 와 `match_to_number`.
    fn match_number(&self, pos: usize) -> Option<Result<(usize, JValue), TomlError>> {
        let radix_prefix = self.char_at(pos) == Some('0')
            && matches!(self.char_at(pos + 1), Some('x' | 'b' | 'o'));
        if radix_prefix {
            let (radix, valid): (u32, fn(char) -> bool) = match self.char_at(pos + 1) {
                Some('x') => (16, |c: char| c.is_ascii_hexdigit()),
                Some('b') => (2, |c: char| c == '0' || c == '1'),
                _ => (8, |c: char| ('0'..='7').contains(&c)),
            };
            if self.char_at(pos + 2).is_some_and(valid) {
                let end = self.underscored_run(pos + 2, valid);
                let digits: String = self.slice(pos + 2, end).chars().filter(|c| *c != '_').collect();
                return Some(match i128::from_str_radix(&digits, radix) {
                    Ok(value) => Ok((end, JValue::Int(value))),
                    Err(_) => Err(self.error(pos, "Integer too large")),
                });
            }
        }
        let mut end = pos;
        if matches!(self.char_at(end), Some('+' | '-')) {
            end += 1;
        }
        match self.char_at(end) {
            Some('0') => end += 1,
            Some('1'..='9') => end = self.underscored_run(end, |c: char| c.is_ascii_digit()),
            _ => return None,
        }
        let integer_end = end;
        if self.char_at(end) == Some('.') && self.char_at(end + 1).is_some_and(|c| c.is_ascii_digit()) {
            end = self.underscored_run(end + 1, |c: char| c.is_ascii_digit());
        }
        if matches!(self.char_at(end), Some('e' | 'E')) {
            let mut exponent = end + 1;
            if matches!(self.char_at(exponent), Some('+' | '-')) {
                exponent += 1;
            }
            if self.char_at(exponent).is_some_and(|c| c.is_ascii_digit()) {
                end = self.underscored_run(exponent, |c: char| c.is_ascii_digit());
            }
        }
        let text: String = self.slice(pos, end).chars().filter(|c| *c != '_').collect();
        if end == integer_end {
            return Some(Ok((end, integer_value(&text))));
        }
        Some(match text.parse::<f64>() {
            Ok(value) => Ok((end, JValue::Float(value))),
            Err(_) => Err(self.error(pos, "Invalid value")),
        })
    }

    /// `d(?:_?d)*` — 첫 글자가 맞는다고 본 뒤의 끝.
    fn underscored_run(&self, pos: usize, valid: fn(char) -> bool) -> usize {
        let mut end = pos + 1;
        loop {
            match self.char_at(end) {
                Some(c) if valid(c) => end += 1,
                Some('_') if self.char_at(end + 1).is_some_and(valid) => end += 2,
                _ => return end,
            }
        }
    }

    fn parse_value(&mut self, pos: usize) -> Step<Node> {
        let scalar = |result: Step<String>| result.map(|(end, text)| (end, Node::Value(JValue::Str(text))));
        match self.char_at(pos) {
            Some('"') if self.starts_with(pos, "\"\"\"") => return scalar(self.parse_multiline_str(pos, false)),
            Some('"') => return scalar(self.parse_basic_str(pos + 1, false)),
            Some('\'') if self.starts_with(pos, "'''") => return scalar(self.parse_multiline_str(pos, true)),
            Some('\'') => return scalar(self.parse_literal_str(pos)),
            Some('t') if self.starts_with(pos, "true") => return Ok((pos + 4, Node::Value(JValue::Bool(true)))),
            Some('f') if self.starts_with(pos, "false") => return Ok((pos + 5, Node::Value(JValue::Bool(false)))),
            Some('[') => return self.parse_array(pos),
            Some('{') => return self.parse_inline_table(pos),
            _ => {}
        }
        if let Some(result) = self.match_datetime(pos) {
            return result.map(|(end, text)| (end, Node::Value(JValue::Str(text))));
        }
        if let Some((end, hour, minute, second, micro)) = self.match_time(pos) {
            return Ok((end, Node::Value(JValue::Str(time_text(hour, minute, second, micro)))));
        }
        if let Some(result) = self.match_number(pos) {
            return result.map(|(end, value)| (end, Node::Value(value)));
        }
        for (text, value) in [("inf", f64::INFINITY), ("nan", f64::NAN)] {
            if self.starts_with(pos, text) {
                return Ok((pos + 3, Node::Value(JValue::Float(value))));
            }
        }
        for (text, value) in [("-inf", f64::NEG_INFINITY), ("+inf", f64::INFINITY), ("-nan", -f64::NAN), ("+nan", f64::NAN)] {
            if self.starts_with(pos, text) {
                return Ok((pos + 4, Node::Value(JValue::Float(value))));
            }
        }
        Err(self.error(pos, "Invalid value"))
    }
}

/// 10진 정수 글(밑줄 없음)의 값 — i128 을 넘으면 글 그대로(`BigInt`, 앞 `+` 는 뗀다).
fn integer_value(text: &str) -> JValue {
    match text.parse::<i128>() {
        Ok(value) => JValue::Int(value),
        Err(_) => JValue::BigInt(text.trim_start_matches('+').to_string()),
    }
}

/// Python `str(datetime.time)` — 마이크로초가 0 이면 빼고, 아니면 여섯 자리.
fn time_text(hour: u32, minute: u32, second: u32, micro: u32) -> String {
    if micro == 0 {
        format!("{hour:02}:{minute:02}:{second:02}")
    } else {
        format!("{hour:02}:{minute:02}:{second:02}.{micro:06}")
    }
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// `tomllib.loads(text)` — 최상위 표.
pub fn loads(text: &str) -> Result<JValue, TomlError> {
    let mut parser = Parser { src: text.replace("\r\n", "\n").chars().collect(), depth: 0 };
    let mut data: Vec<(String, Node)> = Vec::new();
    let mut flags = Flags::default();
    let mut header: Vec<String> = Vec::new();
    let mut pos = 0;
    loop {
        pos = parser.skip_while(pos, is_ws);
        let Some(c) = parser.char_at(pos) else { break };
        if c == '\n' {
            pos += 1;
            continue;
        }
        if is_bare_key_char(c) || c == '"' || c == '\'' {
            pos = key_value_rule(&mut parser, pos, &mut data, &mut flags, &header)?;
            pos = parser.skip_while(pos, is_ws);
        } else if c == '[' {
            flags.finalize_pending();
            let (next, key) = if parser.char_at(pos + 1) == Some('[') {
                create_list_rule(&parser, pos, &mut data, &mut flags)?
            } else {
                create_dict_rule(&parser, pos, &mut data, &mut flags)?
            };
            header = key;
            pos = parser.skip_while(next, is_ws);
        } else if c != '#' {
            return Err(parser.error(pos, "Invalid statement"));
        }
        pos = parser.skip_comment(pos)?;
        match parser.char_at(pos) {
            None => break,
            Some('\n') => pos += 1,
            Some(_) => return Err(parser.error(pos, "Expected newline or end of document after a statement")),
        }
    }
    Ok(Node::Table(data).into_json())
}

fn create_dict_rule(parser: &Parser, pos: usize, data: &mut Vec<(String, Node)>, flags: &mut Flags) -> Step<Vec<String>> {
    let pos = parser.skip_while(pos + 1, is_ws);
    let (pos, key) = parser.parse_key(pos)?;
    if flags.is(&key, FLAG_EXPLICIT_NEST) || flags.is(&key, FLAG_FROZEN) {
        return Err(parser.error(pos, format!("Cannot declare {} twice", key_repr(&key))));
    }
    flags.set(&key, FLAG_EXPLICIT_NEST, false);
    if nest_mut(data, &key, true).is_none() {
        return Err(parser.error(pos, "Cannot overwrite a value"));
    }
    if parser.char_at(pos) != Some(']') {
        return Err(parser.error(pos, "Expected ']' at the end of a table declaration"));
    }
    Ok((pos + 1, key))
}

fn create_list_rule(parser: &Parser, pos: usize, data: &mut Vec<(String, Node)>, flags: &mut Flags) -> Step<Vec<String>> {
    let pos = parser.skip_while(pos + 2, is_ws);
    let (pos, key) = parser.parse_key(pos)?;
    if flags.is(&key, FLAG_FROZEN) {
        return Err(parser.error(pos, format!("Cannot mutate immutable namespace {}", key_repr(&key))));
    }
    flags.unset_all(&key);
    flags.set(&key, FLAG_EXPLICIT_NEST, false);
    let (parent, last) = key.split_at(key.len() - 1);
    let appended = match nest_mut(data, parent, true) {
        None => false,
        Some(container) => match container.iter_mut().find(|(name, _)| *name == last[0]) {
            Some((_, Node::List(items))) => {
                items.push(Node::Table(Vec::new()));
                true
            }
            Some(_) => false,
            None => {
                container.push((last[0].clone(), Node::List(vec![Node::Table(Vec::new())])));
                true
            }
        },
    };
    if !appended {
        return Err(parser.error(pos, "Cannot overwrite a value"));
    }
    if !parser.starts_with(pos, "]]") {
        return Err(parser.error(pos, "Expected ']]' at the end of an array declaration"));
    }
    Ok((pos + 2, key))
}

fn key_value_rule(parser: &mut Parser, pos: usize, data: &mut Vec<(String, Node)>, flags: &mut Flags, header: &[String]) -> Result<usize, TomlError> {
    let start = pos;
    let (pos, key, value) = parser.parse_key_value_pair(pos, false)?;
    // 표 머리 조각과 키 조각의 합도 겹침이다(Python 은 읽고, Rust 판은 상한을 넘으면 오류).
    if header.len() + key.len() > TOML_MAX_NESTING_DEPTH {
        return Err(parser.error(start, TOO_DEEP));
    }
    let (parent, stem) = key.split_at(key.len() - 1);
    let absolute = |part: &[String]| -> Vec<String> { header.iter().chain(part).cloned().collect() };
    for index in 1..key.len() {
        let container = absolute(&key[..index]);
        if flags.is(&container, FLAG_EXPLICIT_NEST) {
            return Err(parser.error(pos, format!("Cannot redefine namespace {}", key_repr(&container))));
        }
        flags.add_pending(&container, FLAG_EXPLICIT_NEST);
    }
    let absolute_parent = absolute(parent);
    if flags.is(&absolute_parent, FLAG_FROZEN) {
        return Err(parser.error(pos, format!("Cannot mutate immutable namespace {}", key_repr(&absolute_parent))));
    }
    let Some(nest) = nest_mut(data, &absolute_parent, true) else { return Err(parser.error(pos, "Cannot overwrite a value")) };
    if has_key(nest, &stem[0]) {
        return Err(parser.error(pos, "Cannot overwrite a value"));
    }
    if matches!(value, Node::Table(_) | Node::List(_)) {
        flags.set(&absolute(&key), FLAG_FROZEN, true);
    }
    nest.push((stem[0].clone(), value));
    Ok(pos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pyjson::{dumps, JsonLayout};

    fn json(text: &str) -> String {
        dumps(&loads(text).unwrap(), JsonLayout::OneLine)
    }

    fn error(text: &str) -> String {
        loads(text).unwrap_err().to_string()
    }

    /// 값 종류(tomllib 결과의 JSON 꼴, 날짜는 Python `str()`), 표·배열 표·점 키, CRLF, 오류 글과 자리(tomllib 실측 글).
    #[test]
    fn values_tables_and_errors() {
        assert_eq!(
            json("a = 0x1F\nb = 0o17\nc = 0b11\nd = 1_000\ne = +5\nf = -0.5e2\ng = inf\nh = 'lit\\'\ni = \"u\\u00e9\"\n"),
            r#"{"a": 31, "b": 15, "c": 3, "d": 1000, "e": 5, "f": -50.0, "g": Infinity, "h": "lit\\", "i": "ué"}"#
        );
        assert_eq!(
            json("d = 1979-05-27T07:32:00.5-08:00\ne = 1979-05-27\nf = 07:32:00\ng = 1979-05-27 00:00:00Z\n"),
            r#"{"d": "1979-05-27 07:32:00.500000-08:00", "e": "1979-05-27", "f": "07:32:00", "g": "1979-05-27 00:00:00+00:00"}"#
        );
        assert_eq!(json("[a.b]\nc = 1\n[[x]]\ny = 1\n[[x]]\ny = 2\n[p]\nq.r = 1\n"), r#"{"a": {"b": {"c": 1}}, "x": [{"y": 1}, {"y": 2}], "p": {"q": {"r": 1}}}"#);
        assert_eq!(json("a = [\n  1, # c\n  2,\n]\nt = { x = 1, y.z = 2 }\r\n"), r#"{"a": [1, 2], "t": {"x": 1, "y": {"z": 2}}}"#);
        assert_eq!(json("s = \"\"\"\nab\\\n   c\"\"\"\"\"\nl = '''x'''''\n"), r#"{"s": "abc\"\"", "l": "x''"}"#);
        assert_eq!(error("a = 1\na = 2\n"), "Cannot overwrite a value (at line 2, column 6)");
        assert_eq!(error("[a]\n[a]\n"), "Cannot declare ('a',) twice (at line 2, column 3)");
        assert_eq!(error("[a]\nb.c = 1\n[a.b]\n"), "Cannot declare ('a', 'b') twice (at line 3, column 5)");
        assert_eq!(error("a = {b = 1}\na.c = 2\n"), "Cannot mutate immutable namespace ('a',) (at line 2, column 8)");
        assert_eq!(error("a = 1 b\n"), "Expected newline or end of document after a statement (at line 1, column 7)");
        assert_eq!(error("a = \"x"), "Unterminated string (at end of document)");
        assert_eq!(error("a = 2023-02-30\n"), "Invalid date or datetime (at line 1, column 5)");
        assert_eq!(error("a = { b = 1, b = 2 }\n"), "Duplicate inline table key 'b' (at line 1, column 19)");
        assert_eq!(error("a = \"\\x\"\n"), "Unescaped '\\' in a string (at line 1, column 8)");
        assert_eq!(error("a = 1\r\n\rb = 2\n"), "Invalid statement (at line 2, column 1)");
        let deep = format!("a = {}{}\n", "[".repeat(TOML_MAX_NESTING_DEPTH + 1), "]".repeat(TOML_MAX_NESTING_DEPTH + 1));
        assert_eq!(error(&deep), format!("{TOO_DEEP} (at line 1, column {})", TOML_MAX_NESTING_DEPTH + 5));
        // 오프셋 0 은 부호와 상관없이 `+00:00`(Python `timezone(timedelta(0))`).
        assert_eq!(json("a = 1979-05-27T07:32:00-00:00\n"), r#"{"a": "1979-05-27 07:32:00+00:00"}"#);
        assert_eq!(json("a = 1979-05-27T07:32:00-00:01\n"), r#"{"a": "1979-05-27 07:32:00-00:01"}"#);
        // i128 을 넘는 16·8·2진 정수는 오류다(Python 은 읽는다, 다른 동작). panic 하지 않는다.
        for big in [format!("0x{}", "F".repeat(40)), format!("0o{}", "7".repeat(50)), format!("0b{}", "1".repeat(140))] {
            assert_eq!(error(&format!("a = {big}\n")), "Integer too large (at line 1, column 5)", "{big}");
        }
    }

    /// 표 머리·표 배열 머리·점 키·인라인 표 안 점 키의 조각이 수만 개여도 스택을 넘치지 않고 `Nesting too deep` 오류다. 상한 조각 수까지는
    /// 읽고 하나 넘으면 오류다. 표 머리와 키 조각의 합, 인라인 표 겹침과 키 조각의 합도 같은 상한이다.
    #[test]
    fn deep_keys_are_errors_not_stack_overflow() {
        let parts = |count: usize| vec!["a"; count].join(".");
        let huge = parts(100_000);
        for text in [format!("[{huge}]\n"), format!("[[{huge}]]\n"), format!("{huge} = 1\n"), format!("x = {{ {huge} = 1 }}\n")] {
            let message = error(&text);
            assert!(message.starts_with(TOO_DEEP), "{message}");
        }
        let limit = TOML_MAX_NESTING_DEPTH;
        assert!(loads(&format!("[{}]\n", parts(limit))).is_ok());
        assert!(loads(&format!("{} = 1\n", parts(limit))).is_ok());
        assert!(error(&format!("[{}]\n", parts(limit + 1))).starts_with(TOO_DEEP));
        assert_eq!(error(&format!("[{}]\n{} = 1\n", parts(40), parts(41))), format!("{TOO_DEEP} (at line 2, column 1)"));
        assert!(loads(&format!("[{}]\n{} = 1\n", parts(40), parts(40))).is_ok());
        let inline = format!("x = {}{} = 1{}\n", "{ y = ".repeat(40), format!("{{ {}", parts(41)), " }".repeat(41));
        assert!(error(&inline).starts_with(TOO_DEEP), "{inline}");
    }
}
