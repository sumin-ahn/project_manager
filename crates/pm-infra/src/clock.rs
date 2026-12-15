//! 현재 시각 (Python `infra/clock.py` 의 `now_utc`·`_now_local` 과 `date.today()`·UTC `%Y%m%d`).
//!
//! 시계는 순간(`now`)과 그 순간의 현지 오프셋(`local_offset`) 둘만 바꿔 끼우고, 글은 `iso_seconds` 한 곳에서 만든다.
//! 현지 오프셋은 Python 과 같은 OS 함수로 읽는다: Unix 는 `localtime_r` 의 `tm_gmtoff`, Windows 는 C 런타임
//! `_localtime64_s` 결과의 현지 벽시계에서 UTC 벽시계를 뺀 값이다. 그래서 프로세스 환경 `TZ` 를 읽는 방식도 Python 과 같다.

use pm_core::exit::EngineError;
use std::time::{SystemTime, UNIX_EPOCH};

const SECONDS_PER_DAY: i64 = 86_400;
const SECONDS_PER_HOUR: i64 = 3_600;
const SECONDS_PER_MINUTE: i64 = 60;
const MICROS_PER_SECOND: i128 = 1_000_000;
const NANOS_PER_MICRO: i128 = 1_000;
/// ISO 날짜 글(`YYYY-MM-DD`)의 길이.
const DATE_TEXT_LENGTH: usize = 10;

/// 1970-01-01 UTC 부터의 초(내림)와 그 아래 마이크로초(내림).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UtcInstant {
    pub secs: i64,
    pub micros: u32,
}

pub trait Clock {
    /// 지금 순간(시스템 시계).
    fn now(&self) -> UtcInstant;
    /// 그 순간의 현지 오프셋(초). Python 과 같은 OS 함수로 읽는다.
    fn local_offset(&self, at: UtcInstant) -> Result<i32, EngineError>;
}

/// 시스템 시계와 OS 현지 시간대.
pub struct SystemClock;

impl Clock for SystemClock {
    /// Python `datetime.now()` 처럼 시스템 시계를 마이크로초 내림으로 읽는다.
    fn now(&self) -> UtcInstant {
        let nanos: i128 = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(after) => after.as_nanos() as i128,
            Err(before) => -(before.duration().as_nanos() as i128),
        };
        let micros = nanos.div_euclid(NANOS_PER_MICRO);
        UtcInstant {
            secs: i64::try_from(micros.div_euclid(MICROS_PER_SECOND)).expect("시스템 시계가 i64 초 범위 안이다"),
            micros: u32::try_from(micros.rem_euclid(MICROS_PER_SECOND)).expect("백만 아래"),
        }
    }

    fn local_offset(&self, at: UtcInstant) -> Result<i32, EngineError> {
        os_local_offset(at.secs)
    }
}

/// `localtime_r(&t)` 의 `tm_gmtoff`. `libc` 를 부르는 자리는 이 함수 하나다.
#[cfg(unix)]
fn os_local_offset(secs: i64) -> Result<i32, EngineError> {
    let time = libc::time_t::try_from(secs)
        .map_err(|_| EngineError::new("OverflowError", format!("timestamp out of range for platform time_t: {secs}")))?;
    // SAFETY: `tm` 은 모든 칸이 정수·포인터인 C 구조체라 0 으로 채워도 된다.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: 두 포인터는 이 함수의 지역 값을 가리키고, `localtime_r` 은 `tm` 에만 쓴다.
    let result = unsafe { libc::localtime_r(&time, &mut tm) };
    if result.is_null() {
        return Err(EngineError::new("OSError", crate::fs::os_error_text(&std::io::Error::last_os_error())));
    }
    Ok(i32::try_from(tm.tm_gmtoff).expect("현지 오프셋은 i32 초 안이다(tzfile 오프셋은 32비트이고 glibc 는 TZ 규칙의 시를 24 로 자른다)"))
}

