//! 파이썬 `repr()`·`str()` 표기 — 오류 문구와 목록 출력이 파이썬 값 표기를 그대로 싣는다.

use crate::pyyaml::{py_float_repr, Value};

/// `str.isprintable()` 근사 — 유니코드 데이터베이스 없이 Cc·Zs·Zl·Zp·흔한 Cf·사용자 영역·비문자를 거른다.
/// 미할당 코드 포인트(Cn)는 구별하지 못한다(알려진 근사).
pub fn py_isprintable(c: char) -> bool {
    let u = c as u32;
    if c == ' ' {
        return true;
    }
    if u < 0x20 || (0x7f..=0xa0).contains(&u) {
        return false;
    }
    !matches!(
        u,
        0xad | 0x600..=0x605 | 0x61c | 0x6dd | 0x70f | 0x1680 | 0x180e | 0x2000..=0x200f
            | 0x2028..=0x202f | 0x205f..=0x2064 | 0x2066..=0x206f | 0x3000 | 0xd800..=0xf8ff
            | 0xfeff | 0xfff9..=0xfffb | 0xfffe | 0xffff | 0xf0000..=0x10ffff
    )
}

/// `repr(str)`.
pub fn py_repr_str(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for c in s.chars() {
        match c {
            c if c == quote || c == '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if (c as u32) < 0x7f => out.push(c),
            c if py_isprintable(c) => out.push(c),
            c if (c as u32) <= 0xff => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if (c as u32) <= 0xffff => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push_str(&format!("\\U{:08x}", c as u32)),
        }
    }
    out.push(quote);
    out
}

/// `repr(list_of_str)` — `['a', 'b']`.
pub fn py_repr_str_list<S: AsRef<str>>(items: &[S]) -> String {
    let inner: Vec<String> = items.iter().map(|s| py_repr_str(s.as_ref())).collect();
    format!("[{}]", inner.join(", "))
}

/// `repr(value)` — YAML 로 읽은 값.
pub fn py_repr(v: &Value) -> String {
    match v {
        Value::Str(s) => py_repr_str(s),
        Value::Seq(items) => format!("[{}]", items.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Map(entries) => format!(
            "{{{}}}",
            entries
                .iter()
                .map(|(k, x)| format!("{}: {}", py_repr(k), py_repr(x)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Date { year, month, day } => format!("datetime.date({year}, {month}, {day})"),
        Value::DateTime(dt) => py_repr_datetime(dt),
        other => py_str(other),
    }
}

/// 하루의 초.
const SECONDS_PER_DAY: i64 = 86_400;

/// `repr(datetime.datetime)` — 초·마이크로초는 0 이 아닐 때만(마이크로초가 있으면 초도) 적는다. 시간대는 PyYAML 이
/// 만드는 `datetime.timezone` 이다(차이 0 은 `datetime.timezone.utc`, 그 밖은 `timedelta` 의 정규형 days·seconds).
fn py_repr_datetime(dt: &crate::pyyaml::DateTime) -> String {
    let mut fields = vec![
        dt.year.to_string(),
        dt.month.to_string(),
        dt.day.to_string(),
        dt.hour.to_string(),
        dt.minute.to_string(),
    ];
    if dt.second != 0 || dt.microsecond != 0 {
        fields.push(dt.second.to_string());
    }
    if dt.microsecond != 0 {
        fields.push(dt.microsecond.to_string());
    }
    match dt.tz_offset_minutes {
        None => {}
        Some(0) => fields.push("tzinfo=datetime.timezone.utc".into()),
        Some(minutes) => {
            let total = i64::from(minutes) * 60;
            let (days, seconds) = (total.div_euclid(SECONDS_PER_DAY), total.rem_euclid(SECONDS_PER_DAY));
            let mut delta = Vec::new();
            if days != 0 {
                delta.push(format!("days={days}"));
            }
            if seconds != 0 {
                delta.push(format!("seconds={seconds}"));
            }
            fields.push(format!("tzinfo=datetime.timezone(datetime.timedelta({}))", delta.join(", ")));
        }
    }
    format!("datetime.datetime({})", fields.join(", "))
}

/// `str(value)`.
pub fn py_str(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(b) => (if *b { "True" } else { "False" }).into(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) if f.is_nan() => "nan".into(),
        Value::Float(f) if f.is_infinite() => (if *f > 0.0 { "inf" } else { "-inf" }).into(),
        Value::Float(f) => py_float_repr(*f),
        Value::Str(s) => s.clone(),
        Value::Date { year, month, day } => format!("{year:04}-{month:02}-{day:02}"),
        Value::DateTime(dt) => {
            let mut s = format!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second
            );
            if dt.microsecond != 0 {
                s.push_str(&format!(".{:06}", dt.microsecond));
            }
            if let Some(off) = dt.tz_offset_minutes {
                let a = off.unsigned_abs();
                s.push_str(&format!("{}{:02}:{:02}", if off < 0 { '-' } else { '+' }, a / 60, a % 60));
            }
            s
        }
        Value::Seq(_) | Value::Map(_) => py_repr(v),
    }
}

/// 파이썬 `int(str)` 의 10진 정수 읽기 — 앞뒤 공백, 부호 하나, 숫자 사이 밑줄 하나씩을 받는다.
/// ASCII 숫자만 읽는다(파이썬은 전각 숫자 등 유니코드 10진 숫자도 받는다). `i64` 를 넘으면 읽지 못한 값이다.
pub fn py_int(s: &str) -> Option<i64> {
    let text = py_strip(s);
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'+') => (false, &text[1..]),
        Some(b'-') => (true, &text[1..]),
        _ => (false, text),
    };
    let well_formed = !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit() || b == b'_')
        && !digits.starts_with('_')
        && !digits.ends_with('_')
        && !digits.contains("__");
    if !well_formed {
        return None;
    }
    let joined: String = digits.chars().filter(|c| *c != '_').collect();
    let signed = if negative { format!("-{joined}") } else { joined };
    signed.parse().ok()
}

