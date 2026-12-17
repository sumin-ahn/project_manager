//! 현지 오프셋이 프로세스 환경 `TZ` 를 Python 과 같은 OS 함수로 읽는가 (다시 띄우기 시험).
//!
//! 시험 프로세스 안에서 `TZ` 를 바꾸지 않는다(프로세스 전체 상태이고 C 런타임은 첫 부름 뒤 다시 읽지 않는다). 대신 자기 시험 실행
//! 파일을 무시 표시된 도우미 시험 하나만 돌도록 자식으로 띄우며 `TZ` 를 자식 환경으로 준다. 기대 글은 같은 `TZ` 의 Python
//! `datetime.fromtimestamp(1781000000).astimezone().isoformat(timespec="seconds")` 실측이다(Linux 3.12, Windows VM 3.12).

use pm_core::exit::EngineError;
use pm_infra::clock::{iso_seconds, Clock, SystemClock, UtcInstant};
use std::process::Command;

const TZ_VARIABLE: &str = "TZ";
const SHOWN_MARK: &str = "PM_CLOCK_SHOWN ";
/// 대조 순간(2026-06-09T10:13:20Z).
const INSTANT: i64 = 1_781_000_000;

/// 도우미: 대조 순간의 현지 시각 글을 찍는다.
#[test]
#[ignore]
fn child_show_local_time() {
    if std::env::var_os("PM_CLOCK_TEST_CHILD").is_none() {
        return;
    }
    let at = UtcInstant { secs: INSTANT, micros: 0 };
    let offset: Result<i32, EngineError> = SystemClock.local_offset(at);
    println!("{SHOWN_MARK}{}", iso_seconds(at, offset.unwrap()));
}

/// `TZ` 를 준(None 이면 뺀) 자식이 찍은 현지 시각 글.
fn child_local_time(tz: Option<&str>) -> String {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--ignored", "--exact", "clock_process::child_show_local_time", "--nocapture", "--test-threads", "1"]);
    command.env("PM_CLOCK_TEST_CHILD", "1");
    match tz {
        Some(value) => command.env(TZ_VARIABLE, value),
        None => command.env_remove(TZ_VARIABLE),
    };
    let output = command.output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let line = stdout.lines().find_map(|line| line.find(SHOWN_MARK).map(|index| &line[index + SHOWN_MARK.len()..]));
    line.unwrap_or_else(|| panic!("표지 글이 없다: {stdout}")).trim_end().to_string()
}

#[test]
fn local_offset_follows_child_tz() {
    #[cfg(unix)]
    let cases = [
        ("UTC", "2026-06-09T10:13:20+00:00"),
        ("XXX-5:30:15", "2026-06-09T15:43:35+05:30:15"),
        ("XXX+5:30:15", "2026-06-09T04:43:05-05:30:15"),
        ("EST5EDT", "2026-06-09T06:13:20-04:00"),
        ("Asia/Seoul", "2026-06-09T19:13:20+09:00"),
    ];
    #[cfg(windows)]
    let cases = [
        ("UTC", "2026-06-09T10:13:20+00:00"),
        ("XXX-5:30", "2026-06-09T15:43:20+05:30"),
        ("EST5EDT", "2026-06-09T06:13:20-04:00"),
    ];
    for (tz, expected) in cases {
        assert_eq!(child_local_time(Some(tz)), expected, "TZ={tz}");
    }
    // TZ 가 없으면 시스템 시간대다(값은 PC 마다 다르니 날짜만 본다). tzdata 오프셋 -12:00 ~ +14:00 에서 대조 순간의 현지 날짜는
    // 2026-06-08(-10:14 보다 서쪽) ~ 2026-06-10(+13:47 보다 동쪽)이다.
    let system = child_local_time(None);
    assert!(["2026-06-08T", "2026-06-09T", "2026-06-10T"].iter().any(|date| system.starts_with(date)), "{system}");
}
