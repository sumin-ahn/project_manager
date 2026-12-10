//! 파이썬 `datetime.date` 의 읽기 — `date.fromisoformat` (CPython 3.12 C 판 `_datetimemodule.c`).

/// `datetime.date` 값. 순서는 (연, 월, 일)이다.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PyDate {
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

/// `MINYEAR`·`MAXYEAR`.
const MIN_YEAR: i32 = 1;
const MAX_YEAR: i32 = 9999;
/// `date.fromisoformat` 이 받는 UTF-8 바이트 길이(`YYYYWww`, `YYYYMMDD`·`YYYY-Www`·`YYYYWwwD`, `YYYY-MM-DD`·`YYYY-Www-D`).
const ACCEPTED_LENGTHS: [usize; 3] = [7, 8, 10];
/// ISO 주 수의 보통 상한(53 주는 그해가 53 주일 때만).
const LONG_ISO_WEEK: i32 = 53;
/// ISO 요일 범위(월 1 ~ 일 7).
const ISO_DAYS: std::ops::RangeInclusive<i32> = 1..=7;
/// 1월 1일의 요일 번호(월 0)가 이 값(목요일)이거나, 윤년이고 수요일이면 그해는 53 주다.
const THURSDAY: i32 = 3;
const WEDNESDAY: i32 = 2;
/// 해마다 앞선 달의 날 수 합(평년).
const DAYS_BEFORE_MONTH: [i32; 13] = [0, 0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
const DAYS_IN_MONTH: [u32; 13] = [0, 31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
/// 400 년·100 년·4 년의 날 수.
const DAYS_IN_400_YEARS: i32 = 146_097;
const DAYS_IN_100_YEARS: i32 = 36_524;
const DAYS_IN_4_YEARS: i32 = 1_461;

fn is_leap(year: i32) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in_month(year: i32, month: u32) -> u32 {
    if month == 2 && is_leap(year) { 29 } else { DAYS_IN_MONTH[month as usize] }
}

fn days_before_year(year: i32) -> i32 {
    let y = year - 1;
    y * 365 + y / 4 - y / 100 + y / 400
}

fn days_before_month(year: i32, month: u32) -> i32 {
    DAYS_BEFORE_MONTH[month as usize] + i32::from(month > 2 && is_leap(year))
}

/// 0001-01-01 이 1 인 날 번호.
fn ymd_to_ord(year: i32, month: u32, day: u32) -> i32 {
    days_before_year(year) + days_before_month(year, month) + day as i32
}

/// `ord_to_ymd` — 날 번호(1 이상)를 (연, 월, 일)로.
fn ord_to_ymd(ordinal: i32) -> (i32, u32, u32) {
    let ordinal = ordinal - 1;
    let n400 = ordinal / DAYS_IN_400_YEARS;
    let n = ordinal % DAYS_IN_400_YEARS;
    let n100 = n / DAYS_IN_100_YEARS;
    let n = n % DAYS_IN_100_YEARS;
    let n4 = n / DAYS_IN_4_YEARS;
    let n = n % DAYS_IN_4_YEARS;
    let n1 = n / 365;
    let n = n % 365;
    let year = n400 * 400 + 1 + n100 * 100 + n4 * 4 + n1;
    if n1 == 4 || n100 == 4 {
        return (year - 1, 12, 31);
    }
    let mut month = ((n + 50) >> 5) as u32;
    let mut preceding = days_before_month(year, month);
    if preceding > n {
        month -= 1;
        preceding -= days_in_month(year, month) as i32;
    }
    (year, month, (n - preceding + 1) as u32)
}

/// `iso_week1_monday` — 그해 ISO 1 주 월요일의 날 번호.
fn iso_week1_monday(year: i32) -> i32 {
    let first_day = ymd_to_ord(year, 1, 1);
    let first_weekday = (first_day + 6) % 7;
    let monday = first_day - first_weekday;
    if first_weekday > THURSDAY { monday + 7 } else { monday }
}

/// `iso_to_ymd` — 실패는 None.
fn iso_to_ymd(iso_year: i32, iso_week: i32, iso_day: i32) -> Option<(i32, u32, u32)> {
    if !(MIN_YEAR..=MAX_YEAR).contains(&iso_year) {
        return None;
    }
    if iso_week <= 0 || iso_week >= LONG_ISO_WEEK {
        let first_weekday = (ymd_to_ord(iso_year, 1, 1) + 6) % 7;
        let long_year = first_weekday == THURSDAY || (first_weekday == WEDNESDAY && is_leap(iso_year));
        if !(iso_week == LONG_ISO_WEEK && long_year) {
            return None;
        }
    }
    if !ISO_DAYS.contains(&iso_day) {
        return None;
    }
    Some(ord_to_ymd(iso_week1_monday(iso_year) + (iso_week - 1) * 7 + iso_day - 1))
}

/// `parse_digits` — `count` 개의 ASCII 숫자(모자라거나 숫자가 아니면 None). 바이트 끝은 C 의 NUL 과 같다.
fn parse_digits(bytes: &[u8], at: &mut usize, count: usize) -> Option<i32> {
    let mut value = 0i32;
    for _ in 0..count {
        let digit = bytes.get(*at).copied().filter(u8::is_ascii_digit)?;
        value = value * 10 + i32::from(digit - b'0');
        *at += 1;
    }
    Some(value)
}

/// `parse_isoformat_date` — 성공이면 (연, 월, 일). 날짜 범위 검사는 부르는 쪽이 한다.
fn parse_isoformat_date(bytes: &[u8]) -> Option<(i32, u32, u32)> {
    let mut at = 0usize;
    let year = parse_digits(bytes, &mut at, 4)?;
    let uses_separator = bytes.get(at) == Some(&b'-');
    if uses_separator {
        at += 1;
    }
    if bytes.get(at) == Some(&b'W') {
        at += 1;
        let week = parse_digits(bytes, &mut at, 2)?;
        let iso_day = if at < bytes.len() {
            if uses_separator {
                let separator = bytes.get(at).copied();
                at += 1;
                if separator != Some(b'-') {
                    return None;
                }
            }
            parse_digits(bytes, &mut at, 1)?
        } else {
            1
        };
        return iso_to_ymd(year, week, iso_day);
    }
    let month = parse_digits(bytes, &mut at, 2)?;
    if uses_separator {
        let separator = bytes.get(at).copied();
        at += 1;
        if separator != Some(b'-') {
            return None;
        }
    }
    let day = parse_digits(bytes, &mut at, 2)?;
    Some((year, month as u32, day as u32))
}

/// `datetime.date.fromisoformat(text)` (CPython 3.12 C 판). None 은 `ValueError` 다. 입력의 UTF-8 바이트 길이가 7·8·10 이
/// 아니면 거절하고, 형식 뒤에 남은 글자는 보지 않는다(`20260101xy` 는 2026-01-01).
pub fn date_fromisoformat(text: &str) -> Option<PyDate> {
    let bytes = text.as_bytes();
    if !ACCEPTED_LENGTHS.contains(&bytes.len()) {
        return None;
    }
    let (year, month, day) = parse_isoformat_date(bytes)?;
    let valid = (MIN_YEAR..=MAX_YEAR).contains(&year)
        && (1..=12).contains(&month)
        && day >= 1
        && day <= days_in_month(year, month);
    valid.then_some(PyDate { year, month, day })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: i32, month: u32, day: u32) -> Option<PyDate> {
        Some(PyDate { year, month, day })
    }

    /// 기대값은 CPython 3.12 `datetime.date.fromisoformat` 이다(None 은 ValueError).
    #[test]
    fn fromisoformat_follows_cpython_c_rules() {
        let cases: [(&str, Option<PyDate>); 30] = [
            ("2026-01-01", date(2026, 1, 1)),
            ("20260101", date(2026, 1, 1)),
            ("20260101xy", date(2026, 1, 1)),
            ("2026-1-1", None),
            ("2026-01-1", None),
            ("2026-01", None),
            ("2026011", None),
            ("2026W01", date(2025, 12, 29)),
            ("2026-W01", date(2025, 12, 29)),
            ("2026W011", date(2025, 12, 29)),
            ("2026-W01-3", date(2025, 12, 31)),
            ("2026W01x", None),
            ("2026-W011", None),
            ("2026-W01x1", None),
            ("2020-W53-7", date(2021, 1, 3)),
            ("2026-W53-1", date(2026, 12, 28)),
            ("2025-W53-1", None),
            ("2026-W00-1", None),
            ("2026-W01-8", None),
            ("2026-W01-0", None),
            ("0000-01-01", None),
            ("9999-12-31", date(9999, 12, 31)),
            ("9999-W52-6", None),
            ("2024-02-29", date(2024, 2, 29)),
            ("2023-02-29", None),
            ("1900-02-29", None),
            ("2026-13-01", None),
            ("２０２６-01-01", None),
            ("2026-01-0가", None),
            ("가026-01-01", None),
        ];
        for (text, want) in cases {
            assert_eq!(date_fromisoformat(text), want, "{text:?}");
        }
        // 길이는 UTF-8 바이트다: 한글 3바이트 하나와 숫자 7개는 10바이트라 형식 검사까지 간다.
        assert_eq!(date_fromisoformat("2026010가"), None);
        // 2바이트 글자(U+017F)를 붙인 9글자 10바이트는 받아 앞 8자리로 읽는다(글자 수로 재면 9라 거절, Python 3.12 실측).
        assert_eq!(date_fromisoformat("20260101\u{17f}"), date(2026, 1, 1));
        assert_eq!(date_fromisoformat("2026-01-01 "), None);
        assert_eq!(date_fromisoformat(""), None);
        assert!(date(2026, 1, 2) > date(2026, 1, 1));
    }
}