/// 파이썬 `float(str)` 의 10진 실수 읽기 — 앞뒤 공백, 부호, 소수점·지수, 숫자 사이 밑줄 하나씩, `inf`·`infinity`·`nan`
/// (대소문자 무시)을 받는다. ASCII 만 읽는다(파이썬은 유니코드 10진 숫자도 받는다, `py_int` 와 같은 범위). 넘치는 지수는
/// 파이썬처럼 무한대다.
pub fn py_float(s: &str) -> Option<f64> {
    let text = py_strip(s);
    if !text.is_ascii() {
        return None;
    }
    let bytes = text.as_bytes();
    let underscores_between_digits = bytes.iter().enumerate().all(|(index, byte)| {
        *byte != b'_'
            || (index > 0
                && bytes[index - 1].is_ascii_digit()
                && bytes.get(index + 1).is_some_and(u8::is_ascii_digit))
    });
    if !underscores_between_digits {
        return None;
    }
    let joined: String = text.chars().filter(|c| *c != '_').collect();
    joined.parse().ok()
}

/// 파이썬 `str.isspace()` 글자 — `rstrip()`·`strip()` 이 떼는 집합.
pub fn py_isspace(c: char) -> bool {
    matches!(
        c as u32,
        0x09..=0x0d | 0x1c..=0x20 | 0x85 | 0xa0 | 0x1680 | 0x2000..=0x200a | 0x2028 | 0x2029 | 0x202f
            | 0x205f | 0x3000
    )
}

pub fn py_rstrip(s: &str) -> &str {
    s.trim_end_matches(py_isspace)
}

