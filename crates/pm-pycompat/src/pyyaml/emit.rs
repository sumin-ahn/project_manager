//! `yaml.safe_dump(data, sort_keys=False, allow_unicode=True)` 의 출력을 같은 바이트로 만든다.
//!
//! PyYAML `emitter.py` 의 상태 기계를 재귀 호출로 옮겼다. 열(column)은 파이썬 문자열 길이(코드 포인트
//! 수)로 센다. 기본값: indent 2, width 80, 줄바꿈 `\n`, `default_flow_style=False`(빈 컬렉션만 흐름 표기).

use super::resolve::{resolve_plain, ImplicitTag};
use super::{DateTime, Value};

const BEST_INDENT: usize = 2;
const BEST_WIDTH: usize = 80;

/// `yaml.safe_dump(value, sort_keys=False, allow_unicode=True)`.
pub fn safe_dump(value: &Value) -> String {
    dump(value, false)
}

/// `yaml.safe_dump(value, sort_keys=False, allow_unicode=True, default_flow_style=True)` — 비어 있지 않은 컬렉션도 흐름 표기
/// (`[a, b]`·`{k: v}`)로 쓴다. 흐름 목록은 PyYAML `expect_flow_sequence` 그대로: `[` 뒤 항목, 둘째부터 `,` 와 빈칸, 열이 80 을
/// 넘으면 항목 앞에서 줄을 바꿔 들여쓴다. 매핑 키는 넣은 차례다(`sort_keys=False`. 글과 글 목록에는 두 꼴이 같다).
pub fn safe_dump_flow(value: &Value) -> String {
    dump(value, true)
}

fn dump(value: &Value, flow_style: bool) -> String {
    let mut e = Emitter { flow_style, ..Emitter::default() };
    e.whitespace = true;
    e.indention = true;
    // DocumentStart: 직렬화기가 내는 스칼라 이벤트는 태그를 들고 있어 빈 문서 판정에 걸리지 않는다
    // (`check_empty_document` 는 tag is None 을 요구) — 그래서 언제나 암묵 시작(`---` 없음).
    e.expect_node(value, Ctx { root: true, ..Ctx::default() });
    // DocumentEnd(explicit=False)
    e.write_indent();
    // StreamEnd
    if e.open_ended {
        e.write_indicator("...", true, false, false);
        e.write_indent();
    }
    e.out
}

#[derive(Default, Clone, Copy)]
struct Ctx {
    root: bool,

    mapping: bool,
    simple_key: bool,
}

#[derive(Default)]
struct Emitter {
    out: String,
    indents: Vec<Option<usize>>,
    indent: Option<usize>,
    flow_level: usize,
    column: usize,
    whitespace: bool,
    indention: bool,
    open_ended: bool,
    /// `default_flow_style=True` — 비어 있지 않은 컬렉션도 흐름 표기다.
    flow_style: bool,
}

/// 직렬화기가 만드는 스칼라 이벤트 — 글자·태그·암묵 판정 두 칸.
struct ScalarEvent {
    text: String,
    tag: ImplicitTag,
    implicit_plain: bool,
    implicit_quoted: bool,
}

fn scalar_event(value: &Value) -> Option<ScalarEvent> {
    let (text, tag) = match value {
        Value::Null => ("null".to_string(), ImplicitTag::Null),
        Value::Bool(b) => ((if *b { "true" } else { "false" }).to_string(), ImplicitTag::Bool),
        Value::Int(i) => (i.to_string(), ImplicitTag::Int),
        Value::Float(f) => (represent_float(*f), ImplicitTag::Float),
        Value::Str(s) => (s.clone(), ImplicitTag::Str),
        Value::Date { year, month, day } => {
            (format!("{year:04}-{month:02}-{day:02}"), ImplicitTag::Timestamp)
        }
        Value::DateTime(dt) => (datetime_isoformat(dt), ImplicitTag::Timestamp),
        Value::Seq(_) | Value::Map(_) => return None,
    };
    let implicit_plain = resolve_plain(&text) == tag;
    let implicit_quoted = tag == ImplicitTag::Str;
    Some(ScalarEvent { text, tag, implicit_plain, implicit_quoted })
}