/// C 런타임 `_localtime64_s(&tm, &t)` 의 현지 벽시계에서 UTC 벽시계를 뺀 초(Python 이 쓰는 같은 함수).
#[cfg(windows)]
fn os_local_offset(secs: i64) -> Result<i32, EngineError> {
    /// C 런타임 `struct tm`(int 아홉).
    #[repr(C)]
    #[derive(Default)]
    struct Tm {
        sec: i32,
        min: i32,
        hour: i32,
        mday: i32,
        mon: i32,
        year: i32,
        wday: i32,
        yday: i32,
        isdst: i32,
    }
    extern "C" {
        fn _localtime64_s(tm: *mut Tm, time: *const i64) -> i32;
    }
    const TM_YEAR_BASE: i64 = 1900;
    let mut tm = Tm::default();
    // SAFETY: 두 포인터는 이 함수의 지역 값을 가리키고, `_localtime64_s` 는 `tm` 에만 쓴다.
    let errno = unsafe { _localtime64_s(&mut tm, &secs) };
    if errno != 0 {
        return Err(EngineError::new("OSError", format!("[Errno {errno}] _localtime64_s 가 시각을 바꾸지 못했다: {secs}")));
    }
    let month = u32::try_from(tm.mon + 1).expect("달은 1~12");
    let day = u32::try_from(tm.mday).expect("날은 1~31");
    let local = days_from_civil(i64::from(tm.year) + TM_YEAR_BASE, month, day) * SECONDS_PER_DAY
        + i64::from(tm.hour) * SECONDS_PER_HOUR
        + i64::from(tm.min) * SECONDS_PER_MINUTE
        + i64::from(tm.sec);
    Ok(i32::try_from(local - secs).expect("현지 오프셋은 i32 초 안이다(C 런타임의 _timezone 과 _dstbias 는 long 이다)"))
}

/// 1970-01-01 부터의 날 수 → (년, 월, 일). 그레고리력 그대로(Howard Hinnant `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = u32::try_from(day_of_year - (153 * month_index + 2) / 5 + 1).expect("날은 1~31");
    let month = u32::try_from(if month_index < 10 { month_index + 3 } else { month_index - 9 }).expect("달은 1~12");
    let year = year_of_era + era * 400;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// (년, 월, 일) → 1970-01-01 부터의 날 수(`civil_from_days` 의 역).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let month = i64::from(month);
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// 순간과 오프셋(초)의 시각 글 — Python `isoformat(timespec="seconds")`. 오프셋은 `+HH:MM`, 초가 있으면 `+HH:MM:SS`.
/// 날짜 글은 앞 10글자다.
pub fn iso_seconds(at: UtcInstant, offset: i32) -> String {
    let wall = at.secs + i64::from(offset);
    let (year, month, day) = civil_from_days(wall.div_euclid(SECONDS_PER_DAY));
    let in_day = wall.rem_euclid(SECONDS_PER_DAY);
    let sign = if offset < 0 { '-' } else { '+' };
    let magnitude = i64::from(offset).abs();
    let (hours, minutes, seconds) =
        (magnitude / SECONDS_PER_HOUR, magnitude % SECONDS_PER_HOUR / SECONDS_PER_MINUTE, magnitude % SECONDS_PER_MINUTE);
    let zone = if seconds == 0 { format!("{sign}{hours:02}:{minutes:02}") } else { format!("{sign}{hours:02}:{minutes:02}:{seconds:02}") };
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}{zone}",
        in_day / SECONDS_PER_HOUR,
        in_day % SECONDS_PER_HOUR / SECONDS_PER_MINUTE,
        in_day % SECONDS_PER_MINUTE
    )
}

/// `clock.now_utc()` — `datetime.now(timezone.utc).isoformat(timespec="seconds")`.
pub fn now_utc(clock: &dyn Clock) -> String {
    iso_seconds(clock.now(), 0)
}

/// `clock._now_local()` — `datetime.now().astimezone().isoformat(timespec="seconds")`. 오프셋의 크기가 하루 이상이면(TZ 규칙의
/// 시가 24 이상) Python `timezone` 처럼 `ValueError` 로 끝난다.
pub fn now_local(clock: &dyn Clock) -> Result<String, EngineError> {
    let now = clock.now();
    let offset = clock.local_offset(now)?;
    if i64::from(offset).abs() >= SECONDS_PER_DAY {
        return Err(EngineError::new(
            "ValueError",
            format!(
                "offset must be a timedelta strictly between -timedelta(hours=24) and timedelta(hours=24), not {}.",
                py_timedelta_repr(offset)
            ),
        ));
    }
    Ok(iso_seconds(now, offset))
}