pub fn py_strip(s: &str) -> &str {
    s.trim_matches(py_isspace)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repr_matches_python() {
        assert_eq!(py_repr_str("a"), "'a'");
        assert_eq!(py_repr_str("it's"), "\"it's\"");
        assert_eq!(py_repr_str("a'b\"c"), "'a\\'b\"c'");
        assert_eq!(py_repr_str("가\n\t\u{7f}\u{a0}"), "'가\\n\\t\\x7f\\xa0'");
        assert_eq!(py_repr_str_list(&["b", "c"]), "['b', 'c']");
        assert_eq!(py_repr_str_list::<&str>(&[]), "[]");
    }

    /// `repr(yaml.safe_load(...))` 의 datetime(CPython 3.12, PyYAML 6). 목록 안의 datetime 도 repr 이다(`str(list)`).
    #[test]
    fn datetime_repr_matches_python() {
        use crate::pyyaml::safe_load;
        let cases = [
            ("2026-01-01 10:00:00", "datetime.datetime(2026, 1, 1, 10, 0)"),
            ("2026-01-01 10:00:05", "datetime.datetime(2026, 1, 1, 10, 0, 5)"),
            ("2026-01-01T10:00:00.5", "datetime.datetime(2026, 1, 1, 10, 0, 0, 500000)"),
            ("2026-01-01 10:00:00Z", "datetime.datetime(2026, 1, 1, 10, 0, tzinfo=datetime.timezone.utc)"),
            ("2026-01-01 10:00:00+00:00", "datetime.datetime(2026, 1, 1, 10, 0, tzinfo=datetime.timezone.utc)"),
            (
                "2026-01-01 10:00:00+09:00",
                "datetime.datetime(2026, 1, 1, 10, 0, tzinfo=datetime.timezone(datetime.timedelta(seconds=32400)))",
            ),
            (
                "2026-01-01 10:00:00-05:30",
                "datetime.datetime(2026, 1, 1, 10, 0, tzinfo=datetime.timezone(datetime.timedelta(days=-1, seconds=66600)))",
            ),
            (
                "2026-01-01 10:00:00.000001-00:00",
                "datetime.datetime(2026, 1, 1, 10, 0, 0, 1, tzinfo=datetime.timezone.utc)",
            ),
            (
                "2026-01-01 00:00:00 +1",
                "datetime.datetime(2026, 1, 1, 0, 0, tzinfo=datetime.timezone(datetime.timedelta(seconds=3600)))",
            ),
        ];
        for (text, want) in cases {
            let value = safe_load(&format!("a: {text}")).unwrap();
            let value = value.get("a").unwrap();
            assert_eq!(py_repr(value), want, "{text}");
            assert_eq!(py_str(&Value::Seq(vec![value.clone()])), format!("[{want}]"));
        }
        // str 은 그대로다.
        let value = safe_load("a: 2026-01-01 10:00:00+09:00").unwrap();
        assert_eq!(py_str(value.get("a").unwrap()), "2026-01-01 10:00:00+09:00");
    }

    #[test]
    fn py_int_follows_python_int() {
        // 기대값은 CPython 3.12 `int(s)` 이고 None 은 ValueError 다.
        let cases: [(&str, Option<i64>); 17] = [
            ("+5", Some(5)),
            ("-3", Some(-3)),
            ("1_000", Some(1000)),
            ("1_0", Some(10)),
            ("_1", None),
            ("1__0", None),
            ("1_", None),
            ("+-5", None),
            ("-", None),
            ("", None),
            (" 45\n", Some(45)),
            ("010", Some(10)),
            ("-0", Some(0)),
            ("0x10", None),
            ("1 0", None),
            ("abc", None),
            ("+_1", None),
        ];
        for (text, want) in cases {
            assert_eq!(py_int(text), want, "{text:?}");
        }
        // git_freshness 가 읽던 값.
        assert_eq!(py_int("3"), Some(3));
        assert_eq!(py_int("x"), None);
    }

    #[test]
    fn py_float_follows_python_float() {
        // 기대값은 CPython 3.12 `float(s)` 이고 None 은 ValueError 다.
        let cases: [(&str, Option<f64>); 24] = [
            ("1.5", Some(1.5)),
            (" 90\n", Some(90.0)),
            ("\u{3000}7\u{a0}", Some(7.0)),
            ("+2", Some(2.0)),
            ("-0.5", Some(-0.5)),
            ("1_000.5", Some(1000.5)),
            ("1e1_0", Some(1e10)),
            ("1_0e2", Some(1000.0)),
            (".5", Some(0.5)),
            ("5.", Some(5.0)),
            ("1E+3", Some(1000.0)),
            ("_1", None),
            ("1_", None),
            ("1__0", None),
            ("1._5", None),
            ("1_.5", None),
            ("", None),
            ("abc", None),
            ("0x10", None),
            ("1 0", None),
            ("\u{663}", None), // 파이썬은 3.0(아랍 숫자). ASCII 범위만 읽는 알려진 차이
            ("1e400", Some(f64::INFINITY)),
            ("-InFinity", Some(f64::NEG_INFINITY)),
            ("iNF", Some(f64::INFINITY)),
        ];
        for (text, want) in cases {
            assert_eq!(py_float(text), want, "{text:?}");
        }
        assert!(py_float("nan").is_some_and(f64::is_nan));
        assert!(py_float(" -NaN ").is_some_and(f64::is_nan));
        assert_eq!(py_float("."), None);
        assert_eq!(py_float("e5"), None);
    }
}

/// 파이썬 `str.splitlines(keepends)` — `\n`·`\r`·`\r\n`·`\v`·`\f`·`\x1c`~`\x1e`·NEL·LS·PS 에서 자른다.
pub fn py_splitlines(text: &str, keepends: bool) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes: Vec<(usize, char)> = text.char_indices().collect();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let (pos, c) = bytes[i];
        let is_break = matches!(c, '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}');
        if is_break {
            let mut end = pos + c.len_utf8();
            if c == '\r' && bytes.get(i + 1).is_some_and(|(_, n)| *n == '\n') {
                end += 1;
                i += 1;
            }
            out.push(if keepends { &text[start..end] } else { &text[start..pos] });
            start = end;
        }
        i += 1;
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// 파이썬 `str.lstrip()`.
pub fn py_lstrip(s: &str) -> &str {
    s.trim_start_matches(py_isspace)
}