/// 태그 표기 길이(`!!str` 등) — `check_simple_key` 가 키 길이에 더한다.
fn prepared_tag_len(value: &Value) -> usize {
    let suffix = match value {
        Value::Seq(_) => "seq",
        Value::Map(_) => "map",
        other => scalar_event(other).map(|s| s.tag.suffix()).unwrap_or("str"),
    };
    2 + suffix.len()
}

fn datetime_isoformat(dt: &DateTime) -> String {
    let mut s = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second
    );
    if dt.microsecond != 0 {
        s.push_str(&format!(".{:06}", dt.microsecond));
    }
    if let Some(offset) = dt.tz_offset_minutes {
        let sign = if offset < 0 { '-' } else { '+' };
        let abs = offset.unsigned_abs();
        s.push_str(&format!("{sign}{:02}:{:02}", abs / 60, abs % 60));
    }
    s
}

/// PyYAML `represent_float` — 파이썬 `repr(float)` 를 소문자로, 지수만 있으면 `.0e` 를 넣는다.
pub(crate) fn represent_float(f: f64) -> String {
    if f.is_nan() {
        return ".nan".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { ".inf".into() } else { "-.inf".into() };
    }
    let value = py_float_repr(f).to_lowercase();
    if !value.contains('.') && value.contains('e') {
        value.replacen('e', ".0e", 1)
    } else {
        value
    }
}