/// Python `repr(timedelta(seconds=초))` — 날 수와 하루 안 초(0 이상)로 나누고 0 인 칸은 적지 않는다.
fn py_timedelta_repr(seconds: i32) -> String {
    let seconds = i64::from(seconds);
    let (days, rest) = (seconds.div_euclid(SECONDS_PER_DAY), seconds.rem_euclid(SECONDS_PER_DAY));
    let parts: Vec<String> =
        [("days", days), ("seconds", rest)].iter().filter(|(_, value)| *value != 0).map(|(name, value)| format!("{name}={value}")).collect();
    if parts.is_empty() { "datetime.timedelta(0)".to_string() } else { format!("datetime.timedelta({})", parts.join(", ")) }
}

/// `date.today().isoformat()`. Python `date.today` 는 `timezone` 을 만들지 않으므로 오프셋이 하루 이상이어도 날짜를 낸다.
pub fn today_local(clock: &dyn Clock) -> Result<String, EngineError> {
    let now = clock.now();
    let mut text = iso_seconds(now, clock.local_offset(now)?);
    text.truncate(DATE_TEXT_LENGTH);
    Ok(text)
}

/// `datetime.now().strftime("%Y%m%d_%H%M%S")` — 현지 벽시계의 날짜·시각 숫자(raw 파일 이름 토막). Python `datetime.now()` 는
/// `timezone` 을 만들지 않으므로 오프셋이 하루 이상이어도 글을 낸다(`today_local` 과 같다).
pub fn now_local_compact(clock: &dyn Clock) -> Result<String, EngineError> {
    let now = clock.now();
    let text = iso_seconds(now, clock.local_offset(now)?);
    // `YYYY-MM-DDTHH:MM:SS…` 앞 19글자에서 구분자를 뺀다.
    let (date, time) = (&text[..DATE_TEXT_LENGTH], &text[DATE_TEXT_LENGTH + 1..DATE_TEXT_LENGTH + 9]);
    Ok(format!("{}_{}", date.replace('-', ""), time.replace(':', "")))
}

/// 부트스트랩 머리 시각의 고정 오프셋(KST, +09:00). `TZ` 와 상관없다(5단계 초안 8.3).
const KST_OFFSET_SECONDS: i32 = 9 * 3_600;
/// `YYYY-MM-DDTHH:MM` 의 길이.
const MINUTE_TEXT_LENGTH: usize = 16;

/// Python `datetime.now(tz=clock.KST).strftime("%Y-%m-%d %H:%M KST")` — `2026-12-11 12:37 KST`.
pub fn kst_minute_text(clock: &dyn Clock) -> String {
    let text = iso_seconds(clock.now(), KST_OFFSET_SECONDS);
    format!("{} KST", text[..MINUTE_TEXT_LENGTH].replacen('T', " ", 1))
}

/// `datetime.now(timezone.utc).strftime("%Y%m%d")`.
pub fn utc_date_digits(clock: &dyn Clock) -> String {
    now_utc(clock)[..DATE_TEXT_LENGTH].replace('-', "")
}

// ── UTC 마이크로초 시각 글 (기록 쓰기) ─────────────────────────────────────

/// Python `datetime` 이 담는 가장 이른 순간(0001-01-01T00:00:00 UTC)의 1970 기준 초.
const DATETIME_MIN_SECS: i64 = -62_135_596_800;
/// Python `datetime` 이 담는 가장 늦은 초(9999-12-31T23:59:59 UTC)의 1970 기준 초.
const DATETIME_MAX_SECS: i64 = 253_402_300_799;

/// 날짜·시각 부분 `YYYY-MM-DDTHH:MM:SS`.
fn utc_wall_text(at: UtcInstant) -> String {
    let mut text = iso_seconds(at, 0);
    text.truncate("YYYY-MM-DDTHH:MM:SS".len());
    text
}

/// `datetime.astimezone(timezone.utc).isoformat(timespec="microseconds")` — 소수 여섯 자리와 `+00:00`(마이크로초가 0 이어도).
pub fn iso_utc_micros(at: UtcInstant) -> String {
    format!("{}.{:06}+00:00", utc_wall_text(at), at.micros)
}

