//! `yaml.safe_load` 대응 — yaml-rust2 이벤트를 PyYAML `SafeConstructor` 규칙으로 값으로 만든다.

use super::resolve::{resolve_plain, ImplicitTag};
use super::{py_key_eq, DateTime, Value};
use regex::Regex;
use std::fmt;
use std::sync::OnceLock;
use yaml_rust2::parser::{Event, Parser};
use yaml_rust2::scanner::TScalarStyle;

/// 읽기 실패. `kind` 는 파이썬 예외 이름 자리에 쓴다(`ScannerError`·`ConstructorError` 등).
#[derive(Debug, Clone, PartialEq)]
pub struct LoadError {
    pub kind: &'static str,
    pub message: String,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for LoadError {}

fn err(kind: &'static str, message: impl Into<String>) -> LoadError {
    LoadError { kind, message: message.into() }
}

enum Frame {
    Seq(Vec<Value>),
    Map(Vec<(Value, Value)>, Option<Value>),
}

/// `yaml.safe_load(text)` — 문서가 없으면 `Value::Null`, 둘 이상이면 오류.
pub fn safe_load(text: &str) -> Result<Value, LoadError> {
    safe_load_with_text(text, &[])
}

/// `safe_load` 와 같되, 맨 바깥 매핑의 `text_keys` 칸은 적은 글 그대로다. 따옴표 없는 `123456789`, `012345678` 도 수로 읽지 않는다. 빈 값은 그대로 없음이다.
pub fn safe_load_with_text(text: &str, text_keys: &[&str]) -> Result<Value, LoadError> {
    let mut parser = Parser::new_from_str(text);
    let mut stack: Vec<Frame> = Vec::new();
    let mut documents: Vec<Value> = Vec::new();
    let mut current: Option<Value> = None;
    loop {
        let (event, mark) = parser
            .next_token()
            .map_err(|e| err("YAML 오류", e.to_string()))?;
        let completed: Option<Value> = match event {
            Event::StreamStart | Event::Nothing => None,
            Event::StreamEnd => break,
            Event::DocumentStart => {
                current = None;
                None
            }
            Event::DocumentEnd => {
                documents.push(current.take().unwrap_or(Value::Null));
                None
            }
            Event::Alias(_) => {
                return Err(err(
                    "YAML 오류",
                    format!(
                        "별칭(*alias)은 지원하지 않는다 (line {} column {})",
                        mark.line(),
                        mark.col() + 1
                    ),
                ))
            }
            Event::Scalar(value, style, _anchor, tag) => {
                if tag.is_some() {
                    return Err(err(
                        "YAML 오류",
                        format!(
                            "명시 태그는 지원하지 않는다 (line {} column {})",
                            mark.line(),
                            mark.col() + 1
                        ),
                    ));
                }
                let as_text = match stack.as_slice() {
                    [Frame::Map(_, Some(Value::Str(key)))] => text_keys.contains(&key.as_str()) && resolve_plain(&value) != ImplicitTag::Null,
                    _ => false,
                };
                Some(if as_text { Value::Str(value) } else { construct_scalar(&value, style)? })
            }
            Event::SequenceStart(_, tag) | Event::MappingStart(_, tag) if tag.is_some() => {
                return Err(err("YAML 오류", "명시 태그는 지원하지 않는다"));
            }
            Event::SequenceStart(..) => {
                stack.push(Frame::Seq(Vec::new()));
                None
            }
            Event::MappingStart(..) => {
                stack.push(Frame::Map(Vec::new(), None));
                None
            }
            Event::SequenceEnd => match stack.pop() {
                Some(Frame::Seq(items)) => Some(Value::Seq(items)),
                _ => return Err(err("YAML 오류", "시퀀스 끝이 맞지 않는다")),
            },
            Event::MappingEnd => match stack.pop() {
                Some(Frame::Map(entries, None)) => Some(Value::Map(entries)),
                _ => return Err(err("YAML 오류", "매핑 끝이 맞지 않는다")),
            },
        };
        if let Some(value) = completed {
            match stack.last_mut() {
                None => current = Some(value),
                Some(Frame::Seq(items)) => items.push(value),
                Some(Frame::Map(entries, pending_key)) => match pending_key.take() {
                    None => {
                        if matches!(value, Value::Seq(_) | Value::Map(_)) {
                            return Err(err(
                                "YAML 오류",
                                "while constructing a mapping found unhashable key",
                            ));
                        }
                        *pending_key = Some(value);
                    }
                    Some(key) => {
                        // 파이썬 dict 대입: 같은 키면 첫 자리 유지, 값만 교체.
                        if let Some(slot) = entries.iter_mut().find(|(k, _)| py_key_eq(k, &key)) {
                            slot.1 = value;
                        } else {
                            entries.push((key, value));
                        }
                    }
                },
            }
        }
    }
    match documents.len() {
        0 => Ok(Value::Null),
        1 => Ok(documents.pop().unwrap()),
        _ => Err(err("YAML 오류", "expected a single document in the stream")),
    }
}

fn construct_scalar(value: &str, style: TScalarStyle) -> Result<Value, LoadError> {
    if style != TScalarStyle::Plain {
        return Ok(Value::Str(value.to_string()));
    }
    match resolve_plain(value) {
        ImplicitTag::Str => Ok(Value::Str(value.to_string())),
        ImplicitTag::Null => Ok(Value::Null),
        ImplicitTag::Bool => Ok(Value::Bool(matches!(
            value.trim_end_matches('\n').to_ascii_lowercase().as_str(),
            "yes" | "true" | "on"
        ))),
        ImplicitTag::Int => construct_int(value),
        ImplicitTag::Float => Ok(Value::Float(construct_float(value))),
        ImplicitTag::Timestamp => construct_timestamp(value),
        ImplicitTag::Merge => Err(err("YAML 오류", "merge 키(<<)는 지원하지 않는다")),
        ImplicitTag::Value | ImplicitTag::Yaml => Err(err(
            "YAML 오류",
            format!(
                "could not determine a constructor for the tag 'tag:yaml.org,2002:{}'",
                resolve_plain(value).suffix()
            ),
        )),
    }
}

fn construct_int(raw: &str) -> Result<Value, LoadError> {
    let mut value: String = raw.replace('_', "");
    let mut sign: i64 = 1;
    if value.starts_with('-') {
        sign = -1;
    }
    if value.starts_with(['+', '-']) {
        value.remove(0);
    }
    let overflow = || err("YAML 오류", format!("정수 범위를 넘는다: {raw}"));
    let parsed: i64 = if value == "0" {
        0
    } else if let Some(bin) = value.strip_prefix("0b") {
        i64::from_str_radix(bin, 2).map_err(|_| overflow())?
    } else if let Some(hex) = value.strip_prefix("0x") {
        i64::from_str_radix(hex, 16).map_err(|_| overflow())?
    } else if value.starts_with('0') {
        i64::from_str_radix(&value, 8).map_err(|_| overflow())?
    } else if value.contains(':') {
        let mut total: i64 = 0;
        let mut base: i64 = 1;
        for part in value.split(':').rev() {
            let digit: i64 = part.parse().map_err(|_| overflow())?;
            total = total
                .checked_add(digit.checked_mul(base).ok_or_else(overflow)?)
                .ok_or_else(overflow)?;
            base = base.checked_mul(60).ok_or_else(overflow)?;
        }
        total
    } else {
        value.parse().map_err(|_| overflow())?
    };
    Ok(Value::Int(sign * parsed))
}

fn construct_float(raw: &str) -> f64 {
    let mut value = raw.replace('_', "").to_lowercase();
    let mut sign = 1.0;
    if value.starts_with('-') {
        sign = -1.0;
    }
    if value.starts_with(['+', '-']) {
        value.remove(0);
    }
    if value == ".inf" {
        sign * f64::INFINITY
    } else if value == ".nan" {
        f64::NAN
    } else if value.contains(':') {
        let mut total = 0.0;
        let mut base = 1.0;
        for part in value.split(':').rev() {
            total += py_float(part) * base;
            base *= 60.0;
        }
        sign * total
    } else {
        sign * py_float(&value)
    }
}

/// 파이썬 `float(s)` — `1.` 처럼 소수부가 빈 표기도 받는다.
fn py_float(s: &str) -> f64 {
    let fixed = if s.ends_with('.') { format!("{s}0") } else { s.to_string() };
    let fixed = fixed.replace(".e", ".0e");
    fixed.parse().unwrap_or(f64::NAN)
}

fn timestamp_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(?P<year>[0-9][0-9][0-9][0-9])-(?P<month>[0-9][0-9]?)-(?P<day>[0-9][0-9]?)(?:(?:[Tt]|[ \t]+)(?P<hour>[0-9][0-9]?):(?P<minute>[0-9][0-9]):(?P<second>[0-9][0-9])(?:\.(?P<fraction>[0-9]*))?(?:[ \t]*(?P<tz>Z|(?P<tz_sign>[-+])(?P<tz_hour>[0-9][0-9]?)(?::(?P<tz_minute>[0-9][0-9]))?))?)?$",
        )
        .unwrap()
    })
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => 0,
    }
}