/// 파이썬 `repr(float)` (유한값) — 최단 자릿수, 지수 표기는 decpt <= -4 또는 > 16 일 때.
pub fn py_float_repr(f: f64) -> String {
    let sign = if f.is_sign_negative() { "-" } else { "" };
    let a = f.abs();
    if a == 0.0 {
        return format!("{sign}0.0");
    }
    // Python repr 은 다시 읽히는 가장 짧은 자릿수의 표기 가운데 정확한 값에 가장 가까운 것이다. 자릿수 n 은 최단 표기(`{a:e}`)에서
    // 세고, 그 자릿수로 정확히 반올림한 표기가 다시 읽혀 같은 실수이면 그것을 쓴다(최단 표기의 마지막 자리는 동점에서 Python 과
    // 다르게 고를 때가 있다. 예: 1993382510735221.2). 다시 읽히지 않으면(2의 거듭제곱의 아래쪽 간격이 좁은 쪽. 예: 2^-24)
    // 최단 표기를 쓴다.
    let shortest = format!("{a:e}");
    let n = shortest.split_once('e').expect("LowerExp 는 e 를 낸다").0.chars().filter(char::is_ascii_digit).count();
    let nearest = format!("{a:.*e}", n - 1);
    let sci = if nearest.parse::<f64>() == Ok(a) { nearest } else { shortest }; // 예: "1.5e-5", "1e16"
    let (mantissa, exp) = sci.split_once('e').expect("LowerExp 는 e 를 낸다");
    let exp: i32 = exp.parse().expect("지수");
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let decpt = exp + 1;
    let n = digits.len() as i32;
    let body = if decpt <= -4 || decpt > 16 {
        let mut m = digits[..1].to_string();
        if n > 1 {
            m.push('.');
            m.push_str(&digits[1..]);
        }
        let e = decpt - 1;
        format!("{m}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs())
    } else if decpt <= 0 {
        format!("0.{}{}", "0".repeat((-decpt) as usize), digits)
    } else if decpt >= n {
        format!("{}{}.0", digits, "0".repeat((decpt - n) as usize))
    } else {
        format!("{}.{}", &digits[..decpt as usize], &digits[decpt as usize..])
    };
    format!("{sign}{body}")
}

struct Analysis {
    empty: bool,
    multiline: bool,
    allow_flow_plain: bool,
    allow_block_plain: bool,
    allow_single_quoted: bool,
}

const SPACE_OR_BREAK: &[char] = &['\0', ' ', '\t', '\r', '\n', '\u{85}', '\u{2028}', '\u{2029}'];
const BREAKS: &[char] = &['\n', '\u{85}', '\u{2028}', '\u{2029}'];

fn analyze_scalar(text: &[char]) -> Analysis {
    if text.is_empty() {
        return Analysis {
            empty: true,
            multiline: false,
            allow_flow_plain: false,
            allow_block_plain: true,
            allow_single_quoted: true,
        };
    }
    let mut block_indicators = false;
    let mut flow_indicators = false;
    let mut line_breaks = false;
    let mut special_characters = false;
    let mut leading_space = false;
    let mut leading_break = false;
    let mut trailing_space = false;
    let mut trailing_break = false;
    let mut break_space = false;
    let mut space_break = false;

    let starts_with = |p: &str| text.iter().take(p.chars().count()).copied().eq(p.chars());
    if starts_with("---") || starts_with("...") {
        block_indicators = true;
        flow_indicators = true;
    }
    let mut preceded_by_whitespace = true;
    let mut followed_by_whitespace = text.len() == 1 || SPACE_OR_BREAK.contains(&text[1]);
    let mut previous_space = false;
    let mut previous_break = false;
    let len = text.len();
    let mut index = 0;
    while index < len {
        let ch = text[index];
        if index == 0 {
            if "#,[]{}&*!|>'\"%@`".contains(ch) {
                flow_indicators = true;
                block_indicators = true;
            }
            if ch == '?' || ch == ':' {
                flow_indicators = true;
                if followed_by_whitespace {
                    block_indicators = true;
                }
            }
            if ch == '-' && followed_by_whitespace {
                flow_indicators = true;
                block_indicators = true;
            }
        } else {
            if ",?[]{}".contains(ch) {
                flow_indicators = true;
            }
            if ch == ':' {
                flow_indicators = true;
                if followed_by_whitespace {
                    block_indicators = true;
                }
            }
            if ch == '#' && preceded_by_whitespace {
                flow_indicators = true;
                block_indicators = true;
            }
        }
        if BREAKS.contains(&ch) {
            line_breaks = true;
        }
        if !(ch == '\n' || ('\x20'..='\x7e').contains(&ch)) {
            let unicode = (ch == '\u{85}'
                || ('\u{a0}'..='\u{d7ff}').contains(&ch)
                || ('\u{e000}'..='\u{fffd}').contains(&ch)
                || ('\u{10000}'..'\u{10ffff}').contains(&ch))
                && ch != '\u{feff}';
            // allow_unicode=True 라 유니코드 글자는 특수 문자가 아니다.
            if !unicode {
                special_characters = true;
            }
        }
        if ch == ' ' {
            if index == 0 {
                leading_space = true;
            }
            if index == len - 1 {
                trailing_space = true;
            }
            if previous_break {
                break_space = true;
            }
            previous_space = true;
            previous_break = false;
        } else if BREAKS.contains(&ch) {
            if index == 0 {
                leading_break = true;
            }
            if index == len - 1 {
                trailing_break = true;
            }
            if previous_space {
                space_break = true;
            }
            previous_space = false;
            previous_break = true;
        } else {
            previous_space = false;
            previous_break = false;
        }
        index += 1;
        preceded_by_whitespace = SPACE_OR_BREAK.contains(&ch);
        followed_by_whitespace = index + 1 >= len || SPACE_OR_BREAK.contains(&text[index + 1]);
    }
    let mut allow_flow_plain = true;
    let mut allow_block_plain = true;
    let mut allow_single_quoted = true;
    if leading_space || leading_break || trailing_space || trailing_break {
        allow_flow_plain = false;
        allow_block_plain = false;
    }
    if break_space {
        allow_flow_plain = false;
        allow_block_plain = false;
        allow_single_quoted = false;
    }
    if space_break || special_characters {
        allow_flow_plain = false;
        allow_block_plain = false;
        allow_single_quoted = false;
    }
    if line_breaks {
        allow_flow_plain = false;
        allow_block_plain = false;
    }
    if flow_indicators {
        allow_flow_plain = false;
    }
    if block_indicators {
        allow_block_plain = false;
    }
    Analysis {
        empty: false,
        multiline: line_breaks,
        allow_flow_plain,
        allow_block_plain,
        allow_single_quoted,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Style {
    Plain,
    Single,
    Double,
}

impl Emitter {
    fn increase_indent(&mut self, flow: bool, indentless: bool) {
        self.indents.push(self.indent);
        match self.indent {
            None => self.indent = Some(if flow { BEST_INDENT } else { 0 }),
            Some(i) if !indentless => self.indent = Some(i + BEST_INDENT),
            Some(_) => {}
        }
    }

    fn pop_indent(&mut self) {
        self.indent = self.indents.pop().expect("indent stack");
    }

    fn write_indicator(&mut self, indicator: &str, need_whitespace: bool, whitespace: bool, indention: bool) {
        if !(self.whitespace || !need_whitespace) {
            self.out.push(' ');
            self.column += 1;
        }
        self.out.push_str(indicator);
        self.column += indicator.chars().count();
        self.whitespace = whitespace;
        self.indention = self.indention && indention;
        self.open_ended = false;
    }

    fn write_indent(&mut self) {
        let indent = self.indent.unwrap_or(0);
        if !self.indention || self.column > indent || (self.column == indent && !self.whitespace) {
            self.write_line_break(None);
        }
        if self.column < indent {
            self.whitespace = true;
            for _ in self.column..indent {
                self.out.push(' ');
            }
            self.column = indent;
        }
    }

    fn write_line_break(&mut self, data: Option<char>) {
        self.whitespace = true;
        self.indention = true;
        self.column = 0;
        self.out.push(data.unwrap_or('\n'));
    }

    fn write_chars(&mut self, data: &[char]) {
        self.column += data.len();
        self.out.extend(data.iter());
    }

    fn check_empty_collection(value: &Value) -> bool {
        matches!(value, Value::Seq(v) if v.is_empty()) || matches!(value, Value::Map(m) if m.is_empty())
    }

    fn check_simple_key(&self, key: &Value) -> bool {
        let mut length = prepared_tag_len(key);
        if let Some(ev) = scalar_event(key) {
            let chars: Vec<char> = ev.text.chars().collect();
            let analysis = analyze_scalar(&chars);
            length += chars.len();
            return length < 128 && !analysis.empty && !analysis.multiline;
        }
        length < 128 && Self::check_empty_collection(key)
    }

    fn expect_node(&mut self, value: &Value, ctx: Ctx) {
        match value {
            Value::Seq(items) => {
                if items.is_empty() {
                    self.expect_empty_flow("[", "]", true);
                } else if self.flow_style || self.flow_level > 0 {
                    self.expect_flow_sequence(items);
                } else {
                    self.expect_block_sequence(items, ctx);
                }
            }
            Value::Map(entries) => {
                if entries.is_empty() {
                    self.expect_empty_flow("{", "}", true);
                } else if self.flow_style || self.flow_level > 0 {
                    self.expect_flow_mapping(entries);
                } else {
                    self.expect_block_mapping(entries);
                }
            }
            scalar => {
                let ev = scalar_event(scalar).expect("스칼라");
                let chars: Vec<char> = ev.text.chars().collect();
                let analysis = analyze_scalar(&chars);
                let style = self.choose_scalar_style(&ev, &analysis, ctx);
                // process_tag: 암묵 판정이 맞지 않으면 태그를 쓴다(safe_dump 실데이터에서는 일어나지 않는다).
                let tag_omitted = (style == Style::Plain && ev.implicit_plain)
                    || (style != Style::Plain && ev.implicit_quoted);
                if !tag_omitted {
                    let tag = format!("!!{}", ev.tag.suffix());
                    self.write_indicator(&tag, true, false, false);
                }
                // expect_scalar
                self.increase_indent(true, false);
                let split = !ctx.simple_key;
                match style {
                    Style::Double => self.write_double_quoted(&chars, split),
                    Style::Single => self.write_single_quoted(&chars, split),
                    Style::Plain => self.write_plain(&chars, split, ctx.root),
                }
                self.pop_indent();
            }
        }
    }

    fn choose_scalar_style(&self, ev: &ScalarEvent, a: &Analysis, ctx: Ctx) -> Style {
        if ev.implicit_plain
            && !(ctx.simple_key && (a.empty || a.multiline))
            && ((self.flow_level > 0 && a.allow_flow_plain) || (self.flow_level == 0 && a.allow_block_plain))
        {
            return Style::Plain;
        }
        if a.allow_single_quoted && !(ctx.simple_key && a.multiline) {
            return Style::Single;
        }
        Style::Double
    }

    /// 빈 흐름 컬렉션(`[]`·`{}`) — 비어 있지 않은 흐름 컬렉션은 `expect_flow_sequence`·`expect_flow_mapping` 이 쓴다.
    fn expect_empty_flow(&mut self, open: &str, close: &str, empty: bool) {
        assert!(empty, "비어 있지 않은 흐름 컬렉션은 expect_flow_sequence·expect_flow_mapping 이 쓴다");
        self.write_indicator(open, true, true, false);
        self.flow_level += 1;
        self.increase_indent(true, false);
        self.pop_indent();
        self.flow_level -= 1;
        self.write_indicator(close, false, false, false);
    }

    /// `expect_flow_sequence` 와 항목 상태 둘 — `[`, 항목마다(둘째부터 `,`) 열이 넓이를 넘으면 줄 바꿈, `]`.
    fn expect_flow_sequence(&mut self, items: &[Value]) {
        self.write_indicator("[", true, true, false);
        self.flow_level += 1;
        self.increase_indent(true, false);
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                self.write_indicator(",", false, false, false);
            }
            if self.column > BEST_WIDTH {
                self.write_indent();
            }
            self.expect_node(item, Ctx::default());
        }
        self.pop_indent();
        self.flow_level -= 1;
        self.write_indicator("]", false, false, false);
    }

    /// `expect_flow_mapping` 과 키·값 상태 — 짧은 키는 `k: v`, 아니면 `? k` 줄 뒤 `: v`.
    fn expect_flow_mapping(&mut self, entries: &[(Value, Value)]) {
        self.write_indicator("{", true, true, false);
        self.flow_level += 1;
        self.increase_indent(true, false);
        for (index, (key, value)) in entries.iter().enumerate() {
            if index > 0 {
                self.write_indicator(",", false, false, false);
            }
            if self.column > BEST_WIDTH {
                self.write_indent();
            }
            if self.check_simple_key(key) {
                self.expect_node(key, Ctx { mapping: true, simple_key: true, ..Ctx::default() });
                self.write_indicator(":", false, false, false);
            } else {
                self.write_indicator("?", true, false, false);
                self.expect_node(key, Ctx { mapping: true, ..Ctx::default() });
                if self.column > BEST_WIDTH {
                    self.write_indent();
                }
                self.write_indicator(":", true, false, false);
            }
            self.expect_node(value, Ctx { mapping: true, ..Ctx::default() });
        }
        self.pop_indent();
        self.flow_level -= 1;
        self.write_indicator("}", false, false, false);
    }

    fn expect_block_sequence(&mut self, items: &[Value], ctx: Ctx) {
        let indentless = ctx.mapping && !self.indention;
        self.increase_indent(false, indentless);
        for item in items {
            self.write_indent();
            self.write_indicator("-", true, false, true);
            self.expect_node(item, Ctx::default());
        }
        self.pop_indent();
    }

    fn expect_block_mapping(&mut self, entries: &[(Value, Value)]) {
        self.increase_indent(false, false);
        for (key, value) in entries {
            self.write_indent();
            if self.check_simple_key(key) {
                self.expect_node(key, Ctx { mapping: true, simple_key: true, ..Ctx::default() });
                self.write_indicator(":", false, false, false);
                self.expect_node(value, Ctx { mapping: true, ..Ctx::default() });
            } else {
                self.write_indicator("?", true, false, true);
                self.expect_node(key, Ctx { mapping: true, ..Ctx::default() });
                self.write_indent();
                self.write_indicator(":", true, false, true);
                self.expect_node(value, Ctx { mapping: true, ..Ctx::default() });
            }
        }
        self.pop_indent();
    }

    fn write_plain(&mut self, text: &[char], split: bool, root: bool) {
        if root {
            self.open_ended = true;
        }
        if text.is_empty() {
            return;
        }
        if !self.whitespace {
            self.out.push(' ');
            self.column += 1;
        }
        self.whitespace = false;
        self.indention = false;
        let mut spaces = false;
        let mut breaks = false;
        let (mut start, mut end) = (0usize, 0usize);
        while end <= text.len() {
            let ch = text.get(end).copied();
            if spaces {
                if ch != Some(' ') {
                    if start + 1 == end && self.column > BEST_WIDTH && split {
                        self.write_indent();
                        self.whitespace = false;
                        self.indention = false;
                    } else {
                        self.write_chars(&text[start..end]);
                    }
                    start = end;
                }
            } else if breaks {
                if !ch.is_some_and(|c| BREAKS.contains(&c)) {
                    if text[start] == '\n' {
                        self.write_line_break(None);
                    }
                    for &br in &text[start..end] {
                        self.write_line_break(Some(br));
                    }
                    self.write_indent();
                    self.whitespace = false;
                    self.indention = false;
                    start = end;
                }
            } else if ch.is_none_or(|c| c == ' ' || BREAKS.contains(&c)) {
                self.write_chars(&text[start..end]);
                start = end;
            }
            if let Some(c) = ch {
                spaces = c == ' ';
                breaks = BREAKS.contains(&c);
            }
            end += 1;
        }
    }

    fn write_single_quoted(&mut self, text: &[char], split: bool) {
        self.write_indicator("'", true, false, false);
        let mut spaces = false;
        let mut breaks = false;
        let (mut start, mut end) = (0usize, 0usize);
        while end <= text.len() {
            let ch = text.get(end).copied();
            if spaces {
                if ch != Some(' ') {
                    if start + 1 == end
                        && self.column > BEST_WIDTH
                        && split
                        && start != 0
                        && end != text.len()
                    {
                        self.write_indent();
                    } else {
                        self.write_chars(&text[start..end]);
                    }
                    start = end;
                }
            } else if breaks {
                if !ch.is_some_and(|c| BREAKS.contains(&c)) {
                    if text[start] == '\n' {
                        self.write_line_break(None);
                    }
                    for &br in &text[start..end] {
                        self.write_line_break(Some(br));
                    }
                    self.write_indent();
                    start = end;
                }
            } else if ch.is_none_or(|c| c == ' ' || c == '\'' || BREAKS.contains(&c)) && start < end {
                self.write_chars(&text[start..end]);
                start = end;
            }
            if ch == Some('\'') {
                self.out.push_str("''");
                self.column += 2;
                start = end + 1;
            }
            if let Some(c) = ch {
                spaces = c == ' ';
                breaks = BREAKS.contains(&c);
            }
            end += 1;
        }
        self.write_indicator("'", false, false, false);
    }

    fn write_double_quoted(&mut self, text: &[char], split: bool) {
        self.write_indicator("\"", true, false, false);
        let (mut start, mut end) = (0usize, 0usize);
        while end <= text.len() {
            let ch = text.get(end).copied();
            let needs_escape = match ch {
                None => true,
                Some(c) => {
                    "\"\\\u{85}\u{2028}\u{2029}\u{feff}".contains(c)
                        || !(('\x20'..='\x7e').contains(&c)
                            || ('\u{a0}'..='\u{d7ff}').contains(&c)
                            || ('\u{e000}'..='\u{fffd}').contains(&c))
                }
            };
            if needs_escape {
                if start < end {
                    self.write_chars(&text[start..end]);
                    start = end;
                }
                if let Some(c) = ch {
                    let data = match c {
                        '\0' => "\\0".to_string(),
                        '\x07' => "\\a".to_string(),
                        '\x08' => "\\b".to_string(),
                        '\x09' => "\\t".to_string(),
                        '\x0a' => "\\n".to_string(),
                        '\x0b' => "\\v".to_string(),
                        '\x0c' => "\\f".to_string(),
                        '\x0d' => "\\r".to_string(),
                        '\x1b' => "\\e".to_string(),
                        '"' => "\\\"".to_string(),
                        '\\' => "\\\\".to_string(),
                        '\u{85}' => "\\N".to_string(),
                        '\u{a0}' => "\\_".to_string(),
                        '\u{2028}' => "\\L".to_string(),
                        '\u{2029}' => "\\P".to_string(),
                        c if (c as u32) <= 0xff => format!("\\x{:02X}", c as u32),
                        c if (c as u32) <= 0xffff => format!("\\u{:04X}", c as u32),
                        c => format!("\\U{:08X}", c as u32),
                    };
                    self.column += data.chars().count();
                    self.out.push_str(&data);
                    start = end + 1;
                }
            }
            if 0 < end
                && end + 1 < text.len()
                && (ch == Some(' ') || start >= end)
                // 파이썬은 `end - start` 가 음수(-1)일 수 있다 — 부호 있는 산술로 같은 판정을 낸다.
                && (self.column as isize + end as isize - start as isize) > BEST_WIDTH as isize
                && split
            {
                let mut data: Vec<char> = text[start..end.max(start)].to_vec();
                data.push('\\');
                if start < end {
                    start = end;
                }
                self.write_chars(&data);
                self.write_indent();
                self.whitespace = false;
                self.indention = false;
                if text[start] == ' ' {
                    self.out.push('\\');
                    self.column += 1;
                }
            }
            end += 1;
        }
        self.write_indicator("\"", false, false, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> Value {
        Value::Str(v.into())
    }

    #[test]
    fn dumps_ticket_shape() {
        let fm = Value::Map(vec![
            (s("id"), s("T-0001")),
            (s("created"), s("2026-06-13")),
            (s("claimed_by"), Value::Null),
            (s("depends_on"), Value::Seq(vec![])),
            (s("tags"), Value::Seq(vec![s("a"), s("b")])),
            (s("budget"), Value::Map(vec![(s("fix"), Value::Int(1))])),
        ]);
        assert_eq!(
            safe_dump(&fm),
            "id: T-0001\ncreated: '2026-06-13'\nclaimed_by: null\ndepends_on: []\ntags:\n- a\n- b\nbudget:\n  fix: 1\n"
        );
    }

    #[test]
    fn float_repr_matches_python() {
        assert_eq!(py_float_repr(1e16), "1e+16");
        assert_eq!(py_float_repr(1e15), "1000000000000000.0");
        assert_eq!(py_float_repr(0.0001), "0.0001");
        assert_eq!(py_float_repr(0.00001), "1e-05");
        assert_eq!(py_float_repr(1.5), "1.5");
        assert_eq!(py_float_repr(-0.0), "-0.0");
        assert_eq!(py_float_repr(1993382510735221.2), "1993382510735221.2");
        // 2의 거듭제곱은 아래쪽 반올림 간격이 위쪽의 절반이라 그 자릿수의 정확한 반올림이 다시 읽히지 않을 수 있다.
        assert_eq!(py_float_repr(2f64.powi(-24)), "5.960464477539063e-08");
        assert_eq!(py_float_repr(2f64.powi(89)), "6.189700196426902e+26");
        assert_eq!(py_float_repr(2f64.powi(-44)), "5.684341886080802e-14");
        assert_eq!(represent_float(1e16), "1.0e+16");
    }

    fn seq(items: &[&str]) -> Value {
        Value::Seq(items.iter().map(|item| s(item)).collect())
    }

    // ── safe_dump_flow (PyYAML 6.0.1 `safe_dump(v, allow_unicode=True, default_flow_style=True)` 실측값) ──

    /// 평범한 글은 따옴표 없이 쓰고 문서 끝 표지 `...` 가 붙는다.
    #[test]
    fn flow_plain_scalar_is_open_ended() {
        assert_eq!(safe_dump_flow(&s("plain")), "plain\n...\n");
        assert_eq!(safe_dump_flow(&s("it's")), "it's\n...\n");
        assert_eq!(safe_dump_flow(&s(&"a".repeat(90))), format!("{}\n...\n", "a".repeat(90)));
    }

    /// 다른 형으로 읽히는 글과 지시 글자로 시작하는 글은 작은따옴표다.
    #[test]
    fn flow_resolver_lookalikes_are_single_quoted() {
        for text in ["A: B", "#x", "yes", "2026-12-11", "123", "null", "~", "1.5", "", " lead", "trail ", "\"d\""] {
            assert_eq!(safe_dump_flow(&s(text)), format!("'{}'\n", text.replace('\'', "''")), "{text:?}");
        }
    }

    /// 탭은 큰따옴표 탈출, 줄바꿈은 작은따옴표 안 빈 줄과 들여쓰기다.
    #[test]
    fn flow_tab_and_newline_quoting() {
        assert_eq!(safe_dump_flow(&s("\t탭")), "\"\\t탭\"\n");
        assert_eq!(safe_dump_flow(&s("줄\n바꿈")), "'줄\n\n  바꿈'\n");
    }

    /// 81열을 넘는 작은따옴표 글은 빈칸에서 접는다.
    #[test]
    fn flow_long_single_quoted_folds_at_width() {
        let text = "긴 ".repeat(45);
        let folded = format!("'{}\n  {}'\n", "긴 ".repeat(41).trim_end(), "긴 ".repeat(4));
        assert_eq!(safe_dump_flow(&s(&text)), folded);
    }

    /// 빈 목록과 평범한 목록.
    #[test]
    fn flow_sequences_basic() {
        assert_eq!(safe_dump_flow(&Value::Seq(vec![])), "[]\n");
        assert_eq!(safe_dump_flow(&seq(&["ADR-0001", "ADR-0002"])), "[ADR-0001, ADR-0002]\n");
        assert_eq!(safe_dump_flow(&seq(&["T-0001", "yes", ""])), "[T-0001, 'yes', '']\n");
    }

    /// 흐름 문맥의 평범한 글 판정 — 쉼표·`:`·`#` 가 들면 따옴표, 가운데 빈칸은 그대로. 블록 기준이면 `c,d` 가 따옴표 없이 나간다.
    #[test]
    fn flow_plain_allowance_uses_flow_context() {
        assert_eq!(safe_dump_flow(&seq(&["a b", "c,d"])), "[a b, 'c,d']\n");
        assert_eq!(safe_dump_flow(&seq(&["a:b"])), "['a:b']\n");
        assert_eq!(safe_dump_flow(&seq(&["#x"])), "['#x']\n");
        assert_eq!(safe_dump_flow(&seq(&["**/x.py", "src/**"])), "['**/x.py', src/**]\n");
    }

    /// 열이 80 을 넘으면 다음 항목 앞에서 줄을 바꿔 두 칸 들여쓴다(ID 11개).
    #[test]
    fn flow_sequence_wraps_items_past_width() {
        let ids: Vec<String> = (1..=11).map(|n| format!("ADR-{n:04}")).collect();
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        assert_eq!(
            safe_dump_flow(&seq(&refs)),
            "[ADR-0001, ADR-0002, ADR-0003, ADR-0004, ADR-0005, ADR-0006, ADR-0007, ADR-0008, ADR-0009,\n  ADR-0010, ADR-0011]\n"
        );
    }

    /// 목록 안의 긴 글은 목록 들여쓰기 위에 두 칸 더 들여 접는다.
    #[test]
    fn flow_long_item_folds_inside_sequence() {
        let text = "긴 ".repeat(45);
        let expected = format!("['{}\n    {}']\n", "긴 ".repeat(40).trim_end(), "긴 ".repeat(5));
        assert_eq!(safe_dump_flow(&seq(&[&text])), expected);
    }

    /// 매핑과 중첩 컬렉션도 흐름 표기다.
    #[test]
    fn flow_mapping_and_nested() {
        let value = Value::Map(vec![(s("a"), Value::Seq(vec![Value::Int(1), s("x")])), (s("b"), Value::Map(vec![]))]);
        assert_eq!(safe_dump_flow(&value), "{a: [1, x], b: {}}\n");
        let nested = Value::Seq(vec![Value::Seq(vec![Value::Int(1), Value::Int(2)]), Value::Map(vec![(s("k"), s("v"))])]);
        assert_eq!(safe_dump_flow(&nested), "[[1, 2], {k: v}]\n");
    }

    /// 128자를 넘는 키는 `? 키` 와 줄 바꾼 `: 값` 이다.
    #[test]
    fn flow_mapping_long_key_uses_explicit_entry() {
        let key = "k".repeat(130);
        assert_eq!(safe_dump_flow(&Value::Map(vec![(s(&key), Value::Int(1))])), format!("{{? {key}\n  : 1}}\n"));
    }
}