/// `datetime.now(timezone.utc).isoformat()` — 마이크로초가 0 이면 소수가 없고, 아니면 여섯 자리다.
pub fn iso_utc_auto(at: UtcInstant) -> String {
    if at.micros == 0 {
        format!("{}+00:00", utc_wall_text(at))
    } else {
        iso_utc_micros(at)
    }
}

/// `datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%f")` — 구분자 없는 UTC 날짜·시각과 마이크로초 여섯 자리(압축 경계 ID).
pub fn utc_compact_micros(at: UtcInstant) -> String {
    format!("{}.{:06}", utc_wall_text(at).replace(['-', ':'], ""), at.micros)
}

/// writer 꼴 시각(`finish_rules::parse_utc_iso` 가 읽은 값)의 순간.
pub fn instant_of(stamp: &pm_core::finish_rules::UtcStamp) -> UtcInstant {
    let days = days_from_civil(i64::from(stamp.year), u32::from(stamp.month), u32::from(stamp.day));
    let secs = days * SECONDS_PER_DAY
        + i64::from(stamp.hour) * SECONDS_PER_HOUR
        + i64::from(stamp.minute) * SECONDS_PER_MINUTE
        + i64::from(stamp.second);
    UtcInstant { secs, micros: stamp.microsecond }
}

/// `datetime + timedelta(seconds=delta)` — Python `datetime` 범위(1~9999년) 밖이면 Python 과 같은 `OverflowError` 다.
pub(crate) fn shift_seconds(at: UtcInstant, delta: i64) -> Result<UtcInstant, EngineError> {
    match at.secs.checked_add(delta) {
        Some(secs) if (DATETIME_MIN_SECS..=DATETIME_MAX_SECS).contains(&secs) => Ok(UtcInstant { secs, micros: at.micros }),
        _ => Err(EngineError::new("OverflowError", "date value out of range")),
    }
}

/// 시험용 고정 UTC 시계(현지 오프셋 0).
#[cfg(test)]
pub(crate) struct FixedUtcClock(pub UtcInstant);

#[cfg(test)]
impl Clock for FixedUtcClock {
    fn now(&self) -> UtcInstant {
        self.0
    }
    fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 정해 둔 순간과 오프셋의 시계.
    struct FixedClock {
        at: UtcInstant,
        offset: i32,
    }

    impl Clock for FixedClock {
        fn now(&self) -> UtcInstant {
            self.at
        }
        fn local_offset(&self, at: UtcInstant) -> Result<i32, EngineError> {
            assert_eq!(at, self.at, "now 가 준 순간으로 오프셋을 묻는다");
            Ok(self.offset)
        }
    }

    /// 오프셋을 물으면 OS 오류로 끝나는 시계.
    struct FailingClock;