fn construct_timestamp(raw: &str) -> Result<Value, LoadError> {
    let text = raw.strip_suffix('\n').unwrap_or(raw);
    let caps = timestamp_re()
        .captures(text)
        .ok_or_else(|| err("YAML 오류", format!("timestamp 형식이 아니다: {raw}")))?;
    let num = |name: &str| caps.name(name).map(|m| m.as_str().parse::<u32>().unwrap_or(0));
    let year = num("year").unwrap() as i32;
    let month = num("month").unwrap();
    let day = num("day").unwrap();
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) || year < 1 {
        return Err(err("값 오류", "day is out of range for month"));
    }
    let Some(hour) = num("hour") else {
        return Ok(Value::Date { year, month, day });
    };
    let minute = num("minute").unwrap();
    let second = num("second").unwrap();
    if hour > 23 || minute > 59 || second > 59 {
        return Err(err("값 오류", "시각 값이 범위를 넘는다"));
    }
    let mut microsecond = 0;
    if let Some(fraction) = caps.name("fraction").map(|m| m.as_str()).filter(|f| !f.is_empty()) {
        let mut digits: String = fraction.chars().take(6).collect();
        while digits.len() < 6 {
            digits.push('0');
        }
        microsecond = digits.parse().unwrap_or(0);
    }
    let tz_offset_minutes = if let Some(sign) = caps.name("tz_sign") {
        let hours = num("tz_hour").unwrap() as i32;
        let minutes = num("tz_minute").unwrap_or(0) as i32;
        let delta = hours * 60 + minutes;
        Some(if sign.as_str() == "-" { -delta } else { delta })
    } else if caps.name("tz").is_some() {
        Some(0)
    } else {
        None
    };
    Ok(Value::DateTime(DateTime {
        year,
        month,
        day,
        hour,
        minute,
        second,
        microsecond,
        tz_offset_minutes,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_ticket_frontmatter_types() {
        let v = safe_load(
            "id: T-0001\ncreated: '2026-06-13'\nclaimed_by:\ndepends_on: []\nbudget:\n  fix: 1\ntags:\n- a\n- 2026\n",
        )
        .unwrap();
        assert_eq!(v.get("id"), Some(&Value::Str("T-0001".into())));
        assert_eq!(v.get("created"), Some(&Value::Str("2026-06-13".into())));
        assert_eq!(v.get("claimed_by"), Some(&Value::Null));
        assert_eq!(v.get("depends_on"), Some(&Value::Seq(vec![])));
        assert_eq!(
            v.get("budget"),
            Some(&Value::Map(vec![(Value::Str("fix".into()), Value::Int(1))]))
        );
        assert_eq!(
            v.get("tags"),
            Some(&Value::Seq(vec![Value::Str("a".into()), Value::Int(2026)]))
        );
    }

    /// 정한 칸은 어떤 꼴이든 적은 글이다. 안쪽 매핑과 다른 칸은 그대로이고, 빈 값은 없음이다.
    #[test]
    fn named_keys_keep_the_written_text() {
        let read = |written: &str| safe_load_with_text(&format!("at: {written}\n"), &["at"]).unwrap().get("at").cloned();
        for (written, text) in [
            ("123456789", "123456789"),
            ("012345678", "012345678"),
            ("012345670", "012345670"),
            ("000000000", "000000000"),
            ("1234e5678", "1234e5678"),
            ("12e45678", "12e45678"),
            ("1.2e+10", "1.2e+10"),
            ("0x1234567", "0x1234567"),
            ("1234_5678", "1234_5678"),
            ("2026-01-02", "2026-01-02"),
            ("no", "no"),
            ("\"012345678\"", "012345678"),
            ("'1234e5678'", "1234e5678"),
            ("012345678  # 확인함", "012345678"),
            ("''", ""),
        ] {
            assert_eq!(read(written), Some(Value::Str(text.into())), "{written}");
        }
        assert_eq!([read(""), read("~"), read("null")], [const { Some(Value::Null) }; 3]);
        let nested = safe_load_with_text("other: 012\nin:\n  at: 012\nat: [012]\n", &["at"]).unwrap();
        assert_eq!([nested.get("other"), nested.get("in").unwrap().get("at"), nested.get("at")], [Some(&Value::Int(10)), Some(&Value::Int(10)), Some(&Value::Seq(vec![Value::Int(10)]))]);
    }

    #[test]
    fn loads_yaml11_scalars() {
        let v = safe_load("a: yes\nb: 0o7\nc: 010\nd: 2026-01-02\ne: 1:30\nf: ~\n").unwrap();
        assert_eq!(v.get("a"), Some(&Value::Bool(true)));
        assert_eq!(v.get("b"), Some(&Value::Str("0o7".into())));
        assert_eq!(v.get("c"), Some(&Value::Int(8)));
        assert_eq!(v.get("d"), Some(&Value::Date { year: 2026, month: 1, day: 2 }));
        assert_eq!(v.get("e"), Some(&Value::Int(90)));
        assert_eq!(v.get("f"), Some(&Value::Null));
    }

    #[test]
    fn duplicate_key_keeps_first_position() {
        let v = safe_load("a: 1\nb: 2\na: 3\n").unwrap();
        assert_eq!(
            v,
            Value::Map(vec![
                (Value::Str("a".into()), Value::Int(3)),
                (Value::Str("b".into()), Value::Int(2)),
            ])
        );
    }

    #[test]
    fn empty_document_is_null_and_two_documents_fail() {
        assert_eq!(safe_load("").unwrap(), Value::Null);
        assert_eq!(safe_load("# only comment\n").unwrap(), Value::Null);
        assert!(safe_load("a: 1\n---\nb: 2\n").is_err());
    }
}
