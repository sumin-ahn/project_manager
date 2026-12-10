//! Rust 판 시각 글 (Python 쪽은 `tools/twoway/clock_read.py`, 형식이 같다).
//!
//! 사용: clock_read < 순간 목록
//!
//! 표준 입력의 줄마다 1970-01-01 UTC 부터의 초를 읽어, 그 순간을 `now` 로 두고 현지 오프셋은 `SystemClock` 의 것(프로세스 환경
//! `TZ`)인 시계로 `now_local`, `today_local`, `now_utc`, `utc_date_digits` 를 탭으로 이어 찍는다. 현지 오프셋을 읽지 못하면
//! 그 줄에 `오류<TAB><이름>: <글>` 을 찍는다(Windows C 런타임은 음수 순간을 받지 않는다).

use pm_core::exit::EngineError;
use pm_infra::clock::{now_local, now_utc, today_local, utc_date_digits, Clock, SystemClock, UtcInstant};
use std::io::BufRead;

/// 정해 둔 순간과 시스템 현지 오프셋의 시계.
struct AtInstant(UtcInstant);

impl Clock for AtInstant {
    fn now(&self) -> UtcInstant {
        self.0
    }
    fn local_offset(&self, at: UtcInstant) -> Result<i32, EngineError> {
        SystemClock.local_offset(at)
    }
}

fn main() {
    for line in std::io::stdin().lock().lines() {
        let secs: i64 = line.expect("표준 입력").trim().parse().expect("초");
        let clock = AtInstant(UtcInstant { secs, micros: 0 });
        match (now_local(&clock), today_local(&clock)) {
            (Ok(local), Ok(today)) => println!("{local}\t{today}\t{}\t{}", now_utc(&clock), utc_date_digits(&clock)),
            (Err(error), _) | (_, Err(error)) => println!("오류\t{}: {}", error.kind, error.detail),
        }
    }
}