    impl Clock for FailingClock {
        fn now(&self) -> UtcInstant {
            UtcInstant { secs: 0, micros: 0 }
        }
        fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
            Err(EngineError::new("OSError", "[Errno 75] Value too large for defined data type"))
        }
    }

    fn at(secs: i64) -> UtcInstant {
        UtcInstant { secs, micros: 999_999 }
    }

    /// 기대 값은 Python `(datetime(1970, 1, 1, tzinfo=timezone.utc) + timedelta(seconds=t)).astimezone(timezone(timedelta(seconds=오프셋)))
    /// .isoformat(timespec="seconds")` 실측이다.
    #[test]
    fn iso_seconds_matches_python_fixed_values() {
        let cases = [
            (1_781_000_000, 0, "2026-06-09T10:13:20+00:00"),
            (1_781_000_000, 32_400, "2026-06-09T19:13:20+09:00"),
            (1_781_000_000, 19_815, "2026-06-09T15:43:35+05:30:15"),
            (1_781_000_000, -19_815, "2026-06-09T04:43:05-05:30:15"),
            (1_781_000_000, -18_000, "2026-06-09T05:13:20-05:00"),
            (0, -1, "1969-12-31T23:59:59-00:00:01"),
            (0, 0, "1970-01-01T00:00:00+00:00"),
            (-2_000_000_000, 30_472, "1906-08-17T04:54:32+08:27:52"),
            (1_798_761_599, 0, "2026-12-31T23:59:59+00:00"),
            (1_798_761_599, 1, "2027-01-01T00:00:00+00:00:01"),
            (1_798_779_600, -18_001, "2026-12-31T23:59:59-05:00:01"),
            (951_782_400, 0, "2000-02-29T00:00:00+00:00"),
            (4_107_542_399, 0, "2100-02-28T23:59:59+00:00"),
            (4_107_542_400, 0, "2100-03-01T00:00:00+00:00"),
            (32_503_680_000, -50_400, "2999-12-31T10:00:00-14:00"),
        ];
        for (secs, offset, text) in cases {
            assert_eq!(iso_seconds(at(secs), offset), text, "{secs} {offset}");
        }
        for days in [-719_162_i64, -1, 0, 1, 10_957, 47_482, 2_932_896] {
            let (year, month, day) = civil_from_days(days);
            assert_eq!(days_from_civil(year, month, day), days);
        }
    }

    #[test]
    fn clock_functions_use_the_given_instant_and_offset() {
        let clock = FixedClock { at: at(1_781_000_000), offset: 32_400 };
        assert_eq!(now_utc(&clock), "2026-06-09T10:13:20+00:00");
        assert_eq!(now_local(&clock).unwrap(), "2026-06-09T19:13:20+09:00");
        assert_eq!(today_local(&clock).unwrap(), "2026-06-09");
        assert_eq!(utc_date_digits(&clock), "20260609");
        // 현지 날짜와 UTC 날짜가 갈리는 순간(현지가 다음 날, 이전 날).
        let ahead = FixedClock { at: at(1_781_049_600 - 1), offset: 50_400 };
        assert_eq!((today_local(&ahead).unwrap(), utc_date_digits(&ahead)), ("2026-06-10".to_string(), "20260609".to_string()));
        let behind = FixedClock { at: at(1_781_049_600), offset: -3_600 };
        assert_eq!((today_local(&behind).unwrap(), utc_date_digits(&behind)), ("2026-06-09".to_string(), "20260610".to_string()));
        let error = now_local(&FailingClock).unwrap_err();
        assert_eq!(error.kind, "OSError");
        // 하루 경계의 오프셋. 기대 글은 두 OS 의 Python 3.12 `datetime.fromtimestamp(1781000000).astimezone()` 과
        // `date.fromtimestamp(1781000000)` 실측이다(TZ=XXX-23:59:59, XXX+23:59:59, XXX-24, XXX+24, XXX-24:30, XXX+24:00:01).
        let within = [(86_399, "2026-06-10T10:13:19+23:59:59"), (-86_399, "2026-06-08T10:13:21-23:59:59")];
        for (offset, text) in within {
            let clock = FixedClock { at: at(1_781_000_000), offset };
            assert_eq!(now_local(&clock).unwrap(), text);
            assert_eq!(today_local(&clock).unwrap(), &text[..DATE_TEXT_LENGTH]);
        }
        let beyond = [
            (86_400, "datetime.timedelta(days=1)", "2026-06-10"),
            (-86_400, "datetime.timedelta(days=-1)", "2026-06-08"),
            (88_200, "datetime.timedelta(days=1, seconds=1800)", "2026-06-10"),
            (-86_401, "datetime.timedelta(days=-2, seconds=86399)", "2026-06-08"),
        ];
        for (offset, delta, date) in beyond {
            let clock = FixedClock { at: at(1_781_000_000), offset };
            let error = now_local(&clock).unwrap_err();
            assert_eq!((error.kind, error.detail), ("ValueError".to_string(), format!(
                "offset must be a timedelta strictly between -timedelta(hours=24) and timedelta(hours=24), not {delta}."
            )));
            assert_eq!(today_local(&clock).unwrap(), date);
        }
        assert_eq!(today_local(&FailingClock).unwrap_err().kind, "OSError");
    }

    /// 부트스트랩 머리 시각은 현지 오프셋(`TZ`)을 묻지 않는 고정 KST 다(R5-04 3.5절, 측정 c16a·c16b). UTC+14·UTC-11 시계에서도 같다.
    #[test]
    fn kst_minute_text_ignores_the_local_offset() {
        for offset in [50_400, -39_600, 0] {
            let clock = FixedClock { at: at(1_796_960_220), offset };
            assert_eq!(kst_minute_text(&clock), "2026-12-11 12:37 KST");
        }
        assert_eq!(kst_minute_text(&FailingClock), "1970-01-01 09:00 KST");
    }

    /// 기대 글은 Python 3.12 `datetime.fromtimestamp(t, timezone.utc).isoformat(...)` 실측이다.
    /// `now_local_compact` — 현지 오프셋을 더한 벽시계(UTC 아님), 자리 수 고정, 날 경계를 넘는 오프셋.
    #[test]
    fn now_local_compact_uses_the_local_wall_clock() {
        let compact = |secs, offset| now_local_compact(&FixedClock { at: at(secs), offset }).unwrap();
        assert_eq!(compact(1_781_000_000, 0), "20260609_101320");
        assert_eq!(compact(1_781_000_000, 32_400), "20260609_191320");
        assert_eq!(compact(1_781_046_000, 32_400), "20260610_080000");
        assert_eq!(compact(0, -1), "19691231_235959");
        assert_eq!(compact(0, 90_000), "19700102_010000", "하루 이상의 오프셋도 글을 낸다");
        assert!(now_local_compact(&FailingClock).is_err());
    }

    #[test]
    fn utc_iso_micros_and_auto_follow_isoformat() {
        let t0 = UtcInstant { secs: 1_796_950_923, micros: 0 };
        let t1 = UtcInstant { secs: 1_796_950_924, micros: 500_000 };
        assert_eq!(iso_utc_micros(t0), "2026-12-11T01:02:03.000000+00:00");
        assert_eq!(iso_utc_micros(t1), "2026-12-11T01:02:04.500000+00:00");
        assert_eq!(iso_utc_auto(t0), "2026-12-11T01:02:03+00:00");
        assert_eq!(iso_utc_auto(t1), "2026-12-11T01:02:04.500000+00:00");
        assert_eq!(iso_utc_auto(UtcInstant { secs: 1_767_225_600, micros: 0 }), "2026-01-01T00:00:00+00:00");
        assert_eq!(iso_utc_micros(UtcInstant { secs: -62_135_596_800, micros: 7 }), "0001-01-01T00:00:00.000007+00:00");
        assert_eq!(shift_seconds(t0, 600).unwrap(), UtcInstant { secs: 1_796_951_523, micros: 0 });
        for delta in [i64::MAX, i64::MIN, 300_000_000_000, -300_000_000_000] {
            let error = shift_seconds(t1, delta).unwrap_err();
            assert_eq!((error.kind.as_str(), error.detail.as_str()), ("OverflowError", "date value out of range"), "{delta}");
        }
        assert!(shift_seconds(UtcInstant { secs: DATETIME_MAX_SECS, micros: 0 }, 0).is_ok());
    }

    #[test]
    fn utc_iso_instant_of_round_trips_writer_stamps() {
        for text in ["2026-12-11T01:02:03.000000+00:00", "2026-12-11T01:02:04.500000+00:00", "2000-02-29T23:59:59.999999+00:00",
                     "0001-01-01T00:00:00.000000+00:00", "9999-12-31T23:59:59.999999+00:00", "1969-12-31T23:59:59.000001+00:00"] {
            let stamp = pm_core::finish_rules::parse_utc_iso(text).unwrap();
            assert_eq!(iso_utc_micros(instant_of(&stamp)), text);
        }
        let stamp = pm_core::finish_rules::parse_utc_iso("2026-12-10T00:00:00Z").unwrap();
        assert_eq!(instant_of(&stamp), UtcInstant { secs: 1_796_860_800, micros: 0 });
    }

    #[test]
    fn system_clock_reads_now_in_micros() {
        let before = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let now = SystemClock.now();
        let after = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        assert!(now.micros < 1_000_000);
        let micros = i128::from(now.secs) * MICROS_PER_SECOND + i128::from(now.micros);
        assert!(micros >= before.as_micros() as i128 && micros <= after.as_micros() as i128);
        SystemClock.local_offset(now).unwrap();
    }
}
